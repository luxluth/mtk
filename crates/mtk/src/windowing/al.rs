mod attributes;
mod dispatch;
mod events;

pub use attributes::{WindowAttributes, WindowDimension};

use std::{collections::HashMap, sync::Arc, time::Instant};

use winit::{
    event_loop::{ControlFlow, EventLoop, EventLoopProxy},
    window::Window as WinitWindow,
};

use crate::{
    Context, Node, TextStyle,
    command::{Command, IntoCommand},
    ui::{ScrollSource, View},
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
}

#[cfg(test)]
mod tests;
