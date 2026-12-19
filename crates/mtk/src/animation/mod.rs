//! Animation curves, spring physics, interpolations, and keyframe sequences.

use crate::Vector2;
use crate::colors::{Background, Color};
use crate::effects::{BoxShadow, Effects, Radius};
use crate::style::{Edges, Length, LengthEdges, PositionStrategy, ScrollbarStyle, Size, Style};

pub mod keyframes;
pub mod math;

pub use keyframes::{Keyframe, Keyframes, Repeat};

/// Spring physics configuration (mass, stiffness, dampening).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spring {
    /// Mass of the animated object (higher = more inertia/weight).
    pub mass: f64,
    /// Spring stiffness (higher = faster snap).
    pub stiffness: f64,
    /// Damping ratio (lower = more oscillations/bounce, higher = less overshoot).
    pub dampening: f64,
}

impl Spring {
    /// Creates a custom spring configuration.
    pub const fn new(mass: f64, stiffness: f64, dampening: f64) -> Self {
        Self {
            mass,
            stiffness,
            dampening,
        }
    }

    /// Gentle, smooth spring with minimal overshoot.
    pub const fn gentle() -> Self {
        Self::new(1.0, 120.0, 14.0)
    }

    /// Playful, bouncy spring with noticeable oscillations.
    pub const fn bouncy() -> Self {
        Self::new(1.0, 180.0, 12.0)
    }

    /// Responsive, stiff spring with rapid settling time.
    pub const fn stiff() -> Self {
        Self::new(1.0, 300.0, 26.0)
    }

    /// Slow, cinematic spring with prolonged ease.
    pub const fn slow() -> Self {
        Self::new(1.0, 80.0, 18.0)
    }

    /// How long the free spring takes to settle, in seconds: the time after
    /// which it stays within [`Spring::SETTLE_TOLERANCE`] of its target.
    ///
    /// [`AnimatedValue::spring_to`] plays the spring over this time, at its
    /// natural pace.
    pub fn settle_time(&self) -> f64 {
        if self.mass <= 0.0 || self.stiffness <= 0.0 {
            return 0.0;
        }
        let w0 = (self.stiffness / self.mass).sqrt();
        // An undamped spring never settles: bound its zeta to keep the
        // time finite.
        let zeta = (self.dampening / (2.0 * (self.mass * self.stiffness).sqrt())).max(0.05);
        if zeta < 1.0 {
            // The oscillation stays under the envelope
            // e^(-zeta w0 t) / sqrt(1 - zeta^2).
            (1.0 / (Self::SETTLE_TOLERANCE * (1.0 - zeta * zeta).sqrt())).ln() / (zeta * w0)
        } else {
            // e^(-x) (1 + x) = SETTLE_TOLERANCE, with x = w0 t.
            CRITICAL_SETTLE_X / w0
        }
    }

    /// How close to its target a settled spring stays (0.1 %).
    pub const SETTLE_TOLERANCE: f64 = 1e-3;

    /// The spring's position (0 at rest, 1 at the target) after `t` seconds.
    fn position(&self, t: f64) -> f64 {
        let w0 = (self.stiffness / self.mass).sqrt();
        let zeta = self.dampening / (2.0 * (self.mass * self.stiffness).sqrt());
        if zeta < 1.0 {
            let wd = w0 * (1.0 - zeta * zeta).sqrt();
            let a = zeta * w0 / wd;
            1.0 - (-zeta * w0 * t).exp() * ((wd * t).cos() + a * (wd * t).sin())
        } else {
            1.0 - (-w0 * t).exp() * (1.0 + w0 * t)
        }
    }
}

/// The root of e^(-x) (1 + x) = [`Spring::SETTLE_TOLERANCE`]: where a
/// critically damped spring settles, in units of 1 / w0.
const CRITICAL_SETTLE_X: f64 = 9.233_413_476_451_586;

impl Default for Spring {
    fn default() -> Self {
        Self::gentle()
    }
}

/// Easing curves and physics solvers for transitions and keyframes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Curve {
    /// Cubic Bezier curve defined by control points `p1` and `p2`.
    Bezier { p1: Vector2, p2: Vector2 },
    /// Harmonic spring oscillator physics curve, stretched to the
    /// animation's duration: the spring settles exactly at its end. Mass,
    /// stiffness and dampening set the motion's shape (how much it
    /// overshoots and rings), the duration sets its pace.
    Spring {
        mass: f64,
        stiffness: f64,
        dampening: f64,
    },
}

impl Curve {
    /// Standard ease-out curve.
    pub fn ease_out() -> Self {
        Self::Bezier {
            p1: (0.0, 0.0).into(),
            p2: (0.2, 1.0).into(),
        }
    }

