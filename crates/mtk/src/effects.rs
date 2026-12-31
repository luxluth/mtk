use crate::colors::{Background, Color};
use crate::style::{Length, UnitContext};

/// The radius of each corner. A length can be any unit, or a calc: it is
/// resolved when the node is painted, a percentage against the box's shorter
/// side. Corners are circular, so `Length::Percent(0.5)` on all four makes a
/// pill, or a circle on a square box, whatever its size.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Radius {
    pub tl: Length,
    pub tr: Length,
    pub bl: Length,
    pub br: Length,
}

/// Corner radii in pixels: a [`Radius`] resolved against a box.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Corners {
    pub tl: f32,
    pub tr: f32,
    pub bl: f32,
    pub br: f32,
}

impl Corners {
    /// Every corner multiplied by `factor` (to physical pixels, say).
    pub fn scaled(self, factor: f32) -> Self {
        Self {
            tl: self.tl * factor,
            tr: self.tr * factor,
            bl: self.bl * factor,
            br: self.br * factor,
        }
    }

    /// Whether every corner is square.
    pub fn is_zero(&self) -> bool {
        self.tl == 0.0 && self.tr == 0.0 && self.bl == 0.0 && self.br == 0.0
    }
}

impl Radius {
    /// The same radius on all four corners.
    pub fn all(val: impl Into<Length>) -> Self {
        let val = val.into();
        Self {
            tl: val.clone(),
            tr: val.clone(),
            bl: val.clone(),
            br: val,
        }
    }

    /// The radius on the top corners only.
    pub fn top(val: impl Into<Length>) -> Self {
        let val = val.into();
        Self {
            tl: val.clone(),
            tr: val,
            ..Default::default()
        }
    }

    /// The radius on the bottom corners only.
    pub fn bottom(val: impl Into<Length>) -> Self {
        let val = val.into();
        Self {
            bl: val.clone(),
            br: val,
            ..Default::default()
        }
    }

    /// The radius on the left corners only.
    pub fn left(val: impl Into<Length>) -> Self {
        let val = val.into();
        Self {
            tl: val.clone(),
            bl: val,
            ..Default::default()
        }
    }

    /// The radius on the right corners only.
    pub fn right(val: impl Into<Length>) -> Self {
        let val = val.into();
        Self {
            tr: val.clone(),
            br: val,
            ..Default::default()
        }
    }

    /// The radii in pixels for a `w` × `h` box: percentages refer to its
    /// shorter side. Negative radii count as square corners.
    pub fn resolve(&self, w: f32, h: f32, units: &UnitContext) -> Corners {
        let basis = w.min(h).max(0.0);
        let px = |l: &Length| l.resolve(basis, units).max(0.0);
        Corners {
            tl: px(&self.tl),
            tr: px(&self.tr),
            bl: px(&self.bl),
            br: px(&self.br),
        }
    }

    /// Whether every corner is square, whatever the box.
    pub fn is_zero(&self) -> bool {
        [&self.tl, &self.tr, &self.bl, &self.br]
            .into_iter()
            .all(|l| *l == Length::ZERO)
    }
}

