//! The size at which scaled text is rasterised.
//!
//! Glyphs drawn at one size and stretched to another are soft, so text is
//! rasterised at the size it has on the screen. While that size changes, a
//! new set of glyphs each frame would flood the atlas: until it stays the
//! same for a moment, the text uses the next of a few fixed sizes, reduced.
//! Reduced glyphs stay almost as sharp; enlarged ones do not.

use crate::Node;
use crate::layout::Affine;
use std::time::{Duration, Instant};

/// How long a scale must stay the same to be taken for final. Longer than
/// between two updates of a slow animation.
const SETTLE_DELAY: Duration = Duration::from_millis(100);

/// The largest font, in pixels, that text is enlarged to: past it, a few
/// letters would fill the atlas, and an edge is soft over few of their pixels.
const MAX_FONT_PX: f32 = 512.0;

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

/// The zoom of each text drawn, and of those that change, since when.
pub(super) struct TextZooms {
    pub settle_delay: Duration,
    /// When the frame being prepared started.
    now: Instant,
    frame: u64,
    nodes: foldhash::HashMap<Node, (f32, u64)>,
    /// When the zoom of a text not yet rasterised at its final size changed.
    settling: foldhash::HashMap<Node, Instant>,
    /// The texts this frame rasterised at their final size, having drawn them
    /// at another: they look different where nothing else changed.
    settled: Vec<Node>,
}

impl TextZooms {
    pub fn new() -> Self {
        Self {
            settle_delay: SETTLE_DELAY,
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

    /// Forgets the texts this frame did not go through.
    pub fn retain_seen(&mut self) {
        let (nodes, frame) = (&mut self.nodes, self.frame);
        nodes.retain(|_, (_, seen)| *seen == frame);
        self.settling.retain(|node, _| nodes.contains_key(node));
    }

    /// When a text must be drawn again though nothing changed.
    pub fn settle_at(&self) -> Option<Instant> {
        self.settling.values().min().map(|t| *t + self.settle_delay)
    }

    /// Whether `node` waits to be rasterised at its final size, and can be.
    pub fn is_due(&self, node: Node) -> bool {
        self.settling
            .get(&node)
            .is_some_and(|t| self.has_settled(*t))
    }

    /// A change of this very frame never has: what is prepared twice in a
    /// frame comes out the same.
    fn has_settled(&self, changed: Instant) -> bool {
        changed != self.now && self.now - changed >= self.settle_delay
    }

    /// How many times larger than laid out to rasterise `node`, whose largest
    /// font is `font_px` pixels and which `world` transforms.
    pub fn raster_zoom(&mut self, node: Node, world: &Affine, font_px: impl Fn() -> f32) -> f32 {
        let mut zoom = zoom_of(world);
        match self.nodes.get_mut(&node) {
            Some((last, seen)) => {
                *seen = self.frame;
                if same(zoom, *last) {
                    zoom = *last;
                } else {
                    *last = zoom;
                    self.settling.insert(node, self.now);
                }
            }
            // One that appears is not taken for one that moves.
            None => {
                self.nodes.insert(node, (zoom, self.frame));
            }
        }

        let most = if zoom > 1.0 {
            (MAX_FONT_PX / font_px().max(1.0)).max(1.0)
        } else {
            1.0
        };
        let settled = zoom.min(most);
        let Some(&changed) = self.settling.get(&node) else {
            return settled;
        };
        let step = step_above(zoom).min(most);
        if self.has_settled(changed) || same(step, settled) {
            self.settling.remove(&node);
            if !same(step, settled) {
                self.settled.push(node);
            }
            return settled;
        }
        step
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
        let mut zooms = TextZooms::new();
        zooms.settle_delay = Duration::from_secs(3600);
        let at = |zooms: &mut TextZooms, s: f32| {
            zooms.begin_frame();
            zooms.raster_zoom(node, &Affine::scale(s, s), || 16.0)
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

        // A huge text stops at the largest size, with nothing to wait for.
        assert_eq!(at(&mut zooms, 100.0), 32.0);
        assert_eq!(zooms.settle_at(), None);
    }
}