    /// Standard ease-in curve.
    pub fn ease_in() -> Self {
        Self::Bezier {
            p1: (0.42, 0.0).into(),
            p2: (1.0, 1.0).into(),
        }
    }

    /// Standard symmetric ease-in-out curve.
    pub fn ease_in_out() -> Self {
        Self::Bezier {
            p1: (0.42, 0.0).into(),
            p2: (0.58, 1.0).into(),
        }
    }

    /// Bouncy curve with pleasant overshoot.
    pub fn bouncy() -> Self {
        Self::Bezier {
            p1: (0.05, 0.9).into(),
            p2: (0.1, 1.05).into(),
        }
    }

    /// Constant-speed linear progression.
    pub fn linear() -> Self {
        Self::Bezier {
            p1: (0.0, 0.0).into(),
            p2: (1.0, 1.0).into(),
        }
    }

    /// Harmonic spring curve based on a [`Spring`] configuration, played
    /// over the animation's duration (see [`Curve::Spring`]). To play a
    /// spring at its natural pace, give it [`Spring::settle_time`] as its
    /// duration, as [`AnimatedValue::spring_to`] does.
    pub fn spring(spring: Spring) -> Self {
        Self::Spring {
            mass: spring.mass,
            stiffness: spring.stiffness,
            dampening: spring.dampening,
        }
    }

    /// Evaluates curve progress `[0.0, 1.0]` at normalized time `time` (`0.0` to `1.0`).
    pub fn eval(&self, time: f64) -> f64 {
        let time = time.clamp(0.0, 1.0);

        match self {
            Curve::Bezier { p1, p2 } => {
                let t = math::solve_curve_t(time, p1.x as f64, p2.x as f64);
                math::sample_curve_y(t, p1.y as f64, p2.y as f64)
            }
            Curve::Spring {
                mass,
                stiffness,
                dampening,
            } => {
                let spring = Spring::new(*mass, *stiffness, *dampening);
                let settle = spring.settle_time();
                if settle <= 0.0 {
                    return 1.0;
                }
                // Spring time runs from 0 to its settle time over [0, 1];
                // the leftover (under the tolerance) fades in linearly so the
                // curve ends exactly at 1, with no snap.
                spring.position(time * settle) + (1.0 - spring.position(settle)) * time
            }
        }
    }
}

/// Trait implemented by types that support smooth mathematical interpolation across transitions.
pub trait Animatable: Clone {
    /// Linearly or mathematically interpolates between `start` and `end` at progress `t` (`0.0` to `1.0`).
    fn interpolate(start: &Self, end: &Self, t: f64) -> Self;

    /// Returns `true` if this value has settled at or reached `target`.
    fn is_finished(&self, target: &Self) -> bool;
}

impl Animatable for f64 {
    fn interpolate(start: &Self, end: &Self, t: f64) -> Self {
        *start + (*end - *start) * t
    }
    fn is_finished(&self, target: &Self) -> bool {
        (*self - *target).abs() < 1e-5
    }
}

impl Animatable for f32 {
    fn interpolate(start: &Self, end: &Self, t: f64) -> Self {
        *start + (*end - *start) * (t as f32)
    }
    fn is_finished(&self, target: &Self) -> bool {
        (*self - *target).abs() < 1e-5
    }
}

impl Animatable for i32 {
    fn interpolate(start: &Self, end: &Self, t: f64) -> Self {
        (*start as f64 + (*end - *start) as f64 * t).round() as i32
    }
    fn is_finished(&self, target: &Self) -> bool {
        self == target
    }
}

impl Animatable for u32 {
    fn interpolate(start: &Self, end: &Self, t: f64) -> Self {
        (*start as f64 + (*end as f64 - *start as f64) * t).round() as u32
    }
    fn is_finished(&self, target: &Self) -> bool {
        self == target
    }
}

impl Animatable for Color {
    fn interpolate(start: &Self, end: &Self, t: f64) -> Self {
        start.lerp(end, t)
    }
    fn is_finished(&self, target: &Self) -> bool {
        self == target
    }
}

