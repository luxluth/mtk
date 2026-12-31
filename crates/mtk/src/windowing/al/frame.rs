//! Draws a frame: the tick, the layout, then the picture.

use super::Window;
use crate::{
    debugger::DebugEvent,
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
    /// Counts time spent between two frames as the next one's.
    pub(super) fn add_event_time(&mut self, took: Duration) {
        self.frame_stats.add_event(took);
        self.context.time_between_frames += took;
    }

    /// Answers a redraw request. Returns `false` when nothing changed on
    /// screen, and the last frame stays.
    pub(super) fn draw_frame(&mut self, window: &dyn WinitWindow) -> bool {
        let frame_start = Instant::now();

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
            self.rebuild_from_root(crate::debugger::RebuildCause::Window("safe area"));
        }

        let (width, height) = logical_size(window);
        let t_layout = Instant::now();
        self.context.compute_layout(width, height);
        let layout_time = t_layout.elapsed();

        let t_post = Instant::now();
        self.settle_layout(width, height);
        let post_layout_time = t_post.elapsed();

        let t_render_list = Instant::now();
        self.context.build_render_list(Rect {
            x: 0.0,
            y: 0.0,
            w: width,
            h: height,
        });
        let render_list_time = t_render_list.elapsed();
        // What the debugger costs is not the frame's.
        let t_debug = Instant::now();
        if let Some(debug) = &mut self.debug {
            debug.publish(&self.context);
        }
        let debug_time = t_debug.elapsed();
        let stages = [
            ("tick", tick_time),
            ("layout", layout_time),
            ("post-layout", post_layout_time),
            ("render-list", render_list_time),
        ];

        let mut render_time = Duration::ZERO;
        let mut render_timings = RenderTimings::default();
        if let Some(renderer) = &mut self.renderer {
            if !self.force_redraw && !renderer.has_visual_changes(&self.context) {
                // What only a screen reader can tell may have changed.
                #[cfg(feature = "accessibility")]
                if !self.context.dirty_accessibility.is_empty() {
                    self.update_accessibility();
                }
                self.report_frame(
                    frame_start,
                    frame_start.elapsed() - debug_time,
                    &stages,
                    None,
                );
                self.context.time_between_frames = Duration::ZERO;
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

        let between = std::mem::take(&mut self.context.time_between_frames);
        self.context.last_frame_time =
            (between + frame_start.elapsed()).saturating_sub(debug_time + render_timings.acquire);

        if self.frame_stats.enabled() {
            let work = frame_start.elapsed() - debug_time;
            self.report_frame(frame_start, work, &stages, Some(&render_timings));
            self.frame_stats
                .record(frame_start, work, &stages, &render_timings, render_time);
        }
        true
    }

    /// Tells the debugger of a frame, if it watches them. Without `render`,
    /// it was not drawn.
    fn report_frame(
        &mut self,
        start: Instant,
        work: Duration,
        stages: &[(&'static str, Duration)],
        render: Option<&RenderTimings>,
    ) {
        if let Some(debug) = &self.debug
            && let Some(report) = self.frame_stats.report(start, work, stages, render)
        {
            debug.send(DebugEvent::Frame(Box::new(report)));
        }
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