impl From<Corners> for Radius {
    fn from(c: Corners) -> Self {
        Self {
            tl: Length::Px(c.tl),
            tr: Length::Px(c.tr),
            bl: Length::Px(c.bl),
            br: Length::Px(c.br),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Border {
    pub color: Color,
    pub radius: Radius,
}

/// A shadow cast by (or inside) a box. Its lengths are resolved when the box
/// is painted: a percentage of the x offset is one of the box's width, of the
/// y offset one of its height, and of the blur or spread one of its shorter
/// side, so a shadow can scale with the box, the root font size or the
/// viewport.
#[derive(Clone, Debug, PartialEq)]
pub struct BoxShadow {
    pub color: Color,
    pub offset: [Length; 2],
    pub blur_radius: Length,
    pub spread_radius: Length,
    pub inset: bool,
}

/// A [`BoxShadow`]'s lengths resolved against a box, in pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShadowGeometry {
    pub offset: [f32; 2],
    pub blur_radius: f32,
    pub spread_radius: f32,
}

impl Default for BoxShadow {
    fn default() -> Self {
        Self::none()
    }
}

impl BoxShadow {
    /// Creates a new outer box shadow with the specified color.
    pub const fn new(color: Color) -> Self {
        Self {
            color,
            offset: [Length::ZERO, Length::ZERO],
            blur_radius: Length::ZERO,
            spread_radius: Length::ZERO,
            inset: false,
        }
    }

    /// Creates an outer (drop) shadow with the specified color.
    pub const fn drop(color: Color) -> Self {
        Self::new(color)
    }

    /// Creates an inner (inset) shadow with the specified color.
    pub const fn inset(color: Color) -> Self {
        let mut shadow = Self::new(color);
        shadow.inset = true;
        shadow
    }

    /// Sets the color of the box shadow.
    pub fn color(mut self, color: Color) -> Self {
        self.color = color;
        self
    }

    /// Sets the offset `(x, y)`: any lengths, a percentage being one of the
    /// box's width (x) or height (y).
    pub fn offset(mut self, x: impl Into<Length>, y: impl Into<Length>) -> Self {
        self.offset = [x.into(), y.into()];
        self
    }

    /// Sets the blur radius: any length, a percentage being one of the box's
    /// shorter side.
    pub fn blur(mut self, blur: impl Into<Length>) -> Self {
        self.blur_radius = blur.into();
        self
    }

    /// Sets the spread radius (negative shrinks the shadow): any length, a
    /// percentage being one of the box's shorter side.
    pub fn spread(mut self, spread: impl Into<Length>) -> Self {
        self.spread_radius = spread.into();
        self
    }

    /// Sets whether this shadow is an inner/inset shadow.
    pub fn is_inset(mut self, inset: bool) -> Self {
        self.inset = inset;
        self
    }

    /// Returns a zero-offset, zero-blur transparent shadow.
    pub const fn none() -> Self {
        Self::new(Color::transparent)
    }

    /// The shadow's lengths in pixels for a `w` × `h` box. A negative blur
    /// counts as none; a negative spread shrinks the shadow.
    pub fn resolve(&self, w: f32, h: f32, units: &UnitContext) -> ShadowGeometry {
        let side = w.min(h).max(0.0);
        ShadowGeometry {
            offset: [
                self.offset[0].resolve(w, units),
                self.offset[1].resolve(h, units),
            ],
            blur_radius: self.blur_radius.resolve(side, units).max(0.0),
            spread_radius: self.spread_radius.resolve(side, units),
        }
    }

    /// Small subtle elevation (0 1px 2px 0 rgba(0, 0, 0, 0.05)).
    pub fn sm() -> Self {
        Self::drop(Color::from_rgba8(0, 0, 0, 13))
            .offset(0.0, 1.0)
            .blur(2.0)
    }

    /// Standard elevation (0 1px 3px 0 rgba(0, 0, 0, 0.1)).
    pub fn base() -> Self {
        Self::drop(Color::from_rgba8(0, 0, 0, 26))
            .offset(0.0, 1.0)
            .blur(3.0)
    }

    /// Medium elevation for cards and tooltips (0 4px 6px -1px rgba(0, 0, 0, 0.1)).
    pub fn md() -> Self {
        Self::drop(Color::from_rgba8(0, 0, 0, 26))
            .offset(0.0, 4.0)
            .blur(6.0)
            .spread(-1.0)
    }

    /// Large elevation for floating panels and menus (0 10px 15px -3px rgba(0, 0, 0, 0.1)).
    pub fn lg() -> Self {
        Self::drop(Color::from_rgba8(0, 0, 0, 26))
            .offset(0.0, 10.0)
            .blur(15.0)
            .spread(-3.0)
    }

    /// Extra large elevation for modals and dialogs (0 20px 25px -5px rgba(0, 0, 0, 0.1)).
    pub fn xl() -> Self {
        Self::drop(Color::from_rgba8(0, 0, 0, 26))
            .offset(0.0, 20.0)
            .blur(25.0)
            .spread(-5.0)
    }
}

#[derive(Clone, Debug, PartialEq, Copy)]
pub enum Filter {
    /// Frosted glass: blurs what is drawn behind the box, by `radius` logical
    /// pixels (the Gaussian's standard deviation, as in CSS), and makes its
    /// colors stronger by `vibrancy`, 0 for as they are.
    Blur { radius: f32, vibrancy: f32 },
}

impl Filter {
    pub fn classic_blur() -> Self {
        Filter::Blur {
            radius: 30.0,
            vibrancy: 0.4,
        }
    }
}

/// Specifies the clipping boundary of an element's background.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum BackgroundClip {
    /// The background extends to the outside edge of the border (underneath translucent borders).
    #[default]
    BorderBox,
    /// The background extends to the inside edge of the border (no background under borders).
    PaddingBox,
    /// The background is clipped strictly to the content box (inside border and padding).
    ContentBox,
    /// The background is clipped to foreground text glyphs.
    Text,
}

/// How a node is drawn moved, turned, scaled and skewed, without changing its
/// layout (as CSS transforms).
///
/// The parts apply in a fixed order, like CSS's separate `translate`, `rotate`
/// and `scale` properties: the box is scaled, then skewed, then rotated, then
/// translated, all about `origin`. Children inherit the result.
#[derive(Clone, Debug, PartialEq)]
pub struct Transform {
    /// The offset along x and y: any length, a percentage of the box's own
    /// width (x) or height (y), as in CSS. `[-50%, -50%]` centres the box on
    /// its place.
    pub translate: [Length; 2],
    /// Clockwise rotation in degrees.
    pub rotate: f32,
    /// Scale along x and y; a negative value mirrors.
    pub scale: [f32; 2],
    /// Skew angles along x and y, in degrees.
    pub skew: [f32; 2],
    /// The point the transform pivots around, from the box's top-left
    /// corner: a percentage is one of the box's width (x) or height (y), so
    /// `[50%, 50%]` (the default) is the centre, `[0, 0]` the top-left
    /// corner and `[100%, 100%]` the bottom-right one.
    pub origin: [Length; 2],
}

impl Default for Transform {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Transform {
    pub const IDENTITY: Self = Self {
        translate: [Length::ZERO, Length::ZERO],
        rotate: 0.0,
        scale: [1.0, 1.0],
        skew: [0.0, 0.0],
        origin: [Length::Percent(0.5), Length::Percent(0.5)],
    };