impl Animatable for Background {
    fn interpolate(start: &Self, end: &Self, t: f64) -> Self {
        match (start, end) {
            (Background::Color(c1), Background::Color(c2)) => Background::Color(c1.lerp(c2, t)),
            (Background::Linear(l1), Background::Linear(l2)) => {
                let angle = l1.angle + (l2.angle - l1.angle) * (t as f32);
                let mut stops = Vec::new();
                let len = l1.stops.len().min(l2.stops.len());
                for i in 0..len {
                    let s1 = &l1.stops[i];
                    let s2 = &l2.stops[i];
                    stops.push(crate::colors::ColorStop {
                        position: s1.position + (s2.position - s1.position) * (t as f32),
                        color: s1.color.lerp(&s2.color, t),
                    });
                }
                Background::Linear(crate::colors::LinearGradient { angle, stops })
            }
            (Background::Radial(r1), Background::Radial(r2)) => {
                let center = (
                    r1.center.0 + (r2.center.0 - r1.center.0) * (t as f32),
                    r1.center.1 + (r2.center.1 - r1.center.1) * (t as f32),
                );
                let radius = r1.radius + (r2.radius - r1.radius) * (t as f32);
                let mut stops = Vec::new();
                let len = r1.stops.len().min(r2.stops.len());
                for i in 0..len {
                    let s1 = &r1.stops[i];
                    let s2 = &r2.stops[i];
                    stops.push(crate::colors::ColorStop {
                        position: s1.position + (s2.position - s1.position) * (t as f32),
                        color: s1.color.lerp(&s2.color, t),
                    });
                }
                Background::Radial(crate::colors::RadialGradient {
                    center,
                    radius,
                    stops,
                })
            }
            _ => {
                if t >= 0.5 {
                    end.clone()
                } else {
                    start.clone()
                }
            }
        }
    }

    fn is_finished(&self, target: &Self) -> bool {
        self == target
    }
}

impl Animatable for Vector2 {
    fn interpolate(start: &Self, end: &Self, t: f64) -> Self {
        let t_f = t as f32;
        Vector2 {
            x: start.x + (end.x - start.x) * t_f,
            y: start.y + (end.y - start.y) * t_f,
        }
    }
    fn is_finished(&self, target: &Self) -> bool {
        (self.x - target.x).abs() < 1e-4 && (self.y - target.y).abs() < 1e-4
    }
}

impl Animatable for Edges {
    fn interpolate(start: &Self, end: &Self, t: f64) -> Self {
        let t_f = t as f32;
        Edges {
            top: start.top + (end.top - start.top) * t_f,
            right: start.right + (end.right - start.right) * t_f,
            bottom: start.bottom + (end.bottom - start.bottom) * t_f,
            left: start.left + (end.left - start.left) * t_f,
        }
    }
    fn is_finished(&self, target: &Self) -> bool {
        (self.top - target.top).abs() < 1e-4
            && (self.right - target.right).abs() < 1e-4
            && (self.bottom - target.bottom).abs() < 1e-4
            && (self.left - target.left).abs() < 1e-4
    }
}

/// Lengths blend in any units: in the same unit directly, otherwise through
/// a `calc()` (as CSS does): `10px` to `50%` passes through
/// `calc(10px * 0.5 + 50% * 0.5)`. `Auto` can't blend, so it switches
/// halfway through.
impl Animatable for Length {
    fn interpolate(start: &Self, end: &Self, t: f64) -> Self {
        if t <= 0.0 {
            return start.clone();
        }
        if t >= 1.0 {
            return end.clone();
        }
        if let Some((a, b, unit)) = same_unit(start, end) {
            return unit(a + (b - a) * t as f32);
        }
        if start.is_auto() || end.is_auto() {
            return if t >= 0.5 { end.clone() } else { start.clone() };
        }
        let t = t as f32;
        (start.clone() * (1.0 - t) + end.clone() * t).into()
    }
    fn is_finished(&self, target: &Self) -> bool {
        match same_unit(self, target) {
            Some((a, b, _)) => (a - b).abs() < 1e-4,
            None => self == target,
        }
    }
}

/// Absolute insets move from one value to the other when both boxes are
/// absolute and set the same sides (`left` and `top` on both, say). Any
/// other change (in or out of flow, or a side set on one end only) jumps
/// to the end value, since there is no in-between place to give.
impl Animatable for PositionStrategy {
    fn interpolate(start: &Self, end: &Self, t: f64) -> Self {
        match (start, end) {
            (
                PositionStrategy::Absolute {
                    top: t0,
                    left: l0,
                    bottom: b0,
                    right: r0,
                },
                PositionStrategy::Absolute {
                    top: t1,
                    left: l1,
                    bottom: b1,
                    right: r1,
                },
            ) if [(t0, t1), (l0, l1), (b0, b1), (r0, r1)]
                .iter()
                .all(|(a, b)| a.is_auto() == b.is_auto()) =>
            {
                PositionStrategy::Absolute {
                    top: Length::interpolate(t0, t1, t),
                    left: Length::interpolate(l0, l1, t),
                    bottom: Length::interpolate(b0, b1, t),
                    right: Length::interpolate(r0, r1, t),
                }
            }
            _ => end.clone(),
        }
    }
    fn is_finished(&self, target: &Self) -> bool {
        match (self, target) {
            (
                PositionStrategy::Absolute {
                    top: t0,
                    left: l0,
                    bottom: b0,
                    right: r0,
                },
                PositionStrategy::Absolute {
                    top: t1,
                    left: l1,
                    bottom: b1,
                    right: r1,
                },
            ) => {
                t0.is_finished(t1) && l0.is_finished(l1) && b0.is_finished(b1) && r0.is_finished(r1)
            }
            _ => self == target,
        }
    }
}

