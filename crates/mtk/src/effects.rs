use crate::colors::{Background, Color};

macro_rules! corners_component {
    ($name:ident, $t:ty) => {
        #[derive(Debug, Default, Clone, Copy, PartialEq)]
        pub struct $name {
            pub tl: $t,
            pub tr: $t,
            pub bl: $t,
            pub br: $t,
        }

        impl $name {
            /// Creates an instance with the same value applied to all four corners.
            pub fn all(val: $t) -> Self {
                Self {
                    tl: val,
                    tr: val,
                    bl: val,
                    br: val,
                }
            }

            /// Creates an instance with the value applied to top corners only.
            pub fn top(val: $t) -> Self
            where
                $t: Default,
            {
                Self {
                    tl: val,
                    tr: val,
                    bl: <$t>::default(),
                    br: <$t>::default(),
                }
            }

            /// Creates an instance with the value applied to bottom corners only.
            pub fn bottom(val: $t) -> Self
            where
                $t: Default,
            {
                Self {
                    tl: <$t>::default(),
                    tr: <$t>::default(),
                    bl: val,
                    br: val,
                }
            }

            /// Creates an instance with the value applied to left corners only.
            pub fn left(val: $t) -> Self
            where
                $t: Default,
            {
                Self {
                    tl: val,
                    tr: <$t>::default(),
                    bl: val,
                    br: <$t>::default(),
                }
            }

            /// Creates an instance with the value applied to right corners only.
            pub fn right(val: $t) -> Self
            where
                $t: Default,
            {
                Self {
                    tl: <$t>::default(),
                    tr: val,
                    bl: <$t>::default(),
                    br: val,
                }
            }
        }
    };
}

#[derive(Clone, Debug, PartialEq, Copy, Default)]
pub struct Border {
    pub color: Color,
    pub radius: Radius,
}

#[derive(Clone, Debug, PartialEq, Copy)]
pub struct BoxShadow {
    pub color: Color,
    pub offset: [f32; 2],
    pub blur_radius: f32,
    pub spread_radius: f32,
    pub inset: bool,
}

impl Default for BoxShadow {
    fn default() -> Self {
        Self {
            color: Color::transparent,
            offset: [0.0, 0.0],
            blur_radius: 0.0,
            spread_radius: 0.0,
            inset: false,
        }
    }
}

impl BoxShadow {
    /// Creates a new outer box shadow with the specified color.
    pub const fn new(color: Color) -> Self {
        Self {
            color,
            offset: [0.0, 0.0],
            blur_radius: 0.0,
            spread_radius: 0.0,
            inset: false,
        }
    }

    /// Creates an outer (drop) shadow with the specified color.
    pub const fn drop(color: Color) -> Self {
        Self::new(color)
    }

    /// Creates an inner (inset) shadow with the specified color.
    pub const fn inset(color: Color) -> Self {
        Self {
            inset: true,
            ..Self::new(color)
        }
    }

    /// Sets the color of the box shadow.
    pub const fn color(mut self, color: Color) -> Self {
        self.color = color;
        self
    }

    /// Sets the horizontal and vertical offset displacement `(x, y)` in logical pixels.
    pub const fn offset(mut self, x: f32, y: f32) -> Self {
        self.offset = [x, y];
        self
    }

    /// Sets the blur radius in logical pixels.
    pub const fn blur(mut self, blur: f32) -> Self {
        self.blur_radius = blur;
        self
    }

    /// Sets the spread radius in logical pixels.
    pub const fn spread(mut self, spread: f32) -> Self {
        self.spread_radius = spread;
        self
    }

    /// Sets whether this shadow is an inner/inset shadow.
    pub const fn is_inset(mut self, inset: bool) -> Self {
        self.inset = inset;
        self
    }

    /// Returns a zero-offset, zero-blur transparent shadow.
    pub const fn none() -> Self {
        Self {
            color: Color::transparent,
            offset: [0.0, 0.0],
            blur_radius: 0.0,
            spread_radius: 0.0,
            inset: false,
        }
    }

    /// Small subtle elevation (0 1px 2px 0 rgba(0, 0, 0, 0.05)).
    pub fn sm() -> Self {
        Self::drop(Color::new(0, 0, 0, 13))
            .offset(0.0, 1.0)
            .blur(2.0)
    }

    /// Standard elevation (0 1px 3px 0 rgba(0, 0, 0, 0.1)).
    pub fn base() -> Self {
        Self::drop(Color::new(0, 0, 0, 26))
            .offset(0.0, 1.0)
            .blur(3.0)
    }

    /// Medium elevation for cards and tooltips (0 4px 6px -1px rgba(0, 0, 0, 0.1)).
    pub fn md() -> Self {
        Self::drop(Color::new(0, 0, 0, 26))
            .offset(0.0, 4.0)
            .blur(6.0)
            .spread(-1.0)
    }

    /// Large elevation for floating panels and menus (0 10px 15px -3px rgba(0, 0, 0, 0.1)).
    pub fn lg() -> Self {
        Self::drop(Color::new(0, 0, 0, 26))
            .offset(0.0, 10.0)
            .blur(15.0)
            .spread(-3.0)
    }

    /// Extra large elevation for modals and dialogs (0 20px 25px -5px rgba(0, 0, 0, 0.1)).
    pub fn xl() -> Self {
        Self::drop(Color::new(0, 0, 0, 26))
            .offset(0.0, 20.0)
            .blur(25.0)
            .spread(-5.0)
    }
}

#[derive(Clone, Debug, PartialEq, Copy)]
pub enum Filter {
    Blur {
        vibrancy: f32,
        vibrancy_darkness: f32,
        passes: f32,
    },
}

