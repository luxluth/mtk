#![allow(non_upper_case_globals)]

use bytemuck::{Pod, Zeroable};

/// RGBA defined color values (normalized `f32` channels in `0.0..=1.0`, sRGB-encoded RGB and linear alpha).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    /// Creates a new `Color` from normalized `f32` channels (`0.0..=1.0`).
    #[inline]
    pub const fn new(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    /// Creates a new `Color` from 8-bit sRGB channels (`0..=255`).
    #[inline]
    pub const fn from_rgba8(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self {
            r: r as f32 / 255.0,
            g: g as f32 / 255.0,
            b: b as f32 / 255.0,
            a: a as f32 / 255.0,
        }
    }

    /// Creates an opaque `Color` from 8-bit sRGB channels (`0..=255`).
    #[inline]
    pub const fn from_rgb8(r: u8, g: u8, b: u8) -> Self {
        Self::from_rgba8(r, g, b, 255)
    }

    /// Encodes this color into a 32-bit integer matching the native RGBA8 memory layout (`[R, G, B, A]`).
    #[inline]
    pub fn to_rgba_u32(&self) -> u32 {
        let [r, g, b, a]: [u8; 4] = (*self).into();
        u32::from_ne_bytes([r, g, b, a])
    }

    /// Decodes a 32-bit RGBA8 value into a `Color`.
    #[inline]
    pub const fn from_rgba_u32(val: u32) -> Self {
        let [r, g, b, a] = val.to_ne_bytes();
        Self::from_rgba8(r, g, b, a)
    }

    #[inline]
    pub fn as_u32(&self) -> u32 {
        self.to_rgba_u32()
    }

    /// Linearly interpolates between `self` and `target` by factor `t`.
    ///
    /// Each channel (R, G, B, A) is interpolated independently:
    ///
    /// ```text
    /// channel = self + (target - self) * t
    /// ```
    ///
    /// ## Arguments
    ///
    /// * `target` - The destination color to interpolate toward.
    /// * `t` - The interpolation parameter. Clamped to the range `[0.0, 1.0]`.
    ///   A value of `0.0` yields `self`, while `1.0` yields `target`.
    ///
    /// ## Examples
    ///
    /// ```rust
    /// use mtk::Color;
    ///
    /// let black = Color::black;
    /// let white = Color::white;
    /// let mid_gray = black.lerp(&white, 0.5);
    ///
    /// assert!((mid_gray.r - 0.5).abs() < 1e-6);
    /// assert!((mid_gray.g - 0.5).abs() < 1e-6);
    /// assert!((mid_gray.b - 0.5).abs() < 1e-6);
    /// ```
    #[inline]
    pub fn lerp(&self, target: &Color, t: f64) -> Color {
        let t_f = t.clamp(0.0, 1.0) as f32;
        Color {
            r: self.r + (target.r - self.r) * t_f,
            g: self.g + (target.g - self.g) * t_f,
            b: self.b + (target.b - self.b) * t_f,
            a: self.a + (target.a - self.a) * t_f,
        }
    }

    /// Computes the relative luminance of the color according to the WCAG 2.1 standard.
    ///
    /// Relative luminance represents the perceived brightness of any color,
    /// normalized from `0.0` (pure black) to `1.0` (pure white).
    ///
    /// ## Algorithm
    ///
    /// 1. Converts non-linear sRGB channels (`0` to `255`) to linear light (`0.0` to `1.0`):
    ///
    ///    ```text
    ///    c = channel / 255.0
    ///
    ///    linear = if c <= 0.04045 {
    ///        c / 12.92
    ///    } else {
    ///        ((c + 0.055) / 1.055) ^ 2.4
    ///    }
    ///    ```
    ///
    /// 2. Applies ITU-R BT.709 spectral sensitivity weights:
    ///
    ///    ```text
    ///    luminance = 0.2126 * r_linear + 0.7152 * g_linear + 0.0722 * b_linear
    ///    ```
    ///
    /// ## Notes
    ///
    /// * Operates only on RGB channels and ignores alpha transparency.
    /// * Translucent colors should be composited over an opaque surface first.
    ///
    /// ## Examples
    ///
    /// ```rust
    /// use mtk::Color;
    ///
    /// assert_eq!(Color::black.relative_luminance(), 0.0);
    /// assert_eq!(Color::white.relative_luminance(), 1.0);
    /// ```
    pub fn relative_luminance(&self) -> f64 {
        let to_linear = |c: f32| -> f64 {
            let c = (c as f64).clamp(0.0, 1.0);
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };

        let r_lin = to_linear(self.r);
        let g_lin = to_linear(self.g);
        let b_lin = to_linear(self.b);

        0.2126 * r_lin + 0.7152 * g_lin + 0.0722 * b_lin
    }

    /// Computes the WCAG 2.1 contrast ratio between this color and another.
    ///
    /// Returns a value ranging from `1.0` (no contrast) up to `21.0`
    /// (maximum contrast, such as black against white).
    ///
    /// ## Formula
    ///
    /// ```text
    /// ratio = (lighter_luminance + 0.05) / (darker_luminance + 0.05)
    /// ```
    ///
    /// ### WCAG 2.1 Standards
    ///
    /// * `3.0:1` - Minimum for large text (18pt+ or 14pt+ bold) and UI components (AA).
    /// * `4.5:1` - Minimum for regular body text (AA).
    /// * `7.0:1` - Enhanced contrast for regular body text (AAA).
    ///
    /// ## Examples
    ///
    /// ```rust
    /// use mtk::Color;
    ///
    /// let ratio = Color::white.contrast_ratio(&Color::black);
    /// assert!((ratio - 21.0).abs() < 0.01);
    /// ```
    pub fn contrast_ratio(&self, other: &Color) -> f64 {
        let l1 = self.relative_luminance();
        let l2 = other.relative_luminance();

        let lighter = l1.max(l2);
        let darker = l1.min(l2);

        (lighter + 0.05) / (darker + 0.05)
    }
    /// Returns the HSL saturation component of this color in the range `[0.0, 1.0]`.
    #[inline]
    pub const fn saturation(&self) -> f32 {
        self.to_hsl().1
    }

    /// Determines whether white text is preferred over black text for legibility on this background.
    ///
    /// Unlike the raw WCAG 2.1 mathematical crossover (which abruptly forces dark text at $L > 0.179$),
    /// this method uses a perceptually tuned threshold accounting for the Helmholtz-Kohlrausch effect
    /// on chromatic and saturated colors (such as red, blue, purple, and orange).
    ///
    /// Highly saturated colors maintain readability with white text up to $\sim 0.42$ relative luminance,
    /// while neutral and grayscale surfaces use the standard $\sim 0.18$ - $0.20$ threshold.
    #[inline]
    pub fn prefers_white_text(&self) -> bool {
        let s = self.saturation() as f64;
        let threshold = 0.18 + 0.24 * s;
        self.relative_luminance() < threshold
    }

    /// Selects pure white or pure black to maximize contrast against this background.
    ///
    /// Matches standard design system utilities (such as Material UI `getContrastText`).
    /// Uses [`Color::prefers_white_text`] to account for the Helmholtz-Kohlrausch effect
    /// on saturated colors (such as red, blue, and purple) while matching standard contrast
    /// behavior on neutral and achromatic backgrounds.
    ///
    /// ## Examples
    ///
    /// ```rust
    /// use mtk::Color;
    ///
    /// assert_eq!(Color::black.get_contrast_text(), Color::white);
    /// assert_eq!(Color::white.get_contrast_text(), Color::black);
    /// assert_eq!(Color::dodger_blue.get_contrast_text(), Color::white);
    /// ```
    pub fn get_contrast_text(&self) -> Color {
        if self.prefers_white_text() {
            Self::white
        } else {
            Self::black
        }
    }

    /// Generates a softened, tinted text color derived from this background
    /// while guaranteeing a minimum WCAG contrast ratio.
    ///
    /// Instead of returning pure black or white, this method blends a fraction
    /// of the background color into an off-white ([`Color::off_white`]) or
    /// off-black ([`Color::off_black`]) base tone.
    ///
    /// ## Selection Logic
    ///
    /// 1. Picks [`Color::off_white`] or [`Color::off_black`] using [`Color::prefers_white_text`].
    /// 2. If the chosen base cannot reach `min_contrast` even without tinting,
    ///    falls back directly to pure [`Color::white`] or [`Color::black`].
    /// 3. Tests candidate colors by stepping down the tint factor from `max_tint`
    ///    to `0.0` until the contrast ratio meets or exceeds `min_contrast`.
    ///
    /// ## Arguments
    ///
    /// * `min_contrast` - Minimum contrast ratio to satisfy (for example, `4.5` for AA body text).
    /// * `max_tint` - Maximum background blend factor in the range `[0.0, 1.0]`.
    ///   Values between `0.08` and `0.15` (8% to 15%) provide subtle tinting without
    ///   breaking accessibility.
    ///
    /// ## Examples
    ///
    /// ```
    /// use mtk::Color;
    ///
    /// let navy = Color::Hex(0x0a192fff);
    /// let text_color = navy.get_tinted_contrast_text(4.5, 0.12);
    ///
    /// assert!(navy.contrast_ratio(&text_color) >= 4.5);
    /// ```
    pub fn get_tinted_contrast_text(&self, min_contrast: f64, max_tint: f64) -> Color {
        let use_white = self.prefers_white_text();

        let base_text = if use_white {
            Self::off_white
        } else {
            Self::off_black
        };

        // If the base color cannot hit the target, return untinted pure fallback
        if self.contrast_ratio(&base_text) < min_contrast {
            return if use_white { Self::white } else { Self::black };
        }

        let steps = 15;
        for step in (0..=steps).rev() {
            let current_tint = (step as f64 / steps as f64) * max_tint;
            let candidate = base_text.lerp(self, current_tint);

            if self.contrast_ratio(&candidate) >= min_contrast {
                return candidate;
            }
        }

        base_text
    }
}