/// The values of two lengths in the same single unit, and that unit.
fn same_unit(a: &Length, b: &Length) -> Option<(f32, f32, fn(f32) -> Length)> {
    use crate::style::LengthKind as K;
    Some(match (a.kind(), b.kind()) {
        (K::Px(a), K::Px(b)) => (a, b, Length::Px),
        (K::Percent(a), K::Percent(b)) => (a, b, Length::Percent),
        (K::Vw(a), K::Vw(b)) => (a, b, Length::Vw),
        (K::Vh(a), K::Vh(b)) => (a, b, Length::Vh),
        (K::Vmin(a), K::Vmin(b)) => (a, b, Length::Vmin),
        (K::Vmax(a), K::Vmax(b)) => (a, b, Length::Vmax),
        (K::Rem(a), K::Rem(b)) => (a, b, Length::Rem),
        _ => return None,
    })
}

impl Animatable for LengthEdges {
    fn interpolate(start: &Self, end: &Self, t: f64) -> Self {
        LengthEdges {
            top: Length::interpolate(&start.top, &end.top, t),
            right: Length::interpolate(&start.right, &end.right, t),
            bottom: Length::interpolate(&start.bottom, &end.bottom, t),
            left: Length::interpolate(&start.left, &end.left, t),
        }
    }
    fn is_finished(&self, target: &Self) -> bool {
        self.top.is_finished(&target.top)
            && self.right.is_finished(&target.right)
            && self.bottom.is_finished(&target.bottom)
            && self.left.is_finished(&target.left)
    }
}

impl Animatable for Radius {
    fn interpolate(start: &Self, end: &Self, t: f64) -> Self {
        // Corner by corner, as lengths: mixed units blend through a calc.
        Radius {
            tl: Length::interpolate(&start.tl, &end.tl, t),
            tr: Length::interpolate(&start.tr, &end.tr, t),
            bl: Length::interpolate(&start.bl, &end.bl, t),
            br: Length::interpolate(&start.br, &end.br, t),
        }
    }
    fn is_finished(&self, target: &Self) -> bool {
        self.tl.is_finished(&target.tl)
            && self.tr.is_finished(&target.tr)
            && self.bl.is_finished(&target.bl)
            && self.br.is_finished(&target.br)
    }
}

impl Animatable for BoxShadow {
    fn interpolate(start: &Self, end: &Self, t: f64) -> Self {
        BoxShadow {
            color: Color::interpolate(&start.color, &end.color, t),
            offset: [
                Length::interpolate(&start.offset[0], &end.offset[0], t),
                Length::interpolate(&start.offset[1], &end.offset[1], t),
            ],
            blur_radius: Length::interpolate(&start.blur_radius, &end.blur_radius, t),
            spread_radius: Length::interpolate(&start.spread_radius, &end.spread_radius, t),
            inset: if t >= 0.5 { end.inset } else { start.inset },
        }
    }
    fn is_finished(&self, target: &Self) -> bool {
        self.color.is_finished(&target.color)
            && self.offset[0].is_finished(&target.offset[0])
            && self.offset[1].is_finished(&target.offset[1])
            && self.blur_radius.is_finished(&target.blur_radius)
            && self.spread_radius.is_finished(&target.spread_radius)
            && self.inset == target.inset
    }
}

impl Animatable for Size {
    fn interpolate(start: &Self, end: &Self, t: f64) -> Self {
        let t_f = t as f32;
        match (start.length(), end.length()) {
            (Some(s), Some(e)) => Size::Length(Length::interpolate(s, e, t_f as f64)),
            _ => end.clone(),
        }
    }
    fn is_finished(&self, target: &Self) -> bool {
        self == target
    }
}

impl Animatable for Effects {
    fn interpolate(start: &Self, end: &Self, t: f64) -> Self {
        let t_f = t as f32;
        Effects {
            background: Background::interpolate(&start.background, &end.background, t),
            background_clip: if t >= 0.5 {
                end.background_clip
            } else {
                start.background_clip
            },
            border: crate::effects::Border {
                color: Color::interpolate(&start.border.color, &end.border.color, t),
                radius: Radius::interpolate(&start.border.radius, &end.border.radius, t),
            },
            box_shadow: BoxShadow::interpolate(&start.box_shadow, &end.box_shadow, t),
            additional_shadows: if t >= 0.5 {
                end.additional_shadows.clone()
            } else {
                start.additional_shadows.clone()
            },
            filters: if t >= 0.5 {
                end.filters.clone()
            } else {
                start.filters.clone()
            },
            blur: (start.blur + (end.blur - start.blur) * t_f).max(0.0),
            opacity: start.opacity + (end.opacity - start.opacity) * t_f,
            transform: crate::effects::Transform::interpolate(
                &start.transform,
                &end.transform,
                t_f,
            ),
            explicit_opacity: start.explicit_opacity || end.explicit_opacity,
            transform_parts: start.transform_parts.union(end.transform_parts),
        }
    }
    fn is_finished(&self, target: &Self) -> bool {
        self.background.is_finished(&target.background)
            && self.border.color.is_finished(&target.border.color)
            && self.border.radius.is_finished(&target.border.radius)
            && self.box_shadow.is_finished(&target.box_shadow)
            && self.additional_shadows == target.additional_shadows
            && (self.opacity - target.opacity).abs() < 1e-4
            && (self.blur - target.blur).abs() < 1e-3
            && transform_close(&self.transform, &target.transform)
    }
}

