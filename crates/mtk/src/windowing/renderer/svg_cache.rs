use super::svg_textures::SvgRaster;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use winit::window::Window;

/// A request dispatched to background worker threads to rasterize an SVG.
pub struct SvgRasterRequest {
    pub svg_data: crate::image::SvgData,
    pub raster: SvgRaster,
}

impl SvgRasterRequest {
    pub fn rasterize(self) -> SvgRasterResponse {
        let SvgRaster {
            laid_out,
            size,
            fit,
            ..
        } = self.raster;
        SvgRasterResponse {
            raster: self.raster,
            pixmap: self.svg_data.render_enlarged(laid_out, size, fit),
        }
    }
}

/// A completed SVG rasterization result ready for GPU texture upload.
pub struct SvgRasterResponse {
    pub raster: SvgRaster,
    pub pixmap: Option<resvg::tiny_skia::Pixmap>,
}

struct SvgPoolShared {
    queue: HashMap<SvgRaster, SvgRasterRequest>,
    shutdown: bool,
    response_tx: Sender<SvgRasterResponse>,
    pending_responses: Arc<AtomicUsize>,
    window: Arc<dyn Window>,
}

/// Background thread pool for non-blocking asynchronous SVG rasterization.
pub struct SvgRasterPool {
    shared: Arc<(Mutex<SvgPoolShared>, Condvar)>,
    response_rx: Receiver<SvgRasterResponse>,
    pending_responses: Arc<AtomicUsize>,
    threads: Vec<thread::JoinHandle<()>>,
}

fn worker_loop(shared: Arc<(Mutex<SvgPoolShared>, Condvar)>) {
    loop {
        let (request, response_tx, pending_responses, window) = {
            let (lock, cvar) = &*shared;
            let mut guard = lock.lock().unwrap();
            while guard.queue.is_empty() && !guard.shutdown {
                guard = cvar.wait(guard).unwrap();
            }
            if guard.shutdown && guard.queue.is_empty() {
                break;
            }
            let key = match guard.queue.keys().next().copied() {
                Some(k) => k,
                None => continue,
            };
            let req = guard.queue.remove(&key).unwrap();
            let response_tx = guard.response_tx.clone();
            let pending_responses = Arc::clone(&guard.pending_responses);
            let window = Arc::clone(&guard.window);
            (req, response_tx, pending_responses, window)
        };

        let response = request.rasterize();

        if response_tx.send(response).is_ok() {
            pending_responses.fetch_add(1, Ordering::Release);
            window.request_redraw();
        }
    }
}

impl SvgRasterPool {
    /// Creates a new background worker pool bounded to CPU parallelism.
    pub fn new(window: Arc<dyn Window>) -> Self {
        let (response_tx, response_rx) = channel();
        let pending_responses = Arc::new(AtomicUsize::new(0));
        let num_threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(2)
            .clamp(1, 4);

        let shared = Arc::new((
            Mutex::new(SvgPoolShared {
                queue: HashMap::new(),
                shutdown: false,
                response_tx,
                pending_responses: Arc::clone(&pending_responses),
                window,
            }),
            Condvar::new(),
        ));

        let mut threads = Vec::with_capacity(num_threads);
        for i in 0..num_threads {
            let shared_clone = Arc::clone(&shared);
            let handle = thread::Builder::new()
                .name(format!("mtk-svg-raster-{i}"))
                .spawn(move || worker_loop(shared_clone))
                .expect("Failed to spawn SVG raster worker thread");
            threads.push(handle);
        }

        Self {
            shared,
            response_rx,
            pending_responses,
            threads,
        }
    }

    /// Schedules rasterization requests, and drops those not yet started that
    /// are no longer `wanted`.
    pub fn schedule(
        &self,
        requests: impl Iterator<Item = SvgRasterRequest>,
        wanted: &HashSet<SvgRaster>,
    ) {
        let (lock, cvar) = &*self.shared;
        let mut guard = lock.lock().unwrap();
        guard.queue.retain(|raster, _| wanted.contains(raster));
        guard.queue.extend(requests.map(|r| (r.raster, r)));
        cvar.notify_all();
    }

    /// Tries to receive completed rasterization responses without blocking.
    pub fn try_recv(&self) -> Option<SvgRasterResponse> {
        let res = self.response_rx.try_recv().ok()?;
        self.pending_responses.fetch_sub(1, Ordering::AcqRel);
        Some(res)
    }

    /// Returns `true` if any completed rasterization response is waiting in the channel.
    pub fn has_pending_responses(&self) -> bool {
        self.pending_responses.load(Ordering::Acquire) > 0
    }
}

impl Drop for SvgRasterPool {
    fn drop(&mut self) {
        {
            let (lock, cvar) = &*self.shared;
            let mut guard = lock.lock().unwrap();
            guard.shutdown = true;
            guard.queue.clear();
            cvar.notify_all();
        }
        for handle in self.threads.drain(..) {
            let _ = handle.join();
        }
    }
}