    /// Whether the transform leaves the box where it is (the origin aside).
    pub fn is_identity(&self) -> bool {
        self.translate[0] == Length::ZERO
            && self.translate[1] == Length::ZERO
            && self.rotate == 0.0
            && self.scale == [1.0, 1.0]
            && self.skew == [0.0, 0.0]
    }

    /// Rotation, skew and scale as a matrix about the layout origin; the
    /// engine moves it to `origin` and adds `translate`, both resolved
    /// against the box.
    pub fn matrix(&self) -> mtk_layout::Affine {
        use mtk_layout::Affine;
        Affine::rotate(self.rotate.to_radians())
            .mul(&Affine::skew(
                self.skew[0].to_radians(),
                self.skew[1].to_radians(),
            ))
            .mul(&Affine::scale(self.scale[0], self.scale[1]))
    }

    /// What the layout engine draws and picks the node with.
    pub fn node_transform(&self) -> Option<mtk_layout::NodeTransform> {
        (!self.is_identity()).then(|| mtk_layout::NodeTransform {
            matrix: self.matrix(),
            translate: self.translate.clone(),
            origin: self.origin.clone(),
        })
    }

    /// Takes the parts of `other` named in `parts`.
    pub fn merge_parts(&mut self, other: &Transform, parts: TransformParts) {
        if parts.contains(TransformParts::TRANSLATE) {
            self.translate = other.translate.clone();
        }
        if parts.contains(TransformParts::ROTATE) {
            self.rotate = other.rotate;
        }
        if parts.contains(TransformParts::SCALE) {
            self.scale = other.scale;
        }
        if parts.contains(TransformParts::SKEW) {
            self.skew = other.skew;
        }
        if parts.contains(TransformParts::ORIGIN) {
            self.origin = other.origin.clone();
        }
    }

