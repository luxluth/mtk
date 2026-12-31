//! The size at which scaled text and SVGs are rasterised.
//!
//! What is drawn at one size and stretched to another is soft, so they are
//! rasterised at the size they have on the screen, once that size stays the
//! same for a moment: until then, a new raster each frame would cost too much
//! (see [`WhileChanging`]).

use crate::Node;
use crate::layout::Affine;
use std::time::{Duration, Instant};

/// How long a scale must stay the same to be taken for final. Longer than
/// between two updates of a slow animation.
const SETTLE_DELAY: Duration = Duration::from_millis(100);

/// What something is rasterised at while its scale changes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum WhileChanging {
    /// The next of a few fixed sizes, reduced: that stays almost as sharp,
    /// unlike enlarging. For glyphs, which are small and shared.
    Step,
    /// What it already was, or its own size if that is larger. For what takes
    /// a texture of its own.
    Keep,
}

/// What is known of something drawn.
struct Seen {
    zoom: f32,
    /// The last frame that went through it.
    frame: u64,
    /// What it was last rasterised at.
    raster: f32,
}

/// How many times larger than laid out `world` draws things, along the axis it
/// enlarges most.
fn zoom_of(world: &Affine) -> f32 {
    let zoom = world.a.hypot(world.b).max(world.c.hypot(world.d));
    if !zoom.is_finite() || same(zoom, 1.0) {
        return 1.0;
    }
    zoom.max(1.0 / 64.0)
}

/// Whether two zooms are the same but for rounding, as in a rotation.
fn same(a: f32, b: f32) -> bool {
    (a - b).abs() <= 1e-5 * b
}

/// The fixed size at or above `zoom`: the powers of √2, 1 among them.
fn step_above(zoom: f32) -> f32 {
    let step = (zoom.log2() * 2.0 - 1e-3).ceil();
    (step * 0.5).exp2()
}

/// The zoom of each node drawn, and of those that change, since when.
pub(super) struct RasterZooms {
    pub settle_delay: Duration,
    while_changing: WhileChanging,
    /// When the frame being prepared started.
    now: Instant,
    frame: u64,
    nodes: foldhash::HashMap<Node, Seen>,
    /// When the zoom of a node not yet rasterised at its final size changed.
    settling: foldhash::HashMap<Node, Instant>,
    /// The nodes this frame rasterised at their final size, having drawn them
    /// at another: they look different where nothing else changed.
    settled: Vec<Node>,
}

impl RasterZooms {
    pub fn new(while_changing: WhileChanging) -> Self {
        Self {
            settle_delay: SETTLE_DELAY,
            while_changing,
            now: Instant::now(),
            frame: 0,
            nodes: Default::default(),
            settling: Default::default(),
            settled: Vec::new(),
        }
    }

    pub fn begin_frame(&mut self) {
        self.now = Instant::now();
        self.frame += 1;
        self.settled.clear();
    }

    pub fn take_settled(&mut self) -> Vec<Node> {
        std::mem::take(&mut self.settled)
    }

    /// Forgets the nodes this frame did not go through.
    pub fn retain_seen(&mut self) {
        let (nodes, frame) = (&mut self.nodes, self.frame);
        nodes.retain(|_, seen| seen.frame == frame);
        self.settling.retain(|node, _| nodes.contains_key(node));
    }

    /// When a node must be drawn again though nothing changed.
    pub fn settle_at(&self) -> Option<Instant> {
        self.settling.values().min().map(|t| *t + self.settle_delay)
    }

    /// Whether `node` waits to be rasterised at its final size, and can be. A
    /// change of this very frame never can: what is prepared twice in a frame
    /// comes out the same.
    pub fn is_due(&self, node: Node) -> bool {
        self.settling
            .get(&node)
            .is_some_and(|t| *t != self.now && self.now - *t >= self.settle_delay)
    }