impl Color {
    /// Composites this color over an opaque backdrop using standard alpha blending.
    pub fn over(&self, backdrop: &Color) -> Color {
        if self.a >= 1.0 {
            return *self;
        }
        if self.a <= 0.0 {
            return *backdrop;
        }

        let alpha = self.a.clamp(0.0, 1.0);
        let inv = 1.0 - alpha;

        Color {
            r: self.r * alpha + backdrop.r * inv,
            g: self.g * alpha + backdrop.g * inv,
            b: self.b * alpha + backdrop.b * inv,
            a: 1.0,
        }
    }
}

impl Color {
    /// Determines an accessible, tinted text color for this background.
    /// `backdrop` is the surface behind this color (used if `self.a < 255`).
    pub fn get_tinted_contrast_text_on(
        &self,
        backdrop: &Color,
        min_contrast: f64,
        max_tint: f64,
    ) -> Color {
        let effective_bg = self.over(backdrop);
        let use_white = effective_bg.prefers_white_text();

        let base_text = if use_white {
            Self::off_white
        } else {
            Self::off_black
        };

        if effective_bg.contrast_ratio(&base_text) < min_contrast {
            return if use_white { Self::white } else { Self::black };
        }

        let steps = 15;
        for step in (0..=steps).rev() {
            let current_tint = (step as f64 / steps as f64) * max_tint;
            let mut candidate = base_text.lerp(&effective_bg, current_tint);
            candidate.a = 1.0;

            if effective_bg.contrast_ratio(&candidate) >= min_contrast {
                return candidate;
            }
        }

        base_text
    }
}

impl Color {
    /// Produces the photographic negative by inverting RGB channels.
    #[inline]
    pub const fn invert(&self) -> Color {
        Color {
            r: 1.0 - self.r,
            g: 1.0 - self.g,
            b: 1.0 - self.b,
            a: self.a,
        }
    }

    /// Adjusts the color toward black by a given factor or percentage.
    ///
    /// `by_percent` accepts either a normalized factor in `[0.0, 1.0]` (e.g. `0.2` for 20%)
    /// or a percentage in `[0.0, 100.0]` (e.g. `20.0` for 20%). Values are clamped safely.
    /// The alpha channel remains unchanged.
    ///
    /// ## Examples
    ///
    /// ```rust
    /// use mtk::Color;
    ///
    /// let red = Color::new(1.0, 0.0, 0.0, 1.0);
    /// let darker_red = red.darker(0.2);
    /// assert_eq!(darker_red, red.darker(20.0));
    /// assert!((darker_red.r - 0.8).abs() < 1e-6);
    /// ```
    pub const fn darker(&self, by_percent: f32) -> Color {
        let factor = if by_percent.is_nan() || by_percent <= 0.0 {
            0.0
        } else if by_percent > 1.0 {
            (by_percent / 100.0).min(1.0)
        } else {
            by_percent
        };
        let scale = 1.0 - factor;
        Color {
            r: self.r * scale,
            g: self.g * scale,
            b: self.b * scale,
            a: self.a,
        }
    }

