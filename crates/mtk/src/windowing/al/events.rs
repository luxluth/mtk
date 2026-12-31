//! Answers the event loop: the window's creation, its input, and its closing.

use super::{SystemEvent, Window, WindowDimension};
#[cfg(target_os = "windows")]
use crate::WindowFrame;
use crate::{
    Node, TiledEdges,
    debugger::RebuildCause,
    ui::{Event, Theme, View},
    windowing::renderer::Renderer,
};
use std::{sync::Arc, time::Instant};
use winit::{
    application::ApplicationHandler,
    dpi::{PhysicalPosition, PhysicalSize},
    event::{
        ButtonSource, DeviceEvent, ElementState, MouseButton, MouseScrollDelta, PointerSource,
        TabletToolData, TabletToolKind, WindowEvent,
    },
    event_loop::{ActiveEventLoop, ControlFlow},
    keyboard::{Key, NamedKey},
    window::{
        ImeCapabilities, ImeEnableRequest, ImeHint, ImePurpose, ImeRequest, ImeRequestData,
        Window as WinitWindow, WindowAttributes as WinitWindowAttributes, WindowId,
    },
};

impl<S: 'static, V: 'static> Window<S, V>
where
    V: View<S>,
    V::Message: 'static + Send,
{
    /// Has the whole tree laid out again.
    fn mark_root_dirty(&mut self) {
        self.view
            .get_node(&self.element)
            .set_dirty(&mut self.context);
    }

    /// The window is now tiled on these `edges`.
    pub(super) fn set_tiled_edges(&mut self, edges: TiledEdges) {
        self.force_redraw = true;
        self.context.window_tiled_edges = edges;
        self.rebuild_from_root(RebuildCause::Window("tiled"));
        self.mark_root_dirty();
        self.dispatch_and_rebuild(Event::WindowTiled(edges));
    }

    fn set_theme(&mut self, theme: Option<Theme>) {
        self.force_redraw = true;
        self.context.theme = theme;
        self.mark_root_dirty();
        self.dispatch_and_rebuild(Event::ThemeChanged(theme));
    }

    pub(super) fn apply_system_event(&mut self, event: SystemEvent) {
        match event {
            SystemEvent::Theme(theme) => self.set_theme(theme),
            SystemEvent::ButtonLayout(layout) => {
                self.force_redraw = true;
                self.context.button_layout = layout;
                self.mark_root_dirty();
                self.dispatch_and_rebuild(Event::ButtonLayoutChanged);
            }
        }
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }

    /// Closes the window.
    fn close(&self, event_loop: &dyn ActiveEventLoop) {
        event_loop.exit();
    }

    /// Times the frames if the debugger watches them, or if asked to print.
    fn measure_frames(&mut self) {
        let watched = self.debug.as_ref().is_some_and(|d| d.watches_frames);
        self.frame_stats.watch(watched);
        self.context.reactive.set_tracing(watched);
        if let Some(renderer) = &mut self.renderer {
            renderer.set_measuring(self.frame_stats.enabled());
        }
    }

    /// Does what the debugger asked for, and lets it go once it has quit.
    pub(super) fn run_debugger_commands(&mut self) {
        let Some(debug) = &mut self.debug else {
            return;
        };
        let highlighted = self.context.highlight_node;
        let watched = debug.watches_frames;
        if !debug.run_commands(&mut self.context) {
            self.debug = None;
        }
        if self.debug.as_ref().is_some_and(|d| d.watches_frames) != watched {
            self.measure_frames();
        }
        // An edited style shows too.
        let restyled = self.context.has_dirties() || !self.context.dirty_effects.is_empty();
        if (restyled || self.context.highlight_node != highlighted)
            && let Some(window) = &self.window
        {
            window.request_redraw();
        }
    }

    /// Takes the input that chooses an element for the debugger. Returns `true`
    /// if the views must not see it.
    pub(super) fn pick_for_debugger(&mut self, event: &WindowEvent, scale_factor: f64) -> bool {
        let Some(debug) = &mut self.debug else {
            return false;
        };
        let highlighted = self.context.highlight_node;
        let logical = |position: &PhysicalPosition<f64>| {
            let position = position.to_logical::<f32>(scale_factor);
            (position.x, position.y)
        };
        let taken = match event {
            WindowEvent::PointerMoved { position, .. } if debug.is_picking() => {
                self.cursor_pos = logical(position);
                debug.aim(self.cursor_pos, &mut self.context);
                true
            }
            WindowEvent::PointerButton {
                state,
                position,
                button,
                ..
            } => {
                if debug.is_picking() {
                    self.cursor_pos = logical(position);
                    if state.is_pressed()
                        && button.clone().mouse_button() == Some(MouseButton::Left)
                    {
                        debug.choose(self.cursor_pos, &mut self.context);
                    }
                    true
                } else {
                    debug.takes_release(state.is_pressed())
                }
            }
            WindowEvent::KeyboardInput { event, .. }
                if event.logical_key == Key::Named(NamedKey::Escape) =>
            {
                if debug.is_picking() {
                    if event.state.is_pressed() {
                        debug.give_up(&mut self.context);
                    }
                    true
                } else {
                    debug.takes_release(event.state.is_pressed())
                }
            }
            _ => false,
        };
        if self.context.highlight_node != highlighted
            && let Some(window) = &self.window
        {
            window.request_redraw();
        }
        taken
    }

    /// The nodes the pointer acts on, topmost first: those under it, and the
    /// one that captured it wherever it is.
    fn pointer_targets(&mut self) -> Vec<Node> {
        let (x, y) = self.cursor_pos;
        let mut nodes = self.context.pick(x, y).to_vec();
        if let Some(cap) = &self.context.captured_pointer
            && !nodes.contains(&cap.node)
        {
            nodes.insert(0, cap.node);
        }
        nodes
    }

    /// The pointer left the window: nothing is under it anymore.
    pub(super) fn pointer_left(&mut self) {
        self.pointer_outside = true;
        self.pointer_hits.clear();
        if let Some(debug) = &mut self.debug {
            debug.hover(None);
        }
        self.end_hover_outside();
    }

    /// Tells the views that the pointer is over none of them, if it is outside
    /// the window. A view that captured it keeps its hover until it lets go.
    pub(super) fn end_hover_outside(&mut self) {
        if !self.pointer_outside || self.context.has_pointer_capture() {
            return;
        }
        self.pointer_hits.clear();
        self.dispatch_and_rebuild(Event::CursorMoved {
            x: self.cursor_pos.0,
            y: self.cursor_pos.1,
            delta_x: 0.0,
            delta_y: 0.0,
            hit_nodes: Vec::new(),
        });
    }

    /// Sends a pen's input. `pressed` is its button's new state, or `None`
    /// for a move, during which the pen is pressed if it feels a pressure.
    fn dispatch_stylus(
        &mut self,
        kind: TabletToolKind,
        data: &TabletToolData,
        pressed: Option<bool>,
        hit_nodes: &[Node],
    ) {
        let default_pressure = if pressed == Some(true) { 1.0 } else { 0.0 };
        let pressure = data
            .force
            .as_ref()
            .map_or(default_pressure, |f| f.normalized(None) as f32);
        let (x, y) = self.cursor_pos;
        self.dispatch_and_rebuild(Event::StylusInput {
            x,
            y,
            pressure,
            tilt: data.clone().tilt().map(|t| (t.x as f32, t.y as f32)),
            is_eraser: kind == TabletToolKind::Eraser,
            pressed: pressed.unwrap_or(pressure > 0.0),
            hit_nodes: hit_nodes.to_vec(),
        });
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
            self.close(event_loop);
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
        // Where the windowing system does not know, a `SystemHandle` may have
        // told already.
        self.context.theme = window.theme().or(self.context.theme);

        #[cfg(target_os = "android")]
        if let Some(insets) = known_content_insets(&*window, scale_factor) {
            self.context.safe_area = insets;
        }

        let phys_size = window.surface_size();
        let logical_w = phys_size.width as f32 / scale_factor;
        let logical_h = phys_size.height as f32 / scale_factor;

        self.context.compute_layout(logical_w, logical_h);

        self.window = Some(window.clone());
        self.context.window = Some(window.clone());

        #[cfg(target_os = "windows")]
        super::snap::use_program_icon(&*window);

        #[cfg(target_os = "windows")]
        if self.attr.csd && !self.attr.transparent {
            self.context.window_frame = if super::snap::draw_system_frame(&*window) {
                WindowFrame::System
            } else {
                WindowFrame::Square
            };
            self.rebuild_from_root(RebuildCause::Window("frame"));
            self.context.compute_layout(logical_w, logical_h);
        }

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
            self.frame_stats.enabled() || self.debug.is_some(),
        ));
        self.renderer = Some(renderer);
        self.measure_frames();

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

        self.rebuild_from_root(RebuildCause::Window("opened"));

        if let Some(theme) = self.context.theme {
            self.dispatch_and_rebuild(Event::ThemeChanged(Some(theme)));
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
            self.close(event_loop);
            return;
        }

        #[cfg(target_os = "android")]
        if let Some(window) = &self.window
            && let Some(insets) = known_content_insets(&**window, window.scale_factor() as f32)
            && self.context.safe_area != insets
        {
            window.request_redraw();
        }

        self.run_debugger_commands();

        let mut flow = ControlFlow::Wait;
        if let (Some(window), Some(renderer)) = (&self.window, &mut self.renderer)
            && let Some(at) = renderer.wake_at()
        {
            if at > Instant::now() {
                flow = ControlFlow::WaitUntil(at);
            } else {
                renderer.clear_wake();
                window.request_redraw();
            }
        }
        event_loop.set_control_flow(flow);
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

        if self.pick_for_debugger(&event, window.scale_factor()) {
            return;
        }

        // Frame stats: input handling between frames (a redraw times itself).
        let event_start = (!matches!(event, WindowEvent::RedrawRequested)).then(Instant::now);

        match event {
            WindowEvent::CloseRequested => {
                // TODO: add a before_close hook that may
                // decide if we close the window or not
                self.close(event_loop);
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
                        let s = window.scale_factor() as f32;
                        self.context.safe_area = content_insets(&*window, window.surface_size(), s);
                    }
                    self.mark_root_dirty();
                    window.request_redraw();
                }
            }
            WindowEvent::Occluded(occluded) => {
                if !occluded {
                    self.force_redraw = true;
                    self.mark_root_dirty();
                    window.request_redraw();
                }
            }
            // Windows forgets the part of a window that goes off screen, and
            // it comes back empty: show the frame again, even if unchanged.
            #[cfg(target_os = "windows")]
            WindowEvent::Moved(_) => {
                self.force_redraw = true;
                window.request_redraw();
            }
            WindowEvent::ThemeChanged(theme) => {
                self.set_theme(Some(theme));
                window.request_redraw();
            }
            WindowEvent::Tiled(edges) => {
                self.set_tiled_edges(edges);
                window.request_redraw();
            }
            WindowEvent::SurfaceResized(size) => {
                self.force_redraw = true;
                let scale_factor = window.scale_factor() as f32;
                self.context.scale_factor = scale_factor;

                #[cfg(target_os = "android")]
                {
                    self.context.safe_area = content_insets(&*window, size, scale_factor);
                }

                // Resizing the surface drops the picture on screen, and on
                // Windows the window then shows nothing until the next one:
                // `draw_frame` does it there, once it has a frame to draw.
                #[cfg(not(target_os = "windows"))]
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

                self.rebuild_from_root(RebuildCause::Window("resized"));

                let logical_w = (size.width as f32 / scale_factor).round() as u32;
                let logical_h = (size.height as f32 / scale_factor).round() as u32;

                self.dispatch_and_rebuild(Event::WindowResized(WindowDimension {
                    width: logical_w,
                    height: logical_h,
                }));

                // Not left to the redraw request, which comes later.
                #[cfg(target_os = "windows")]
                self.draw_frame(&*window);

                window.request_redraw();
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.force_redraw = true;
                let s = scale_factor as f32;
                self.context.scale_factor = s;

                #[cfg(target_os = "android")]
                {
                    self.context.safe_area = content_insets(&*window, window.surface_size(), s);
                }

                self.mark_root_dirty();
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

                let hit_nodes = self.pointer_targets();

                self.pointer_hits.clone_from(&hit_nodes);
                if let Some(debug) = &mut self.debug {
                    debug.hover(hit_nodes.first().copied());
                }

                if let PointerSource::TabletTool { kind, data } = &source {
                    self.dispatch_stylus(*kind, data, None, &hit_nodes);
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

                let hit_nodes = self.pointer_targets();

                if let ButtonSource::TabletTool { kind, data, .. } = &button {
                    self.dispatch_stylus(*kind, data, Some(pressed), &hit_nodes);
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
                    if !pressed {
                        self.end_hover_outside();
                    }
                }
            }
            WindowEvent::PointerEntered { primary: true, .. } => {
                self.pointer_outside = false;
            }
            WindowEvent::PointerLeft { primary: true, .. } => self.pointer_left(),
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
                let drawn = self.draw_frame(&*window);
                if !drawn {
                    return;
                }
            }
            _ => {}
        }

        if let Some(start) = event_start {
            self.frame_stats.add_event(start.elapsed());
        }

        self.process_clipboard_requests(event_loop);

        if self.context.close_requested {
            self.close(event_loop);
        }
    }
}

/// How far the system's bars and cutouts reach into a window of `size`, in
/// logical pixels.
#[cfg(target_os = "android")]
fn content_insets(
    window: &dyn WinitWindow,
    size: PhysicalSize<u32>,
    scale: f32,
) -> crate::style::Edges {
    use winit::platform::android::WindowExtAndroid;
    let content = window.content_rect();
    crate::style::Edges {
        top: content.top as f32 / scale,
        bottom: (size.height as i32 - content.bottom).max(0) as f32 / scale,
        left: content.left as f32 / scale,
        right: (size.width as i32 - content.right).max(0) as f32 / scale,
    }
}

/// [`content_insets`], or `None` until the system says where the content goes.
#[cfg(target_os = "android")]
pub(super) fn known_content_insets(
    window: &dyn WinitWindow,
    scale: f32,
) -> Option<crate::style::Edges> {
    use winit::platform::android::WindowExtAndroid;
    let content = window.content_rect();
    (content.right > 0 && content.bottom > 0)
        .then(|| content_insets(window, window.surface_size(), scale))
}