impl Animatable for crate::effects::Transform {
    fn interpolate(start: &Self, end: &Self, t: f64) -> Self {
        crate::effects::Transform::interpolate(start, end, t as f32)
    }

    fn is_finished(&self, target: &Self) -> bool {
        transform_close(self, target)
    }
}

fn transform_close(a: &crate::effects::Transform, b: &crate::effects::Transform) -> bool {
    let close = |x: f32, y: f32| (x - y).abs() < 1e-4;
    let close2 = |x: [f32; 2], y: [f32; 2]| close(x[0], y[0]) && close(x[1], y[1]);
    let done2 =
        |x: &[Length; 2], y: &[Length; 2]| x[0].is_finished(&y[0]) && x[1].is_finished(&y[1]);
    done2(&a.translate, &b.translate)
        && close(a.rotate, b.rotate)
        && close2(a.scale, b.scale)
        && close2(a.skew, b.skew)
        && done2(&a.origin, &b.origin)
}

impl Animatable for ScrollbarStyle {
    fn interpolate(start: &Self, end: &Self, t: f64) -> Self {
        let t_f = t as f32;
        ScrollbarStyle {
            width: start.width + (end.width - start.width) * t_f,
            margin: start.margin + (end.margin - start.margin) * t_f,
            gap: start.gap + (end.gap - start.gap) * t_f,
            thumb_color: Color::interpolate(&start.thumb_color, &end.thumb_color, t),
            track_color: match (&start.track_color, &end.track_color) {
                (Some(s), Some(e)) => Some(Color::interpolate(s, e, t)),
                (Some(s), None) => Some(Color::interpolate(s, &Color::new(s.r, s.g, s.b, 0.0), t)),
                (None, Some(e)) => Some(Color::interpolate(&Color::new(e.r, e.g, e.b, 0.0), e, t)),
                (None, None) => None,
            },
            radius: Radius::interpolate(&start.radius, &end.radius, t),
            min_thumb_len: start.min_thumb_len + (end.min_thumb_len - start.min_thumb_len) * t_f,
            visibility: if t >= 0.5 {
                end.visibility
            } else {
                start.visibility
            },
        }
    }

    fn is_finished(&self, target: &Self) -> bool {
        (self.width - target.width).abs() < 1e-4
            && (self.margin - target.margin).abs() < 1e-4
            && (self.gap - target.gap).abs() < 1e-4
            && self.thumb_color.is_finished(&target.thumb_color)
            && match (&self.track_color, &target.track_color) {
                (Some(s), Some(t)) => s.is_finished(t),
                (None, None) => true,
                _ => false,
            }
            && self.radius.is_finished(&target.radius)
            && (self.min_thumb_len - target.min_thumb_len).abs() < 1e-4
            && self.visibility == target.visibility
    }
}