    /// Adjusts the color toward white by a given factor or percentage.
    ///
    /// `by_percent` accepts either a normalized factor in `[0.0, 1.0]` (e.g. `0.2` for 20%)
    /// or a percentage in `[0.0, 100.0]` (e.g. `20.0` for 20%). Values are clamped safely.
    /// The alpha channel remains unchanged.
    ///
    /// ## Examples
    ///
    /// ```rust
    /// use mtk::Color;
    ///
    /// let black = Color::black;
    /// let lightened = black.lighter(0.2);
    /// assert_eq!(lightened, black.lighter(20.0));
    /// assert!((lightened.r - 0.2).abs() < 1e-6);
    /// ```
    pub const fn lighter(&self, by_percent: f32) -> Color {
        let factor = if by_percent.is_nan() || by_percent <= 0.0 {
            0.0
        } else if by_percent > 1.0 {
            (by_percent / 100.0).min(1.0)
        } else {
            by_percent
        };
        Color {
            r: self.r + (1.0 - self.r) * factor,
            g: self.g + (1.0 - self.g) * factor,
            b: self.b + (1.0 - self.b) * factor,
            a: self.a,
        }
    }

    /// Returns a copy of the color with its alpha channel multiplied by `factor` in `[0.0, 1.0]`.
    pub const fn fade(&self, factor: f32) -> Color {
        let f = if factor.is_nan() || factor <= 0.0 {
            0.0
        } else if factor >= 1.0 {
            1.0
        } else {
            factor
        };
        Color {
            r: self.r,
            g: self.g,
            b: self.b,
            a: self.a * f,
        }
    }

    /// Converts this color to grayscale using standard ITU-R BT.709 luminance weights.
    /// The alpha channel is preserved.
    pub const fn grayscale(&self) -> Color {
        let gray = 0.2126 * self.r + 0.7152 * self.g + 0.0722 * self.b;
        Color {
            r: gray,
            g: gray,
            b: gray,
            a: self.a,
        }
    }

    /// Returns `true` if the color is perceptually dark (meaning light/white text is preferred on it).
    #[inline]
    pub fn is_dark(&self) -> bool {
        self.prefers_white_text()
    }

    /// Returns `true` if the color is perceptually light (meaning dark/black text is preferred on it).
    #[inline]
    pub fn is_light(&self) -> bool {
        !self.is_dark()
    }
}

impl From<Color> for u32 {
    #[inline]
    fn from(c: Color) -> Self {
        c.to_rgba_u32()
    }
}

impl From<u32> for Color {
    #[inline]
    fn from(val: u32) -> Self {
        Color::from_rgba_u32(val)
    }
}

impl Color {
    /// Red color
    pub const red: Color = Color::from_rgb8(255, 0, 0);

    /// Green color
    pub const green: Color = Color::from_rgb8(0, 255, 0);

    /// Blue color
    pub const blue: Color = Color::from_rgb8(0, 0, 255);

    /// White color
    pub const white: Color = Color::from_rgb8(255, 255, 255);

    /// Black color
    pub const black: Color = Color::from_rgb8(0, 0, 0);

    // Off Black Color
    pub const off_black: Color = Color::from_rgb8(18, 18, 24);

    // Off White Color
    pub const off_white: Color = Color::from_rgb8(248, 249, 250);

    /// Transparent color
    pub const transparent: Color = Color::new(0.0, 0.0, 0.0, 0.0);

    /// Dodger Blue - a nice color
    pub const dodger_blue: Color = Color::from_rgb8(30, 144, 255);

    /// LL Blue - I like this one a lot
    pub const ll_blue: Color = Color::Hex(0x4455eeff);

    /// Firefox Blue - Firefox selection blue color
    pub const firefox_blue: Color = Color::Hex(0x3584e4ff);

    /// Mid Gray color
    pub const gray: Color = Color::from_rgb8(128, 128, 128);

    /// Light Gray color
    pub const light_gray: Color = Color::from_rgb8(211, 211, 211);

    /// Dark Gray color
    pub const dark_gray: Color = Color::from_rgb8(80, 80, 80);

    /// Yellow color
    pub const yellow: Color = Color::from_rgb8(255, 255, 0);

    /// Orange color
    pub const orange: Color = Color::from_rgb8(255, 165, 0);

    /// Purple color
    pub const purple: Color = Color::from_rgb8(128, 0, 128);

    /// Cyan color
    pub const cyan: Color = Color::from_rgb8(0, 255, 255);

    /// Magenta color
    pub const magenta: Color = Color::from_rgb8(255, 0, 255);

    /// Transform raw hex into RGBA componnent
    /// **FORMAT: RRGGBBAA**
    #[allow(non_snake_case)]
    pub const fn Hex(hex: u32) -> Color {
        let r = ((hex >> (8 * 3)) & 0xFF) as u8;
        let g = ((hex >> (8 * 2)) & 0xFF) as u8;
        let b = ((hex >> 8) & 0xFF) as u8;
        let a = (hex & 0xFF) as u8;

        Color::from_rgba8(r, g, b, a)
    }

    /// Set an alpha value for the color (0-255).
    #[inline]
    pub const fn with_alpha(mut self, value: u8) -> Self {
        self.a = value as f32 / 255.0;
        self
    }

    /// Sets the alpha channel from a normalized float in `[0.0, 1.0]`.
    /// Values outside `[0.0, 1.0]` or NaN are clamped safely.
    ///
    /// ## Examples
    ///
    /// ```rust
    /// use mtk::Color;
    ///
    /// let c = Color::white.with_alphaf(0.5);
    /// assert_eq!(c.a, 0.5);
    /// ```
    #[inline]
    pub fn with_alphaf(mut self, alpha: f32) -> Self {
        let a = if alpha.is_nan() || alpha <= 0.0 {
            0.0
        } else if alpha >= 1.0 {
            1.0
        } else {
            alpha
        };
        self.a = a;
        self
    }

    /// Returns the alpha channel normalized to `[0.0, 1.0]`.
    #[inline]
    pub const fn alpha_f32(&self) -> f32 {
        self.a
    }

    /// Returns a copy with the red channel replaced (0-255).
    #[inline]
    pub const fn with_red(mut self, r: u8) -> Self {
        self.r = r as f32 / 255.0;
        self
    }

    /// Returns a copy with the green channel replaced (0-255).
    #[inline]
    pub const fn with_green(mut self, g: u8) -> Self {
        self.g = g as f32 / 255.0;
        self
    }

    /// Returns a copy with the blue channel replaced (0-255).
    #[inline]
    pub const fn with_blue(mut self, b: u8) -> Self {
        self.b = b as f32 / 255.0;
        self
    }

    /// Returns `true` if this color is completely transparent (`a <= 0.0`).
    #[inline]
    pub const fn is_transparent(&self) -> bool {
        self.a <= 0.0
    }

    /// Returns `true` if this color is completely opaque (`a >= 1.0`).
    #[inline]
    pub const fn is_opaque(&self) -> bool {
        self.a >= 1.0
    }
}