    /// Blends part by part, so an angle animates through every degree in
    /// between (0 to 720 spins twice) rather than between matrices.
    pub fn interpolate(start: &Self, end: &Self, t: f32) -> Self {
        let lerp = |a: f32, b: f32| a + (b - a) * t;
        let lerp2 = |a: [f32; 2], b: [f32; 2]| [lerp(a[0], b[0]), lerp(a[1], b[1])];
        // Lengths blend as lengths: mixed units go through a calc.
        let mix = |a: &[Length; 2], b: &[Length; 2]| {
            use crate::animation::Animatable;
            [
                Length::interpolate(&a[0], &b[0], t as f64),
                Length::interpolate(&a[1], &b[1], t as f64),
            ]
        };
        Self {
            translate: mix(&start.translate, &end.translate),
            rotate: lerp(start.rotate, end.rotate),
            scale: lerp2(start.scale, end.scale),
            skew: lerp2(start.skew, end.skew),
            origin: mix(&start.origin, &end.origin),
        }
    }
}

/// The parts of a [`Transform`] a style sets: a style layered over another
/// (hover over base) overrides only those, so a hover scale keeps a base rotation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TransformParts(u8);

impl TransformParts {
    pub const NONE: Self = Self(0);
    pub const TRANSLATE: Self = Self(1);
    pub const ROTATE: Self = Self(1 << 1);
    pub const SCALE: Self = Self(1 << 2);
    pub const SKEW: Self = Self(1 << 3);
    pub const ORIGIN: Self = Self(1 << 4);
    pub const ALL: Self = Self(0b1_1111);

    pub fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }

    pub fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }
}

/// The outline drawn around the node that holds the focus, just outside its
/// box: 2 logical pixels of blue unless told otherwise.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FocusRing {
    /// In logical pixels. 0 draws none.
    pub width: f32,
    pub color: Color,
}

impl FocusRing {
    pub const DEFAULT: Self = Self {
        width: 2.0,
        color: Color {
            r: 0.0,
            g: 0.47,
            b: 1.0,
            a: 1.0,
        },
    };

    pub fn new(width: f32, color: Color) -> Self {
        Self {
            width: width.max(0.0),
            color,
        }
    }
}

