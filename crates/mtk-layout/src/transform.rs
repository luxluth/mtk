//! 2D affine transforms for rendering and hit-testing.
//!
//! Transforms never affect layout, as in CSS: a node keeps its computed box,
//! and its transform only changes where that box is drawn and picked.

use crate::length::{Length, UnitContext};

use crate::Rect;

/// A 2D affine transform, mapping `(x, y)` to
/// `(a·x + c·y + e, b·x + d·y + f)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Affine {
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
    pub e: f32,
    pub f: f32,
}

impl Default for Affine {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Affine {
    pub const IDENTITY: Self = Self {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        e: 0.0,
        f: 0.0,
    };

    pub fn translate(x: f32, y: f32) -> Self {
        Self {
            e: x,
            f: y,
            ..Self::IDENTITY
        }
    }

    pub fn scale(x: f32, y: f32) -> Self {
        Self {
            a: x,
            d: y,
            ..Self::IDENTITY
        }
    }

    /// Clockwise rotation (y points down) by `radians`.
    pub fn rotate(radians: f32) -> Self {
        let (s, c) = radians.sin_cos();
        Self {
            a: c,
            b: s,
            c: -s,
            d: c,
            e: 0.0,
            f: 0.0,
        }
    }

    /// Skew by angles (in radians) along x and y, as CSS `skew()`.
    pub fn skew(x: f32, y: f32) -> Self {
        Self {
            a: 1.0,
            b: y.tan(),
            c: x.tan(),
            d: 1.0,
            e: 0.0,
            f: 0.0,
        }
    }

    /// `self` applied after `inner`: `self.mul(inner).apply(p) == self.apply(inner.apply(p))`.
    pub fn mul(&self, inner: &Self) -> Self {
        Self {
            a: self.a * inner.a + self.c * inner.b,
            b: self.b * inner.a + self.d * inner.b,
            c: self.a * inner.c + self.c * inner.d,
            d: self.b * inner.c + self.d * inner.d,
            e: self.a * inner.e + self.c * inner.f + self.e,
            f: self.b * inner.e + self.d * inner.f + self.f,
        }
    }

    /// The same transform about `(ox, oy)` instead of the origin.
    pub fn about(&self, ox: f32, oy: f32) -> Self {
        Self::translate(ox, oy)
            .mul(self)
            .mul(&Self::translate(-ox, -oy))
    }

    #[inline]
    pub fn apply(&self, x: f32, y: f32) -> (f32, f32) {
        (
            self.a * x + self.c * y + self.e,
            self.b * x + self.d * y + self.f,
        )
    }

    pub fn determinant(&self) -> f32 {
        self.a * self.d - self.b * self.c
    }

    /// The inverse, or `None` when the transform collapses the plane (a zero scale).
    pub fn inverse(&self) -> Option<Self> {
        let det = self.determinant();
        if det.abs() < 1e-12 {
            return None;
        }
        let inv = 1.0 / det;
        Some(Self {
            a: self.d * inv,
            b: -self.b * inv,
            c: -self.c * inv,
            d: self.a * inv,
            e: (self.c * self.f - self.d * self.e) * inv,
            f: (self.b * self.e - self.a * self.f) * inv,
        })
    }

    pub fn is_identity(&self) -> bool {
        *self == Self::IDENTITY
    }

    /// Whether the transform only moves things (no rotation, scale or skew).
    pub fn is_translation(&self) -> bool {
        self.a == 1.0 && self.b == 0.0 && self.c == 0.0 && self.d == 1.0
    }

    /// The same transform in a space scaled by `k` (logical to physical pixels):
    /// the linear part is unchanged, the translation scales.
    pub fn scaled_space(&self, k: f32) -> Self {
        Self {
            e: self.e * k,
            f: self.f * k,
            ..*self
        }
    }

