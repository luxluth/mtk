use std::{collections::HashMap, sync::Arc, time::Instant};

use winit::{
    application::ApplicationHandler,
    dpi::{PhysicalPosition, PhysicalSize},
    event::{
        ButtonSource, DeviceEvent, ElementState, MouseScrollDelta, PointerSource, TabletToolKind,
        WindowEvent,
    },
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy},
    window::{
        ImeCapabilities, ImeEnableRequest, ImeHint, ImePurpose, ImeRequest, ImeRequestData,
        Window as WinitWindow, WindowAttributes as WinitWindowAttributes, WindowId,
    },
};

use crate::{
    Context, Node, ScrollbarAxis, TextStyle,
    command::{Command, IntoCommand},
    style::Rect,
    ui::{Event, ScrollContext, ScrollSource, ThumbScrollContext, View, event::EventResult},
    windowing::renderer::Renderer,
};

use std::sync::Mutex;
use std::sync::mpsc::{Receiver, Sender, channel};

/// A thread-safe, cloneable handle to dispatch messages to the UI event loop from background threads.
pub struct WindowHandle<Msg: 'static + Send> {
    tx: Sender<Msg>,
    proxy: Arc<Mutex<Option<EventLoopProxy>>>,
}

impl<Msg: 'static + Send> Clone for WindowHandle<Msg> {
    fn clone(&self) -> Self {
        Self {
            tx: self.tx.clone(),
            proxy: self.proxy.clone(),
        }
    }
}

