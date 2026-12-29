//! Draws a frame: the tick, the layout, then the picture.

use super::Window;
use crate::{
    Node,
    debugger::{DebugCommand, DebugEvent},
    style::Rect,
    ui::{Event, View},
    windowing::frame_stats::RenderTimings,
};
use std::time::{Duration, Instant};
use winit::{
    dpi::{PhysicalPosition, PhysicalSize},
    window::{ImeRequest, ImeRequestData, Window as WinitWindow},
};

impl<S: 'static, V: 'static> Window<S, V>
where
    V: View<S>,
    V::Message: 'static + Send,
{
    /// Answers a redraw request. Returns `false` when nothing changed on
    /// screen, and the last frame stays.
    pub(super) fn draw_frame(&mut self, window: &dyn WinitWindow) -> bool {
        let frame_start = Instant::now();
        self.run_debugger_commands(window);

        // Windows does not say when it snaps a window: look at each frame.
        #[cfg(target_os = "windows")]
        if self.context.window_tiled_override.is_none() {
            let edges = super::snap::snapped_edges(window);
            if edges != self.context.window_tiled_edges {
                self.set_tiled_edges(edges);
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

        #[cfg(target_os = "android")]
        if let Some(insets) = super::events::known_content_insets(window, scale_factor)
            && self.context.safe_area != insets
        {
            self.context.safe_area = insets;
            self.rebuild_from_root();
        }

        let (width, height) = logical_size(window);
        let t_layout = Instant::now();
        self.context.compute_layout(width, height);
        let layout_time = t_layout.elapsed();

        let t_post = Instant::now();
        self.settle_layout(width, height);
        let post_layout_time = t_post.elapsed();
        self.send_debugger_snapshot(width, height);

        let t_render_list = Instant::now();
        self.context.build_render_list(Rect {
            x: 0.0,
            y: 0.0,
            w: width,
            h: height,
        });
        let render_list_time = t_render_list.elapsed();

        let mut render_time = Duration::ZERO;
        let mut render_timings = RenderTimings::default();
        if let Some(renderer) = &mut self.renderer {
            if !self.force_redraw && !renderer.has_visual_changes(&self.context) {
                // What only a screen reader can tell may have changed.
                #[cfg(feature = "accessibility")]
                if !self.context.dirty_accessibility.is_empty() {
                    self.update_accessibility();
                }
                return false;
            }
            self.force_redraw = false;
            let t_render = Instant::now();
            #[cfg(target_os = "windows")]
            renderer.resize(window.surface_size());
            let focused_caret = renderer.render(&self.context);
            render_time = t_render.elapsed();
            render_timings = renderer.timings;
            self.context.dirty_effects.clear();
            self.context.dirty_text.clear();
            if let Some(caret) = focused_caret {
                place_ime(window, caret, scale_factor);
            }
        }

        #[cfg(feature = "accessibility")]
        self.update_accessibility();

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
        true
    }

    /// Sends the tree to the screen reader, if there is one.
    #[cfg(feature = "accessibility")]
    pub(super) fn update_accessibility(&mut self) {
        if let Some(adapter) = &mut self.a11y_adapter {
            adapter.update_if_active(|is_full| self.context.build_accesskit_tree_update(is_full));
        }
    }

    /// Tells the views where they were laid out (`adaptive`, `on_resize`, …),
    /// and lays out again what they change in answer, up to three times.
    fn settle_layout(&mut self, width: f32, height: f32) {
        let layout = &self.context.layout;
        let root = layout
            .root
            .and_then(|root| layout.get_computed(root))
            .copied()
            .unwrap_or_default();
        for _ in 0..3 {
            self.view
                .on_layout(&mut self.element, root, &mut self.context);
            if !self.context.has_dirties() {
                break;
            }
            self.context.compute_layout(width, height);
        }
    }

    /// Does what the terminal debugger asked for since the last frame.
    fn run_debugger_commands(&mut self, window: &dyn WinitWindow) {
        while let Some(Ok(command)) = self.debug_rx_cmd.as_ref().map(|rx| rx.try_recv()) {
            match command {
                DebugCommand::HighlightNode(id) => {
                    self.context.highlight_node = id.map(|id| {
                        Node(crate::layout::NodeId {
                            index: id as u32,
                            generation: 0,
                        })
                    });
                }
                DebugCommand::RequestSnapshot => {
                    let (width, height) = logical_size(window);
                    self.context.compute_layout(width, height);
                    self.send_debugger_snapshot(width, height);
                }
            }
        }
    }

    fn send_debugger_snapshot(&mut self, width: f32, height: f32) {
        if let Some(tx) = &self.debug_tx {
            let snapshot = self
                .context
                .build_debug_snapshot(width, height, self.hovered_node);
            let _ = tx.send(DebugEvent::LayoutUpdated(Box::new(snapshot)));
        }
    }
}

/// The window's size in logical pixels.
fn logical_size(window: &dyn WinitWindow) -> (f32, f32) {
    let scale = window.scale_factor() as f32;
    let size = window.surface_size();
    (size.width as f32 / scale, size.height as f32 / scale)
}

/// Tells the input method where the caret is (x, y, w, h), so that it opens
/// its popup there.
fn place_ime(window: &dyn WinitWindow, caret: [f32; 4], scale: f32) {
    let [x, y, w, h] = caret.map(|v| (v * scale) as u32);
    let _ = window.request_ime_update(ImeRequest::Update(
        ImeRequestData::default().with_cursor_area(
            PhysicalPosition::new(x, y).into(),
            PhysicalSize::new(w, h).into(),
        ),
    ));
}