    /// The axis-aligned box around `rect` once transformed.
    pub fn bounds(&self, rect: Rect) -> Rect {
        if self.is_translation() {
            return Rect {
                x: rect.x + self.e,
                y: rect.y + self.f,
                w: rect.w,
                h: rect.h,
            };
        }
        let corners = [
            self.apply(rect.x, rect.y),
            self.apply(rect.x + rect.w, rect.y),
            self.apply(rect.x, rect.y + rect.h),
            self.apply(rect.x + rect.w, rect.y + rect.h),
        ];
        let (mut x0, mut y0) = corners[0];
        let (mut x1, mut y1) = corners[0];
        for &(x, y) in &corners[1..] {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
        Rect {
            x: x0,
            y: y0,
            w: x1 - x0,
            h: y1 - y0,
        }
    }
}

/// A node's own transform: `matrix` applied about `origin`, then moved by
/// `translate`. Both are lengths resolved against the node's own box when it
/// is drawn, as in CSS: a percentage of `translate` or `origin` is one of the
/// box's width (x) or height (y), so `translate: [-50%, -50%]` centres a box
/// on its position, whatever its size.
#[derive(Clone, Debug, PartialEq)]
pub struct NodeTransform {
    /// Rotation, skew and scale (any affine), about `origin`.
    pub matrix: Affine,
    /// The offset applied after `matrix`, from the box's place.
    pub translate: [Length; 2],
    /// The point `matrix` pivots around, from the box's top-left corner.
    pub origin: [Length; 2],
}

impl NodeTransform {
    /// `matrix` about the box's centre, with no translation.
    pub fn new(matrix: Affine) -> Self {
        Self {
            matrix,
            translate: [Length::ZERO, Length::ZERO],
            origin: [Length::Percent(0.5), Length::Percent(0.5)],
        }
    }

    /// The same, pivoting around `(x, y)` from the box's top-left corner.
    pub fn origin(mut self, x: impl Into<Length>, y: impl Into<Length>) -> Self {
        self.origin = [x.into(), y.into()];
        self
    }

    /// The same, moved by `(x, y)`.
    pub fn translate(mut self, x: impl Into<Length>, y: impl Into<Length>) -> Self {
        self.translate = [x.into(), y.into()];
        self
    }

    /// The transform in layout space, for a box at `(x, y)` sized `w` × `h`.
    pub fn local(&self, x: f32, y: f32, w: f32, h: f32, units: &UnitContext) -> Affine {
        let ox = x + self.origin[0].resolve(w, units);
        let oy = y + self.origin[1].resolve(h, units);
        let tx = self.translate[0].resolve(w, units);
        let ty = self.translate[1].resolve(h, units);
        // Translations commute: moving after the pivoted matrix is the same
        // as a translation first in the matrix, as `Affine::about` keeps it.
        let pivoted = self.matrix.about(ox, oy);
        if tx == 0.0 && ty == 0.0 {
            pivoted
        } else {
            Affine::translate(tx, ty).mul(&pivoted)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: (f32, f32), b: (f32, f32)) -> bool {
        (a.0 - b.0).abs() < 1e-4 && (a.1 - b.1).abs() < 1e-4
    }

    #[test]
    fn rotation_is_clockwise_with_y_down() {
        let r = Affine::rotate(std::f32::consts::FRAC_PI_2);
        assert!(close(r.apply(1.0, 0.0), (0.0, 1.0)));
    }

    #[test]
    fn mul_applies_the_inner_transform_first() {
        let t = Affine::translate(10.0, 0.0).mul(&Affine::scale(2.0, 2.0));
        assert!(close(t.apply(1.0, 1.0), (12.0, 2.0)));
    }

    #[test]
    fn about_keeps_the_origin_fixed() {
        let r = Affine::rotate(1.0).about(50.0, 20.0);
        assert!(close(r.apply(50.0, 20.0), (50.0, 20.0)));
    }

    #[test]
    fn inverse_undoes_the_transform() {
        let t = Affine::translate(3.0, -7.0)
            .mul(&Affine::rotate(0.7))
            .mul(&Affine::skew(0.2, 0.1))
            .mul(&Affine::scale(1.5, 0.5));
        let back = t.inverse().unwrap().mul(&t);
        assert!(close(back.apply(13.0, -4.0), (13.0, -4.0)));
        assert!(Affine::scale(0.0, 1.0).inverse().is_none());
    }

    #[test]
    fn bounds_covers_a_rotated_box() {
        let r = Affine::rotate(std::f32::consts::FRAC_PI_4).about(50.0, 50.0);
        let b = r.bounds(Rect {
            x: 0.0,
            y: 0.0,
            w: 100.0,
            h: 100.0,
        });
        let half_diag = 50.0 * std::f32::consts::SQRT_2;
        assert!((b.w - 2.0 * half_diag).abs() < 1e-3);
        assert!((b.x - (50.0 - half_diag)).abs() < 1e-3);
    }
}
