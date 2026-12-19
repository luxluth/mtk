//! What a node paints outside its box.
//!
//! A shadow reaches past the box that casts it. Culling tests each node's box
//! grown by this ink, so a node just out of view still draws the shadow that
//! reaches into it. Picking keeps the plain box: ink is not hit.

use crate::length::{Length, UnitContext};

/// One outer shadow, in the box's own lengths: offsets refer to the box's
/// width and height, blur and spread to its shorter side, as in a CSS
/// `box-shadow`.
#[derive(Clone, Debug, PartialEq)]
pub struct InkShadow {
    pub offset: [Length; 2],
    pub blur_radius: Length,
    pub spread_radius: Length,
}

/// The ink a node paints outside its box: its outer shadows, and how far a
/// content blur spreads its drawing. Inset shadows stay inside the box and
/// are left out.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InkOverflow {
    pub shadows: Vec<InkShadow>,
    /// How far past its ink on every side a content blur spreads the node's
    /// drawing, in pixels (3 sigma).
    pub spread: f32,
}

impl InkOverflow {
    /// How far the ink reaches past a `w` × `h` box on each side, in pixels:
    /// `[left, top, right, bottom]`. A blurred shadow is taken to 3 sigma
    /// (sigma = blur / 2), past which it is invisible, as the renderer does.
    pub fn outsets(&self, w: f32, h: f32, units: &UnitContext) -> [f32; 4] {
        self.shadow_outsets(w, h, units)
            .map(|v| v + self.spread.max(0.0))
    }

    /// [`outsets`](Self::outsets) without the blur's spread: what the
    /// node draws past its box before it is blurred.
    pub fn shadow_outsets(&self, w: f32, h: f32, units: &UnitContext) -> [f32; 4] {
        let side = w.min(h).max(0.0);
        let mut out = [0.0f32; 4];
        for s in &self.shadows {
            let ox = s.offset[0].resolve(w, units);
            let oy = s.offset[1].resolve(h, units);
            let blur = s.blur_radius.resolve(side, units).max(0.0);
            let spread = s.spread_radius.resolve(side, units).max(0.0);
            let reach = spread + if blur > 0.0 { blur * 1.5 + 1.0 } else { 1.0 };
            out[0] = out[0].max(reach - ox);
            out[1] = out[1].max(reach - oy);
            out[2] = out[2].max(reach + ox);
            out[3] = out[3].max(reach + oy);
        }
        out.map(|v| v.max(0.0))
    }
}