impl Animatable for Style {
    fn interpolate(start: &Self, end: &Self, t: f64) -> Self {
        let mut interpolated = end.clone();
        interpolated.base_effects = Effects::interpolate(&start.base_effects, &end.base_effects, t);
        interpolated.base_constraints.padding = LengthEdges::interpolate(
            &start.base_constraints.padding,
            &end.base_constraints.padding,
            t,
        );
        interpolated.base_constraints.border = LengthEdges::interpolate(
            &start.base_constraints.border,
            &end.base_constraints.border,
            t,
        );
        interpolated.base_constraints.margin = LengthEdges::interpolate(
            &start.base_constraints.margin,
            &end.base_constraints.margin,
            t,
        );
        interpolated.base_constraints.width = Size::interpolate(
            &start.base_constraints.width,
            &end.base_constraints.width,
            t,
        );
        interpolated.base_constraints.height = Size::interpolate(
            &start.base_constraints.height,
            &end.base_constraints.height,
            t,
        );
        interpolated.base_constraints.positioning = PositionStrategy::interpolate(
            &start.base_constraints.positioning,
            &end.base_constraints.positioning,
            t,
        );
        interpolated.base_constraints.row_gap = Length::interpolate(
            &start.base_constraints.row_gap,
            &end.base_constraints.row_gap,
            t,
        );
        interpolated.base_constraints.column_gap = Length::interpolate(
            &start.base_constraints.column_gap,
            &end.base_constraints.column_gap,
            t,
        );
        interpolated.base_text_style.font_size = Length::interpolate(
            &start.base_text_style.font_size,
            &end.base_text_style.font_size,
            t,
        );
        interpolated.base_text_style.color =
            Color::interpolate(&start.base_text_style.color, &end.base_text_style.color, t);
        interpolated.scrollbar = match (&start.scrollbar, &end.scrollbar) {
            (Some(s), Some(e)) => Some(Box::new(ScrollbarStyle::interpolate(s, e, t))),
            (Some(s), None) => Some(s.clone()),
            (None, Some(e)) => Some(e.clone()),
            (None, None) => None,
        };
        interpolated
    }
    fn is_finished(&self, target: &Self) -> bool {
        self.base_effects.is_finished(&target.base_effects)
            && self
                .base_constraints
                .padding
                .is_finished(&target.base_constraints.padding)
            && self
                .base_constraints
                .border
                .is_finished(&target.base_constraints.border)
            && self
                .base_constraints
                .margin
                .is_finished(&target.base_constraints.margin)
            && self
                .base_constraints
                .width
                .is_finished(&target.base_constraints.width)
            && self
                .base_constraints
                .height
                .is_finished(&target.base_constraints.height)
            && self
                .base_constraints
                .positioning
                .is_finished(&target.base_constraints.positioning)
            && self
                .base_constraints
                .row_gap
                .is_finished(&target.base_constraints.row_gap)
            && self
                .base_constraints
                .column_gap
                .is_finished(&target.base_constraints.column_gap)
            && self
                .base_text_style
                .font_size
                .is_finished(&target.base_text_style.font_size)
            && self
                .base_text_style
                .color
                .is_finished(&target.base_text_style.color)
            && match (&self.scrollbar, &target.scrollbar) {
                (Some(s), Some(t)) => s.is_finished(t),
                (None, None) => true,
                _ => false,
            }
    }
}

/// A reactive animatable value that smoothly transitions between states over time.
#[derive(Debug, Clone)]
pub struct AnimatedValue<T> {
    /// Current interpolated value.
    pub current: T,
    /// Target value to transition towards.
    pub target: T,
    /// Starting value of the current transition segment.
    pub start: T,
    /// Timestamp in milliseconds when the current animation began.
    pub start_time: f64,
    /// Duration of the transition in milliseconds.
    pub duration: f64,
    /// Active easing or spring curve.
    pub curve: Curve,
}

impl<T: Animatable> AnimatedValue<T> {
    /// Creates a new `AnimatedValue` initialized at `initial`.
    pub fn new(initial: T) -> Self {
        Self {
            current: initial.clone(),
            target: initial.clone(),
            start: initial,
            start_time: 0.0,
            duration: 0.0,
            curve: Curve::ease_out(),
        }
    }

    /// Returns a copy of the current interpolated value.
    #[inline]
    pub fn get(&self) -> T {
        self.current.clone()
    }

    /// Immediately snaps the current value to `value` without animating.
    pub fn snap_to(&mut self, value: T) {
        self.current = value.clone();
        self.target = value.clone();
        self.start = value;
        self.duration = 0.0;
    }

    /// Sets a new target value to animate towards starting from `now` ms.
    pub fn set_target(&mut self, new_target: T, now: f64, duration: f64, curve: Curve) {
        if !self.target.is_finished(&new_target) {
            self.start = self.current.clone();
            self.target = new_target;
            self.start_time = now;
            self.duration = duration;
            self.curve = curve;
        }
    }

    /// Transitions to `target` using a spring configuration, at the
    /// spring's natural pace: over its [`Spring::settle_time`].
    pub fn spring_to(&mut self, target: T, now: f64, spring: Spring) {
        self.set_target(
            target,
            now,
            spring.settle_time() * 1000.0,
            Curve::spring(spring),
        );
    }

    /// Transitions to `target` over `duration_ms` with `curve`.
    pub fn animate_to(&mut self, target: T, now: f64, duration_ms: f64, curve: Curve) {
        self.set_target(target, now, duration_ms, curve);
    }

    /// Returns `true` if the value is currently actively animating.
    #[inline]
    pub fn is_animating(&self) -> bool {
        !self.current.is_finished(&self.target)
    }