impl<Msg: 'static + Send> WindowHandle<Msg> {
    /// Sends a message from any thread to the UI event loop, triggering `update` and view diffing.
    pub fn send(&self, msg: Msg) -> Result<(), Msg> {
        self.tx.send(msg).map_err(|e| e.0)?;
        if let Ok(guard) = self.proxy.lock()
            && let Some(proxy) = guard.as_ref()
        {
            proxy.wake_up();
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
struct TouchScrollState {
    tracker: crate::ui::KineticTracker,
    accum_x: f32,
    accum_y: f32,
    last_move_time: Instant,
}

#[derive(Clone, Debug)]
struct TouchContentDrag {
    node: Node,
    start_pos: (f32, f32),
    start_scroll: (f32, f32),
    has_dragged: bool,
    tracker: crate::ui::KineticTracker,
}

pub struct Window<S, V>
where
    V: View<S>,
    V::Message: 'static + Send,
{
    msg_tx: Sender<V::Message>,
    msg_rx: Receiver<V::Message>,
    event_proxy: Arc<Mutex<Option<EventLoopProxy>>>,
    renderer: Option<Renderer>,

    window: Option<Arc<dyn WinitWindow>>,
    context: Context,
    state: S,

    app_view_fn: Option<Box<dyn FnMut(&S) -> V>>,
    update_fn: Option<Box<dyn FnMut(&mut S, V::Message) -> Command<V::Message>>>,

    // Boxed: a view's type, and its element's, are as large as the whole
    // tree. Inline, they make the window as large, and a debug build copies
    // it on every move (`present`, `run_app`) until the main thread's stack
    // overflows.
    view: Option<Box<V>>,
    element: Option<Box<V::Element>>,
    attr: WindowAttributes,
    cursor_pos: (f32, f32),
    last_frame_time: Instant,
    force_redraw: bool,
    frame_stats: super::frame_stats::FrameStats,
    scroll_trackers: HashMap<Node, crate::ui::KineticTracker>,
    scroll_tracker_sources: HashMap<Node, ScrollSource>,
    touch_scroll_states: HashMap<Node, TouchScrollState>,
    drag_scroll_node: Option<(Node, f32, f32)>,
    /// The container the current touchpad gesture scrolls: the first one it
    /// moved. The gesture keeps to it until it ends, so running a list into
    /// its end does not start scrolling the page around it.
    touch_scroll_latch: Option<(Node, Instant)>,
    drag_scroll_x_node: Option<(Node, f32, f32)>,
    touch_content_drag: Option<TouchContentDrag>,

    debug_tx: Option<std::sync::mpsc::Sender<crate::debugger::DebugEvent>>,
    debug_rx_cmd: Option<std::sync::mpsc::Receiver<crate::debugger::DebugCommand>>,
    hovered_node: Option<Node>,
    /// The nodes under the pointer (topmost first), empty while it is
    /// outside the window: what the pointer's shape is resolved against.
    pointer_hits: Vec<Node>,

    #[cfg(feature = "accessibility")]
    a11y_adapter: Option<crate::accessibility::adapter::A11yAdapter>,
    #[cfg(feature = "accessibility")]
    a11y_tx: Sender<crate::accessibility::adapter::A11yEvent>,
    #[cfg(feature = "accessibility")]
    a11y_rx: Receiver<crate::accessibility::adapter::A11yEvent>,
}

/// A window size in logical pixels, the units layout uses: a window asked
/// to be 680 × 440 covers 850 × 550 device pixels at a scale factor of 1.25.
#[derive(Debug, Clone, Copy)]
pub struct WindowDimension {
    pub width: u32,
    pub height: u32,
}

impl WindowDimension {
    pub fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }

    pub fn zero() -> Self {
        Self {
            width: 0,
            height: 0,
        }
    }
}

impl From<(u32, u32)> for WindowDimension {
    fn from((width, height): (u32, u32)) -> Self {
        WindowDimension::new(width, height)
    }
}

impl From<WindowDimension> for winit::dpi::Size {
    fn from(value: WindowDimension) -> Self {
        winit::dpi::Size::Logical(winit::dpi::LogicalSize::new(
            value.width as f64,
            value.height as f64,
        ))
    }
}

#[derive(Debug, Clone)]
pub struct WindowAttributes {
    pub resizable: bool,
    pub transparent: bool,
    pub blur: bool,
    pub decorations: bool,
    pub size: WindowDimension,
    pub min_size: Option<WindowDimension>,
    pub max_size: Option<WindowDimension>,
    pub title: String,
    /// Application id (Wayland `app_id`), used by compositors to match desktop
    /// entries and window rules. Ignored on platforms without an equivalent.
    pub app_id: String,
}

macro_rules! attr_fn {
    ($name:ident, $field:ident, $t:ty) => {
        pub fn $name(mut self: Self, value: $t) -> Self {
            self.$field = value;
            self
        }
    };
}

macro_rules! attr_fn_string {
    ($name:ident, $field:ident) => {
        pub fn $name<S: ToString>(mut self: Self, value: S) -> Self {
            self.$field = value.to_string();
            self
        }
    };
}

impl WindowAttributes {
    pub fn new() -> Self {
        Self::default()
    }

    attr_fn_string!(with_title, title);
    attr_fn!(with_resizable, resizable, bool);
    attr_fn!(with_transparency, transparent, bool);
    attr_fn!(with_blur, blur, bool);
    attr_fn!(with_decorations, decorations, bool);
    attr_fn!(with_size, size, WindowDimension);
    attr_fn!(with_min_size, min_size, Option<WindowDimension>);
    attr_fn!(with_max_size, max_size, Option<WindowDimension>);

    /// Alias for [`with_transparency`](Self::with_transparency).
    pub fn with_transparent(self, transparent: bool) -> Self {
        self.with_transparency(transparent)
    }

    /// Configures the window for client-side decorations (CSD): disables system
    /// decorations and enables per-pixel transparency for drop shadows and rounded corners.
    pub fn with_csd(mut self, csd: bool) -> Self {
        self.decorations = !csd;
        self.transparent = csd;
        self
    }

    attr_fn_string!(with_app_id, app_id);

    /// The size the window opens at: `size`, kept within `min_size` and
    /// `max_size`. A compositor that lets the app pick its first size (as
    /// GNOME does) does not apply them; it only does once the user resizes.
    fn initial_size(&self) -> WindowDimension {
        let mut size = self.size;
        if let Some(max) = self.max_size {
            if max.width > 0 {
                size.width = size.width.min(max.width);
            }
            if max.height > 0 {
                size.height = size.height.min(max.height);
            }
        }
        if let Some(min) = self.min_size {
            size.width = size.width.max(min.width);
            size.height = size.height.max(min.height);
        }
        size
    }
}

impl Default for WindowAttributes {
    fn default() -> Self {
        Self {
            resizable: true,
            title: "MTK".to_string(),
            size: WindowDimension::new(800, 600),
            min_size: None,
            max_size: None,

            transparent: false,
            blur: false,
            decorations: false,

            app_id: "".to_string(),
        }
    }
}

impl<S: 'static, V: 'static> Window<S, V>
where
    V: View<S>,
    V::Message: 'static + Send,
{
    pub fn with<U, F, C>(state: S, mut update_fn: U, mut view_fn: F) -> Self
    where
        U: FnMut(&mut S, V::Message) -> C + 'static,
        C: IntoCommand<V::Message>,
        F: FnMut(&S) -> V + 'static,
    {
        let (msg_tx, msg_rx) = channel();
        let event_proxy = Arc::new(Mutex::new(None));

        #[cfg(feature = "accessibility")]
        let (a11y_tx, a11y_rx) = channel();

        let mut ctx = Context::new();

        // Pay the font system's one-off costs off the main thread while the
        // window and GPU start up: the first text measured scans system fonts,
        // and the first character missing from the default font (a symbol like
        // "✕" or "▾") builds the fallback index, ~30 ms in all. Without this,
        // that lands mid-animation the first time such text appears. The
        // thread holds the text context's lock, so a layout that starts sooner
        // just waits for it.
        {
            let text_context = ctx.text_context.clone();
            std::thread::spawn(move || {
                crate::text::measure_text(
                    "Aa \u{2715}",
                    &TextStyle::default(),
                    f32::INFINITY,
                    f32::INFINITY,
                    &text_context,
                    &[],
                );
            });
        }

        let view = view_fn(&state);
        let element = view.build(&mut ctx);

        let root_node = view.get_node(&element);
        ctx.root_attach(root_node);

        ctx.set_text_sizing_func(move |ctx, _node, text, userdata, avail_w, avail_h| {
            let default_style = TextStyle::default();
            let (style, spans) = if let Some(info) =
                userdata.and_then(|u| u.downcast_ref::<crate::TextRenderInfo>())
            {
                (&info.style, &info.spans[..])
            } else if let Some(style) = userdata.and_then(|u| u.downcast_ref::<TextStyle>()) {
                (style, &[][..])
            } else {
                (&default_style, &[][..])
            };

            let text_ctx = ctx.text_context.clone();
            crate::text::measure_text(text, style, avail_w, avail_h, &text_ctx, spans)
        });

        Self {
            msg_tx,
            msg_rx,
            event_proxy,
            renderer: None,
            window: None,
            context: ctx,
            state,
            app_view_fn: Some(Box::new(view_fn)),
            update_fn: Some(Box::new(move |s, msg| update_fn(s, msg).into_command())),
            view: Some(Box::new(view)),
            attr: WindowAttributes::default(),
            element: Some(Box::new(element)),
            cursor_pos: (0.0, 0.0),
            last_frame_time: Instant::now(),
            force_redraw: true,
            frame_stats: super::frame_stats::FrameStats::from_env(),
            scroll_trackers: HashMap::new(),
            scroll_tracker_sources: HashMap::new(),
            touch_scroll_states: HashMap::new(),
            drag_scroll_node: None,
            touch_scroll_latch: None,
            drag_scroll_x_node: None,
            touch_content_drag: None,
            debug_tx: None,
            debug_rx_cmd: None,
            hovered_node: None,
            pointer_hits: Vec::new(),

            #[cfg(feature = "accessibility")]
            a11y_adapter: None,
            #[cfg(feature = "accessibility")]
            a11y_tx,
            #[cfg(feature = "accessibility")]
            a11y_rx,
        }
    }

    /// Returns a thread-safe [`WindowHandle`] that can be cloned and moved to background threads to dispatch messages.
    pub fn handle(&self) -> WindowHandle<V::Message> {
        WindowHandle {
            tx: self.msg_tx.clone(),
            proxy: self.event_proxy.clone(),
        }
    }

    /// Executes a [`Command`] synchronously and/or asynchronously against this window.
    pub fn execute_command(&mut self, cmd: Command<V::Message>) {
        Self::execute_command_inner(&mut self.context, &self.msg_tx, &self.event_proxy, cmd);
    }

    fn execute_command_inner(
        context: &mut Context,
        msg_tx: &Sender<V::Message>,
        event_proxy: &Arc<Mutex<Option<EventLoopProxy>>>,
        cmd: Command<V::Message>,
    ) {
        if cmd.is_empty() {
            return;
        }
        let (sync_actions, async_actions) = cmd.into_actions();
        for action in sync_actions {
            if let Some(msg) = action(context) {
                let _ = msg_tx.send(msg);
            }
        }
        if !async_actions.is_empty() {
            let handle = WindowHandle {
                tx: msg_tx.clone(),
                proxy: event_proxy.clone(),
            };
            for action in async_actions {
                action(handle.clone());
            }
        }
    }

    /// Spawns the interactive Ratatui TUI Layout Debugger in the terminal.
    pub fn enable_terminal_debugger(&mut self) -> &mut Self {
        let (tx_event, rx_cmd) = crate::debugger::TerminalDebugger::spawn();
        self.debug_tx = Some(tx_event);
        self.debug_rx_cmd = Some(rx_cmd);
        self
    }

    /// Registers raw font bytes (e.g. from `include_bytes!(...)`) into the window's text context.
    pub fn with_font_bytes(mut self, data: &[u8]) -> Self {
        self.context.register_fonts(data.to_vec());
        self
    }

    /// Loads and registers a font file from disk into the window's text context.
    pub fn with_font_file(mut self, path: impl AsRef<std::path::Path>) -> std::io::Result<Self> {
        self.context.register_font_file(path)?;
        Ok(self)
    }

    pub fn present_with_event_loop(self, event_loop: EventLoop) {
        if let Ok(mut guard) = self.event_proxy.lock() {
            *guard = Some(event_loop.create_proxy());
        }
        if self.debug_tx.is_some() {
            event_loop.set_control_flow(ControlFlow::wait_duration(
                std::time::Duration::from_millis(16),
            ));
        } else {
            event_loop.set_control_flow(ControlFlow::Wait);
        }
        event_loop.run_app(Box::new(self)).unwrap();
    }

    pub fn present(self) {
        let event_loop = EventLoop::new().unwrap();
        self.present_with_event_loop(event_loop);
    }

    pub fn present_with(mut self, attr: WindowAttributes) {
        self.attr = attr;
        self.present();
    }

    #[cfg(target_os = "android")]
    pub fn present_android(self, app: winit::platform::android::activity::AndroidApp) {
        use winit::platform::android::EventLoopBuilderExtAndroid;

        let mut builder = EventLoop::builder();
        builder.with_android_app(app);
        let event_loop = builder.build().expect("Failed to build Android EventLoop");
        self.present_with_event_loop(event_loop);
    }

    #[cfg(target_os = "android")]
    pub fn present_with_android(
        mut self,
        app: winit::platform::android::activity::AndroidApp,
        attr: WindowAttributes,
    ) {
        self.attr = attr;
        self.present_android(app);
    }

    fn dispatch_and_rebuild(&mut self, mtk_event: Event) {
        if let (Some(view), Some(element), Some(app_view_fn), Some(update_fn)) = (
            self.view.as_deref(),
            self.element.as_deref_mut(),
            &mut self.app_view_fn,
            &mut self.update_fn,
        ) {
            let is_tick = matches!(mtk_event, Event::Tick { .. });
            let mut state_changed = false;
            let mut needs_root_rebuild = false;

            // Focus blur on mouse press:
            // "We always blur except you click on the same focused element"
            let mut focus_lost_event: Option<Event> = None;
            if let Event::MouseInput {
                pressed: true,
                ref hit_nodes,
                ..
            } = mtk_event
                && let Some(prev_focused) = self.context.check_click_focus_blur(hit_nodes)
            {
                focus_lost_event = Some(Event::FocusLost { node: prev_focused });
            }

            let mut scroll_events: Vec<Event> = Vec::new();

            // A) Tick kinetic velocity simulation for physical momentum scrolling
            if let Event::Tick { dt } = mtk_event {
                let mut is_animating = false;
                let nodes: Vec<Node> = self.scroll_trackers.keys().copied().collect();
                for node in nodes {
                    if self.drag_scroll_node.map(|(n, ..)| n) == Some(node)
                        || self.drag_scroll_x_node.map(|(n, ..)| n) == Some(node)
                    {
                        continue;
                    }
                    if let Some(tracker) = self.scroll_trackers.get_mut(&node) {
                        let constraints = node.get_constraints(&self.context).unwrap_or_default();
                        let (computed_w, computed_h, content_w, content_h) =
                            if let Some(computed) = node.get_computed(&self.context) {
                                (
                                    computed.w,
                                    computed.h,
                                    computed.content_w.max(computed.w),
                                    node.compute_content_height(&self.context),
                                )
                            } else {
                                (0.0, 0.0, 0.0, 0.0)
                            };
                        let max_scroll_y = (content_h - computed_h).max(0.0);
                        let max_scroll_x = (content_w - computed_w).max(0.0);

                        if let Some((dx, dy)) = tracker.update(dt) {
                            let cur_y = constraints.resolved_scroll_y(max_scroll_y);
                            let cur_x = constraints.resolved_scroll_x(max_scroll_x);
                            let next_scroll_y = (cur_y + dy).clamp(0.0, max_scroll_y);
                            let next_scroll_x = (cur_x + dx).clamp(0.0, max_scroll_x);

                            if next_scroll_y == 0.0 || next_scroll_y == max_scroll_y {
                                tracker.set_velocity(tracker.velocity().0, 0.0);
                            }
                            if next_scroll_x == 0.0 || next_scroll_x == max_scroll_x {
                                tracker.set_velocity(0.0, tracker.velocity().1);
                            }

                            if (next_scroll_y - cur_y).abs() > 0.001
                                || (next_scroll_x - cur_x).abs() > 0.001
                            {
                                let prev_x = cur_x;
                                let prev_y = cur_y;
                                node.update_constraints(&mut self.context, |c| {
                                    c.scroll.y = next_scroll_y;
                                    c.scroll.x = next_scroll_x;
                                });
                                let source = self
                                    .scroll_tracker_sources
                                    .get(&node)
                                    .copied()
                                    .unwrap_or(ScrollSource::Kinetic);
                                if let Some(context) = ScrollContext::from_node(
                                    node,
                                    &self.context,
                                    prev_x,
                                    prev_y,
                                    source,
                                ) {
                                    scroll_events.push(Event::Scroll { node, context });
                                }
                            }

                            if tracker.is_active() {
                                is_animating = true;
                            } else {
                                self.scroll_trackers.remove(&node);
                                self.scroll_tracker_sources.remove(&node);
                            }
                        } else {
                            self.scroll_trackers.remove(&node);
                            self.scroll_tracker_sources.remove(&node);
                        }
                    }
                }

                if is_animating && let Some(window) = &self.window {
                    window.request_redraw();
                }
            }

            let mut thumb_scroll_event: Option<Event> = None;
            let mut was_content_drag = false;

            // B) Scrollbar thumb drag start
            if let Event::MouseInput {
                pressed,
                x,
                y,
                ref hit_nodes,
                ..
            } = mtk_event
            {
                if pressed {
                    for node in hit_nodes.iter() {
                        // The same zone the pointer shows the arrow over.
                        let axis = self.context.scrollbar_at(*node, x, y);
                        if let Some(axis) = axis
                            && let Some(computed) = node.get_computed(&self.context)
                        {
                            let constraints =
                                node.get_constraints(&self.context).unwrap_or_default();
                            let sb_style =
                                node.get_scrollbar_style(&self.context).unwrap_or_default();
                            if axis == ScrollbarAxis::Vertical {
                                let content_h = node.compute_content_height(&self.context);
                                let max_scroll_y = (content_h - computed.h).max(0.0);
                                let cur_y = constraints.resolved_scroll_y(max_scroll_y);
                                self.drag_scroll_node = Some((*node, y, cur_y));
                                let padding_top = computed.padding.top + computed.border.top;
                                let padding_bottom =
                                    computed.padding.bottom + computed.border.bottom;
                                let track_h = (computed.h - padding_top - padding_bottom).max(0.0);
                                let ratio = (computed.h / content_h).clamp(0.0, 1.0);
                                let thumb_h = (track_h * ratio)
                                    .clamp(sb_style.min_thumb_len.min(track_h), track_h);
                                let scroll_pct = (cur_y / max_scroll_y).clamp(0.0, 1.0);
                                let thumb_x = computed.x + computed.w
                                    - computed.border.right
                                    - sb_style.width
                                    - sb_style.margin;
                                let thumb_y =
                                    computed.y + padding_top + scroll_pct * (track_h - thumb_h);
                                let thumb = Rect {
                                    x: thumb_x,
                                    y: thumb_y,
                                    w: sb_style.width,
                                    h: thumb_h,
                                };
                                thumb_scroll_event = Some(Event::ThumbScroll {
                                    node: *node,
                                    context: ThumbScrollContext {
                                        thumb,
                                        scroll_pct,
                                        is_dragging: true,
                                    },
                                });
                                break;
                            }

                            {
                                let content_w = computed.content_w.max(computed.w);
                                let max_scroll_x = (content_w - computed.w).max(0.0);
                                let cur_x = constraints.resolved_scroll_x(max_scroll_x);
                                self.drag_scroll_x_node = Some((*node, x, cur_x));
                                let padding_left = computed.padding.left + computed.border.left;
                                let padding_right = computed.padding.right + computed.border.right;
                                let track_w = (computed.w - padding_left - padding_right).max(0.0);
                                let ratio = (computed.w / content_w).clamp(0.0, 1.0);
                                let thumb_w = (track_w * ratio)
                                    .clamp(sb_style.min_thumb_len.min(track_w), track_w);
                                let scroll_pct = (cur_x / max_scroll_x).clamp(0.0, 1.0);
                                let thumb_x =
                                    computed.x + padding_left + scroll_pct * (track_w - thumb_w);
                                let thumb_y = computed.y + computed.h
                                    - computed.border.bottom
                                    - sb_style.width
                                    - sb_style.margin;
                                let thumb = Rect {
                                    x: thumb_x,
                                    y: thumb_y,
                                    w: thumb_w,
                                    h: sb_style.width,
                                };
                                thumb_scroll_event = Some(Event::ThumbScroll {
                                    node: *node,
                                    context: ThumbScrollContext {
                                        thumb,
                                        scroll_pct,
                                        is_dragging: true,
                                    },
                                });
                                break;
                            }
                        }
                    }

                    if self.drag_scroll_node.is_none() && self.drag_scroll_x_node.is_none() {
                        for node in hit_nodes.iter() {
                            let constraints =
                                node.get_constraints(&self.context).unwrap_or_default();
                            if (constraints.overflow == crate::Overflow::Scroll
                                || constraints.overflow == crate::Overflow::Auto)
                                && let Some(computed) = node.get_computed(&self.context)
                            {
                                let content_h = node.compute_content_height(&self.context);
                                let max_scroll_y = (content_h - computed.h).max(0.0);
                                let content_w = computed.content_w.max(computed.w);
                                let max_scroll_x = (content_w - computed.w).max(0.0);
                                if max_scroll_y > 0.0 || max_scroll_x > 0.0 {
                                    let cur_y = constraints.resolved_scroll_y(max_scroll_y);
                                    let cur_x = constraints.resolved_scroll_x(max_scroll_x);
                                    let mut tracker = crate::ui::KineticTracker::new(4.8);
                                    tracker.on_press(x, y);
                                    self.touch_content_drag = Some(TouchContentDrag {
                                        node: *node,
                                        start_pos: (x, y),
                                        start_scroll: (cur_x, cur_y),
                                        has_dragged: false,
                                        tracker,
                                    });
                                    break;
                                }
                            }
                        }
                    }
                } else {
                    if let Some(mut drag) = self.touch_content_drag.take()
                        && drag.has_dragged
                    {
                        was_content_drag = true;
                        let (vx, vy) = drag.tracker.on_release();
                        if vx.abs() > 30.0 || vy.abs() > 30.0 {
                            let mut tracker = crate::ui::KineticTracker::new(4.8);
                            tracker.set_velocity(-vx, -vy);
                            self.scroll_trackers.insert(drag.node, tracker);
                            self.scroll_tracker_sources
                                .insert(drag.node, ScrollSource::Kinetic);
                            if let Some(window) = &self.window {
                                window.request_redraw();
                            }
                        }
                    }
                    if let Some((node, _, _)) = self.drag_scroll_node.take()
                        && let Some(computed) = node.get_computed(&self.context)
                    {
                        let constraints = node.get_constraints(&self.context).unwrap_or_default();
                        let content_h = node.compute_content_height(&self.context);
                        let max_scroll_y = (content_h - computed.h).max(0.0);
                        let sb_style = node.get_scrollbar_style(&self.context).unwrap_or_default();
                        let padding_top = computed.padding.top + computed.border.top;
                        let padding_bottom = computed.padding.bottom + computed.border.bottom;
                        let track_h = (computed.h - padding_top - padding_bottom).max(0.0);
                        let ratio = (computed.h / content_h).clamp(0.0, 1.0);
                        let thumb_h =
                            (track_h * ratio).clamp(sb_style.min_thumb_len.min(track_h), track_h);
                        let cur_y = constraints.resolved_scroll_y(max_scroll_y);
                        let scroll_pct = if max_scroll_y > 0.0 {
                            (cur_y / max_scroll_y).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        let thumb_x = computed.x + computed.w
                            - computed.border.right
                            - sb_style.width
                            - sb_style.margin;
                        let thumb_y = computed.y + padding_top + scroll_pct * (track_h - thumb_h);
                        let thumb = Rect {
                            x: thumb_x,
                            y: thumb_y,
                            w: sb_style.width,
                            h: thumb_h,
                        };
                        thumb_scroll_event = Some(Event::ThumbScroll {
                            node,
                            context: ThumbScrollContext {
                                thumb,
                                scroll_pct,
                                is_dragging: false,
                            },
                        });
                    }
                    if let Some((node, _, _)) = self.drag_scroll_x_node.take()
                        && let Some(computed) = node.get_computed(&self.context)
                    {
                        let constraints = node.get_constraints(&self.context).unwrap_or_default();
                        let content_w = computed.content_w.max(computed.w);
                        let max_scroll_x = (content_w - computed.w).max(0.0);
                        let sb_style = node.get_scrollbar_style(&self.context).unwrap_or_default();
                        let padding_left = computed.padding.left + computed.border.left;
                        let padding_right = computed.padding.right + computed.border.right;
                        let track_w = (computed.w - padding_left - padding_right).max(0.0);
                        let ratio = (computed.w / content_w).clamp(0.0, 1.0);
                        let thumb_w =
                            (track_w * ratio).clamp(sb_style.min_thumb_len.min(track_w), track_w);
                        let cur_x = constraints.resolved_scroll_x(max_scroll_x);
                        let scroll_pct = if max_scroll_x > 0.0 {
                            (cur_x / max_scroll_x).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        let thumb_x = computed.x + padding_left + scroll_pct * (track_w - thumb_w);
                        let thumb_y = computed.y + computed.h
                            - computed.border.bottom
                            - sb_style.width
                            - sb_style.margin;
                        let thumb = Rect {
                            x: thumb_x,
                            y: thumb_y,
                            w: thumb_w,
                            h: sb_style.width,
                        };
                        thumb_scroll_event = Some(Event::ThumbScroll {
                            node,
                            context: ThumbScrollContext {
                                thumb,
                                scroll_pct,
                                is_dragging: false,
                            },
                        });
                    }
                }
            }

            // C) Scrollbar thumb drag motion
            if let Event::CursorMoved { x, y, .. } = mtk_event {
                if let Some((node, drag_start_y, drag_start_scroll_y)) = self.drag_scroll_node
                    && let Some(computed) = node.get_computed(&self.context)
                {
                    let constraints = node.get_constraints(&self.context).unwrap_or_default();
                    let content_h = node.compute_content_height(&self.context);
                    let max_scroll_y = (content_h - computed.h).max(0.0);
                    if max_scroll_y > 0.0 {
                        let sb_style = node.get_scrollbar_style(&self.context).unwrap_or_default();
                        let padding_top = computed.padding.top + computed.border.top;
                        let padding_bottom = computed.padding.bottom + computed.border.bottom;
                        let track_h = (computed.h - padding_top - padding_bottom).max(0.0);
                        let ratio = (computed.h / content_h).clamp(0.0, 1.0);
                        let thumb_h =
                            (track_h * ratio).clamp(sb_style.min_thumb_len.min(track_h), track_h);
                        let track_travel = (track_h - thumb_h).max(1.0);
                        let delta_y = y - drag_start_y;
                        let scroll_delta = (delta_y / track_travel) * max_scroll_y;
                        let new_scroll_y =
                            (drag_start_scroll_y + scroll_delta).clamp(0.0, max_scroll_y);
                        let content_w = computed.content_w.max(computed.w);
                        let max_scroll_x = (content_w - computed.w).max(0.0);
                        let prev_x = constraints.resolved_scroll_x(max_scroll_x);
                        let prev_y = constraints.resolved_scroll_y(max_scroll_y);
                        node.update_constraints(&mut self.context, |c| {
                            c.scroll.y = new_scroll_y;
                        });
                        self.scroll_trackers.remove(&node);
                        self.scroll_tracker_sources.remove(&node);
                        if let Some(window) = &self.window {
                            window.request_redraw();
                        }
                        let scroll_pct = (new_scroll_y / max_scroll_y).clamp(0.0, 1.0);
                        let thumb_x = computed.x + computed.w
                            - computed.border.right
                            - sb_style.width
                            - sb_style.margin;
                        let thumb_y = computed.y + padding_top + scroll_pct * (track_h - thumb_h);
                        let thumb = Rect {
                            x: thumb_x,
                            y: thumb_y,
                            w: sb_style.width,
                            h: thumb_h,
                        };
                        thumb_scroll_event = Some(Event::ThumbScroll {
                            node,
                            context: ThumbScrollContext {
                                thumb,
                                scroll_pct,
                                is_dragging: true,
                            },
                        });
                        if (new_scroll_y - prev_y).abs() > 0.001
                            && let Some(context) = ScrollContext::from_node(
                                node,
                                &self.context,
                                prev_x,
                                prev_y,
                                ScrollSource::Thumb,
                            )
                        {
                            scroll_events.push(Event::Scroll { node, context });
                        }
                    }
                }
                if let Some((node, drag_start_x, drag_start_scroll_x)) = self.drag_scroll_x_node
                    && let Some(computed) = node.get_computed(&self.context)
                {
                    let constraints = node.get_constraints(&self.context).unwrap_or_default();
                    let content_w = computed.content_w.max(computed.w);
                    let max_scroll_x = (content_w - computed.w).max(0.0);
                    if max_scroll_x > 0.0 {
                        let sb_style = node.get_scrollbar_style(&self.context).unwrap_or_default();
                        let padding_left = computed.padding.left + computed.border.left;
                        let padding_right = computed.padding.right + computed.border.right;
                        let track_w = (computed.w - padding_left - padding_right).max(0.0);
                        let ratio = (computed.w / content_w).clamp(0.0, 1.0);
                        let thumb_w =
                            (track_w * ratio).clamp(sb_style.min_thumb_len.min(track_w), track_w);
                        let track_travel = (track_w - thumb_w).max(1.0);
                        let delta_x = x - drag_start_x;
                        let scroll_delta = (delta_x / track_travel) * max_scroll_x;
                        let new_scroll_x =
                            (drag_start_scroll_x + scroll_delta).clamp(0.0, max_scroll_x);
                        let content_h = node.compute_content_height(&self.context);
                        let max_scroll_y = (content_h - computed.h).max(0.0);
                        let prev_x = constraints.resolved_scroll_x(max_scroll_x);
                        let prev_y = constraints.resolved_scroll_y(max_scroll_y);
                        node.update_constraints(&mut self.context, |c| {
                            c.scroll.x = new_scroll_x;
                        });
                        self.scroll_trackers.remove(&node);
                        self.scroll_tracker_sources.remove(&node);
                        if let Some(window) = &self.window {
                            window.request_redraw();
                        }
                        let scroll_pct = (new_scroll_x / max_scroll_x).clamp(0.0, 1.0);
                        let thumb_x = computed.x + padding_left + scroll_pct * (track_w - thumb_w);
                        let thumb_y = computed.y + computed.h
                            - computed.border.bottom
                            - sb_style.width
                            - sb_style.margin;
                        let thumb = Rect {
                            x: thumb_x,
                            y: thumb_y,
                            w: thumb_w,
                            h: sb_style.width,
                        };
                        thumb_scroll_event = Some(Event::ThumbScroll {
                            node,
                            context: ThumbScrollContext {
                                thumb,
                                scroll_pct,
                                is_dragging: true,
                            },
                        });
                        if (new_scroll_x - prev_x).abs() > 0.001
                            && let Some(context) = ScrollContext::from_node(
                                node,
                                &self.context,
                                prev_x,
                                prev_y,
                                ScrollSource::Thumb,
                            )
                        {
                            scroll_events.push(Event::Scroll { node, context });
                        }
                    }
                }
                if let Some(drag) = &mut self.touch_content_drag {
                    let delta_x = x - drag.start_pos.0;
                    let delta_y = y - drag.start_pos.1;
                    if !drag.has_dragged && (delta_x * delta_x + delta_y * delta_y) > 64.0 {
                        drag.has_dragged = true;
                    }
                    if drag.has_dragged
                        && let Some(computed) = drag.node.get_computed(&self.context)
                    {
                        let constraints =
                            drag.node.get_constraints(&self.context).unwrap_or_default();
                        let content_h = drag.node.compute_content_height(&self.context);
                        let max_scroll_y = (content_h - computed.h).max(0.0);
                        let content_w = computed.content_w.max(computed.w);
                        let max_scroll_x = (content_w - computed.w).max(0.0);

                        let cur_y = constraints.resolved_scroll_y(max_scroll_y);
                        let cur_x = constraints.resolved_scroll_x(max_scroll_x);

                        let new_scroll_y = if max_scroll_y > 0.0 {
                            (drag.start_scroll.1 - delta_y).clamp(0.0, max_scroll_y)
                        } else {
                            0.0
                        };
                        let new_scroll_x = if max_scroll_x > 0.0 {
                            (drag.start_scroll.0 - delta_x).clamp(0.0, max_scroll_x)
                        } else {
                            0.0
                        };

                        if (new_scroll_y - cur_y).abs() > 0.001
                            || (new_scroll_x - cur_x).abs() > 0.001
                        {
                            drag.node.update_constraints(&mut self.context, |c| {
                                c.scroll.y = new_scroll_y;
                                c.scroll.x = new_scroll_x;
                            });
                            drag.tracker.on_move(x, y);
                            if let Some(window) = &self.window {
                                window.request_redraw();
                            }
                            if let Some(context) = ScrollContext::from_node(
                                drag.node,
                                &self.context,
                                cur_x,
                                cur_y,
                                ScrollSource::Touchpad,
                            ) {
                                scroll_events.push(Event::Scroll {
                                    node: drag.node,
                                    context,
                                });
                            }
                        }
                    }
                }
            }

            if let Some(ref focus_ev) = focus_lost_event {
                let (_focus_res, focus_msgs) = dispatch_pass(
                    view,
                    element,
                    &self.state,
                    focus_ev.clone(),
                    &mut self.context,
                );
                for msg in focus_msgs {
                    let cmd = update_fn(&mut self.state, msg);
                    if !cmd.skip_rebuild {
                        needs_root_rebuild = true;
                    }
                    Self::execute_command_inner(
                        &mut self.context,
                        &self.msg_tx,
                        &self.event_proxy,
                        cmd,
                    );
                    state_changed = true;
                }
            }

            // Pass 1 - READONLY state down
            let (result, mut pending_msgs) = dispatch_pass(
                view,
                element,
                &self.state,
                mtk_event.clone(),
                &mut self.context,
            );
            // An `on_wheel` listener that took the wheel keeps it from the
            // scroll views (read now: later passes reset the claim).
            let wheel_claimed = self.context.wheel_claimed_by.is_some();
            if was_content_drag {
                pending_msgs.clear();
            }

            if let Some(thumb_ev) = thumb_scroll_event {
                let (_thumb_res, thumb_msgs) =
                    dispatch_pass(view, element, &self.state, thumb_ev, &mut self.context);
                pending_msgs.extend(thumb_msgs);
            }

            if result == EventResult::Ignored {
                if let Event::KeyboardInput {
                    event: ref k_event, ..
                } = mtk_event
                    && k_event.state.is_pressed()
                    && k_event.logical_key
                        == winit::keyboard::Key::Named(winit::keyboard::NamedKey::Tab)
                {
                    let prev_focus = self.context.focused_node();
                    if self.context.modifiers.shift_key() {
                        self.context.focus_prev();
                    } else {
                        self.context.focus_next();
                    }
                    if let Some(prev) = prev_focus
                        && self.context.focused_node() != Some(prev)
                    {
                        let (_tab_res, tab_msgs) = dispatch_pass(
                            view,
                            element,
                            &self.state,
                            Event::FocusLost { node: prev },
                            &mut self.context,
                        );
                        for msg in tab_msgs {
                            let cmd = update_fn(&mut self.state, msg);
                            if !cmd.skip_rebuild {
                                needs_root_rebuild = true;
                            }
                            Self::execute_command_inner(
                                &mut self.context,
                                &self.msg_tx,
                                &self.event_proxy,
                                cmd,
                            );
                            state_changed = true;
                        }
                    }
                    if let Some(window) = &self.window {
                        window.request_redraw();
                    }
                }

                if let Event::MouseWheel {
                    delta_x,
                    delta_y,
                    is_touchpad,
                    phase,
                    ref hit_nodes,
                } = mtk_event
                {
                    self.touch_scroll_states
                        .retain(|_, s| s.last_move_time.elapsed().as_millis() < 600);

                    use winit::event::TouchPhase;
                    if !is_touchpad
                        || phase == TouchPhase::Started
                        || self
                            .touch_scroll_latch
                            .is_some_and(|(_, at)| at.elapsed().as_millis() >= 600)
                    {
                        self.touch_scroll_latch = None;
                    }
                    let latched = self.touch_scroll_latch.map(|(n, _)| n);
                    let latched_only;
                    let targets: &[Node] = match latched {
                        _ if wheel_claimed => &[],
                        Some(n) => {
                            latched_only = [n];
                            &latched_only
                        }
                        None => hit_nodes,
                    };

                    for node in targets.iter() {
                        let constraints = node.get_constraints(&self.context).unwrap_or_default();
                        let is_scrollable_y = constraints.overflow == crate::Overflow::Scroll
                            || constraints.overflow == crate::Overflow::Auto;
                        let is_scrollable_x = constraints.overflow == crate::Overflow::Scroll
                            || constraints.overflow == crate::Overflow::Auto;

                        if !is_scrollable_y && !is_scrollable_x {
                            continue;
                        }

                        if let Some(computed) = node.get_computed(&self.context) {
                            let content_h = node.compute_content_height(&self.context);
                            let max_scroll_y = (content_h - computed.h).max(0.0);

                            let content_w = computed.content_w.max(computed.w);
                            let max_scroll_x = (content_w - computed.w).max(0.0);

                            let mut scrolled = false;

                            if is_touchpad {
                                use winit::event::TouchPhase;
                                match phase {
                                    TouchPhase::Started => {
                                        if self.scroll_trackers.remove(node).is_some() {
                                            self.scroll_tracker_sources.remove(node);
                                            scrolled = true;
                                        }
                                        if max_scroll_y > 0.0 || max_scroll_x > 0.0 {
                                            let mut tracker = crate::ui::KineticTracker::new(4.8);
                                            tracker.on_press(0.0, 0.0);
                                            self.touch_scroll_states.insert(
                                                *node,
                                                TouchScrollState {
                                                    tracker,
                                                    accum_x: 0.0,
                                                    accum_y: 0.0,
                                                    last_move_time: Instant::now(),
                                                },
                                            );
                                            if delta_x.abs() > 0.001 || delta_y.abs() > 0.001 {
                                                let event_dist =
                                                    (delta_x * delta_x + delta_y * delta_y).sqrt();
                                                let accel =
                                                    (1.0 + (event_dist / 12.0)).clamp(1.0, 3.5);
                                                let mut eff_delta_x = delta_x * accel;
                                                let mut eff_delta_y = delta_y * accel;
                                                if is_scrollable_x
                                                    && !is_scrollable_y
                                                    && delta_x.abs() == 0.0
                                                {
                                                    eff_delta_x = eff_delta_y;
                                                    eff_delta_y = 0.0;
                                                }
                                                let cur_y =
                                                    constraints.resolved_scroll_y(max_scroll_y);
                                                let cur_x =
                                                    constraints.resolved_scroll_x(max_scroll_x);
                                                let new_scroll_y = if is_scrollable_y {
                                                    (cur_y - eff_delta_y).clamp(0.0, max_scroll_y)
                                                } else {
                                                    cur_y
                                                };
                                                let new_scroll_x = if is_scrollable_x {
                                                    (cur_x - eff_delta_x).clamp(0.0, max_scroll_x)
                                                } else {
                                                    cur_x
                                                };
                                                if (new_scroll_y - cur_y).abs() > 0.001
                                                    || (new_scroll_x - cur_x).abs() > 0.001
                                                {
                                                    let prev_x = cur_x;
                                                    let prev_y = cur_y;
                                                    node.update_constraints(
                                                        &mut self.context,
                                                        |c| {
                                                            c.scroll.y = new_scroll_y;
                                                            c.scroll.x = new_scroll_x;
                                                        },
                                                    );
                                                    scrolled = true;
                                                    if let Some(context) = ScrollContext::from_node(
                                                        *node,
                                                        &self.context,
                                                        prev_x,
                                                        prev_y,
                                                        ScrollSource::Touchpad,
                                                    ) {
                                                        scroll_events.push(Event::Scroll {
                                                            node: *node,
                                                            context,
                                                        });
                                                    }
                                                }
                                                if let Some(state) =
                                                    self.touch_scroll_states.get_mut(node)
                                                {
                                                    state.accum_x -= eff_delta_x;
                                                    state.accum_y -= eff_delta_y;
                                                    state
                                                        .tracker
                                                        .on_move(state.accum_x, state.accum_y);
                                                    state.last_move_time = Instant::now();
                                                }
                                            }
                                        }
                                    }
                                    TouchPhase::Moved => {
                                        if delta_x.abs() < 0.001 && delta_y.abs() < 0.001 {
                                            if let Some(mut state) =
                                                self.touch_scroll_states.remove(node)
                                            {
                                                let (vx, vy) = state.tracker.on_release();
                                                if vx.abs() > 30.0 || vy.abs() > 30.0 {
                                                    let mut tracker =
                                                        crate::ui::KineticTracker::new(4.8);
                                                    tracker.set_velocity(vx, vy);
                                                    self.scroll_trackers.insert(*node, tracker);
                                                    self.scroll_tracker_sources
                                                        .insert(*node, ScrollSource::Kinetic);
                                                    scrolled = true;
                                                }
                                            }
                                        } else {
                                            let cur_y = constraints.resolved_scroll_y(max_scroll_y);
                                            let cur_x = constraints.resolved_scroll_x(max_scroll_x);
                                            let can_scroll_y = is_scrollable_y
                                                && (max_scroll_y > 0.0 || cur_y > max_scroll_y);
                                            let can_scroll_x = is_scrollable_x
                                                && (max_scroll_x > 0.0 || cur_x > max_scroll_x);

                                            if !can_scroll_y && !can_scroll_x {
                                                continue;
                                            }

                                            let event_dist =
                                                (delta_x * delta_x + delta_y * delta_y).sqrt();
                                            let accel = (1.0 + (event_dist / 12.0)).clamp(1.0, 3.5);
                                            let mut eff_delta_x = delta_x * accel;
                                            let mut eff_delta_y = delta_y * accel;

                                            if is_scrollable_x
                                                && !is_scrollable_y
                                                && delta_x.abs() == 0.0
                                            {
                                                eff_delta_x = eff_delta_y;
                                                eff_delta_y = 0.0;
                                            }

                                            let mut new_scroll_y = cur_y;
                                            let mut new_scroll_x = cur_x;

                                            if can_scroll_y {
                                                new_scroll_y =
                                                    (cur_y - eff_delta_y).clamp(0.0, max_scroll_y);
                                            }
                                            if can_scroll_x {
                                                new_scroll_x =
                                                    (cur_x - eff_delta_x).clamp(0.0, max_scroll_x);
                                            }

                                            let scroll_changed = (new_scroll_y - cur_y).abs()
                                                > 0.001
                                                || (new_scroll_x - cur_x).abs() > 0.001;

                                            if scroll_changed {
                                                let prev_x = cur_x;
                                                let prev_y = cur_y;
                                                node.update_constraints(&mut self.context, |c| {
                                                    c.scroll.y = new_scroll_y;
                                                    c.scroll.x = new_scroll_x;
                                                });
                                                scrolled = true;
                                                if let Some(context) = ScrollContext::from_node(
                                                    *node,
                                                    &self.context,
                                                    prev_x,
                                                    prev_y,
                                                    ScrollSource::Touchpad,
                                                ) {
                                                    scroll_events.push(Event::Scroll {
                                                        node: *node,
                                                        context,
                                                    });
                                                }
                                            }

                                            if scrolled
                                                || self.touch_scroll_states.contains_key(node)
                                            {
                                                let state = self
                                                    .touch_scroll_states
                                                    .entry(*node)
                                                    .or_insert_with(|| {
                                                        self.scroll_trackers.remove(node);
                                                        self.scroll_tracker_sources.remove(node);
                                                        let mut tracker =
                                                            crate::ui::KineticTracker::new(4.8);
                                                        tracker.on_press(0.0, 0.0);
                                                        TouchScrollState {
                                                            tracker,
                                                            accum_x: 0.0,
                                                            accum_y: 0.0,
                                                            last_move_time: Instant::now(),
                                                        }
                                                    });

                                                state.accum_x -= eff_delta_x;
                                                state.accum_y -= eff_delta_y;
                                                state.tracker.on_move(state.accum_x, state.accum_y);
                                                state.last_move_time = Instant::now();
                                            }
                                        }
                                    }
                                    TouchPhase::Ended => {
                                        if let Some(mut state) =
                                            self.touch_scroll_states.remove(node)
                                        {
                                            let (vx, vy) = state.tracker.on_release();
                                            if vx.abs() > 30.0 || vy.abs() > 30.0 {
                                                let mut tracker =
                                                    crate::ui::KineticTracker::new(4.8);
                                                tracker.set_velocity(vx, vy);
                                                self.scroll_trackers.insert(*node, tracker);
                                                self.scroll_tracker_sources
                                                    .insert(*node, ScrollSource::Kinetic);
                                                scrolled = true;
                                            }
                                        }
                                    }
                                    TouchPhase::Cancelled => {
                                        self.touch_scroll_states.remove(node);
                                        self.scroll_tracker_sources.remove(node);
                                        if self.scroll_trackers.remove(node).is_some() {
                                            scrolled = true;
                                        }
                                    }
                                }
                            } else {
                                let (cur_vx, cur_vy) = self
                                    .scroll_trackers
                                    .get(node)
                                    .map(|t| t.velocity())
                                    .unwrap_or((0.0, 0.0));

                                let mut new_vy = cur_vy;
                                let mut new_vx = cur_vx;

                                let cur_y = constraints.resolved_scroll_y(max_scroll_y);
                                let cur_x = constraints.resolved_scroll_x(max_scroll_x);

                                if is_scrollable_y
                                    && (max_scroll_y > 0.0 || cur_y > max_scroll_y)
                                    && delta_y.abs() > 0.0
                                {
                                    let impulse_y = -delta_y * 45.0;
                                    new_vy = if (cur_vy > 0.0 && impulse_y > 0.0)
                                        || (cur_vy < 0.0 && impulse_y < 0.0)
                                    {
                                        (cur_vy * 0.7 + impulse_y).clamp(-15000.0, 15000.0)
                                    } else {
                                        impulse_y
                                    };
                                    scrolled = true;
                                }

                                let scroll_delta_x = if delta_x.abs() > 0.0 {
                                    delta_x
                                } else if max_scroll_y == 0.0 || !is_scrollable_y {
                                    delta_y
                                } else {
                                    0.0
                                };

                                if is_scrollable_x
                                    && (max_scroll_x > 0.0 || cur_x > max_scroll_x)
                                    && scroll_delta_x.abs() > 0.0
                                {
                                    let impulse_x = -scroll_delta_x * 45.0;
                                    new_vx = if (cur_vx > 0.0 && impulse_x > 0.0)
                                        || (cur_vx < 0.0 && impulse_x < 0.0)
                                    {
                                        (cur_vx * 0.7 + impulse_x).clamp(-15000.0, 15000.0)
                                    } else {
                                        impulse_x
                                    };
                                    scrolled = true;
                                }

                                if scrolled {
                                    let mut tracker = self
                                        .scroll_trackers
                                        .remove(node)
                                        .unwrap_or_else(|| crate::ui::KineticTracker::new(4.8));
                                    tracker.set_velocity(new_vx, new_vy);
                                    self.scroll_trackers.insert(*node, tracker);
                                    self.scroll_tracker_sources
                                        .insert(*node, ScrollSource::Wheel);
                                }
                            }

                            if scrolled {
                                if is_touchpad
                                    && matches!(phase, TouchPhase::Started | TouchPhase::Moved)
                                {
                                    self.touch_scroll_latch = Some((*node, Instant::now()));
                                }
                                if let Some(window) = &self.window {
                                    window.request_redraw();
                                }
                                break;
                            }
                        }
                    }

                    if is_touchpad {
                        if matches!(phase, TouchPhase::Ended | TouchPhase::Cancelled) {
                            self.touch_scroll_latch = None;
                        } else if let Some((_, at)) = &mut self.touch_scroll_latch {
                            *at = Instant::now();
                        }
                    }

                    if !self.touch_scroll_states.is_empty()
                        && let Event::MouseWheel {
                            phase: winit::event::TouchPhase::Ended,
                            ..
                        } = mtk_event
                    {
                        let remaining: Vec<Node> =
                            self.touch_scroll_states.keys().copied().collect();
                        for node in remaining {
                            if let Some(mut state) = self.touch_scroll_states.remove(&node) {
                                let (vx, vy) = state.tracker.on_release();
                                if vx.abs() > 30.0 || vy.abs() > 30.0 {
                                    let mut tracker = crate::ui::KineticTracker::new(4.8);
                                    tracker.set_velocity(vx, vy);
                                    self.scroll_trackers.insert(node, tracker);
                                    self.scroll_tracker_sources
                                        .insert(node, ScrollSource::Kinetic);
                                    if let Some(window) = &self.window {
                                        window.request_redraw();
                                    }
                                }
                            }
                        }
                    }
                }
            }

            for scroll_ev in scroll_events {
                let (_scroll_res, scroll_msgs) =
                    dispatch_pass(view, element, &self.state, scroll_ev, &mut self.context);
                for msg in scroll_msgs {
                    let cmd = update_fn(&mut self.state, msg);
                    if !cmd.skip_rebuild {
                        needs_root_rebuild = true;
                    }
                    Self::execute_command_inner(
                        &mut self.context,
                        &self.msg_tx,
                        &self.event_proxy,
                        cmd,
                    );
                    state_changed = true;
                }
            }

            // Pass 2 - apply the messages that bubbled up to the root
            for msg in pending_msgs {
                let cmd = update_fn(&mut self.state, msg);
                if !cmd.skip_rebuild {
                    needs_root_rebuild = true;
                }
                Self::execute_command_inner(
                    &mut self.context,
                    &self.msg_tx,
                    &self.event_proxy,
                    cmd,
                );
                state_changed = true;
            }

            // Drain any pending or follow-up messages
            while let Ok(msg) = self.msg_rx.try_recv() {
                let cmd = update_fn(&mut self.state, msg);
                if !cmd.skip_rebuild {
                    needs_root_rebuild = true;
                }
                Self::execute_command_inner(
                    &mut self.context,
                    &self.msg_tx,
                    &self.event_proxy,
                    cmd,
                );
                state_changed = true;
            }

            // Pass 3 - rebuild from root when state changed, or recompose dirty reactive scopes
            if needs_root_rebuild {
                let new_view = app_view_fn(&self.state);
                crate::ui::rebuild_root(&new_view, view, &mut self.context, element);
                if let Some(v) = &mut self.view {
                    **v = new_view;
                }
                if self.context.reactive.take_has_dirty()
                    && let (Some(view), Some(element)) =
                        (self.view.as_deref(), self.element.as_deref_mut())
                {
                    view.recompose(element, &mut self.context, None, None);
                }
            } else if self.context.reactive.take_has_dirty() {
                view.recompose(element, &mut self.context, None, None);
                state_changed = true;
            }

            if let Some(window) = &self.window
                && (state_changed
                    || (!is_tick && result == EventResult::Handled)
                    || focus_lost_event.is_some())
            {
                window.request_redraw();
            }
        }
        let scrollbar_drag = self.drag_scroll_node.is_some() || self.drag_scroll_x_node.is_some();
        self.context
            .apply_cursor(&self.pointer_hits, self.cursor_pos, scrollbar_drag);
    }

    fn process_pending_messages(&mut self) {
        if let (Some(view), Some(element), Some(app_view_fn), Some(update_fn)) = (
            self.view.as_deref(),
            self.element.as_deref_mut(),
            &mut self.app_view_fn,
            &mut self.update_fn,
        ) {
            let mut needs_root_rebuild = false;
            let mut recomposed = false;
            while let Ok(msg) = self.msg_rx.try_recv() {
                let cmd = update_fn(&mut self.state, msg);
                if !cmd.skip_rebuild {
                    needs_root_rebuild = true;
                }
                Self::execute_command_inner(
                    &mut self.context,
                    &self.msg_tx,
                    &self.event_proxy,
                    cmd,
                );
            }

            if needs_root_rebuild {
                let new_view = app_view_fn(&self.state);
                crate::ui::rebuild_root(&new_view, view, &mut self.context, element);
                if let Some(v) = &mut self.view {
                    **v = new_view;
                }
                if self.context.reactive.take_has_dirty()
                    && let (Some(view), Some(element)) =
                        (self.view.as_deref(), self.element.as_deref_mut())
                {
                    view.recompose(element, &mut self.context, None, None);
                }
                recomposed = true;
            } else if self.context.reactive.take_has_dirty() {
                view.recompose(element, &mut self.context, None, None);
                recomposed = true;
            }

            if recomposed && let Some(window) = &self.window {
                window.request_redraw();
            }
        }
    }

    #[cfg(feature = "accessibility")]
    fn process_a11y_events(&mut self) {
        while let Ok(event) = self.a11y_rx.try_recv() {
            match event {
                crate::accessibility::adapter::A11yEvent::InitialTreeRequested => {
                    if let Some(adapter) = &mut self.a11y_adapter {
                        adapter
                            .update_if_active(|_| self.context.build_accesskit_tree_update(true));
                    }
                }
                crate::accessibility::adapter::A11yEvent::ActionRequested(req) => {
                    let node = crate::Node::from_accesskit_id(req.target_node);
                    let mtk_event = crate::ui::Event::Action {
                        node,
                        action: req.action,
                        data: req.data,
                    };
                    self.dispatch_and_rebuild(mtk_event);
                    if let Some(adapter) = &mut self.a11y_adapter {
                        adapter.update_if_active(|is_full| {
                            self.context.build_accesskit_tree_update(is_full)
                        });
                    }
                    if let Some(window) = &self.window {
                        window.request_redraw();
                    }
                }
                crate::accessibility::adapter::A11yEvent::AccessibilityDeactivated => {
                    if let Some(adapter) = &mut self.a11y_adapter {
                        adapter.deactivate();
                    }
                }
            }
        }
    }

    fn process_clipboard_requests(&mut self, event_loop: &dyn ActiveEventLoop) {
        let (pending_set, fetch_requested) = if let Ok(mut state) = self.context.clipboard.lock() {
            (
                state.pending_set.take(),
                std::mem::replace(&mut state.fetch_requested, false),
            )
        } else {
            (None, false)
        };

        if let Some(text) = pending_set {
            let send_data = winit::data_transfer::DataTransferSendBuilder::new(text)
                .with_type(winit::data_transfer::TypeHint::Plaintext, |text, _| {
                    Some(winit::data_transfer::SendData::Bytes(
                        text.as_bytes().to_vec(),
                    ))
                })
                .build();
            let _ = event_loop.set_clipboard(send_data);
        }

        if fetch_requested && let Ok(Some(id)) = event_loop.clipboard() {
            let _ = event_loop.fetch_data_transfer(id, &winit::data_transfer::TypeHint::Plaintext);
        }
    }
}

impl<S: 'static, V: 'static> ApplicationHandler for Window<S, V>
where
    V: View<S>,
    V::Message: 'static + Send,
{
    fn proxy_wake_up(&mut self, event_loop: &dyn ActiveEventLoop) {
        self.process_pending_messages();
        #[cfg(feature = "accessibility")]
        self.process_a11y_events();
        if self.context.close_requested {
            if let Some(tx) = &self.debug_tx {
                let _ = tx.send(crate::debugger::DebugEvent::Closed);
            }
            event_loop.exit();
        }
    }

    fn can_create_surfaces(&mut self, event_loop: &dyn ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }

        let attr = self.attr.clone();
        let initial_size = attr.initial_size();
        let mut window_attributes = WinitWindowAttributes::default()
            .with_title(attr.title)
            .with_decorations(attr.decorations)
            .with_transparent(attr.transparent)
            .with_blur(attr.blur)
            .with_resizable(attr.resizable)
            .with_surface_size(initial_size);

        #[cfg(any(
            target_os = "linux",
            target_os = "freebsd",
            target_os = "netbsd",
            target_os = "openbsd",
            target_os = "dragonfly"
        ))]
        {
            use winit::platform::wayland::{ActiveEventLoopExtWayland, WindowAttributesWayland};
            if event_loop.is_wayland() {
                let wayland_attr = WindowAttributesWayland::default()
                    .with_name(attr.app_id.clone(), "")
                    .with_prefer_csd(!attr.decorations);
                window_attributes =
                    window_attributes.with_platform_attributes(Box::new(wayland_attr));
            }
        }

        if let Some(min_size) = attr.min_size {
            window_attributes = window_attributes.with_min_surface_size(min_size);
        }

        if let Some(max_size) = attr.max_size {
            window_attributes = window_attributes.with_max_surface_size(max_size);
        }

        let window: Arc<dyn WinitWindow> =
            Arc::from(event_loop.create_window(window_attributes).unwrap());
        let ime_pos = PhysicalPosition::new(0, 0);
        let ime_size = PhysicalSize::new(0, 0);
        let ime_caps = ImeCapabilities::new()
            .with_hint_and_purpose()
            .with_cursor_area();
        let request_data = ImeRequestData::default()
            .with_hint_and_purpose(ImeHint::NONE, ImePurpose::Normal)
            .with_cursor_area(ime_pos.into(), ime_size.into());
        if let Some(enable_req) = ImeEnableRequest::new(ime_caps, request_data) {
            let _ = window.request_ime_update(ImeRequest::Enable(enable_req));
        }

        let scale_factor = window.scale_factor() as f32;
        self.context.scale_factor = scale_factor;
        self.context.theme = window.theme();

        #[cfg(target_os = "android")]
        {
            use winit::platform::android::WindowExtAndroid;
            let content = window.content_rect();
            let phys = window.surface_size();
            if content.right > 0 && content.bottom > 0 {
                self.context.safe_area = crate::style::Edges {
                    top: content.top as f32 / scale_factor,
                    bottom: (phys.height as i32 - content.bottom).max(0) as f32 / scale_factor,
                    left: content.left as f32 / scale_factor,
                    right: (phys.width as i32 - content.right).max(0) as f32 / scale_factor,
                };
            }
        }

        let phys_size = window.surface_size();
        let logical_w = phys_size.width as f32 / scale_factor;
        let logical_h = phys_size.height as f32 / scale_factor;

        self.context.compute_layout(logical_w, logical_h);

        self.window = Some(window.clone());
        self.context.window = Some(window.clone());

        let waker_window = window.clone();
        let waker_proxy = self.event_proxy.clone();
        self.context.reactive.set_waker(move || {
            waker_window.request_redraw();
            if let Ok(guard) = waker_proxy.lock()
                && let Some(proxy) = guard.as_ref()
            {
                proxy.wake_up();
            }
        });

        let renderer = pollster::block_on(Renderer::new(
            event_loop.owned_display_handle(),
            window.clone(),
            self.attr.transparent,
        ));
        self.renderer = Some(renderer);

        #[cfg(feature = "accessibility")]
        {
            use winit::raw_window_handle::HasWindowHandle;
            if let Ok(handle) = window.window_handle() {
                let adapter = crate::accessibility::adapter::A11yAdapter::new(
                    handle.as_raw(),
                    self.a11y_tx.clone(),
                    self.event_proxy.clone(),
                );
                self.a11y_adapter = Some(adapter);
            }
        }

        if let (Some(view), Some(element), Some(app_view_fn)) = (
            self.view.as_deref(),
            self.element.as_deref_mut(),
            &mut self.app_view_fn,
        ) {
            let new_view = app_view_fn(&self.state);
            crate::ui::rebuild_root(&new_view, view, &mut self.context, element);
            if let Some(v) = &mut self.view {
                **v = new_view;
            }
        }

        if let Some(theme) = self.context.theme {
            self.dispatch_and_rebuild(Event::ThemeChanged(theme));
        }

        window.request_redraw();
    }

    fn destroy_surfaces(&mut self, _event_loop: &dyn ActiveEventLoop) {
        self.context.reactive.clear_waker();
        self.renderer = None;
        self.window = None;
        self.context.window = None;
    }

    fn about_to_wait(&mut self, event_loop: &dyn ActiveEventLoop) {
        let messages_start = Instant::now();
        self.process_pending_messages();
        self.frame_stats.add_event(messages_start.elapsed());
        #[cfg(feature = "accessibility")]
        self.process_a11y_events();
        self.process_clipboard_requests(event_loop);

        if self.context.close_requested {
            if let Some(tx) = &self.debug_tx {
                let _ = tx.send(crate::debugger::DebugEvent::Closed);
            }
            event_loop.exit();
            return;
        }

        #[cfg(target_os = "android")]
        if let Some(window) = &self.window {
            use winit::platform::android::WindowExtAndroid;
            let content = window.content_rect();
            let size = window.surface_size();
            let s = window.scale_factor() as f32;
            if content.right > 0 && content.bottom > 0 {
                let new_safe_area = crate::style::Edges {
                    top: content.top as f32 / s,
                    bottom: (size.height as i32 - content.bottom).max(0) as f32 / s,
                    left: content.left as f32 / s,
                    right: (size.width as i32 - content.right).max(0) as f32 / s,
                };
                if self.context.safe_area != new_safe_area {
                    window.request_redraw();
                }
            }
        }

        if self.debug_tx.is_some()
            && let Some(window) = &self.window
        {
            window.request_redraw();
        }
    }

    fn device_event(
        &mut self,
        _event_loop: &dyn ActiveEventLoop,
        _device_id: Option<winit::event::DeviceId>,
        event: DeviceEvent,
    ) {
        if let DeviceEvent::PointerMotion { delta } = event
            && let Some(cap) = &self.context.captured_pointer
            && cap.policy == crate::CursorGrabPolicy::Locked
        {
            let dx = delta.0 as f32;
            let dy = delta.1 as f32;
            let hit_nodes = vec![cap.node];
            let mtk_event = Event::CursorMoved {
                x: self.cursor_pos.0,
                y: self.cursor_pos.1,
                delta_x: dx,
                delta_y: dy,
                hit_nodes,
            };
            self.dispatch_and_rebuild(mtk_event);
        }
    }

    fn window_event(&mut self, event_loop: &dyn ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(window) = self.window.clone() else {
            return;
        };
        if id != window.id() {
            return;
        }

        // Frame stats: input handling between frames (a redraw times itself).
        let event_start = (!matches!(event, WindowEvent::RedrawRequested)).then(Instant::now);

        match event {
            WindowEvent::CloseRequested => {
                // TODO: add a before_close hook that may
                // decide if we close the window or not
                if let Some(tx) = &self.debug_tx {
                    let _ = tx.send(crate::debugger::DebugEvent::Closed);
                }
                event_loop.exit();
            }
            WindowEvent::ModifiersChanged(modifiers) => {
                self.context.modifiers = modifiers.state();
            }
            WindowEvent::KeyboardInput {
                device_id: _,
                event,
                is_synthetic,
                ..
            } => {
                let mtk_event = Event::KeyboardInput {
                    event: event.into(),
                    is_synthetic,
                };
                self.dispatch_and_rebuild(mtk_event);
            }
            WindowEvent::Ime(ime) => {
                let mtk_event = Event::Ime(ime);
                self.dispatch_and_rebuild(mtk_event);
            }
            WindowEvent::Focused(is_focused) => {
                #[cfg(feature = "accessibility")]
                if let Some(adapter) = &mut self.a11y_adapter {
                    adapter.set_focus(is_focused);
                }
                if is_focused {
                    #[cfg(target_os = "android")]
                    {
                        use winit::platform::android::WindowExtAndroid;
                        let content = window.content_rect();
                        let size = window.surface_size();
                        let s = window.scale_factor() as f32;
                        self.context.safe_area = crate::style::Edges {
                            top: content.top as f32 / s,
                            bottom: (size.height as i32 - content.bottom).max(0) as f32 / s,
                            left: content.left as f32 / s,
                            right: (size.width as i32 - content.right).max(0) as f32 / s,
                        };
                    }
                    if let (Some(view), Some(element)) =
                        (self.view.as_deref(), self.element.as_deref())
                    {
                        let root = view.get_node(element);
                        root.set_dirty(&mut self.context);
                    }
                    window.request_redraw();
                }
            }
            WindowEvent::Occluded(occluded) => {
                if !occluded {
                    self.force_redraw = true;
                    if let (Some(view), Some(element)) =
                        (self.view.as_deref(), self.element.as_deref())
                    {
                        let root = view.get_node(element);
                        root.set_dirty(&mut self.context);
                    }
                    window.request_redraw();
                }
            }
            WindowEvent::ThemeChanged(theme) => {
                self.force_redraw = true;
                self.context.theme = Some(theme);
                if let (Some(view), Some(element)) = (self.view.as_deref(), self.element.as_deref())
                {
                    let root = view.get_node(element);
                    root.set_dirty(&mut self.context);
                }
                let mtk_event = Event::ThemeChanged(theme);
                self.dispatch_and_rebuild(mtk_event);
                window.request_redraw();
            }
            WindowEvent::Tiled(edges) => {
                self.force_redraw = true;
                self.context.window_tiled_edges = edges;
                if let (Some(view), Some(element)) = (self.view.as_deref(), self.element.as_deref())
                {
                    let root = view.get_node(element);
                    root.set_dirty(&mut self.context);
                }
                let mtk_event = Event::WindowTiled(edges);
                self.dispatch_and_rebuild(mtk_event);
                window.request_redraw();
            }
            WindowEvent::SurfaceResized(size) => {
                self.force_redraw = true;
                let scale_factor = window.scale_factor() as f32;
                self.context.scale_factor = scale_factor;

                #[cfg(target_os = "android")]
                {
                    use winit::platform::android::WindowExtAndroid;
                    let content = window.content_rect();
                    self.context.safe_area = crate::style::Edges {
                        top: content.top as f32 / scale_factor,
                        bottom: (size.height as i32 - content.bottom).max(0) as f32 / scale_factor,
                        left: content.left as f32 / scale_factor,
                        right: (size.width as i32 - content.right).max(0) as f32 / scale_factor,
                    };
                }

                if let Some(renderer) = &mut self.renderer {
                    renderer.resize(size);
                }

                #[cfg(feature = "accessibility")]
                if let Some(adapter) = &mut self.a11y_adapter {
                    let outer = accesskit::Rect {
                        x0: 0.0,
                        y0: 0.0,
                        x1: size.width as f64,
                        y1: size.height as f64,
                    };
                    adapter.set_window_bounds(outer, outer);
                }

                if let (Some(view), Some(element), Some(app_view_fn)) = (
                    self.view.as_deref(),
                    self.element.as_deref_mut(),
                    &mut self.app_view_fn,
                ) {
                    let new_view = app_view_fn(&self.state);
                    crate::ui::rebuild_root(&new_view, view, &mut self.context, element);
                    if let Some(v) = &mut self.view {
                        **v = new_view;
                    }
                }

                let logical_w = (size.width as f32 / scale_factor).round() as u32;
                let logical_h = (size.height as f32 / scale_factor).round() as u32;

                self.dispatch_and_rebuild(Event::WindowResized(WindowDimension {
                    width: logical_w,
                    height: logical_h,
                }));

                window.request_redraw();
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.force_redraw = true;
                let s = scale_factor as f32;
                self.context.scale_factor = s;

                #[cfg(target_os = "android")]
                {
                    use winit::platform::android::WindowExtAndroid;
                    let content = window.content_rect();
                    let size = window.surface_size();
                    self.context.safe_area = crate::style::Edges {
                        top: content.top as f32 / s,
                        bottom: (size.height as i32 - content.bottom).max(0) as f32 / s,
                        left: content.left as f32 / s,
                        right: (size.width as i32 - content.right).max(0) as f32 / s,
                    };
                }

                if let (Some(view), Some(element)) = (self.view.as_deref(), self.element.as_deref())
                {
                    let root = view.get_node(element);
                    root.set_dirty(&mut self.context);
                }
                window.request_redraw();
            }
            WindowEvent::PointerMoved {
                position, source, ..
            } => {
                let scale_factor = window.scale_factor();
                let x = (position.x / scale_factor) as f32;
                let y = (position.y / scale_factor) as f32;
                let delta_x = x - self.cursor_pos.0;
                let delta_y = y - self.cursor_pos.1;
                self.cursor_pos = (x, y);

                if self
                    .context
                    .captured_pointer
                    .as_ref()
                    .is_some_and(|c| c.policy == crate::CursorGrabPolicy::Locked)
                {
                    return;
                }

                let mut hit_nodes = self.context.pick(x, y).to_vec();
                if let Some(cap) = &self.context.captured_pointer
                    && !hit_nodes.contains(&cap.node)
                {
                    hit_nodes.insert(0, cap.node);
                }

                self.pointer_hits.clone_from(&hit_nodes);
                let hit_top = hit_nodes.first().copied();
                if self.hovered_node != hit_top {
                    self.hovered_node = hit_top;
                    if let Some(tx) = &self.debug_tx {
                        let _ = tx.send(crate::debugger::DebugEvent::HoveredNode(
                            hit_top.map(|n| n.id()),
                        ));
                    }
                }

                if let PointerSource::TabletTool { kind, data } = &source {
                    let pressure = data
                        .force
                        .as_ref()
                        .map_or(0.0, |f| f.normalized(None) as f32);
                    let tilt = data.clone().tilt().map(|t| (t.x as f32, t.y as f32));
                    let is_eraser = *kind == TabletToolKind::Eraser;
                    let pressed = pressure > 0.0;
                    let stylus_event = Event::StylusInput {
                        x,
                        y,
                        pressure,
                        tilt,
                        is_eraser,
                        pressed,
                        hit_nodes: hit_nodes.clone(),
                    };
                    self.dispatch_and_rebuild(stylus_event);
                }

                let mtk_event = Event::CursorMoved {
                    x,
                    y,
                    delta_x,
                    delta_y,
                    hit_nodes,
                };
                self.dispatch_and_rebuild(mtk_event);
            }
            WindowEvent::PointerButton {
                state,
                position,
                button,
                ..
            } => {
                let pressed = state == ElementState::Pressed;
                let scale_factor = window.scale_factor();
                let x = (position.x / scale_factor) as f32;
                let y = (position.y / scale_factor) as f32;
                self.cursor_pos = (x, y);

                let mut hit_nodes = self
                    .context
                    .pick(self.cursor_pos.0, self.cursor_pos.1)
                    .to_vec();
                if let Some(cap) = &self.context.captured_pointer
                    && !hit_nodes.contains(&cap.node)
                {
                    hit_nodes.insert(0, cap.node);
                }

                if let ButtonSource::TabletTool { kind, data, .. } = &button {
                    let pressure = data
                        .force
                        .as_ref()
                        .map_or(if pressed { 1.0 } else { 0.0 }, |f| {
                            f.normalized(None) as f32
                        });
                    let tilt = data.clone().tilt().map(|t| (t.x as f32, t.y as f32));
                    let is_eraser = *kind == TabletToolKind::Eraser;
                    let stylus_event = Event::StylusInput {
                        x,
                        y,
                        pressure,
                        tilt,
                        is_eraser,
                        pressed,
                        hit_nodes: hit_nodes.clone(),
                    };
                    self.dispatch_and_rebuild(stylus_event);
                }

                self.pointer_hits.clone_from(&hit_nodes);
                if let Some(mouse_btn) = button.mouse_button() {
                    if pressed {
                        self.context.register_press(
                            mouse_btn,
                            self.cursor_pos,
                            std::time::Instant::now(),
                        );
                    }
                    let mtk_event = Event::MouseInput {
                        button: mouse_btn,
                        pressed,
                        x: self.cursor_pos.0,
                        y: self.cursor_pos.1,
                        hit_nodes,
                    };
                    self.dispatch_and_rebuild(mtk_event);
                }
            }
            WindowEvent::PointerLeft { .. } => {
                self.hovered_node = None;
                self.pointer_hits.clear();
                if let Some(tx) = &self.debug_tx {
                    let _ = tx.send(crate::debugger::DebugEvent::HoveredNode(None));
                }
            }
            WindowEvent::MouseWheel {
                delta,
                phase,
                source,
                ..
            } => {
                let scale_factor = window.scale_factor();
                let is_touchpad = match source {
                    winit::event::ScrollSource::Finger | winit::event::ScrollSource::Momentum => {
                        true
                    }
                    winit::event::ScrollSource::Wheel => false,
                    winit::event::ScrollSource::Unknown | _ => {
                        matches!(delta, MouseScrollDelta::PixelDelta(_))
                    }
                };
                let (dx, dy) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => (x * 20.0, y * 20.0),
                    MouseScrollDelta::PixelDelta(pos) => {
                        ((pos.x / scale_factor) as f32, (pos.y / scale_factor) as f32)
                    }
                    _ => (0.0, 0.0),
                };
                let hit_nodes = self.context.pick(self.cursor_pos.0, self.cursor_pos.1);
                let mtk_event = Event::MouseWheel {
                    delta_x: dx,
                    delta_y: dy,
                    is_touchpad,
                    phase,
                    hit_nodes,
                };
                self.dispatch_and_rebuild(mtk_event);
            }
            WindowEvent::DataTransferReceived { value, .. } => {
                if let Ok(text) = value.try_as_string() {
                    if let Ok(mut state) = self.context.clipboard.lock() {
                        state.last_text = Some(text.clone());
                    }
                    let focused_node = self.context.focused_node;
                    let mtk_event = Event::Paste { text, focused_node };
                    self.dispatch_and_rebuild(mtk_event);
                    window.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => {
                let frame_start = Instant::now();
                // Process incoming commands from TUI debugger
                if let Some(rx_cmd) = &self.debug_rx_cmd {
                    while let Ok(cmd) = rx_cmd.try_recv() {
                        match cmd {
                            crate::debugger::DebugCommand::HighlightNode(maybe_id) => {
                                self.context.highlight_node = maybe_id.map(|id| {
                                    Node(crate::layout::NodeId {
                                        index: id as u32,
                                        generation: 0,
                                    })
                                });
                            }
                            crate::debugger::DebugCommand::RequestSnapshot => {
                                let scale_factor = window.scale_factor() as f32;
                                let size = window.surface_size();
                                let logical_w = size.width as f32 / scale_factor;
                                let logical_h = size.height as f32 / scale_factor;
                                self.context.compute_layout(logical_w, logical_h);
                                if let Some(tx) = &self.debug_tx {
                                    let snapshot = self.context.build_debug_snapshot(
                                        logical_w,
                                        logical_h,
                                        self.hovered_node,
                                    );
                                    let _ = tx.send(crate::debugger::DebugEvent::LayoutUpdated(
                                        Box::new(snapshot),
                                    ));
                                }
                            }
                        }
                    }
                }

                let now = Instant::now();
                let dt = now.duration_since(self.last_frame_time).as_secs_f32();
                self.last_frame_time = now;
                self.context.dt = dt;
                let t_tick = Instant::now();
                self.dispatch_and_rebuild(Event::Tick { dt });
                let tick_time = t_tick.elapsed();

                let scale_factor = window.scale_factor() as f32;
                self.context.scale_factor = scale_factor;

                let phys_size = window.surface_size();
                let logical_w = phys_size.width as f32 / scale_factor;
                let logical_h = phys_size.height as f32 / scale_factor;

                #[cfg(target_os = "android")]
                {
                    use winit::platform::android::WindowExtAndroid;
                    let content = window.content_rect();
                    let size = window.surface_size();
                    let s = scale_factor;
                    if content.right > 0 && content.bottom > 0 {
                        let new_safe_area = crate::style::Edges {
                            top: content.top as f32 / s,
                            bottom: (size.height as i32 - content.bottom).max(0) as f32 / s,
                            left: content.left as f32 / s,
                            right: (size.width as i32 - content.right).max(0) as f32 / s,
                        };
                        if self.context.safe_area != new_safe_area {
                            self.context.safe_area = new_safe_area;
                            if let (Some(view), Some(element), Some(app_view_fn)) = (
                                self.view.as_deref(),
                                self.element.as_deref_mut(),
                                &mut self.app_view_fn,
                            ) {
                                let new_view = app_view_fn(&self.state);
                                crate::ui::rebuild_root(
                                    &new_view,
                                    view,
                                    &mut self.context,
                                    element,
                                );
                                if let Some(v) = &mut self.view {
                                    **v = new_view;
                                }
                            }
                        }
                    }
                }

                let t_layout = Instant::now();
                self.context.compute_layout(logical_w, logical_h);
                let layout_time = t_layout.elapsed();

                let mut post_layout_time = std::time::Duration::ZERO;
                // Post-layout hook: notify views of their resolved geometry (adaptive, on_resize, etc.).
                // A second stabilization pass runs if any adaptive view mutated the layout tree.
                if let (Some(view), Some(element)) =
                    (self.view.as_deref(), self.element.as_deref_mut())
                {
                    let root_comp = self
                        .context
                        .layout
                        .root
                        .and_then(|r| self.context.layout.get_computed(r))
                        .copied()
                        .unwrap_or_default();

                    let t_post = Instant::now();
                    let mut iterations = 0;
                    while iterations < 3 {
                        view.on_layout(element, root_comp, &mut self.context);
                        if self.context.has_dirties() {
                            self.context.compute_layout(logical_w, logical_h);
                            iterations += 1;
                        } else {
                            break;
                        }
                    }
                    post_layout_time = t_post.elapsed();
                }

                if let Some(tx) = &self.debug_tx {
                    let snapshot =
                        self.context
                            .build_debug_snapshot(logical_w, logical_h, self.hovered_node);
                    let _ = tx.send(crate::debugger::DebugEvent::LayoutUpdated(Box::new(
                        snapshot,
                    )));
                }

                let viewport = crate::style::Rect {
                    x: 0.0,
                    y: 0.0,
                    w: logical_w,
                    h: logical_h,
                };
                let t_render_list = Instant::now();
                self.context.build_render_list(viewport);
                let render_list_time = t_render_list.elapsed();

                let mut render_time = std::time::Duration::ZERO;
                let mut render_timings = super::frame_stats::RenderTimings::default();
                if let Some(renderer) = &mut self.renderer {
                    if !self.force_redraw && !renderer.has_visual_changes(&self.context) {
                        return;
                    }
                    self.force_redraw = false;
                    let t_render = Instant::now();
                    let focused_caret = renderer.render(&self.context);
                    render_time = t_render.elapsed();
                    render_timings = renderer.timings;
                    self.context.dirty_effects.clear();
                    self.context.dirty_text.clear();
                    if let Some(window) = &self.window
                        && let Some(caret) = focused_caret
                    {
                        let position = PhysicalPosition::new(
                            (caret[0] * scale_factor) as u32,
                            (caret[1] * scale_factor) as u32,
                        );
                        let size = PhysicalSize::new(
                            (caret[2] * scale_factor) as u32,
                            (caret[3] * scale_factor) as u32,
                        );
                        let _ = window.request_ime_update(ImeRequest::Update(
                            ImeRequestData::default()
                                .with_cursor_area(position.into(), size.into()),
                        ));
                    }
                }

                #[cfg(feature = "accessibility")]
                if let Some(adapter) = &mut self.a11y_adapter {
                    adapter.update_if_active(|is_full| {
                        self.context.build_accesskit_tree_update(is_full)
                    });
                }

                if self.frame_stats.enabled() {
                    self.frame_stats.record(
                        frame_start,
                        &[
                            ("tick", tick_time),
                            ("layout", layout_time),
                            ("post-layout", post_layout_time),
                            ("render-list", render_list_time),
                        ],
                        &render_timings,
                        render_time,
                    );
                }
            }
            _ => {}
        }

        if let Some(start) = event_start {
            self.frame_stats.add_event(start.elapsed());
        }

        self.process_clipboard_requests(event_loop);

        if self.context.close_requested {
            if let Some(tx) = &self.debug_tx {
                let _ = tx.send(crate::debugger::DebugEvent::Closed);
            }
            event_loop.exit();
        }
    }
}