impl Color {
    /// Creates a new Color from HSL values.
    ///
    /// * `h` - Hue in degrees (0.0 - 360.0)
    /// * `s` - Saturation (0.0 - 1.0)
    /// * `l` - Lightness (0.0 - 1.0)
    pub const fn from_hsl(h: f32, mut s: f32, mut l: f32) -> Self {
        if s > 1.0 {
            s /= 100.0;
        }
        if l > 1.0 {
            l /= 100.0;
        }

        let (r, g, b) = if s == 0.0 {
            // Achromatic (Grey)
            (l, l, l)
        } else {
            let q = if l < 0.5 {
                l * (1.0 + s)
            } else {
                l + s - l * s
            };
            let p = 2.0 * l - q;

            // Normalize Hue to 0.0 - 1.0
            let h_norm = h / 360.0;

            (
                hue_to_rgb(p, q, h_norm + 1.0 / 3.0),
                hue_to_rgb(p, q, h_norm),
                hue_to_rgb(p, q, h_norm - 1.0 / 3.0),
            )
        };

        Self {
            r: r.clamp(0.0, 1.0),
            g: g.clamp(0.0, 1.0),
            b: b.clamp(0.0, 1.0),
            a: 1.0,
        }
    }

    /// Same as from_hsl, but with an alpha channel (0.0 - 1.0)
    pub const fn from_hsla(h: f32, s: f32, l: f32, a: f32) -> Self {
        let mut color = Self::from_hsl(h, s, l);
        color.a = a.clamp(0.0, 1.0);
        color
    }

    /// Converts this color into Hue, Saturation, and Lightness (HSL).
    ///
    /// * `h` - Hue in degrees `[0.0, 360.0)`
    /// * `s` - Saturation `[0.0, 1.0]`
    /// * `l` - Lightness `[0.0, 1.0]`
    pub const fn to_hsl(&self) -> (f32, f32, f32) {
        let r = self.r;
        let g = self.g;
        let b = self.b;

        let max = r.max(g.max(b));
        let min = r.min(g.min(b));
        let delta = max - min;

        let l = (max + min) / 2.0;

        if delta.abs() < 1e-6 {
            return (0.0, 0.0, l);
        }

        let s = if l > 0.5 {
            delta / (2.0 - max - min)
        } else {
            delta / (max + min)
        };

        let mut h = if (max - r).abs() < 1e-6 {
            (g - b) / delta + (if g < b { 6.0 } else { 0.0 })
        } else if (max - g).abs() < 1e-6 {
            (b - r) / delta + 2.0
        } else {
            (r - g) / delta + 4.0
        };

        h *= 60.0;
        if h >= 360.0 {
            h -= 360.0;
        }

        (h, s, l)
    }

    /// Converts this color into Hue, Saturation, Lightness, and Alpha (HSLA).
    ///
    /// * `h` - Hue in degrees `[0.0, 360.0)`
    /// * `s` - Saturation `[0.0, 1.0]`
    /// * `l` - Lightness `[0.0, 1.0]`
    /// * `a` - Alpha `[0.0, 1.0]`
    pub fn to_hsla(&self) -> (f32, f32, f32, f32) {
        let (h, s, l) = self.to_hsl();
        (h, s, l, self.alpha_f32())
    }

    /// Increases color saturation in HSL space.
    ///
    /// `by_percent` accepts either `[0.0, 1.0]` (e.g. `0.2` for +20%) or `[0.0, 100.0]`.
    /// The alpha channel is preserved.
    pub fn saturate(&self, by_percent: f32) -> Color {
        let factor = if by_percent.is_nan() || by_percent <= 0.0 {
            0.0
        } else if by_percent > 1.0 {
            (by_percent / 100.0).min(1.0)
        } else {
            by_percent
        };
        let (h, s, l) = self.to_hsl();
        let new_s = (s + (1.0 - s) * factor).clamp(0.0, 1.0);
        let mut c = Self::from_hsl(h, new_s, l);
        c.a = self.a;
        c
    }

    /// Decreases color saturation in HSL space.
    ///
    /// `by_percent` accepts either `[0.0, 1.0]` (e.g. `0.2` for -20%) or `[0.0, 100.0]`.
    /// The alpha channel is preserved.
    pub fn desaturate(&self, by_percent: f32) -> Color {
        let factor = if by_percent.is_nan() || by_percent <= 0.0 {
            0.0
        } else if by_percent > 1.0 {
            (by_percent / 100.0).min(1.0)
        } else {
            by_percent
        };
        let (h, s, l) = self.to_hsl();
        let new_s = (s * (1.0 - factor)).clamp(0.0, 1.0);
        let mut c = Self::from_hsl(h, new_s, l);
        c.a = self.a;
        c
    }
}

// Helper function for HSL conversion
const fn hue_to_rgb(p: f32, q: f32, mut t: f32) -> f32 {
    if t < 0.0 {
        t += 1.0;
    }
    if t > 1.0 {
        t -= 1.0;
    }

    if t < 1.0 / 6.0 {
        return p + (q - p) * 6.0 * t;
    }
    if t < 1.0 / 2.0 {
        return q;
    }
    if t < 2.0 / 3.0 {
        return p + (q - p) * (2.0 / 3.0 - t) * 6.0;
    }
    p
}

impl Default for Color {
    fn default() -> Self {
        Color::transparent
    }
}

#[inline]
fn srgb_channel_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