    /// Advances the animation according to current timestamp `now` in milliseconds.
    /// Returns `true` if still animating, `false` if settled.
    pub fn tick(&mut self, now: f64) -> bool {
        if self.current.is_finished(&self.target) {
            self.current = self.target.clone();
            return false;
        }

        if self.duration <= 0.0 {
            self.current = self.target.clone();
            return false;
        }

        let elapsed = now - self.start_time;
        if elapsed >= self.duration {
            self.current = self.target.clone();
            return false;
        }

        let t = elapsed / self.duration;
        let progress = self.curve.eval(t);
        self.current = T::interpolate(&self.start, &self.target, progress);

        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_color_animatable() {
        let red = Color::from_rgba8(255, 0, 0, 255);
        let blue = Color::from_rgba8(0, 0, 255, 255);
        let mid = Color::interpolate(&red, &blue, 0.5);

        assert!((mid.r - 0.5).abs() < 1e-6);
        assert_eq!(mid.g, 0.0);
        assert!((mid.b - 0.5).abs() < 1e-6);
        assert_eq!(mid.a, 1.0);
    }

    #[test]
    fn test_animated_value_lifecycle() {
        let mut val = AnimatedValue::new(0.0f32);
        assert_eq!(val.get(), 0.0);
        assert!(!val.is_animating());

        val.animate_to(100.0, 1000.0, 1000.0, Curve::linear());
        assert!(val.is_animating());

        let still_animating = val.tick(1500.0);
        assert!(still_animating);
        assert!((val.get() - 50.0).abs() < 1e-3);

        let still_animating = val.tick(2000.0);
        assert!(!still_animating);
        assert_eq!(val.get(), 100.0);
        assert!(!val.is_animating());
    }

    const PRESETS: [Spring; 6] = [
        Spring::gentle(),
        Spring::bouncy(),
        Spring::stiff(),
        Spring::slow(),
        Spring::new(1.0, 36.0, 10.0),
        Spring::new(2.0, 50.0, 40.0), // overdamped
    ];

    /// Past its settle time, a spring stays within the tolerance.
    #[test]
    fn test_spring_settle_time() {
        for spring in PRESETS {
            let settle = spring.settle_time();
            assert!(settle > 0.0, "{spring:?}");
            for i in 0..=200 {
                let t = settle * (1.0 + i as f64 / 100.0);
                assert!(
                    (spring.position(t) - 1.0).abs() <= Spring::SETTLE_TOLERANCE + 1e-12,
                    "{spring:?} at {t}"
                );
            }
        }
        let x = CRITICAL_SETTLE_X;
        assert!(((-x).exp() * (1.0 + x) - Spring::SETTLE_TOLERANCE).abs() < 1e-12);
    }

    /// A spring curve settles exactly at the end of the duration, wherever
    /// its stiffness would have it settle on its own.
    #[test]
    fn test_spring_curve_spans_the_duration() {
        for spring in PRESETS {
            let curve = Curve::spring(spring);
            assert_eq!(curve.eval(0.0), 0.0, "{spring:?}");
            assert!((curve.eval(1.0) - 1.0).abs() < 1e-12, "{spring:?}");
            // Not settled a fifth of the way in.
            assert!((curve.eval(0.2) - 1.0).abs() > 0.01, "{spring:?}");
        }
        // The pace comes from the duration: springs of the same damping
        // ratio and different stiffness trace the same curve.
        let soft = Curve::spring(Spring::new(1.0, 100.0, 10.0));
        let hard = Curve::spring(Spring::new(1.0, 400.0, 20.0));
        for i in 0..=20 {
            let t = i as f64 / 20.0;
            assert!((soft.eval(t) - hard.eval(t)).abs() < 1e-9, "at {t}");
        }
    }

    /// `spring_to` plays the spring at its natural pace.
    #[test]
    fn test_spring_to_lasts_the_settle_time() {
        let spring = Spring::stiff();
        let settle_ms = spring.settle_time() * 1000.0;
        let mut val = AnimatedValue::new(0.0f64);
        val.spring_to(1.0, 0.0, spring);
        assert!(val.tick(settle_ms * 0.5));
        let mid = val.get();
        assert!((mid - spring.position(spring.settle_time() * 0.5)).abs() < 1e-3);
        assert!(!val.tick(settle_ms));
        assert_eq!(val.get(), 1.0);
    }

    #[test]
    fn test_style_interpolation() {
        let start = Style::new()
            .padding(Edges::all(10.0))
            .scale(1.0)
            .opacity(1.0);
        let end = Style::new()
            .padding(Edges::all(20.0))
            .scale(2.0)
            .opacity(0.0);

        let mid = Style::interpolate(&start, &end, 0.5);
        assert_eq!(mid.base_constraints.padding.top, Length::Px(15.0));
        assert!((mid.base_effects.transform.scale[0] - 1.5).abs() < 1e-3);
        assert!((mid.base_effects.opacity - 0.5).abs() < 1e-3);
    }

    /// Absolute insets move when both ends set the same sides, and jump
    /// otherwise.
    #[test]
    fn test_position_interpolation() {
        use crate::style::PositionStrategy as P;
        let at = |x: f32, y: f32| Style::new().position(P::absolute().left(x).top(y));
        let insets = |s: &Style| match &s.base_constraints.positioning {
            P::Absolute {
                top,
                left,
                bottom,
                right,
            } => (left.clone(), top.clone(), right.clone(), bottom.clone()),
            P::Inflow => panic!("in flow"),
        };

        let mid = Style::interpolate(&at(0.0, 10.0), &at(100.0, 30.0), 0.25);
        assert_eq!(
            insets(&mid),
            (
                Length::Px(25.0),
                Length::Px(15.0),
                Length::Auto,
                Length::Auto
            )
        );
        assert!(!mid.is_finished(&at(100.0, 30.0)));
        assert!(at(100.0, 30.0).is_finished(&at(100.0, 30.0)));

        // Different sides: no in-between, the end value at once.
        let right = Style::new().position(P::absolute().right(0.0).top(10.0));
        let mid = Style::interpolate(&at(0.0, 10.0), &right, 0.25);
        assert_eq!(
            mid.base_constraints.positioning,
            right.base_constraints.positioning
        );

        // Out of flow and back: the same.
        let mid = Style::interpolate(&Style::new(), &at(100.0, 30.0), 0.25);
        assert_eq!(insets(&mid).0, Length::Px(100.0));
    }

    #[test]
    fn test_scrollbar_style_interpolation() {
        let start = ScrollbarStyle {
            width: 8.0,
            gap: 2.0,
            thumb_color: Color::from_rgba8(100, 100, 100, 255),
            track_color: Some(Color::from_rgba8(20, 20, 20, 200)),
            ..Default::default()
        };
        let end = ScrollbarStyle {
            width: 14.0,
            gap: 6.0,
            thumb_color: Color::from_rgba8(200, 200, 200, 255),
            track_color: Some(Color::from_rgba8(40, 40, 40, 200)),
            ..Default::default()
        };

        let mid = ScrollbarStyle::interpolate(&start, &end, 0.5);
        assert!((mid.width - 11.0).abs() < 1e-3);
        assert!((mid.gap - 4.0).abs() < 1e-3);
        assert!((mid.thumb_color.r - 150.0 / 255.0).abs() < 1e-5);
        assert!((mid.track_color.unwrap().r - 30.0 / 255.0).abs() < 1e-5);
    }

    #[test]
    fn test_box_shadow_interpolation() {
        let s1 = BoxShadow::new(Color::from_rgba8(0, 0, 0, 100))
            .offset(0.0, 2.0)
            .blur(4.0)
            .spread(1.0);
        let s2 = BoxShadow::new(Color::from_rgba8(100, 100, 100, 200))
            .offset(10.0, 12.0)
            .blur(14.0)
            .spread(5.0);

        let mid = BoxShadow::interpolate(&s1, &s2, 0.5);
        assert_eq!(mid.color, Color::from_rgba8(50, 50, 50, 150));
        assert_eq!(mid.offset, [Length::Px(5.0), Length::Px(7.0)]);
        assert_eq!(mid.blur_radius, Length::Px(9.0));
        assert_eq!(mid.spread_radius, Length::Px(3.0));

        // Across units the blend is a calc, exact at either end.
        let rem = BoxShadow::drop(Color::black).blur(Length::Rem(1.0));
        let px = BoxShadow::drop(Color::black).blur(4.0);
        let half = BoxShadow::interpolate(&px, &rem, 0.5);
        let units = crate::style::UnitContext::default();
        assert_eq!(half.resolve(10.0, 10.0, &units).blur_radius, 10.0);
        assert!(!mid.inset);

        let inset_end = BoxShadow::inset(Color::from_rgba8(0, 0, 0, 100));
        let early = BoxShadow::interpolate(&s1, &inset_end, 0.4);
        assert!(!early.inset);
        let late = BoxShadow::interpolate(&s1, &inset_end, 0.6);
        assert!(late.inset);
    }

    #[test]
    fn test_background_interpolation() {
        use crate::colors::LinearGradient;

        let red = Color::from_rgba8(200, 0, 0, 255);
        let blue = Color::from_rgba8(0, 0, 200, 255);

        let g1 = Background::Linear(LinearGradient::vertical(red, blue));
        let g2 = Background::Linear(LinearGradient::angled(90.0, blue, red));

        let mid = Background::interpolate(&g1, &g2, 0.5);
        if let Background::Linear(lin) = mid {
            assert_eq!(lin.angle, 135.0);
            assert_eq!(lin.stops.len(), 2);
            assert_eq!(lin.stops[0].color, Color::from_rgba8(100, 0, 100, 255));
        } else {
            panic!("Expected linear gradient background");
        }
    }
}
