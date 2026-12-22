//! Answers the event loop: the window's creation, its input, and its frames.

use super::{Window, WindowDimension};
use crate::{
    Node,
    ui::{Event, View},
    windowing::{frame_stats, renderer::Renderer},
};
use std::{sync::Arc, time::Instant};
use winit::{
    application::ApplicationHandler,
    dpi::{PhysicalPosition, PhysicalSize},
    event::{
        ButtonSource, DeviceEvent, ElementState, MouseScrollDelta, PointerSource, TabletToolKind,
        WindowEvent,
    },
    event_loop::ActiveEventLoop,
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
                let mut render_timings = frame_stats::RenderTimings::default();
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