#[inline]
fn linear_channel_to_srgb(c: f32) -> f32 {
    if c <= 0.0031308 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

impl Color {
    /// Converts the sRGB color to linear RGB.
    #[inline]
    pub fn to_linear_rgba_f32(&self) -> [f32; 4] {
        [
            srgb_channel_to_linear(self.r),
            srgb_channel_to_linear(self.g),
            srgb_channel_to_linear(self.b),
            self.a,
        ]
    }

    /// Creates a `Color` from Oklab perceptual color coordinates (`L` in `[0, 1]`, `a`, `b`, `alpha` in `[0, 1]`).
    #[inline]
    pub fn from_oklab(l: f32, a: f32, b: f32, alpha: f32) -> Self {
        let l_ = l + 0.396_337_78 * a + 0.215_803_76 * b;
        let m_ = l - 0.105_561_346 * a - 0.063_854_17 * b;
        let s_ = l - 0.089_484_18 * a - 1.291_485_5 * b;

        let l3 = l_ * l_ * l_;
        let m3 = m_ * m_ * m_;
        let s3 = s_ * s_ * s_;

        let r_lin = 4.076_741_7 * l3 - 3.307_711_6 * m3 + 0.230_969_93 * s3;
        let g_lin = -1.268_438 * l3 + 2.609_757_4 * m3 - 0.341_319_4 * s3;
        let b_lin = -0.004_196_086_3 * l3 - 0.703_418_6 * m3 + 1.707_614_7 * s3;

        Self {
            r: linear_channel_to_srgb(r_lin).clamp(0.0, 1.0),
            g: linear_channel_to_srgb(g_lin).clamp(0.0, 1.0),
            b: linear_channel_to_srgb(b_lin).clamp(0.0, 1.0),
            a: alpha.clamp(0.0, 1.0),
        }
    }

    /// Converts this `Color` into Oklab coordinates `(L, a, b, alpha)`.
    #[inline]
    pub fn to_oklab(&self) -> (f32, f32, f32, f32) {
        let r = srgb_channel_to_linear(self.r);
        let g = srgb_channel_to_linear(self.g);
        let b = srgb_channel_to_linear(self.b);

        let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
        let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
        let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();

        (
            0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
            1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
            0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
            self.a,
        )
    }

    /// Creates a `Color` from Oklch cylindrical coordinates (`L` in `[0, 1]`, chroma `C >= 0`, hue `h_deg` in degrees, `alpha` in `[0, 1]`).
    #[inline]
    pub fn from_oklch(l: f32, c: f32, h_deg: f32, alpha: f32) -> Self {
        let h_rad = h_deg.to_radians();
        Self::from_oklab(l, c * h_rad.cos(), c * h_rad.sin(), alpha)
    }

    /// Converts this `Color` into Oklch coordinates `(L, C, h_deg, alpha)`.
    #[inline]
    pub fn to_oklch(&self) -> (f32, f32, f32, f32) {
        let (l, a, b, alpha) = self.to_oklab();
        let c = (a * a + b * b).sqrt();
        let mut h = b.atan2(a).to_degrees();
        if h < 0.0 {
            h += 360.0;
        }
        (l, c, h, alpha)
    }

    /// Creates a new `Color` from normalized floating-point channels in `[0.0, 1.0]`.
    /// Values outside `[0.0, 1.0]` or NaN are clamped safely.
    #[inline]
    pub fn from_rgba_f32(r: f32, g: f32, b: f32, a: f32) -> Self {
        let clamp = |v: f32| -> f32 {
            if v.is_nan() || v <= 0.0 {
                0.0
            } else if v >= 1.0 {
                1.0
            } else {
                v
            }
        };
        Self {
            r: clamp(r),
            g: clamp(g),
            b: clamp(b),
            a: clamp(a),
        }
    }

    /// Creates an opaque `Color` from normalized RGB floating-point channels in `[0.0, 1.0]`.
    #[inline]
    pub fn from_rgb_f32(r: f32, g: f32, b: f32) -> Self {
        Self::from_rgba_f32(r, g, b, 1.0)
    }

    /// Returns the RGBA channels as normalized floats in `[0.0, 1.0]`.
    #[inline]
    pub const fn to_rgba_f32(&self) -> [f32; 4] {
        [self.r, self.g, self.b, self.a]
    }
}

/// The channels as the renderer sends them to the GPU: sRGB-encoded, as
/// stored. The renderer blends encoded values, like CSS, so a translucent
/// color over another mixes the way it does in a browser. Use
/// [`Color::to_linear_rgba_f32`] for linear light.
impl From<Color> for [f32; 4] {
    #[inline]
    fn from(color: Color) -> Self {
        color.to_rgba_f32()
    }
}

impl From<Color> for [u8; 4] {
    #[inline]
    fn from(color: Color) -> Self {
        let to_u8 = |v: f32| -> u8 {
            if v.is_nan() || v <= 0.0 {
                0
            } else if v >= 1.0 {
                255
            } else {
                (v * 255.0).round() as u8
            }
        };
        [
            to_u8(color.r),
            to_u8(color.g),
            to_u8(color.b),
            to_u8(color.a),
        ]
    }
}

/// Error returned when parsing a hex color string fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseColorError {
    InvalidLength,
    InvalidCharacter(char),
}

impl std::fmt::Display for ParseColorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidLength => write!(f, "invalid hex color string length"),
            Self::InvalidCharacter(c) => write!(f, "invalid hex character '{c}'"),
        }
    }
}

impl std::error::Error for ParseColorError {}

impl Color {
    /// Parses a hexadecimal color string into a `Color`.
    ///
    /// Supports the following formats (case-insensitive, with or without `#` or `0x`):
    /// - `RGB` (3 hex digits, 4-bit per channel, alpha = 255)
    /// - `RGBA` (4 hex digits, 4-bit per channel)
    /// - `RRGGBB` (6 hex digits, 8-bit per channel, alpha = 255)
    /// - `RRGGBBAA` (8 hex digits, 8-bit per channel)
    ///
    /// ## Examples
    ///
    /// ```rust
    /// use mtk::Color;
    ///
    /// assert_eq!(Color::from_hex_str("#ff0000").unwrap(), Color::red);
    /// assert_eq!(Color::from_hex_str("00ff00").unwrap(), Color::green);
    /// assert_eq!(Color::from_hex_str("#0000ff80").unwrap(), Color::blue.with_alpha(128));
    /// assert_eq!(Color::from_hex_str("#f00").unwrap(), Color::red);
    /// ```
    pub fn from_hex_str(s: &str) -> Result<Self, ParseColorError> {
        let s = s.trim();
        let s = s.strip_prefix('#').unwrap_or(s);
        let s = s
            .strip_prefix("0x")
            .or_else(|| s.strip_prefix("0X"))
            .unwrap_or(s);

        let parse_nibble = |c: char| -> Result<u8, ParseColorError> {
            c.to_digit(16)
                .map(|d| d as u8)
                .ok_or(ParseColorError::InvalidCharacter(c))
        };

        match s.len() {
            3 => {
                let mut chars = s.chars();
                let r = parse_nibble(chars.next().unwrap())?;
                let g = parse_nibble(chars.next().unwrap())?;
                let b = parse_nibble(chars.next().unwrap())?;
                Ok(Color::from_rgba8(r * 17, g * 17, b * 17, 255))
            }
            4 => {
                let mut chars = s.chars();
                let r = parse_nibble(chars.next().unwrap())?;
                let g = parse_nibble(chars.next().unwrap())?;
                let b = parse_nibble(chars.next().unwrap())?;
                let a = parse_nibble(chars.next().unwrap())?;
                Ok(Color::from_rgba8(r * 17, g * 17, b * 17, a * 17))
            }
            6 => {
                let bytes = s.as_bytes();
                let r = hex_pair(bytes[0], bytes[1])?;
                let g = hex_pair(bytes[2], bytes[3])?;
                let b = hex_pair(bytes[4], bytes[5])?;
                Ok(Color::from_rgba8(r, g, b, 255))
            }
            8 => {
                let bytes = s.as_bytes();
                let r = hex_pair(bytes[0], bytes[1])?;
                let g = hex_pair(bytes[2], bytes[3])?;
                let b = hex_pair(bytes[4], bytes[5])?;
                let a = hex_pair(bytes[6], bytes[7])?;
                Ok(Color::from_rgba8(r, g, b, a))
            }
            _ => Err(ParseColorError::InvalidLength),
        }
    }

