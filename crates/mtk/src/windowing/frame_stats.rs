//! Frame timing for diagnosing dropped frames, printed to stderr when the
//! `MTK_FRAME_STATS` environment variable is set (to anything but `0`).
//!
//! Each frame that does more than [`SLOW_WORK`] of work, or starts more than
//! [`LATE_GAP`] after the previous one during continuous redraws, is printed
//! with a per-stage breakdown. Once a second a summary line follows.

use std::time::{Duration, Instant};

/// More work than this in one frame misses a 60 Hz vsync.
const SLOW_WORK: Duration = Duration::from_millis(16);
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
    /// GPU time of the most recently completed frame (lags a frame or two),
    /// when the GPU supports timestamp queries.
    pub gpu: Option<Duration>,
}

pub(crate) struct FrameStats {
    enabled: bool,
    last_frame: Option<Instant>,
    window_start: Instant,
    frames: u32,
    reported: u32,
    work_total: Duration,
    worst_work: Duration,
    worst_gap: Duration,
    worst_gpu: Duration,
    /// Input and message handling since the previous frame.
    events_time: Duration,
    events: u32,
}

impl FrameStats {
    pub(crate) fn from_env() -> Self {
        Self {
            enabled: stats_enabled(),
            last_frame: None,
            window_start: Instant::now(),
            frames: 0,
            reported: 0,
            work_total: Duration::ZERO,
            worst_work: Duration::ZERO,
            worst_gap: Duration::ZERO,
            worst_gpu: Duration::ZERO,
            events_time: Duration::ZERO,
            events: 0,
        }
    }

    /// Adds time spent handling an input event or app messages between frames.
    pub(crate) fn add_event(&mut self, took: Duration) {
        if self.enabled {
            self.events_time += took;
            self.events += 1;
        }
    }

    pub(crate) fn enabled(&self) -> bool {
        self.enabled
    }

    /// Records a frame that started at `start` and has just finished.
    /// `stages` are the event loop's own timings, in order.
    pub(crate) fn record(
        &mut self,
        start: Instant,
        stages: &[(&str, Duration)],
        render: &RenderTimings,
        render_total: Duration,
    ) {
        if !self.enabled {
            return;
        }
        let now = Instant::now();
        let work = now - start;
        let gap = self
            .last_frame
            .map(|last| start - last)
            .filter(|gap| *gap < IDLE_GAP);
        self.last_frame = Some(start);

        self.frames += 1;
        self.work_total += work;
        self.worst_work = self.worst_work.max(work);
        if let Some(gap) = gap {
            self.worst_gap = self.worst_gap.max(gap);
        }
        if let Some(gpu) = render.gpu {
            self.worst_gpu = self.worst_gpu.max(gpu);
        }
        let (events_time, events) = (self.events_time, self.events);
        self.events_time = Duration::ZERO;
        self.events = 0;

        if work > SLOW_WORK || gap.is_some_and(|g| g > LATE_GAP) {
            self.reported += 1;
            let mut line = format!(
                "[mtk frame] work {} gap {} gpu {} | events {} ({}) |",
                ms(work),
                gap.map(ms).unwrap_or_else(|| "-".into()),
                render.gpu.map(ms).unwrap_or_else(|| "n/a".into()),
                ms(events_time),
                events,
            );
            for (name, d) in stages {
                line += &format!(" {name} {}", ms(*d));
            }
            line += &format!(
                " render {} (acquire {} text {} uploads {} encode {} submit {}) | glyphs {} svg {}+{}async images {}",
                ms(render_total),
                ms(render.acquire),
                ms(render.text),
                ms(render.uploads),
                ms(render.encode),
                ms(render.submit),
                render.glyphs,
                render.svgs_sync,
                render.svgs_async,
                render.images,
            );
            eprintln!("{line}");
        }

        let elapsed = now - self.window_start;
        if elapsed >= Duration::from_secs(1) {
            eprintln!(
                "[mtk frames] {:.1}s: {} frames, avg work {}, worst work {}, worst gap {}, worst gpu {}, {} reported",
                elapsed.as_secs_f32(),
                self.frames,
                ms(self.work_total / self.frames.max(1)),
                ms(self.worst_work),
                ms(self.worst_gap),
                ms(self.worst_gpu),
                self.reported,
            );
            self.window_start = now;
            self.frames = 0;
            self.reported = 0;
            self.work_total = Duration::ZERO;
            self.worst_work = Duration::ZERO;
            self.worst_gap = Duration::ZERO;
            self.worst_gpu = Duration::ZERO;
        }
    }
}