    /// How many times larger than laid out to rasterise `node`, which `world`
    /// transforms, up to `most` times.
    pub fn raster_zoom(&mut self, node: Node, world: &Affine, most: impl Fn() -> f32) -> f32 {
        let keeps = self.while_changing == WhileChanging::Keep;
        let mut zoom = zoom_of(world);
        let mut is_due = self.is_due(node);
        let seen = self.nodes.entry(node).or_insert_with(|| {
            // One that appears is not taken for one that changes. But one that
            // grows in from nothing must not keep what it started with.
            if keeps && zoom < 1.0 {
                self.settling.insert(node, self.now);
            }
            Seen {
                zoom,
                frame: 0,
                raster: zoom,
            }
        });
        seen.frame = self.frame;
        if same(zoom, seen.zoom) {
            zoom = seen.zoom;
        } else {
            seen.zoom = zoom;
            self.settling.insert(node, self.now);
            is_due = false;
        }

        let limit = |zoom: f32| {
            if zoom > 1.0 {
                zoom.min(most().max(1.0))
            } else {
                zoom
            }
        };
        let settled = limit(zoom);
        let mut raster = settled;
        if self.settling.contains_key(&node) {
            let interim = limit(match self.while_changing {
                WhileChanging::Step => step_above(zoom),
                WhileChanging::Keep => seen.raster.max(1.0),
            });
            // Few pass through their own size: one there has arrived.
            let arrived = keeps && zoom == 1.0;
            if same(interim, settled) || arrived || is_due {
                self.settling.remove(&node);
                if !same(interim, settled) {
                    self.settled.push(node);
                }
            } else {
                raster = interim;
            }
        }
        seen.raster = raster;
        raster
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_steps_are_at_or_above_the_zoom() {
        for (zoom, step) in [(1.0, 1.0), (0.95, 1.0), (1.05, 2f32.sqrt()), (2.0, 2.0)] {
            assert!((step_above(zoom) - step).abs() < 1e-5, "{zoom}");
        }
        for i in 1..400 {
            let zoom = i as f32 * 0.02;
            let ratio = step_above(zoom) / zoom;
            assert!((0.999..1.415).contains(&ratio), "{zoom}: {ratio}");
        }
    }

    #[test]
    fn test_a_rotation_does_not_zoom() {
        for i in 0..360 {
            let turn = Affine::rotate((i as f32).to_radians());
            assert_eq!(zoom_of(&turn), 1.0, "{i} degrees");
        }
    }

    #[test]
    fn test_a_zoom_uses_steps_until_it_settles() {
        let mut ctx = crate::Context::new();
        let node = ctx.create_node();
        let mut zooms = RasterZooms::new(WhileChanging::Step);
        zooms.settle_delay = Duration::from_secs(3600);
        let at = |zooms: &mut RasterZooms, s: f32| {
            zooms.begin_frame();
            zooms.raster_zoom(node, &Affine::scale(s, s), || 32.0)
        };
        assert_eq!(at(&mut zooms, 1.3), 1.3, "one that appears is final");
        assert_eq!(zooms.settle_at(), None);
        let sizes: std::collections::HashSet<u32> = (0..100)
            .map(|i| at(&mut zooms, 1.0 + i as f32 * 0.01).to_bits())
            .collect();
        assert_eq!(sizes.len(), 3, "1, √2 and 2");
        assert!(zooms.settle_at().is_some());

        zooms.settle_delay = Duration::ZERO;
        assert_eq!(at(&mut zooms, 1.99), 1.99);
        assert_eq!(zooms.take_settled(), [node]);
        assert_eq!(zooms.settle_at(), None);

        // An enormous one stops at the largest size, with nothing to wait for.
        assert_eq!(at(&mut zooms, 100.0), 32.0);
        assert_eq!(zooms.settle_at(), None);
    }

    #[test]
    fn test_what_keeps_its_raster_changes_it_once() {
        let mut ctx = crate::Context::new();
        let node = ctx.create_node();
        let mut zooms = RasterZooms::new(WhileChanging::Keep);
        let at = |zooms: &mut RasterZooms, s: f32, settles: bool| {
            zooms.settle_delay = Duration::from_secs(if settles { 0 } else { 3600 });
            zooms.begin_frame();
            zooms.raster_zoom(node, &Affine::scale(s, s), || 4.0)
        };
        // Growing in from nothing, it is drawn at its own size from the start.
        for s in [0.0, 0.3, 0.9, 1.0, 1.5, 2.0] {
            assert_eq!(at(&mut zooms, s, false), 1.0, "{s}");
        }
        assert_eq!(at(&mut zooms, 2.0, true), 2.0);
        assert_eq!(at(&mut zooms, 1.5, false), 2.0);
        assert_eq!(at(&mut zooms, 1.0, false), 1.0, "back: at once");
        assert_eq!(zooms.settle_at(), None);
        at(&mut zooms, 0.25, false);
        assert_eq!(at(&mut zooms, 0.25, true), 0.25);
        assert_eq!(at(&mut zooms, 0.5, false), 1.0, "never enlarged from less");
        at(&mut zooms, 9.0, false);
        assert_eq!(at(&mut zooms, 9.0, true), 4.0, "the most");
    }
}