    /// Formats the color as an 8-character hex string prefixed with `#` (`#rrggbbaa`).
    pub fn to_hex_string(&self) -> String {
        let [r, g, b, a]: [u8; 4] = (*self).into();
        format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
    }

    /// Formats the RGB channels as a 6-character hex string prefixed with `#` (`#rrggbb`).
    pub fn to_hex_rgb(&self) -> String {
        let [r, g, b, _]: [u8; 4] = (*self).into();
        format!("#{r:02x}{g:02x}{b:02x}")
    }
}

fn hex_pair(h: u8, l: u8) -> Result<u8, ParseColorError> {
    let dh = (h as char)
        .to_digit(16)
        .ok_or(ParseColorError::InvalidCharacter(h as char))? as u8;
    let dl = (l as char)
        .to_digit(16)
        .ok_or(ParseColorError::InvalidCharacter(l as char))? as u8;
    Ok((dh << 4) | dl)
}

impl std::str::FromStr for Color {
    type Err = ParseColorError;

    #[inline]
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::from_hex_str(s)
    }
}

pub mod macros {
    /// Defines a color using a named preset or a Hex literal.
    ///
    /// # Hex Format
    /// When using a literal, the format must be **0xRRGGBBAA**.
    /// * **RR**: Red (00-FF)
    /// * **GG**: Green (00-FF)
    /// * **BB**: Blue (00-FF)
    /// * **AA**: Alpha (00-FF, where FF is opaque)
    ///
    /// # Examples
    /// ```no_run
    /// # use mtk::*;
    /// clr!(red);           // Named color
    /// clr!(0xFF0000FF);    // Opaque Red
    /// clr!(0x00FF0080);    // Semi-transparent Green
    /// ```
    #[macro_export]
    macro_rules! clr {
        ($name:ident) => {
            $crate::colors::Color::$name
        };
        ($hex:literal) => {
            $crate::colors::Color::Hex($hex)
        };
    }

    /// Creates a solid opaque color from RGB components.
    ///
    /// Arguments should be `u8` (0-255). Alpha is set to 255 (Opaque).
    ///
    /// # Example
    /// ```no_run
    /// # use mtk::*;
    /// # let _c: Color =
    /// rgb!(255, 0, 0) // Red
    /// # ;
    /// ```
    #[macro_export]
    macro_rules! rgb {
        ($r:expr, $g:expr, $b:expr) => {
            $crate::colors::Color::from_rgb8($r, $g, $b)
        };
    }

    /// Creates a color from RGBA components.
    ///
    /// Arguments should be `u8` (0-255).
    ///
    /// # Example
    /// ```no_run
    /// # use mtk::*;
    /// # let _c: Color =
    /// rgba!(255, 0, 0, 128) // 50% transparent Red
    /// # ;
    /// ```
    #[macro_export]
    macro_rules! rgba {
        ($r:expr, $g:expr, $b:expr, $a:expr) => {
            $crate::colors::Color::from_rgba8($r, $g, $b, $a)
        };
    }

    /// Creates a color from Hue, Saturation, and Lightness.
    ///
    /// # Arguments
    /// * `h` - Hue in degrees (0 - 360)
    /// * `s` - Saturation (0.0 - 1.0)
    /// * `l` - Lightness (0.0 - 1.0)
    ///
    /// # Example
    /// ```no_run
    /// # use mtk::*;
    /// let red = hsl!(0, 1.0, 0.5);
    /// let pastel_blue = hsl!(200, 0.7, 0.8);
    /// ```
    #[macro_export]
    macro_rules! hsl {
        ($h:expr, $s:expr, $l:expr) => {
            $crate::colors::Color::from_hsl($h as f32, $s as f32, $l as f32)
        };
    }

    /// Creates a color from Hue, Saturation, Lightness, and Alpha.
    ///
    /// # Arguments
    /// * `h` - Hue in degrees (0 - 360)
    /// * `s` - Saturation (0.0 - 1.0)
    /// * `l` - Lightness (0.0 - 1.0)
    /// * `a` - Alpha (0.0 - 1.0)
    ///
    /// # Example
    /// ```no_run
    /// # use mtk::*;
    /// let transparent_red = hsla!(0, 1.0, 0.5, 0.5);
    /// ```
    #[macro_export]
    macro_rules! hsla {
        ($h:expr, $s:expr, $l:expr, $a:expr) => {
            $crate::colors::Color::from_hsla($h as f32, $s as f32, $l as f32, $a as f32)
        };
    }

    /// Creates an opaque color from Oklab coordinates (`L`, `a`, `b`).
    #[macro_export]
    macro_rules! oklab {
        ($l:expr, $a:expr, $b:expr) => {
            $crate::colors::Color::from_oklab($l as f32, $a as f32, $b as f32, 1.0)
        };
        ($l:expr, $a:expr, $b:expr, $alpha:expr) => {
            $crate::colors::Color::from_oklab($l as f32, $a as f32, $b as f32, $alpha as f32)
        };
    }

    /// Creates a color from Oklch cylindrical coordinates (`L`, `C`, `h_deg`).
    #[macro_export]
    macro_rules! oklch {
        ($l:expr, $c:expr, $h:expr) => {
            $crate::colors::Color::from_oklch($l as f32, $c as f32, $h as f32, 1.0)
        };
        ($l:expr, $c:expr, $h:expr, $alpha:expr) => {
            $crate::colors::Color::from_oklch($l as f32, $c as f32, $h as f32, $alpha as f32)
        };
    }
}

/// A color stop along a linear or radial gradient ramp.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorStop {
    /// Position along the gradient line: 0.0 at its start, 1.0 at its end.
    /// As in CSS, a stop may lie outside that range: the gradient goes on
    /// past the box, which shows only its `0.0..=1.0` part.
    pub position: f32,
    /// Color at this stop position.
    pub color: Color,
}

impl ColorStop {
    /// Creates a color stop at `position`, which may lie outside `0.0..=1.0`
    /// (a feather that starts before the box and sweeps out past it).
    pub fn new(position: f32, color: Color) -> Self {
        Self { position, color }
    }
}