/// Runs one event pass through the view and returns every message it
/// produced, in order: the one `handle_event` returned (the innermost
/// handler's), then those that stacked handlers queued on the context.
/// Each pass starts afresh: no handled node, no queued messages.
fn dispatch_pass<S, V>(
    view: &V,
    element: &mut V::Element,
    state: &S,
    event: Event,
    ctx: &mut Context,
) -> (EventResult, Vec<V::Message>)
where
    V: View<S>,
    V::Message: 'static,
{
    ctx.event_handled_node = None;
    ctx.press_claimed_by = None;
    ctx.wheel_claimed_by = None;
    ctx.clear_extra_messages();
    let (result, msg) = view.handle_event(element, state, event, ctx);
    let mut msgs: Vec<V::Message> = msg.into_iter().collect();
    msgs.extend(ctx.drain_extra_messages::<V::Message>());
    // Anything left is of another message type, which no `update` can take:
    // a view that maps its child's messages did not map the queued ones
    // (see `Adapt::handle_event` and `Context::map_extra_messages_from`).
    debug_assert_eq!(
        ctx.extra_messages_len(),
        0,
        "queued event messages of a foreign type: a message-mapping view must map them too"
    );
    ctx.clear_extra_messages();
    (result, msgs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::widgets::text;

    /// A window opens within its min and max sizes: one asked to be
    /// 600 × 600 with a 970 × 630 minimum opens at 970 × 630, not at a size
    /// the compositor only corrects once the user resizes it.
    #[test]
    fn test_initial_size_respects_min_and_max() {
        let size = |attr: WindowAttributes| {
            let d = attr.initial_size();
            (d.width, d.height)
        };
        let base = || WindowAttributes::default().with_size((600, 600).into());
        assert_eq!(size(base()), (600, 600));
        assert_eq!(
            size(base().with_min_size(Some((970, 630).into()))),
            (970, 630)
        );
        assert_eq!(
            size(base().with_max_size(Some((800, 400).into()))),
            (600, 400)
        );
        // The minimum wins over a smaller maximum, as compositors do.
        assert_eq!(
            size(
                base()
                    .with_min_size(Some((700, 0).into()))
                    .with_max_size(Some((650, 0).into()))
            ),
            (700, 600)
        );
    }

    #[test]
    fn test_window_attributes_default_is_opaque_and_csd_enables_transparency() {
        let def = WindowAttributes::default();
        assert!(!def.transparent);
        assert!(!def.decorations);

        let csd = WindowAttributes::new().with_csd(true);
        assert!(csd.transparent);
        assert!(!csd.decorations);

        let ssd = csd.with_csd(false);
        assert!(!ssd.transparent);
        assert!(ssd.decorations);
    }

    /// Window sizes are logical pixels, like layout: at a scale factor of
    /// 1.25 a 680 × 440 window covers 850 × 550 device pixels, it does not
    /// shrink to 544 × 352.
    #[test]
    fn test_window_dimensions_are_logical() {
        let size: winit::dpi::Size = WindowDimension::new(680, 440).into();
        assert_eq!(size.to_physical::<u32>(1.25), PhysicalSize::new(850, 550));
        assert_eq!(
            size.to_logical::<u32>(1.25),
            winit::dpi::LogicalSize::new(680, 440)
        );
    }

    fn window_size<V>(_: fn() -> V) -> usize
    where
        V: View<()> + 'static,
        V::Message: Send + 'static,
    {
        std::mem::size_of::<Window<(), V>>()
    }

    /// The window holds its view and element boxed: a large view tree does
    /// not make the window larger, so moving it (`present`, `run_app`) stays
    /// cheap, and a debug build does not overflow the main thread's stack.
    #[test]
    fn test_window_size_does_not_follow_the_view() {
        use crate::Style;
        use crate::ui::{ViewStyleExt as _, widgets::container};
        fn big() -> impl View<(), Message = ()> {
            let s = || text::<_, ()>("a").style(Style::new()).style(Style::new());
            container((
                container((s(), s(), s(), s(), s(), s(), s(), s())),
                container((s(), s(), s(), s(), s(), s(), s(), s())),
                container((s(), s(), s(), s(), s(), s(), s(), s())),
                container((s(), s(), s(), s(), s(), s(), s(), s())),
            ))
        }
        let big_view = std::mem::size_of_val(&big());
        assert!(big_view > 16 * 1024, "the view is only {big_view} bytes");
        assert_eq!(window_size(big), window_size(|| text::<_, ()>("a")));
    }

    #[test]
    fn test_window_handle_send_across_threads() {
        let mut window = Window::with(
            0,
            |state: &mut i32, msg: i32| *state += msg,
            |state: &i32| text(format!("{state}")),
        );

        let handle = window.handle();
        let handle_clone = handle.clone();

        let thread = std::thread::spawn(move || {
            let res = handle_clone.send(42);
            assert!(res.is_ok());
        });

        thread.join().unwrap();

        assert_eq!(window.state, 0);
        window.process_pending_messages();
        assert_eq!(window.state, 42);
    }

    #[test]
    fn test_window_command_sync_perform() {
        #[derive(Debug, PartialEq, Eq)]
        enum TestMsg {
            TriggerSync,
            FollowUp(i32),
        }

        let mut window = Window::with(
            0,
            |state: &mut i32, msg: TestMsg| match msg {
                TestMsg::TriggerSync => Command::perform(|ctx| {
                    ctx.clipboard_copy(crate::ClipboardData::Text("test_val".into()));
                    Some(TestMsg::FollowUp(100))
                }),
                TestMsg::FollowUp(val) => {
                    *state += val;
                    Command::none()
                }
            },
            |state: &i32| text(format!("{state}")),
        );

        let handle = window.handle();
        handle.send(TestMsg::TriggerSync).unwrap();

        window.process_pending_messages();
        assert_eq!(window.state, 100);
        assert_eq!(
            window.context.clipboard_get(),
            Some(crate::ClipboardData::Text("test_val".into()))
        );
    }

    #[test]
    fn test_window_command_async_perform() {
        let mut window = Window::with(
            0,
            |state: &mut i32, msg: i32| {
                if msg == 1 {
                    Some(Command::perform_async(
                        async {
                            std::thread::sleep(std::time::Duration::from_millis(10));
                            777
                        },
                        |val| val,
                    ))
                } else {
                    *state = msg;
                    None
                }
            },
            |state: &i32| text(format!("{state}")),
        );

        let handle = window.handle();
        handle.send(1).unwrap();
        window.process_pending_messages();
        assert_eq!(window.state, 0);

        // Wait for background worker thread to finish
        std::thread::sleep(std::time::Duration::from_millis(50));
        window.process_pending_messages();
        assert_eq!(window.state, 777);
    }

    #[test]
    fn test_trackpad_gesture_stays_on_inner_scroller() {
        use crate::style::{Overflow, Size, Style};
        use crate::ui::ViewStyleExt;
        use crate::ui::widgets::{column, text};
        use winit::event::TouchPhase;

        // A scrolling page holding a scrolling list, like the gallery's
        // virtual list page.
        let mut window = Window::with(
            0,
            |state: &mut i32, msg: i32| *state += msg,
            |_state: &i32| {
                column((
                    column((
                        text("Item 1").style(Style::new().height(Size::px(200.0))),
                        text("Item 2").style(Style::new().height(Size::px(200.0))),
                    ))
                    .style(
                        Style::new()
                            .width(Size::px(300.0))
                            .height(Size::px(100.0))
                            .overflow(Overflow::Scroll),
                    ),
                    text("Below").style(Style::new().height(Size::px(900.0))),
                ))
                .style(
                    Style::new()
                        .width(Size::px(400.0))
                        .height(Size::px(400.0))
                        .overflow(Overflow::Scroll),
                )
            },
        );
        window.context.compute_layout(800.0, 600.0);
        window.context.build_render_list(crate::style::Rect {
            x: 0.0,
            y: 0.0,
            w: 800.0,
            h: 600.0,
        });
        let hit_nodes = window.context.pick(50.0, 50.0).to_vec();
        let scrollers: Vec<Node> = hit_nodes
            .iter()
            .copied()
            .filter(|n| {
                n.get_constraints(&window.context).map(|c| c.overflow) == Some(Overflow::Scroll)
            })
            .collect();
        let (list, page) = (scrollers[0], scrollers[1]);
        macro_rules! scroll_y {
            ($n:expr) => {
                $n.get_constraints(&window.context).unwrap().scroll.y
            };
        }
        macro_rules! swipe {
            ($phase:expr, $delta_y:expr) => {
                window.dispatch_and_rebuild(Event::MouseWheel {
                    delta_x: 0.0,
                    delta_y: $delta_y,
                    is_touchpad: true,
                    phase: $phase,
                    hit_nodes: hit_nodes.clone(),
                })
            };
        }

        // One gesture that runs the list into its end (300 px of travel)
        // and keeps going: the page must not move.
        swipe!(TouchPhase::Started, 0.0);
        for _ in 0..12 {
            swipe!(TouchPhase::Moved, -40.0);
        }
        assert_eq!(scroll_y!(list), 300.0, "the list reached its end");
        assert_eq!(scroll_y!(page), 0.0, "the page moved mid-gesture");
        swipe!(TouchPhase::Ended, 0.0);
        for _ in 0..60 {
            window.dispatch_and_rebuild(Event::Tick { dt: 0.016 });
        }
        assert_eq!(scroll_y!(page), 0.0, "the page moved after the gesture");

        // A new gesture starting with the list at its end scrolls the page.
        swipe!(TouchPhase::Started, 0.0);
        swipe!(TouchPhase::Moved, -40.0);
        assert!(scroll_y!(page) > 0.0, "a new gesture should reach the page");
    }

    /// A wheel taken by an `on_wheel` listener (one that returns a message)
    /// does not scroll the scroll view around it; one it lets go does.
    #[test]
    fn test_claimed_wheel_does_not_scroll_the_scroll_view_around() {
        use crate::style::{Overflow, Size, Style};
        use crate::ui::ViewEventExt;
        use crate::ui::ViewStyleExt;
        use crate::ui::widgets::{column, text};

        // (whether the listener takes the wheel, the deltas it was given)
        let mut window = Window::with(
            (true, 0.0f32),
            |state: &mut (bool, f32), delta: f32| state.1 += delta,
            |_state: &(bool, f32)| {
                column((column((
                    text("Line 1").style(Style::new().height(Size::px(200.0))),
                    text("Line 2").style(Style::new().height(Size::px(200.0))),
                ))
                .style(Style::new().width(Size::px(300.0)))
                .on_wheel(|state: &(bool, f32), wheel| state.0.then_some(wheel.delta_y)),))
                .style(
                    Style::new()
                        .width(Size::px(300.0))
                        .height(Size::px(100.0))
                        .overflow(Overflow::Scroll),
                )
            },
        );
        window.context.compute_layout(800.0, 600.0);
        window.context.build_render_list(crate::style::Rect {
            x: 0.0,
            y: 0.0,
            w: 800.0,
            h: 600.0,
        });
        let hit_nodes = window.context.pick(50.0, 50.0);
        let scroller = *hit_nodes
            .iter()
            .find(|n| {
                n.get_constraints(&window.context).map(|c| c.overflow) == Some(Overflow::Scroll)
            })
            .expect("the scroll view is under the pointer");
        // A notch sets the scroll view going; the ticks after it move it.
        let wheel = |window: &mut Window<_, _>| {
            window.dispatch_and_rebuild(Event::MouseWheel {
                delta_x: 0.0,
                delta_y: -20.0,
                is_touchpad: false,
                phase: winit::event::TouchPhase::Moved,
                hit_nodes: hit_nodes.clone(),
            });
            for _ in 0..30 {
                window.dispatch_and_rebuild(Event::Tick { dt: 0.016 });
            }
        };
        let scroll_y =
            |window: &Window<_, _>| scroller.get_constraints(&window.context).unwrap().scroll.y;

        wheel(&mut window);
        assert_eq!(window.state.1, -20.0, "the listener got the delta");
        assert_eq!(scroll_y(&window), 0.0, "a taken wheel scrolled the view");

        window.state.0 = false;
        wheel(&mut window);
        assert_eq!(
            window.state.1, -20.0,
            "a listener returning None sent a message"
        );
        assert!(
            scroll_y(&window) > 0.0,
            "a wheel let go should scroll the view"
        );
    }

    #[test]
    fn test_trackpad_scroll_nested_hidden_parent_targets_inner_scroll() {
        use crate::style::{Overflow, Size, Style};
        use crate::ui::ViewStyleExt;
        use crate::ui::widgets::{column, text};

        let mut window = Window::with(
            0,
            |state: &mut i32, msg: i32| *state += msg,
            |_state: &i32| {
                // Outer container with Overflow::Hidden (like Router or card)
                column((
                    // Inner container with Overflow::Scroll (like virtual_list or scroll_view)
                    column((
                        text("Item 1").style(Style::new().height(Size::px(200.0))),
                        text("Item 2").style(Style::new().height(Size::px(200.0))),
                        text("Item 3").style(Style::new().height(Size::px(200.0))),
                    ))
                    .style(
                        Style::new()
                            .width(Size::px(300.0))
                            .height(Size::px(100.0))
                            .overflow(Overflow::Scroll),
                    ),
                ))
                .style(
                    Style::new()
                        .width(Size::px(400.0))
                        .height(Size::px(400.0))
                        .overflow(Overflow::Hidden),
                )
            },
        );

        // Compute layout and build render list
        window.context.compute_layout(800.0, 600.0);
        window.context.build_render_list(crate::style::Rect {
            x: 0.0,
            y: 0.0,
            w: 800.0,
            h: 600.0,
        });

        // Pick at (50, 50) which is inside the inner scrollable container
        let hit_nodes = window.context.pick(50.0, 50.0);
        assert!(hit_nodes.len() >= 2);

        // Find outer (Hidden) and inner (Scroll) nodes
        let mut inner_scroll_node = None;
        let mut outer_hidden_node = None;
        for &node in &hit_nodes {
            let overflow = node.get_constraints(&window.context).map(|c| c.overflow);
            if overflow == Some(Overflow::Scroll) {
                inner_scroll_node = Some(node);
            } else if overflow == Some(Overflow::Hidden) {
                outer_hidden_node = Some(node);
            }
        }
        let inner_node = inner_scroll_node.expect("Should find inner scroll node");
        let outer_node = outer_hidden_node.expect("Should find outer hidden node");

        // 1. Dispatch touch gesture Moves simulating a natural swipe across two frames (10ms apart)
        window.dispatch_and_rebuild(Event::MouseWheel {
            delta_x: 0.0,
            delta_y: -20.0,
            is_touchpad: true,
            phase: winit::event::TouchPhase::Moved,
            hit_nodes: hit_nodes.clone(),
        });
        std::thread::sleep(std::time::Duration::from_millis(10));
        window.dispatch_and_rebuild(Event::MouseWheel {
            delta_x: 0.0,
            delta_y: -20.0,
            is_touchpad: true,
            phase: winit::event::TouchPhase::Moved,
            hit_nodes: hit_nodes.clone(),
        });

        // The inner node should have scrolled
        let inner_scroll_y = inner_node
            .get_constraints(&window.context)
            .unwrap()
            .scroll
            .y;
        let outer_scroll_y = outer_node
            .get_constraints(&window.context)
            .unwrap()
            .scroll
            .y;
        assert!(
            inner_scroll_y > 0.0,
            "Inner node scroll.y should have increased"
        );
        assert_eq!(
            outer_scroll_y, 0.0,
            "Outer hidden node should NOT have scrolled"
        );

        // 2. Dispatch TouchPhase::Ended with release
        window.dispatch_and_rebuild(Event::MouseWheel {
            delta_x: 0.0,
            delta_y: 0.0,
            is_touchpad: true,
            phase: winit::event::TouchPhase::Ended,
            hit_nodes: hit_nodes.clone(),
        });

        // The kinetic tracker must be attached to the inner node, NOT the outer node!
        assert!(
            window.scroll_trackers.contains_key(&inner_node),
            "Inner node should receive KineticTracker on release"
        );
        assert!(
            !window.scroll_trackers.contains_key(&outer_node),
            "Outer hidden node should NEVER receive KineticTracker"
        );

        // 3. Dispatch Tick to verify momentum glide advances scroll
        let prev_scroll_y = inner_scroll_y;
        window.dispatch_and_rebuild(Event::Tick { dt: 0.016 });
        let after_tick_scroll_y = inner_node
            .get_constraints(&window.context)
            .unwrap()
            .scroll
            .y;
        assert!(
            after_tick_scroll_y > prev_scroll_y,
            "Inner scroll node should continue gliding on tick"
        );
    }

    #[test]
    fn test_stylus_interaction_and_widget_compatibility() {
        use crate::ui::widgets::button;

        #[derive(Debug, Clone, PartialEq, Eq)]
        enum AppMsg {
            ButtonClicked,
        }

        let mut window = Window::with(
            0,
            |state: &mut i32, msg: AppMsg| match msg {
                AppMsg::ButtonClicked => *state += 1,
            },
            |_state: &i32| button("Tap Me").on_click(AppMsg::ButtonClicked),
        );

        window.context.compute_layout(400.0, 300.0);
        window.context.build_render_list(crate::style::Rect {
            x: 0.0,
            y: 0.0,
            w: 400.0,
            h: 300.0,
        });

        let hit_nodes = window.context.pick(10.0, 10.0).to_vec();
        assert!(!hit_nodes.is_empty());

        // 1. Tablet stylus contact down: emits StylusInput followed by MouseInput(Left, pressed=true)
        window.dispatch_and_rebuild(Event::StylusInput {
            x: 10.0,
            y: 10.0,
            pressure: 0.8,
            tilt: Some((12.0, -5.0)),
            is_eraser: false,
            pressed: true,
            hit_nodes: hit_nodes.clone(),
        });
        window.dispatch_and_rebuild(Event::MouseInput {
            button: winit::event::MouseButton::Left,
            pressed: true,
            x: 10.0,
            y: 10.0,
            hit_nodes: hit_nodes.clone(),
        });

        assert_eq!(window.state, 0);

        // 2. Tablet stylus contact release: emits StylusInput followed by MouseInput(Left, pressed=false)
        window.dispatch_and_rebuild(Event::StylusInput {
            x: 10.0,
            y: 10.0,
            pressure: 0.0,
            tilt: Some((12.0, -5.0)),
            is_eraser: false,
            pressed: false,
            hit_nodes: hit_nodes.clone(),
        });
        window.dispatch_and_rebuild(Event::MouseInput {
            button: winit::event::MouseButton::Left,
            pressed: false,
            x: 10.0,
            y: 10.0,
            hit_nodes: hit_nodes.clone(),
        });

        assert_eq!(
            window.state, 1,
            "Button click should be triggered by stylus tap via pointer fallback"
        );
    }

    #[test]
    fn test_on_scroll_integration() {
        use crate::ui::ViewEventExt;
        use crate::ui::style::ViewStyleExt;
        use crate::ui::widgets::{column, scroll_view, text};

        #[derive(Debug, Clone, PartialEq)]
        struct ScrollInfo {
            scroll_y: f32,
            source: ScrollSource,
        }

        #[derive(Debug, Clone)]
        enum Msg {
            Scrolled(ScrollInfo),
        }

        let mut window = Window::with(
            Vec::<ScrollInfo>::new(),
            |state: &mut Vec<ScrollInfo>, msg: Msg| match msg {
                Msg::Scrolled(info) => {
                    state.push(info);
                }
            },
            |_state: &Vec<ScrollInfo>| {
                scroll_view(
                    column((
                        text("Item 1"),
                        text("Item 2"),
                        text("Item 3"),
                        text("Item 4"),
                        text("Item 5"),
                    ))
                    .style(
                        crate::style::Style::new()
                            .width(crate::style::Size::px(200.0))
                            .height(crate::style::Size::px(600.0)),
                    ),
                )
                .style(
                    crate::style::Style::new()
                        .width(crate::style::Size::px(200.0))
                        .height(crate::style::Size::px(100.0)),
                )
                .on_scroll(|_state, ctx| {
                    Some(Msg::Scrolled(ScrollInfo {
                        scroll_y: ctx.scroll_y,
                        source: ctx.source,
                    }))
                })
            },
        );

        window.context.compute_layout(400.0, 400.0);
        window.context.build_render_list(crate::style::Rect {
            x: 0.0,
            y: 0.0,
            w: 400.0,
            h: 400.0,
        });

        let hit_nodes = window.context.pick(50.0, 50.0).to_vec();
        assert!(!hit_nodes.is_empty());

        // 1. Touchpad move
        window.dispatch_and_rebuild(Event::MouseWheel {
            delta_x: 0.0,
            delta_y: -20.0,
            is_touchpad: true,
            phase: winit::event::TouchPhase::Moved,
            hit_nodes: hit_nodes.clone(),
        });

        assert!(
            !window.state.is_empty(),
            "Should have received on_scroll event"
        );
        let last = window.state.last().unwrap();
        assert_eq!(last.source, ScrollSource::Touchpad);
        assert!(last.scroll_y > 0.0);

        // 2. Touchpad end and glide via Tick
        window.dispatch_and_rebuild(Event::MouseWheel {
            delta_x: 0.0,
            delta_y: 0.0,
            is_touchpad: true,
            phase: winit::event::TouchPhase::Ended,
            hit_nodes: hit_nodes.clone(),
        });

        let count_before = window.state.len();
        window.dispatch_and_rebuild(Event::Tick { dt: 0.016 });
        if window.state.len() > count_before {
            let kinetic = window.state.last().unwrap();
            assert_eq!(kinetic.source, ScrollSource::Kinetic);
        }

        // 3. Mouse wheel scroll
        window.dispatch_and_rebuild(Event::MouseWheel {
            delta_x: 0.0,
            delta_y: -2.0,
            is_touchpad: false,
            phase: winit::event::TouchPhase::Moved,
            hit_nodes: hit_nodes.clone(),
        });
        let count_before_wheel = window.state.len();
        window.dispatch_and_rebuild(Event::Tick { dt: 0.016 });
        if window.state.len() > count_before_wheel {
            let wheel = window.state.last().unwrap();
            assert_eq!(wheel.source, ScrollSource::Wheel);
        }

        // 4. Scrollbar thumb drag
        window.dispatch_and_rebuild(Event::MouseInput {
            button: winit::event::MouseButton::Left,
            pressed: true,
            x: 195.0,
            y: 20.0,
            hit_nodes: hit_nodes.clone(),
        });
        window.dispatch_and_rebuild(Event::CursorMoved {
            x: 195.0,
            y: 60.0,
            delta_x: 0.0,
            delta_y: 40.0,
            hit_nodes: hit_nodes.clone(),
        });
        let thumb_event = window.state.last().unwrap();
        assert_eq!(thumb_event.source, ScrollSource::Thumb);

        window.dispatch_and_rebuild(Event::MouseInput {
            button: winit::event::MouseButton::Left,
            pressed: false,
            x: 195.0,
            y: 60.0,
            hit_nodes: hit_nodes.clone(),
        });
    }

    #[test]
    fn test_adaptive_metric_cards_layout() {
        use crate::style::{Edges, FlexDirection, Size, Style, TextStyle};
        use crate::text_property::FontWeight;
        use crate::ui::widgets::{column, container, row, text};
        use crate::ui::{Either, ViewEventExt, ViewStyleExt, adaptive};
        use crate::{clr, rgb};

        fn metric_card_test(
            title: &str,
            value: &str,
            change: &str,
            accent_color: crate::Color,
        ) -> impl crate::ui::View<(f32, f32), Message = (f32, f32)> {
            container((
                text::<_, (f32, f32)>(title).style(Style::new().set_text_style(TextStyle {
                    font_size: crate::style::Length::Px(13.0),
                    color: rgb!(100, 116, 139),
                    font_weight: FontWeight::MEDIUM,
                    ..Default::default()
                })),
                text::<_, (f32, f32)>(value).style(Style::new().set_text_style(TextStyle {
                    font_size: crate::style::Length::Px(26.0),
                    color: rgb!(15, 23, 42),
                    font_weight: FontWeight::BOLD,
                    ..Default::default()
                })),
                text::<_, (f32, f32)>(change).style(Style::new().set_text_style(TextStyle {
                    font_size: crate::style::Length::Px(12.0),
                    color: accent_color,
                    font_weight: FontWeight::BOLD,
                    ..Default::default()
                })),
            ))
            .style(
                Style::new()
                    .flex_grow(1.0)
                    .width(Size::Fill)
                    .padding(Edges::all(20.0))
                    .bg_color(clr!(white))
                    .border(1.0, rgb!(226, 232, 240))
                    .corner_radius(12.0)
                    .flex_direction(FlexDirection::Column)
                    .gap(6.0),
            )
        }

        let mut window = Window::with(
            (0.0f32, 0.0f32),
            |state: &mut (f32, f32), (w, h)| {
                *state = (w, h);
            },
            |_state: &(f32, f32)| {
                column((adaptive(|bounds| {
                    if bounds.w > 560.0 {
                        Either::Left(
                            row((
                                metric_card_test(
                                    "Total Revenue",
                                    "$48,250",
                                    "+12.4%",
                                    rgb!(16, 185, 129),
                                ),
                                metric_card_test(
                                    "Active Users",
                                    "2,420",
                                    "+8.1%",
                                    rgb!(37, 99, 235),
                                ),
                                metric_card_test(
                                    "Conversion Rate",
                                    "3.42%",
                                    "+1.2%",
                                    rgb!(124, 58, 237),
                                ),
                            ))
                            .style(Style::new().width(Size::Fill).gap(16.0)),
                        )
                    } else {
                        Either::Right(
                            column((
                                metric_card_test(
                                    "Total Revenue",
                                    "$48,250",
                                    "+12.4%",
                                    rgb!(16, 185, 129),
                                ),
                                metric_card_test(
                                    "Active Users",
                                    "2,420",
                                    "+8.1%",
                                    rgb!(37, 99, 235),
                                ),
                                metric_card_test(
                                    "Conversion Rate",
                                    "3.42%",
                                    "+1.2%",
                                    rgb!(124, 58, 237),
                                ),
                            ))
                            .style(Style::new().width(Size::Fill).gap(12.0)),
                        )
                    }
                })
                .style(
                    Style::new()
                        .width(Size::Fill)
                        .flex_grow(1.0)
                        .padding(Edges::all(24.0)),
                )
                .on_resize(|_state, bounds| Some((bounds.w, bounds.h))),))
                .style(Style::new().width(Size::Fill).height(Size::Fill))
            },
        );

        window.context.compute_layout(720.0, 450.0);
        let root_comp = window
            .context
            .layout
            .root
            .and_then(|r| window.context.layout.get_computed(r))
            .copied()
            .unwrap_or_default();
        if let (Some(view), Some(element)) = (&window.view, &mut window.element) {
            let mut iterations = 0;
            while iterations < 3 {
                view.on_layout(element, root_comp, &mut window.context);
                if window.context.has_dirties() {
                    window.context.compute_layout(720.0, 450.0);
                    iterations += 1;
                } else {
                    break;
                }
            }
        }

        // Verify that container has rendered cards with width > 0
        window.context.build_render_list(crate::style::Rect {
            x: 0.0,
            y: 0.0,
            w: 720.0,
            h: 450.0,
        });

        // Pick near center to ensure cards exist in layout hierarchy
        let hit_nodes = window.context.pick(200.0, 50.0);
        assert!(
            !hit_nodes.is_empty(),
            "Cards must be present in hit testing"
        );
    }

    #[test]
    fn test_clipboard_copy_request_and_paste_event() {
        use crate::ui::widgets::input_text;

        let mut window = Window::with(
            "Initial".to_string(),
            |state: &mut String, msg: String| {
                *state = msg;
            },
            |_state: &String| input_text(),
        );

        window.context.compute_layout(400.0, 300.0);
        let input_node = window.context.layout.root.unwrap();
        window.context.request_focus(Node(input_node));

        window
            .context
            .clipboard_copy(crate::ClipboardData::Text(" World".into()));
        assert_eq!(
            window.context.clipboard_get(),
            Some(crate::ClipboardData::Text(" World".into()))
        );

        window.dispatch_and_rebuild(Event::Paste {
            text: " World".into(),
            focused_node: Some(Node(input_node)),
        });

        assert_eq!(window.state, "Initial World");
    }

    #[test]
    fn test_window_tick_applies_all_sequence_on_resize_messages_in_one_frame() {
        use crate::style::{Size, Style};
        use crate::ui::keyed::{keyed, keyed_sequence};
        use crate::ui::widgets::column;
        use crate::ui::{ViewEventExt, ViewStyleExt};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let view_builds = Arc::new(AtomicUsize::new(0));
        let builds_in_view = Arc::clone(&view_builds);

        let mut window = Window::with(
            Vec::<(usize, f32)>::new(),
            |state: &mut Vec<(usize, f32)>, msg: (usize, f32)| {
                state.push(msg);
            },
            move |_state: &Vec<(usize, f32)>| {
                builds_in_view.fetch_add(1, Ordering::Relaxed);
                column(keyed_sequence((0..50).map(|i| {
                    keyed(
                        i,
                        text(format!("lyric {i}"))
                            .style(Style::new().width(Size::px(200.)).height(Size::px(18.)))
                            .on_resize(move |_, c| Some((i, c.h))),
                    )
                })))
            },
        );

        assert_eq!(view_builds.load(Ordering::Relaxed), 1);

        window.context.compute_layout(400.0, 1200.0);
        let root_comp = window
            .context
            .layout
            .root
            .and_then(|r| window.context.layout.get_computed(r))
            .copied()
            .unwrap_or_default();
        if let (Some(view), Some(element)) = (&window.view, &mut window.element) {
            view.on_layout(element, root_comp, &mut window.context);
        }

        window.dispatch_and_rebuild(Event::Tick { dt: 0.016 });

        assert_eq!(window.state.len(), 50);
        for (idx, &(i, h)) in window.state.iter().enumerate() {
            assert_eq!(i, idx);
            assert_eq!(h, 18.0);
        }
        // All 50 updates were batched into a single view rebuild.
        assert_eq!(view_builds.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn test_window_recompose_only_skips_root_view_rebuild_and_recomposes_dirty_scope() {
        use crate::style::{Size, Style};
        use crate::ui::{Signal, ViewEventExt, ViewStyleExt, scope, signal};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct State {
            tick: Signal<i32>,
        }

        let root_builds = Arc::new(AtomicUsize::new(0));
        let root_builds_view = Arc::clone(&root_builds);
        let scope_builds = Arc::new(AtomicUsize::new(0));
        let scope_builds_view = Arc::clone(&scope_builds);

        let mut window = Window::with(
            State { tick: signal(0) },
            |state, msg: i32| {
                state.tick.set(msg);
                Command::recompose_only()
            },
            move |state| {
                root_builds_view.fetch_add(1, Ordering::Relaxed);
                let sig = state.tick.clone();
                let sb = Arc::clone(&scope_builds_view);
                scope(move || {
                    sb.fetch_add(1, Ordering::Relaxed);
                    text(format!("tick:{}", sig.get()))
                        .style(Style::new().width(Size::px(100.)).height(Size::px(24.)))
                        .on_click(|_, _| Some(42))
                })
            },
        );

        assert_eq!(root_builds.load(Ordering::Relaxed), 1);
        assert_eq!(scope_builds.load(Ordering::Relaxed), 1);

        let node = window
            .view
            .as_ref()
            .zip(window.element.as_ref())
            .map(|(v, e)| v.get_node(e))
            .unwrap();
        window.dispatch_and_rebuild(Event::MouseInput {
            button: winit::event::MouseButton::Left,
            pressed: true,
            x: 0.0,
            y: 0.0,
            hit_nodes: vec![node],
        });
        window.dispatch_and_rebuild(Event::MouseInput {
            button: winit::event::MouseButton::Left,
            pressed: false,
            x: 0.0,
            y: 0.0,
            hit_nodes: vec![node],
        });

        // Root view builder must NOT run again; only the dirty scope recomposes.
        assert_eq!(root_builds.load(Ordering::Relaxed), 1);
        assert_eq!(scope_builds.load(Ordering::Relaxed), 2);
        assert_eq!(node.get_text(&window.context), Some("tick:42"));
    }

    #[test]
    fn test_window_direct_signal_mutation_in_event_recomposes_without_root_rebuild() {
        use crate::style::{Size, Style};
        use crate::ui::{ViewEventExt, ViewStyleExt, scope, signal};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let sig = signal(10);
        let sig_view = sig.clone();
        let root_builds = Arc::new(AtomicUsize::new(0));
        let root_builds_view = Arc::clone(&root_builds);
        let scope_builds = Arc::new(AtomicUsize::new(0));
        let scope_builds_view = Arc::clone(&scope_builds);

        let mut window = Window::with(
            (),
            |_, _: ()| (),
            move |_| {
                root_builds_view.fetch_add(1, Ordering::Relaxed);
                let s_read = sig_view.clone();
                let s_write = sig_view.clone();
                let sb = Arc::clone(&scope_builds_view);
                scope(move || {
                    sb.fetch_add(1, Ordering::Relaxed);
                    let s_click = s_write.clone();
                    text(format!("val:{}", s_read.get()))
                        .style(Style::new().width(Size::px(100.)).height(Size::px(24.)))
                        .on_click(move |_, _| {
                            s_click.set(99);
                            None
                        })
                })
            },
        );

        let node = window
            .view
            .as_ref()
            .zip(window.element.as_ref())
            .map(|(v, e)| v.get_node(e))
            .unwrap();
        window.dispatch_and_rebuild(Event::MouseInput {
            button: winit::event::MouseButton::Left,
            pressed: true,
            x: 0.0,
            y: 0.0,
            hit_nodes: vec![node],
        });
        window.dispatch_and_rebuild(Event::MouseInput {
            button: winit::event::MouseButton::Left,
            pressed: false,
            x: 0.0,
            y: 0.0,
            hit_nodes: vec![node],
        });

        assert_eq!(root_builds.load(Ordering::Relaxed), 1);
        assert_eq!(scope_builds.load(Ordering::Relaxed), 2);
        assert_eq!(node.get_text(&window.context), Some("val:99"));
    }
}
