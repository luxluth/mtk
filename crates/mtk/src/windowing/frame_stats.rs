//! Frame timing for diagnosing dropped frames, printed to stderr when the
//! `MTK_FRAME_STATS` environment variable is set (to anything but `0`).
//!
//! Each frame that does more than [`SLOW_WORK`] of work, or starts more than
//! [`LATE_GAP`] after the previous one during continuous redraws, is printed
//! with a per-stage breakdown. Once a second a summary line follows.
//!
//! The debugger gets the same timings, frame by frame, while it watches.

use crate::debugger::{FrameReport, Rebuild, RebuildCause};
use std::time::{Duration, Instant};

/// More work than this in one frame misses a 60 Hz vsync.
pub(crate) const SLOW_WORK: Duration = Duration::from_millis(16);
/// A gap this long between two frames means at least one was dropped.
const LATE_GAP: Duration = Duration::from_millis(20);
/// Longer gaps are idle time (nothing animating), not dropped frames.
const IDLE_GAP: Duration = Duration::from_millis(250);

/// What the renderer did in one frame.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct RenderTimings {
    /// Waiting for a swapchain image (`get_current_texture`). Large values
    /// mean the GPU or the compositor is behind.
    pub acquire: Duration,
    /// Text batching, including rasterising new glyphs into the atlas.
    pub text: Duration,
    /// Canvas painting, image uploads and first-time SVG rasterisation.
    pub uploads: Duration,
    /// Building and recording the draw batches.
    pub encode: Duration,
    /// `queue.submit` and `present`.
    pub submit: Duration,
    /// Glyphs rasterised into the atlas (cache misses).
    pub glyphs: u32,
    /// SVGs rasterised on the main thread (first appearance).
    pub svgs_sync: u32,
    /// SVG re-rasterisations sent to the worker pool (size changes).
    pub svgs_async: u32,
    /// Images uploaded to the GPU.
    pub images: u32,
    /// Canvases painted or uploaded this frame.
    pub canvases: u32,
    /// Blurred content groups redrawn vs reused from cache.
    pub blur_groups: u32,
    pub blur_groups_cached: u32,
    /// Whether the frosted-glass backdrop pass was reused from cache.
    pub backdrop_cached: bool,
    /// Box quads drawn, and the area they cover in window areas (how many
    /// times the box shader runs over each pixel, on average).
    pub quads: u32,
    pub quad_area: f32,
    /// Percentage of the viewport damaged this frame, number of damage rects,
    /// and draw batches recorded.
    pub damage_pct: f32,
    pub damage_rects: u32,
    pub draw_batches: u32,
    /// GPU time of the most recently completed frame (lags a frame or two),
    /// when the GPU supports timestamp queries.
    pub gpu: Option<Duration>,
    /// That frame's GPU time by pass and draw batch kind.
    pub gpu_breakdown: [(&'static str, Duration); 12],
    pub gpu_breakdown_len: usize,
}

pub(crate) struct FrameStats {
    printed: bool,
    /// The debugger wants a report of each frame.
    watched: bool,
    /// The first frame drawn while watched pays for setting up the GPU timer:
    /// around 10 ms that are not the program's.
    warming_up: bool,
    /// Since the last frame reported.
    rebuilds: Vec<Rebuild>,
    last_frame: Option<Instant>,
    window_start: Instant,
    frames: u32,
    reported: u32,
    work_total: Duration,
    worst_work: Duration,
    worst_gap: Duration,
    worst_gpu: Duration,
    /// GPU time summed over the frames that reported one, and their count.
    gpu_total: Duration,
    gpu_frames: u32,
    /// Blurred content groups blurred again and reused from cache.
    blur_groups: u32,
    blur_groups_cached: u32,
    damage_pct_total: f64,
    /// Input and message handling since the previous frame.
    events_time: Duration,
    events: u32,
}

impl FrameStats {
    pub(crate) fn from_env() -> Self {
        Self {
            printed: stats_enabled(),
            watched: false,
            warming_up: false,
            rebuilds: Vec::new(),
            last_frame: None,
            window_start: Instant::now(),
            frames: 0,
            reported: 0,
            work_total: Duration::ZERO,
            worst_work: Duration::ZERO,
            worst_gap: Duration::ZERO,
            worst_gpu: Duration::ZERO,
            gpu_total: Duration::ZERO,
            gpu_frames: 0,
            blur_groups: 0,
            blur_groups_cached: 0,
            damage_pct_total: 0.0,
            events_time: Duration::ZERO,
            events: 0,
        }
    }

    /// Adds time spent handling an input event or app messages between frames.
    pub(crate) fn add_event(&mut self, took: Duration) {
        if self.enabled() {
            self.events_time += took;
            self.events += 1;
        }
    }

    pub(crate) fn enabled(&self) -> bool {
        self.printed || self.watched
    }

    pub(crate) fn watch(&mut self, on: bool) {
        self.watched = on;
        self.warming_up = on;
        self.rebuilds.clear();
    }

    /// Notes an update of the elements that started at `start` and has just
    /// finished.
    pub(crate) fn add_rebuild(&mut self, start: Instant, cause: RebuildCause) {
        if self.watched {
            self.rebuilds.push(Rebuild {
                cause,
                took: start.elapsed(),
            });
        }
    }

    /// The report the debugger waits for on a frame of `work`, not drawn if
    /// there is no `render`. `None` too if there is nothing to tell.
    pub(crate) fn report(
        &mut self,
        start: Instant,
        work: Duration,
        stages: &[(&'static str, Duration)],
        render: Option<&RenderTimings>,
    ) -> Option<FrameReport> {
        if !self.watched || (render.is_none() && self.rebuilds.is_empty()) {
            return None;
        }
        if render.is_some() && std::mem::take(&mut self.warming_up) {
            self.rebuilds.clear();
            return None;
        }
        let mut report = FrameReport {
            gap: self.gap(start),
            events: self.events_time,
            work,
            stages: stages.to_vec(),
            rebuilds: std::mem::take(&mut self.rebuilds),
            ..Default::default()
        };
        if let Some(r) = render {
            report.work = work.saturating_sub(r.acquire);
            report.wait = r.acquire;
            report.stages.extend([
                ("text", r.text),
                ("uploads", r.uploads),
                ("encode", r.encode),
                ("submit", r.submit),
            ]);
            report.gpu = r.gpu;
            report.gpu_stages = r.gpu_breakdown[..r.gpu_breakdown_len].to_vec();
            report.painted = Some(r.damage_pct / 100.0);
        } else {
            // Told now: not to be counted with the next frame too.
            self.events_time = Duration::ZERO;
            self.events = 0;
        }
        Some(report)
    }

    fn gap(&self, start: Instant) -> Option<Duration> {
        self.last_frame
            .map(|last| start - last)
            .filter(|gap| *gap < IDLE_GAP)
    }

    /// Records a frame that started at `start`, took `work` and was drawn.
    /// `stages` are the event loop's own timings, in order.
    pub(crate) fn record(
        &mut self,
        start: Instant,
        work: Duration,
        stages: &[(&'static str, Duration)],
        render: &RenderTimings,
        render_total: Duration,
    ) {
        let gap = self.gap(start);
        self.last_frame = Some(start);
        if !self.printed {
            self.events_time = Duration::ZERO;
            self.events = 0;
            return;
        }
        let now = Instant::now();

        self.frames += 1;
        self.work_total += work;
        self.worst_work = self.worst_work.max(work);
        if let Some(gap) = gap {
            self.worst_gap = self.worst_gap.max(gap);
        }
        if let Some(gpu) = render.gpu {
            self.worst_gpu = self.worst_gpu.max(gpu);
            self.gpu_total += gpu;
            self.gpu_frames += 1;
        }
        self.blur_groups += render.blur_groups;
        self.blur_groups_cached += render.blur_groups_cached;
        self.damage_pct_total += render.damage_pct as f64;
        let (events_time, events) = (self.events_time, self.events);
        self.events_time = Duration::ZERO;
        self.events = 0;

        if work > SLOW_WORK || gap.is_some_and(|g| g > LATE_GAP) {
            self.reported += 1;
            let mut gpu = render.gpu.map(ms).unwrap_or_else(|| "n/a".into());
            let parts = &render.gpu_breakdown[..render.gpu_breakdown_len];
            if !parts.is_empty() {
                gpu += " [";
                for (i, (label, d)) in parts.iter().enumerate() {
                    if i > 0 {
                        gpu += ", ";
                    }
                    gpu += &format!("{label} {}", ms(*d));
                }
                gpu += "]";
            }
            let mut line = format!(
                "[mtk frame] work {} gap {} gpu {} | events {} ({}) |",
                ms(work),
                gap.map(ms).unwrap_or_else(|| "-".into()),
                gpu,
                ms(events_time),
                events,
            );
            for (name, d) in stages {
                line += &format!(" {name} {}", ms(*d));
            }
            line += &format!(
                " render {} (acquire {} text {} uploads {} encode {} submit {}) | quads {} ({:.1}x window) batches {} damage {:.0}% ({} rects) glyphs {} canvases {} blurs {}+{} cached svg {}+{} async images {}",
                ms(render_total),
                ms(render.acquire),
                ms(render.text),
                ms(render.uploads),
                ms(render.encode),
                ms(render.submit),
                render.quads,
                render.quad_area,
                render.draw_batches,
                render.damage_pct,
                render.damage_rects,
                render.glyphs,
                render.canvases,
                render.blur_groups,
                render.blur_groups_cached,
                render.svgs_sync,
                render.svgs_async,
                render.images,
            );
            eprintln!("{line}");
        }

        let elapsed = now - self.window_start;
        if elapsed >= Duration::from_secs(1) {
            eprintln!(
                "[mtk frames] {:.1}s: {} frames, avg work {}, worst work {}, worst gap {}, avg gpu {}, worst gpu {}, avg damage {:.1}%, blurs {}+{} cached, {} reported",
                elapsed.as_secs_f32(),
                self.frames,
                ms(self.work_total / self.frames.max(1)),
                ms(self.worst_work),
                ms(self.worst_gap),
                ms(self.gpu_total / self.gpu_frames.max(1)),
                ms(self.worst_gpu),
                self.damage_pct_total / self.frames.max(1) as f64,
                self.blur_groups,
                self.blur_groups_cached,
                self.reported,
            );
            self.window_start = now;
            self.frames = 0;
            self.reported = 0;
            self.work_total = Duration::ZERO;
            self.worst_work = Duration::ZERO;
            self.worst_gap = Duration::ZERO;
            self.worst_gpu = Duration::ZERO;
            self.gpu_total = Duration::ZERO;
            self.gpu_frames = 0;
            self.blur_groups = 0;
            self.blur_groups_cached = 0;
            self.damage_pct_total = 0.0;
        }
    }
}

fn ms(d: Duration) -> String {
    format!("{:.2}ms", d.as_secs_f64() * 1000.0)
}

/// Measures the GPU time of each frame, broken down by what ran: render
/// passes, and (where the GPU can write timestamps inside a pass) each draw
/// batch. Every timestamp closes a segment that is charged to its label, so
/// the labels add up to the frame's total. Results are read back
/// asynchronously through a small ring of buffers: they lag a frame or two
/// and never stall the GPU.
pub(crate) struct GpuTimer {
    query_set: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    slots: Vec<GpuSlot>,
    inside_passes: bool,
    /// Timestamps written so far this frame, in GPU order: (query, label of
    /// the segment the timestamp ends).
    marks: Vec<(u32, &'static str)>,
    copied_slot: Option<usize>,
    period_ns: f32,
    /// GPU time of the most recently completed frame.
    pub last: Option<Duration>,
    /// Its breakdown by label, in first-seen order.
    pub last_breakdown: Vec<(&'static str, Duration)>,
}

struct GpuSlot {
    buffer: wgpu::Buffer,
    /// 0: free, 1: waiting for the GPU, 2: ready to read.
    state: std::sync::Arc<std::sync::atomic::AtomicU8>,
    marks: Vec<(u32, &'static str)>,
}

const SLOT_FREE: u8 = 0;
const SLOT_PENDING: u8 = 1;
const SLOT_READY: u8 = 2;
/// Timestamps per frame; marks past this are dropped.
const MAX_QUERIES: u32 = 1024;

impl GpuTimer {
    /// The device features the timer can use, out of what the adapter has.
    pub(crate) fn wanted_features(adapter: &wgpu::Adapter) -> wgpu::Features {
        adapter.features()
            & (wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES)
    }

    /// `None` when the device was not opened with timestamp queries.
    pub(crate) fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Option<Self> {
        if !device.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            return None;
        }
        let query_set = device.create_query_set(&wgpu::QuerySetDescriptor {
            label: Some("Frame Stats Timestamps"),
            ty: wgpu::QueryType::Timestamp,
            count: MAX_QUERIES,
        });
        let size = MAX_QUERIES as u64 * wgpu::QUERY_SIZE as u64;
        let resolve = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Frame Stats Resolve"),
            size,
            usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let slots = (0..4)
            .map(|_| GpuSlot {
                buffer: device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Frame Stats Readback"),
                    size,
                    usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }),
                state: Default::default(),
                marks: Vec::new(),
            })
            .collect();
        Some(Self {
            query_set,
            resolve,
            slots,
            inside_passes: device
                .features()
                .contains(wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES),
            marks: Vec::new(),
            copied_slot: None,
            period_ns: queue.get_timestamp_period(),
            last: None,
            last_breakdown: Vec::new(),
        })
    }

    fn next_query(&mut self, label: &'static str) -> Option<u32> {
        let index = self.marks.len() as u32;
        (index < MAX_QUERIES).then(|| {
            self.marks.push((index, label));
            index
        })
    }

    /// Writes the frame's first timestamp: call first on the frame's encoder.
    pub(crate) fn begin(&mut self, encoder: &mut wgpu::CommandEncoder) {
        self.marks.clear();
        let index = self.next_query("start");
        encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("Frame Stats Begin"),
            timestamp_writes: Some(wgpu::ComputePassTimestampWrites {
                query_set: &self.query_set,
                beginning_of_pass_write_index: index,
                end_of_pass_write_index: None,
            }),
        });
    }

    /// Timestamp writes for a render pass: its start closes the segment
    /// since the previous timestamp (charged to "between passes"), its end
    /// closes the pass's last segment (charged to `label`).
    pub(crate) fn pass(&mut self, label: &'static str) -> wgpu::RenderPassTimestampWrites<'_> {
        let begin = self.next_query("between passes");
        let end = self.next_query(label);
        wgpu::RenderPassTimestampWrites {
            query_set: &self.query_set,
            beginning_of_pass_write_index: begin,
            end_of_pass_write_index: end,
        }
    }

    /// Inside a render pass: closes the segment since the previous timestamp
    /// and charges it to `label`. Does nothing if the GPU cannot write
    /// timestamps inside passes.
    pub(crate) fn mark(&mut self, pass: &mut wgpu::RenderPass<'_>, label: &'static str) {
        if !self.inside_passes {
            return;
        }
        if let Some(index) = self.next_query(label) {
            pass.write_timestamp(&self.query_set, index);
        }
    }

    /// Writes the last timestamp and copies them all into a free readback
    /// slot: call last on the frame's encoder, before `finish`.
    pub(crate) fn end(&mut self, encoder: &mut wgpu::CommandEncoder) {
        let Some(last) = self.next_query("between passes") else {
            return;
        };
        encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("Frame Stats End"),
            timestamp_writes: Some(wgpu::ComputePassTimestampWrites {
                query_set: &self.query_set,
                beginning_of_pass_write_index: None,
                end_of_pass_write_index: Some(last),
            }),
        });
        let count = self.marks.len() as u32;
        encoder.resolve_query_set(&self.query_set, 0..count, &self.resolve, 0);
        self.copied_slot = self
            .slots
            .iter()
            .position(|s| s.state.load(std::sync::atomic::Ordering::Acquire) == SLOT_FREE);
        if let Some(i) = self.copied_slot {
            let bytes = count as u64 * wgpu::QUERY_SIZE as u64;
            encoder.copy_buffer_to_buffer(&self.resolve, 0, &self.slots[i].buffer, 0, bytes);
            self.slots[i].marks = std::mem::take(&mut self.marks);
        }
    }

    /// Maps this frame's slot and collects any finished ones: call after
    /// `queue.submit`.
    pub(crate) fn after_submit(&mut self, device: &wgpu::Device) {
        use std::sync::atomic::Ordering;
        if let Some(i) = self.copied_slot.take() {
            let slot = &self.slots[i];
            slot.state.store(SLOT_PENDING, Ordering::Release);
            let state = slot.state.clone();
            let bytes = slot.marks.len() as u64 * wgpu::QUERY_SIZE as u64;
            slot.buffer
                .map_async(wgpu::MapMode::Read, ..bytes, move |result| {
                    let next = if result.is_ok() {
                        SLOT_READY
                    } else {
                        SLOT_FREE
                    };
                    state.store(next, Ordering::Release);
                });
        }
        let _ = device.poll(wgpu::PollType::Poll);
        for slot in &mut self.slots {
            if slot.state.load(Ordering::Acquire) != SLOT_READY {
                continue;
            }
            let bytes = slot.marks.len() as u64 * wgpu::QUERY_SIZE as u64;
            if let Ok(view) = slot.buffer.get_mapped_range(..bytes) {
                let stamps: Vec<u64> = view
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .map(|c| u64::from_le_bytes(*c))
                    .collect();
                let to_duration = |ticks: u64| {
                    Duration::from_nanos((ticks as f64 * self.period_ns as f64) as u64)
                };
                // Timestamps are allocated out of GPU order (a pass's end
                // before the marks inside it), so order them by time first.
                let mut timeline: Vec<(u64, &'static str)> = slot
                    .marks
                    .iter()
                    .map(|&(index, label)| (stamps[index as usize], label))
                    .collect();
                timeline.sort_by_key(|&(stamp, _)| stamp);
                let mut breakdown: Vec<(&'static str, Duration)> = Vec::new();
                for w in timeline.windows(2) {
                    let (prev, (stamp, label)) = (w[0].0, w[1]);
                    let took = to_duration(stamp - prev);
                    match breakdown.iter_mut().find(|(l, _)| *l == label) {
                        Some((_, d)) => *d += took,
                        None => breakdown.push((label, took)),
                    }
                }
                let first = timeline.first().map_or(0, |t| t.0);
                let last = timeline.last().map_or(0, |t| t.0);
                self.last = Some(to_duration(last.saturating_sub(first)));
                self.last_breakdown = breakdown;
            }
            slot.buffer.unmap();
            slot.state.store(SLOT_FREE, Ordering::Release);
        }
    }
}

pub(crate) fn stats_enabled() -> bool {
    std::env::var("MTK_FRAME_STATS").is_ok_and(|v| v != "0" && !v.is_empty())
}

/// Turns off renderer caches (`MTK_NO_CACHE=1`): blur groups, frosted-glass
/// backdrop, canvases, text glyph instances and retained batches redraw fresh
/// on every frame.
pub(crate) fn no_cache_enabled() -> bool {
    std::env::var("MTK_NO_CACHE").is_ok_and(|v| v != "0" && !v.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_reports_only_while_watched_and_when_there_is_something_to_tell() {
        let mut stats = FrameStats::from_env();
        let start = Instant::now();
        let work = Duration::from_millis(10);
        let stages = [("tick", Duration::from_millis(1))];
        let render = RenderTimings {
            acquire: Duration::from_millis(4),
            damage_pct: 25.0,
            ..Default::default()
        };
        let window = || RebuildCause::Window("resized");

        stats.add_rebuild(start, window());
        assert_eq!(stats.report(start, work, &stages, Some(&render)), None);

        stats.watch(true);
        let warm_up = stats.report(start, work, &stages, Some(&render));
        assert_eq!(warm_up, None, "it times the timer");
        assert_eq!(stats.report(start, work, &stages, None), None);

        stats.add_event(Duration::from_millis(2));
        stats.add_rebuild(start, window());
        let undrawn = stats.report(start, work, &stages, None).unwrap();
        assert_eq!((undrawn.painted, undrawn.work), (None, work));
        assert_eq!(undrawn.events, Duration::from_millis(2));
        assert_eq!(undrawn.rebuilds.len(), 1);

        let drawn = stats.report(start, work, &stages, Some(&render)).unwrap();
        assert_eq!(drawn.painted, Some(0.25));
        assert_eq!(drawn.work, Duration::from_millis(6));
        assert_eq!(drawn.wait, Duration::from_millis(4));
        // Told with the frame before.
        assert!(drawn.rebuilds.is_empty() && drawn.events.is_zero());
    }
}