impl Filter {
    pub fn classic_blur() -> Self {
        Filter::Blur {
            vibrancy: 0.4,
            vibrancy_darkness: 0.2,
            passes: 4.0,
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
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform {
    /// Offset in logical pixels.
    pub translate: [f32; 2],
    /// Clockwise rotation in degrees.
    pub rotate: f32,
    /// Scale along x and y; a negative value mirrors.
    pub scale: [f32; 2],
    /// Skew angles along x and y, in degrees.
    pub skew: [f32; 2],
    /// The point the transform pivots around, as fractions of the box
    /// (`[0.5, 0.5]` is the centre, `[0.0, 0.0]` the top-left corner).
    pub origin: [f32; 2],
}

impl Default for Transform {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Transform {
    pub const IDENTITY: Self = Self {
        translate: [0.0, 0.0],
        rotate: 0.0,
        scale: [1.0, 1.0],
        skew: [0.0, 0.0],
        origin: [0.5, 0.5],
    };

    /// Whether the transform leaves the box where it is (the origin aside).
    pub fn is_identity(&self) -> bool {
        self.translate == [0.0, 0.0]
            && self.rotate == 0.0
            && self.scale == [1.0, 1.0]
            && self.skew == [0.0, 0.0]
    }

    /// The transform as a matrix about the layout origin; the engine moves it
    /// to `origin`.
    pub fn matrix(&self) -> mtk_layout::Affine {
        use mtk_layout::Affine;
        Affine::translate(self.translate[0], self.translate[1])
            .mul(&Affine::rotate(self.rotate.to_radians()))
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
            origin: self.origin,
        })
    }

    /// Takes the parts of `other` named in `parts`.
    pub fn merge_parts(&mut self, other: &Transform, parts: TransformParts) {
        if parts.contains(TransformParts::TRANSLATE) {
            self.translate = other.translate;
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
            self.origin = other.origin;
        }
    }

    /// Blends part by part, so an angle animates through every degree in
    /// between (0 to 720 spins twice) rather than between matrices.
    pub fn interpolate(start: &Self, end: &Self, t: f32) -> Self {
        let lerp = |a: f32, b: f32| a + (b - a) * t;
        let lerp2 = |a: [f32; 2], b: [f32; 2]| [lerp(a[0], b[0]), lerp(a[1], b[1])];
        Self {
            translate: lerp2(start.translate, end.translate),
            rotate: lerp(start.rotate, end.rotate),
            scale: lerp2(start.scale, end.scale),
            skew: lerp2(start.skew, end.skew),
            origin: lerp2(start.origin, end.origin),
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

#[derive(Clone, Debug, PartialEq)]
pub struct Effects {
    pub background: Background,
    pub background_clip: BackgroundClip,
    pub border: Border,
    pub box_shadow: BoxShadow,
    pub additional_shadows: Vec<BoxShadow>,
    pub filters: Vec<Filter>,
    pub opacity: f32,
    pub transform: Transform,
    pub explicit_opacity: bool,
    /// The parts of `transform` set explicitly (see [`TransformParts`]).
    pub transform_parts: TransformParts,
}

impl Default for Effects {
    fn default() -> Self {
        Self {
            background: Background::Color(Color::transparent),
            background_clip: BackgroundClip::BorderBox,
            opacity: 1.,
            transform: Transform::IDENTITY,
            border: Border::default(),
            box_shadow: BoxShadow::default(),
            additional_shadows: Vec::new(),
            filters: Vec::new(),
            explicit_opacity: false,
            transform_parts: TransformParts::NONE,
        }
    }
}

impl Effects {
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

    pub fn translate(mut self, x: f32, y: f32) -> Self {
        self.transform.translate = [x, y];
        self.transform_parts.insert(TransformParts::TRANSLATE);
        self
    }

    pub fn box_shadow(mut self, shadow: BoxShadow) -> Self {
        self.box_shadow = shadow;
        self
    }
}

corners_component!(Radius, f32);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_box_shadow_builder() {
        let shadow = BoxShadow::new(Color::new(10, 20, 30, 200))
            .offset(4.0, 8.0)
            .blur(12.0)
            .spread(2.0)
            .is_inset(false);

        assert_eq!(shadow.color, Color::new(10, 20, 30, 200));
        assert_eq!(shadow.offset, [4.0, 8.0]);
        assert_eq!(shadow.blur_radius, 12.0);
        assert_eq!(shadow.spread_radius, 2.0);
        assert!(!shadow.inset);

        let inset_shadow = BoxShadow::inset(Color::new(0, 0, 0, 100))
            .offset(0.0, 2.0)
            .blur(4.0);
        assert!(inset_shadow.inset);
    }

    #[test]
    fn test_box_shadow_presets() {
        let none = BoxShadow::none();
        assert_eq!(none.color, Color::transparent);
        assert_eq!(none.blur_radius, 0.0);

        let sm = BoxShadow::sm();
        assert_eq!(sm.offset, [0.0, 1.0]);
        assert_eq!(sm.blur_radius, 2.0);
        assert!(!sm.inset);

        let xl = BoxShadow::xl();
        assert_eq!(xl.offset, [0.0, 20.0]);
        assert_eq!(xl.blur_radius, 25.0);
        assert_eq!(xl.spread_radius, -5.0);
    }

    #[test]
    fn test_effects_multiple_box_shadows() {
        let s1 = BoxShadow::sm();
        let s2 = BoxShadow::md();
        let effects = Effects {
            box_shadow: s1,
            additional_shadows: vec![s2],
            ..Default::default()
        };

        assert_eq!(effects.box_shadow, s1);
        assert_eq!(effects.additional_shadows.len(), 1);
        assert_eq!(effects.additional_shadows[0], s2);
    }
}