fn ms(d: Duration) -> String {
    format!("{:.2}ms", d.as_secs_f64() * 1000.0)
}

/// Measures how long the GPU spends on each frame's command buffer, with a
/// timestamp at its start and end. Results are read back asynchronously
/// through a small ring of buffers, so the figure lags a frame or two behind
/// and never stalls the GPU.
pub(crate) struct GpuTimer {
    query_set: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    slots: Vec<GpuSlot>,
    copied_slot: Option<usize>,
    period_ns: f32,
    /// GPU time of the most recently completed frame.
    pub last: Option<Duration>,
}

struct GpuSlot {
    buffer: wgpu::Buffer,
    /// 0: free, 1: waiting for the GPU, 2: ready to read.
    state: std::sync::Arc<std::sync::atomic::AtomicU8>,
}

const SLOT_FREE: u8 = 0;
const SLOT_PENDING: u8 = 1;
const SLOT_READY: u8 = 2;

impl GpuTimer {
    /// `None` when frame stats are off or the GPU has no timestamp queries.
    pub(crate) fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Option<Self> {
        if !stats_enabled() || !device.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            return None;
        }
        let query_set = device.create_query_set(&wgpu::QuerySetDescriptor {
            label: Some("Frame Stats Timestamps"),
            ty: wgpu::QueryType::Timestamp,
            count: 2,
        });
        let size = 2 * wgpu::QUERY_SIZE as u64;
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
            })
            .collect();
        Some(Self {
            query_set,
            resolve,
            slots,
            copied_slot: None,
            period_ns: queue.get_timestamp_period(),
            last: None,
        })
    }

    /// Writes the start timestamp: call first on the frame's encoder.
    pub(crate) fn begin(&self, encoder: &mut wgpu::CommandEncoder) {
        encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("Frame Stats Begin"),
            timestamp_writes: Some(wgpu::ComputePassTimestampWrites {
                query_set: &self.query_set,
                beginning_of_pass_write_index: Some(0),
                end_of_pass_write_index: None,
            }),
        });
    }

    /// Writes the end timestamp and copies both into a free readback slot:
    /// call last on the frame's encoder, before `finish`.
    pub(crate) fn end(&mut self, encoder: &mut wgpu::CommandEncoder) {
        encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("Frame Stats End"),
            timestamp_writes: Some(wgpu::ComputePassTimestampWrites {
                query_set: &self.query_set,
                beginning_of_pass_write_index: None,
                end_of_pass_write_index: Some(1),
            }),
        });
        encoder.resolve_query_set(&self.query_set, 0..2, &self.resolve, 0);
        self.copied_slot = self
            .slots
            .iter()
            .position(|s| s.state.load(std::sync::atomic::Ordering::Acquire) == SLOT_FREE);
        if let Some(i) = self.copied_slot {
            encoder.copy_buffer_to_buffer(&self.resolve, 0, &self.slots[i].buffer, 0, None);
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
            slot.buffer
                .map_async(wgpu::MapMode::Read, .., move |result| {
                    let next = if result.is_ok() {
                        SLOT_READY
                    } else {
                        SLOT_FREE
                    };
                    state.store(next, Ordering::Release);
                });
        }
        let _ = device.poll(wgpu::PollType::Poll);
        for slot in &self.slots {
            if slot.state.load(Ordering::Acquire) != SLOT_READY {
                continue;
            }
            if let Ok(view) = slot.buffer.get_mapped_range(..) {
                let start = u64::from_le_bytes(view[0..8].try_into().unwrap());
                let end = u64::from_le_bytes(view[8..16].try_into().unwrap());
                let ns = end.saturating_sub(start) as f64 * self.period_ns as f64;
                self.last = Some(Duration::from_nanos(ns as u64));
            }
            slot.buffer.unmap();
            slot.state.store(SLOT_FREE, Ordering::Release);
        }
    }
}

pub(crate) fn stats_enabled() -> bool {
    std::env::var("MTK_FRAME_STATS").is_ok_and(|v| v != "0")
}
