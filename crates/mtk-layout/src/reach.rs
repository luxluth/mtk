//! How far each subtree draws past the box of its root.
//!
//! Listing what to draw skips, in one test, a subtree that is out of view as a
//! whole. Distances from the box, not positions: they stay the same when a
//! subtree is moved, by a scroll for one.

use crate::{Computed, LayoutEngine, LayoutMode, NodeId, Overflow};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Reach {
    /// `[left, top, right, bottom]`, in pixels, never negative.
    outsets: [f32; 4],
    /// Something inside is transformed or escapes its clips: it can show
    /// anywhere, and the subtree is always gone through.
    anywhere: bool,
}

/// Whether the reaches hold. Measuring them costs more than it saves on one
/// list, so a layout does not: they are for the lists that follow without one,
/// while something scrolls or is animated.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum ReachState {
    /// Laid out since they were measured.
    #[default]
    Stale,
    /// Stale, and a list was made since the layout: the next one measures them.
    Wanted,
    Known,
}

impl Reach {
    /// Whether a subtree of root box `c` is out of `clip` as a whole.
    pub fn is_outside(&self, c: &Computed, clip: &crate::Rect) -> bool {
        // Past the rounding of the outsets.
        const SLACK: f32 = 1.0;
        let [l, t, r, b] = self.outsets.map(|v| v + SLACK);
        !self.anywhere
            && (c.x - l >= clip.x + clip.w
                || c.x + c.w + r <= clip.x
                || c.y - t >= clip.y + clip.h
                || c.y + c.h + b <= clip.y)
    }

    /// Takes in `other`. Returns whether that changed anything.
    fn grow(&mut self, other: &Reach) -> bool {
        let before = *self;
        for (a, b) in self.outsets.iter_mut().zip(other.outsets) {
            *a = a.max(b);
        }
        self.anywhere |= other.anywhere;
        *self != before
    }
}

impl LayoutEngine {
    /// Before a list is made: measures the reaches if it is worth it.
    pub(crate) fn ready_reaches(&mut self) {
        match self.reach_state {
            ReachState::Stale => self.reach_state = ReachState::Wanted,
            ReachState::Wanted => {
                self.measure_reaches();
                self.reach_state = ReachState::Known;
            }
            ReachState::Known => {}
        }
    }

    /// Works out the reach of every node laid out.
    fn measure_reaches(&mut self) {
        for i in 0..self.layout_order.len() {
            let node = self.layout_order[i];
            let own = self.own_reach(node);
            self.reaches.insert(node, own);
        }
        // Children come after their parent in this order.
        for i in (1..self.layout_order.len()).rev() {
            let node = self.layout_order[i];
            if let Some((parent, reach)) = self.reach_in_parent(node)
                && let Some(of_parent) = self.reaches.get_mut(parent)
            {
                of_parent.grow(&reach);
            }
        }
    }

    /// After a change to what `node` itself draws: takes it into the reach of
    /// the node and of those around it. A reach only shrinks at the next layout.
    pub(crate) fn grow_reach(&mut self, node: NodeId) {
        if self.reach_state != ReachState::Known {
            return;
        }
        let mut next = Some((node, self.own_reach(node)));
        while let Some((node, reach)) = next {
            // Without a reach, the node waits for its first layout.
            if !self.reaches.get_mut(node).is_some_and(|r| r.grow(&reach)) {
                return;
            }
            next = self.reach_in_parent(node);
        }
    }

    /// What `node` draws, its content aside.
    fn own_reach(&self, node: NodeId) -> Reach {
        let (Some(c), Some(comp)) = (self.constraints.get(node), self.computed.get(node)) else {
            return Reach::default();
        };
        let mut outsets = match self.ink.get(node) {
            Some(ink) => ink.outsets(comp.w, comp.h, &self.layout_units()),
            None => [0.0; 4],
        };
        if c.overflow == Overflow::Hidden {
            outsets = outsets.map(|v| v.max(c.overflow_clip_margin));
        }
        Reach {
            outsets,
            anywhere: c.unclipped || self.transforms.has(node),
        }
    }

    /// The parent of `node`, and what the subtree of `node` adds to its reach.
    fn reach_in_parent(&self, node: NodeId) -> Option<(NodeId, Reach)> {
        let parent = self.parent(node)?;
        let reach = self.reaches.get(node)?;
        if self.constraints.get(node)?.layout_mode == LayoutMode::None {
            return None;
        }
        let clips = self.constraints.get(parent)?.overflow.clips();
        let outsets = if clips {
            [0.0; 4]
        } else {
            let (c, p) = (self.computed.get(node)?, self.computed.get(parent)?);
            let [l, t, r, b] = reach.outsets;
            [
                p.x - c.x + l,
                p.y - c.y + t,
                c.x + c.w + r - (p.x + p.w),
                c.y + c.h + b - (p.y + p.h),
            ]
        };
        Some((
            parent,
            Reach {
                outsets,
                anywhere: reach.anywhere,
            },
        ))
    }
}