/// A linear color gradient interpolating across a specific angle.
#[derive(Clone, Debug, PartialEq)]
pub struct LinearGradient {
    /// Angle in degrees. 0° = to top, 90° = to right, 180° = to bottom, 270° = to left (matches CSS).
    pub angle: f32,
    /// Color stops along the gradient vector.
    pub stops: Vec<ColorStop>,
}

impl LinearGradient {
    /// Creates a linear gradient with a custom angle in degrees and color stops.
    pub fn new(angle: f32, stops: impl IntoIterator<Item = ColorStop>) -> Self {
        Self {
            angle,
            stops: stops.into_iter().collect(),
        }
    }

    /// Creates a vertical linear gradient from top to bottom (180°).
    pub fn vertical(from: Color, to: Color) -> Self {
        Self::new(180.0, [ColorStop::new(0.0, from), ColorStop::new(1.0, to)])
    }

    /// Creates a horizontal linear gradient from left to right (90°).
    pub fn horizontal(from: Color, to: Color) -> Self {
        Self::new(90.0, [ColorStop::new(0.0, from), ColorStop::new(1.0, to)])
    }

    /// Creates an angled linear gradient between two colors.
    pub fn angled(angle: f32, from: Color, to: Color) -> Self {
        Self::new(angle, [ColorStop::new(0.0, from), ColorStop::new(1.0, to)])
    }

    /// Evaluates the interpolated color at normalized position `t` (0.0 to 1.0).
    pub fn sample_at(&self, t: f32) -> Color {
        if self.stops.is_empty() {
            return Color::transparent;
        }
        if self.stops.len() == 1 || t <= self.stops[0].position {
            return self.stops[0].color;
        }
        if t >= self.stops.last().unwrap().position {
            return self.stops.last().unwrap().color;
        }
        for i in 0..self.stops.len() - 1 {
            let s0 = &self.stops[i];
            let s1 = &self.stops[i + 1];
            if t >= s0.position && t <= s1.position {
                let range = (s1.position - s0.position).max(1e-4);
                let factor = ((t - s0.position) / range).clamp(0.0, 1.0);
                return s0.color.lerp(&s1.color, factor as f64);
            }
        }
        self.stops.last().unwrap().color
    }

    /// Evaluates the gradient color at normalized UV coordinate `(u, v)` where `(0, 0)` is top-left and `(1, 1)` is bottom-right.
    pub fn sample_uv(&self, uv: (f32, f32)) -> Color {
        let rad = self.angle.to_radians();
        let dir = (rad.sin(), -rad.cos());
        let half_extent = (0.5 * (dir.0.abs() + dir.1.abs())).max(0.0001);
        let t = (((uv.0 - 0.5) * dir.0 + (uv.1 - 0.5) * dir.1) / (2.0 * half_extent) + 0.5)
            .clamp(0.0, 1.0);
        self.sample_at(t)
    }
}

/// A radial color gradient radiating outward from a center point.
#[derive(Clone, Debug, PartialEq)]
pub struct RadialGradient {
    /// Normalized center coordinate `(x, y)` where `(0.5, 0.5)` is the center of the element.
    pub center: (f32, f32),
    /// Normalized radius where `0.5` extends to the element boundaries from center.
    pub radius: f32,
    /// Color stops radiating from center outward.
    pub stops: Vec<ColorStop>,
}

impl RadialGradient {
    /// Creates a radial gradient with custom center, radius, and color stops.
    pub fn new(
        center: (f32, f32),
        radius: f32,
        stops: impl IntoIterator<Item = ColorStop>,
    ) -> Self {
        Self {
            center,
            radius,
            stops: stops.into_iter().collect(),
        }
    }

    /// Creates a circular radial gradient radiating from container center `(0.5, 0.5)` with radius `0.5`.
    pub fn circle(from: Color, to: Color) -> Self {
        Self::new(
            (0.5, 0.5),
            0.5,
            [ColorStop::new(0.0, from), ColorStop::new(1.0, to)],
        )
    }

    /// Evaluates the interpolated color at normalized distance `t` (0.0 to 1.0).
    pub fn sample_at(&self, t: f32) -> Color {
        if self.stops.is_empty() {
            return Color::transparent;
        }
        if self.stops.len() == 1 || t <= self.stops[0].position {
            return self.stops[0].color;
        }
        if t >= self.stops.last().unwrap().position {
            return self.stops.last().unwrap().color;
        }
        for i in 0..self.stops.len() - 1 {
            let s0 = &self.stops[i];
            let s1 = &self.stops[i + 1];
            if t >= s0.position && t <= s1.position {
                let range = (s1.position - s0.position).max(1e-4);
                let factor = ((t - s0.position) / range).clamp(0.0, 1.0);
                return s0.color.lerp(&s1.color, factor as f64);
            }
        }
        self.stops.last().unwrap().color
    }

    /// Evaluates the radial gradient color at normalized UV coordinate `(u, v)`.
    pub fn sample_uv(&self, uv: (f32, f32)) -> Color {
        let dx = uv.0 - self.center.0;
        let dy = uv.1 - self.center.1;
        let dist = (dx * dx + dy * dy).sqrt();
        let t = (dist / self.radius.max(0.0001)).clamp(0.0, 1.0);
        self.sample_at(t)
    }
}

/// Defines the background fill of a UI element (solid color, linear gradient, or radial gradient).
#[derive(Clone, Debug, PartialEq)]
pub enum Background {
    /// Flat solid color fill.
    Color(Color),
    /// Multi-stop linear gradient.
    Linear(LinearGradient),
    /// Multi-stop radial gradient.
    Radial(RadialGradient),
}

impl Background {
    /// Returns `true` if the background is completely transparent or empty.
    pub fn is_transparent(&self) -> bool {
        match self {
            Background::Color(c) => c.is_transparent(),
            Background::Linear(l) => {
                l.stops.is_empty() || l.stops.iter().all(|s| s.color.is_transparent())
            }
            Background::Radial(r) => {
                r.stops.is_empty() || r.stops.iter().all(|s| s.color.is_transparent())
            }
        }
    }

    /// Returns the primary color if solid, or the first stop color if a gradient.
    pub fn primary_color(&self) -> Color {
        match self {
            Background::Color(c) => *c,
            Background::Linear(l) => l
                .stops
                .first()
                .map(|s| s.color)
                .unwrap_or(Color::transparent),
            Background::Radial(r) => r
                .stops
                .first()
                .map(|s| s.color)
                .unwrap_or(Color::transparent),
        }
    }

    /// Evaluates the background color at normalized coordinate `(u, v)` (0.0 to 1.0).
    pub fn sample_uv(&self, uv: (f32, f32)) -> Color {
        match self {
            Background::Color(c) => *c,
            Background::Linear(lin) => lin.sample_uv(uv),
            Background::Radial(rad) => rad.sample_uv(uv),
        }
    }
}