impl Default for FocusRing {
    fn default() -> Self {
        Self::DEFAULT
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Effects {
    /// The outline drawn around the box while it holds the focus.
    pub focus_ring: FocusRing,
    pub background: Background,
    pub background_clip: BackgroundClip,
    pub border: Border,
    pub box_shadow: BoxShadow,
    pub additional_shadows: Vec<BoxShadow>,
    pub filters: Vec<Filter>,
    /// How far the node's own rendering (its box and all it holds) is
    /// spread, in logical pixels: the standard deviation of a Gaussian, as
    /// CSS's `filter: blur()`. 0 draws it sharp. Unlike the backdrop blur
    /// in `filters`, it blurs the node, not what is behind it.
    pub blur: f32,
    pub opacity: f32,
    pub transform: Transform,
    pub explicit_opacity: bool,
    /// The parts of `transform` set explicitly (see [`TransformParts`]).
    pub transform_parts: TransformParts,
}

impl Default for Effects {
    fn default() -> Self {
        Self {
            focus_ring: FocusRing::DEFAULT,
            background: Background::Color(Color::transparent),
            background_clip: BackgroundClip::BorderBox,
            opacity: 1.,
            transform: Transform::IDENTITY,
            border: Border::default(),
            box_shadow: BoxShadow::default(),
            additional_shadows: Vec::new(),
            filters: Vec::new(),
            blur: 0.0,
            explicit_opacity: false,
            transform_parts: TransformParts::NONE,
        }
    }
}

impl Effects {
    /// The radius and the vibrancy of the frosted glass, both 0 for none.
    pub(crate) fn backdrop(&self) -> (f32, f32) {
        let Some(Filter::Blur { radius, vibrancy }) = self.filters.last() else {
            return (0.0, 0.0);
        };
        (radius.max(0.0), vibrancy.max(0.0))
    }

    /// Whether the box shows what is behind it as frosted glass.
    pub(crate) fn is_glass(&self) -> bool {
        let (radius, vibrancy) = self.backdrop();
        radius > 0.0 || vibrancy > 0.0
    }

    /// The frosted glass, to change it.
    pub(crate) fn backdrop_mut(&mut self) -> (&mut f32, &mut f32) {
        if self.filters.is_empty() {
            self.filters.push(Filter::Blur {
                radius: 0.0,
                vibrancy: 0.0,
            });
        }
        let Some(Filter::Blur { radius, vibrancy }) = self.filters.last_mut() else {
            unreachable!("one was just added");
        };
        (radius, vibrancy)
    }

    /// Returns whether two `Effects` produce identical rendering, ignoring
    /// style-merge metadata (`explicit_opacity`, `transform_parts`).
    pub fn visually_eq(&self, other: &Self) -> bool {
        self.focus_ring == other.focus_ring
            && self.background == other.background
            && self.background_clip == other.background_clip
            && self.border == other.border
            && self.box_shadow == other.box_shadow
            && self.additional_shadows == other.additional_shadows
            && self.filters == other.filters
            && self.blur == other.blur
            && self.opacity == other.opacity
            && self.transform == other.transform
    }

    /// Sets the background clipping boundary.
    pub fn bg_clip(mut self, clip: BackgroundClip) -> Self {
        self.background_clip = clip;
        self
    }

    /// Returns the primary color if solid, or first stop color if a gradient.
    pub fn background_color(&self) -> Color {
        self.background.primary_color()
    }

    pub fn opacity(mut self, opacity: f32) -> Self {
        self.opacity = opacity;
        self.explicit_opacity = true;
        self
    }

    /// Sets the outline of the focused node (see [`FocusRing`]).
    pub fn focus_ring(mut self, width: f32, color: Color) -> Self {
        self.focus_ring = FocusRing::new(width, color);
        self
    }

    /// Blurs the node's own rendering by `radius` logical pixels (see
    /// [`Effects::blur`](Effects#structfield.blur)).
    pub fn blur(mut self, radius: f32) -> Self {
        self.blur = radius.max(0.0);
        self
    }

    pub fn scale(mut self, scale: f32) -> Self {
        self.transform.scale = [scale, scale];
        self.transform_parts.insert(TransformParts::SCALE);
        self
    }

    pub fn rotate_deg(mut self, degrees: f32) -> Self {
        self.transform.rotate = degrees;
        self.transform_parts.insert(TransformParts::ROTATE);
        self
    }

    pub fn translate(mut self, x: impl Into<Length>, y: impl Into<Length>) -> Self {
        self.transform.translate = [x.into(), y.into()];
        self.transform_parts.insert(TransformParts::TRANSLATE);
        self
    }

    pub fn box_shadow(mut self, shadow: BoxShadow) -> Self {
        self.box_shadow = shadow;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Corner radii are lengths: a percentage of the box's shorter side, so
    /// 50% makes a pill at any size.
    #[test]
    fn test_radius_resolves_against_the_box() {
        let units = UnitContext {
            root_font_size: 10.0,
            ..Default::default()
        };
        let pill = Radius::all(Length::Percent(0.5));
        assert_eq!(
            pill.resolve(200.0, 40.0, &units),
            Corners {
                tl: 20.0,
                tr: 20.0,
                bl: 20.0,
                br: 20.0
            }
        );
        assert_eq!(pill.resolve(30.0, 90.0, &units).tl, 15.0);

        // Units and calcs; a negative radius is a square corner.
        let r = Radius {
            tl: Length::Rem(1.5),
            tr: (Length::Percent(0.25) + Length::Px(2.0)).into(),
            bl: Length::Px(-4.0),
            br: Length::ZERO,
        };
        let c = r.resolve(100.0, 80.0, &units);
        assert_eq!((c.tl, c.tr, c.bl, c.br), (15.0, 22.0, 0.0, 0.0));
        assert_eq!(c.scaled(2.0).tr, 44.0);
        assert!(Radius::default().is_zero());
        assert!(!pill.is_zero());

        // From pixels.
        let from_px: Radius = Corners {
            tl: 1.0,
            ..Default::default()
        }
        .into();
        assert_eq!(from_px.tl, Length::Px(1.0));
    }

    /// Translations blend as lengths: pixels to a percentage goes through a
    /// calc, exact at both ends.
    #[test]
    fn test_transform_translate_blends_across_units() {
        let start = Transform::IDENTITY;
        let end = Transform {
            translate: [Length::Percent(-0.5), Length::Px(10.0)],
            ..Transform::IDENTITY
        };
        let mid = Transform::interpolate(&start, &end, 0.5);
        let units = UnitContext::default();
        // Half of -50% of 200, half of 10.
        assert_eq!(mid.translate[0].resolve(200.0, &units), -50.0);
        assert_eq!(mid.translate[1].resolve(f32::NAN, &units), 5.0);
        assert_eq!(Transform::interpolate(&start, &end, 1.0), end);

        // The engine gets the lengths; the matrix keeps rotation alone.
        let t = end.node_transform().unwrap();
        assert_eq!(t.translate, end.translate);
        assert_eq!(t.matrix, mtk_layout::Affine::IDENTITY);
    }

    #[test]
    fn test_box_shadow_builder() {
        let shadow = BoxShadow::new(Color::from_rgba8(10, 20, 30, 200))
            .offset(4.0, 8.0)
            .blur(12.0)
            .spread(2.0)
            .is_inset(false);

        assert_eq!(shadow.color, Color::from_rgba8(10, 20, 30, 200));
        assert_eq!(shadow.offset, [Length::Px(4.0), Length::Px(8.0)]);
        assert_eq!(shadow.blur_radius, Length::Px(12.0));
        assert_eq!(shadow.spread_radius, Length::Px(2.0));
        assert!(!shadow.inset);

        let inset_shadow = BoxShadow::inset(Color::from_rgba8(0, 0, 0, 100))
            .offset(0.0, 2.0)
            .blur(4.0);
        assert!(inset_shadow.inset);
    }

    #[test]
    fn test_box_shadow_presets() {
        let none = BoxShadow::none();
        assert_eq!(none.color, Color::transparent);
        assert_eq!(none.blur_radius, Length::ZERO);

        let sm = BoxShadow::sm();
        assert_eq!(sm.offset, [Length::ZERO, Length::Px(1.0)]);
        assert_eq!(sm.blur_radius, Length::Px(2.0));
        assert!(!sm.inset);

        let xl = BoxShadow::xl();
        assert_eq!(xl.offset, [Length::ZERO, Length::Px(20.0)]);
        assert_eq!(xl.blur_radius, Length::Px(25.0));
        assert_eq!(xl.spread_radius, Length::Px(-5.0));
    }

    /// A shadow's lengths resolve against the box it is cast by.
    #[test]
    fn test_box_shadow_resolves_against_the_box() {
        let units = UnitContext {
            viewport_width: 1000.0,
            viewport_height: 800.0,
            root_font_size: 10.0,
        };
        let shadow = BoxShadow::drop(Color::black)
            .offset(Length::Percent(0.1), Length::Rem(0.5))
            .blur(Length::Percent(0.25))
            .spread(Length::Vw(-0.002));
        let g = shadow.resolve(200.0, 40.0, &units);
        assert_eq!(g.offset, [20.0, 5.0]);
        // A quarter of the shorter side.
        assert_eq!(g.blur_radius, 10.0);
        assert_eq!(g.spread_radius, -2.0);
        // A blur can't be negative; a spread can.
        let g = BoxShadow::drop(Color::black)
            .blur(-4.0)
            .spread(-4.0)
            .resolve(10.0, 10.0, &units);
        assert_eq!((g.blur_radius, g.spread_radius), (0.0, -4.0));
    }

    #[test]
    fn test_effects_multiple_box_shadows() {
        let s1 = BoxShadow::sm();
        let s2 = BoxShadow::md();
        let effects = Effects {
            box_shadow: s1.clone(),
            additional_shadows: vec![s2.clone()],
            ..Default::default()
        };

        assert_eq!(effects.box_shadow, s1);
        assert_eq!(effects.additional_shadows.len(), 1);
        assert_eq!(effects.additional_shadows[0], s2);
    }
}