impl Default for Background {
    fn default() -> Self {
        Background::Color(Color::transparent)
    }
}

impl From<Color> for Background {
    fn from(c: Color) -> Self {
        Background::Color(c)
    }
}

impl From<LinearGradient> for Background {
    fn from(g: LinearGradient) -> Self {
        Background::Linear(g)
    }
}

impl From<RadialGradient> for Background {
    fn from(g: RadialGradient) -> Self {
        Background::Radial(g)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_prefers_white_text_on_saturated_and_neutral_colors() {
        // Neutral colors
        assert!(Color::black.prefers_white_text());
        assert!(!Color::white.prefers_white_text());

        let dark_slate = Color::from_rgb8(30, 41, 59);
        assert!(dark_slate.prefers_white_text());

        let light_gray = Color::from_rgb8(226, 232, 240);
        assert!(!light_gray.prefers_white_text());

        // Saturated colors that human eyes prefer with white text
        assert!(Color::dodger_blue.prefers_white_text());

        let red_500 = Color::from_rgb8(239, 68, 68);
        assert!(red_500.prefers_white_text());

        let purple_500 = Color::from_rgb8(168, 85, 247);
        assert!(purple_500.prefers_white_text());

        let orange_500 = Color::from_rgb8(249, 115, 22);
        assert!(orange_500.prefers_white_text());

        let pure_red = Color::from_rgb8(255, 0, 0);
        assert!(pure_red.prefers_white_text());

        // High-luminance saturated colors that still require black text
        let yellow = Color::from_rgb8(255, 255, 0);
        assert!(!yellow.prefers_white_text());

        let amber_400 = Color::from_rgb8(251, 191, 36);
        assert!(!amber_400.prefers_white_text());
    }

    #[test]
    fn test_get_contrast_text_perceptual() {
        assert_eq!(Color::black.get_contrast_text(), Color::white);
        assert_eq!(Color::white.get_contrast_text(), Color::black);
        assert_eq!(Color::dodger_blue.get_contrast_text(), Color::white);
        assert_eq!(
            Color::from_rgb8(239, 68, 68).get_contrast_text(),
            Color::white
        );
        assert_eq!(
            Color::from_rgb8(255, 255, 0).get_contrast_text(),
            Color::black
        );
    }

    #[test]
    fn test_get_tinted_contrast_text_on_saturated_background() {
        let text_color = Color::dodger_blue.get_tinted_contrast_text(4.5, 0.12);
        // On Dodger Blue, white text is preferred
        assert_eq!(text_color, Color::white);

        let navy = Color::Hex(0x0a192fff);
        let navy_text = navy.get_tinted_contrast_text(4.5, 0.12);
        assert!(navy.contrast_ratio(&navy_text) >= 4.5);
    }

    /// Stops outside `0.0..=1.0` stay where they are, as in CSS: a feather
    /// half past the left edge shows its middle there.
    #[test]
    fn test_color_stops_outside_the_box() {
        let g = LinearGradient::new(
            90.0,
            [
                ColorStop::new(-0.5, Color::from_rgba8(0, 0, 0, 255)),
                ColorStop::new(0.5, Color::from_rgba8(255, 255, 255, 255)),
            ],
        );
        assert_eq!(g.stops[0].position, -0.5);
        let mid = g.sample_at(0.0);
        assert!((mid.r - 0.5).abs() < 0.02, "{mid:?}");
        assert_eq!(g.sample_at(0.5), Color::from_rgba8(255, 255, 255, 255));
    }

    #[test]
    fn test_gradient_and_background_primitives() {
        let red = Color::from_rgb8(255, 0, 0);
        let blue = Color::from_rgb8(0, 0, 255);

        let linear = LinearGradient::vertical(red, blue);
        assert_eq!(linear.angle, 180.0);
        assert_eq!(linear.stops.len(), 2);
        assert_eq!(linear.stops[0].position, 0.0);
        assert_eq!(linear.stops[0].color, red);
        assert_eq!(linear.stops[1].position, 1.0);
        assert_eq!(linear.stops[1].color, blue);

        let radial = RadialGradient::circle(red, blue);
        assert_eq!(radial.center, (0.5, 0.5));
        assert_eq!(radial.radius, 0.5);
        assert_eq!(radial.stops.len(), 2);

        let bg_solid = Background::Color(red);
        assert!(!bg_solid.is_transparent());
        assert_eq!(bg_solid.primary_color(), red);

        let bg_trans = Background::Color(Color::transparent);
        assert!(bg_trans.is_transparent());

        let bg_lin: Background = linear.into();
        assert!(!bg_lin.is_transparent());
        assert_eq!(bg_lin.primary_color(), red);

        // Test gradient sampling
        let mid = bg_lin.sample_uv((0.5, 0.5));
        assert!((mid.r - 0.5).abs() < 1e-6);
        assert!((mid.b - 0.5).abs() < 1e-6);

        let top = bg_lin.sample_uv((0.5, 0.0));
        assert!((top.r - red.r).abs() < 1e-5);
        assert!((top.g - red.g).abs() < 1e-5);
        assert!((top.b - red.b).abs() < 1e-5);

        let bottom = bg_lin.sample_uv((0.5, 1.0));
        assert!((bottom.r - blue.r).abs() < 1e-5);
        assert!((bottom.g - blue.g).abs() < 1e-5);
        assert!((bottom.b - blue.b).abs() < 1e-5);
    }

    #[test]
    fn test_oklab_and_oklch_roundtrip() {
        let samples = [
            Color::red,
            Color::green,
            Color::blue,
            Color::dodger_blue,
            Color::white,
        ];
        for c in samples {
            let (l, a, b, alpha) = c.to_oklab();
            let rt = Color::from_oklab(l, a, b, alpha);
            assert!((rt.r - c.r).abs() < 1e-4, "r mismatch for {c:?}: {rt:?}");
            assert!((rt.g - c.g).abs() < 1e-4, "g mismatch for {c:?}: {rt:?}");
            assert!((rt.b - c.b).abs() < 1e-4, "b mismatch for {c:?}: {rt:?}");
            assert!((rt.a - c.a).abs() < 1e-4);

            let (l2, ch, h, a2) = c.to_oklch();
            let rt2 = Color::from_oklch(l2, ch, h, a2);
            assert!((rt2.r - c.r).abs() < 1e-4, "r mismatch for {c:?}: {rt2:?}");
            assert!((rt2.g - c.g).abs() < 1e-4, "g mismatch for {c:?}: {rt2:?}");
            assert!((rt2.b - c.b).abs() < 1e-4, "b mismatch for {c:?}: {rt2:?}");
        }
    }
}
