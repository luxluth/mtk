//! Lengths and sizes, packed into one machine word.
//!
//! A [`Length`] is a `u64`: a 4-bit tag in the low bits, and either a unit's
//! `f32` value in the high 32 bits or, for a `calc()`, the pointer to its
//! shared [`CalcProgram`] (aligned to 16 bytes, so its low 4 bits are free:
//! tag 0). Plain lengths are 8 bytes and copy as such; only a calc touches a
//! reference count when cloned or dropped. [`Size`] uses the same word, with
//! two more tags for `Fill` and `Fit`.
//!
//! All the `unsafe` of the representation lives in this module.

use std::fmt;
use std::ops::{Add, Div, Mul, Neg, Sub};
use std::sync::Arc;

const TAG_MASK: u64 = 0xF;
/// A pointer to a `CalcProgram` (non-null, 16-byte aligned).
pub(crate) const TAG_CALC: u64 = 0;
pub(crate) const TAG_PX: u64 = 1;
pub(crate) const TAG_PERCENT: u64 = 2;
const TAG_VW: u64 = 3;
const TAG_VH: u64 = 4;
const TAG_VMIN: u64 = 5;
const TAG_VMAX: u64 = 6;
const TAG_REM: u64 = 7;
pub(crate) const TAG_AUTO: u64 = 8;
/// [`Size::Fill`]; never a `Length` of its own.
pub(crate) const TAG_FILL: u64 = 9;
/// [`Size::Fit`]; never a `Length` of its own.
pub(crate) const TAG_FIT: u64 = 10;

/// What the units that do not depend on the element refer to: the viewport
/// for `vw`, `vh`, `vmin` and `vmax`, the root font size for `rem`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UnitContext {
    pub viewport_width: f32,
    pub viewport_height: f32,
    /// Pixels in one `rem`. Default 16, as in browsers.
    pub root_font_size: f32,
}

impl Default for UnitContext {
    fn default() -> Self {
        Self {
            viewport_width: 0.0,
            viewport_height: 0.0,
            root_font_size: 16.0,
        }
    }
}

/// Pixels in `fraction` of a reference size `basis`: zero when the basis is
/// unknown (not finite).
#[inline]
fn percent_of(basis: f32, fraction: f32) -> f32 {
    if basis.is_finite() {
        basis * fraction
    } else {
        0.0
    }
}

/// A length: logical pixels, a fraction of a reference size, viewport or
/// root-font units, a `calc()` expression over those, or `auto`.
///
/// What a percentage refers to follows CSS: padding, border and margin take a
/// fraction of the containing block's width (on all four sides), gaps of the
/// container's own inner size along their axis, min/max sizes and absolute
/// offsets of the containing block's size along theirs. `Auto` means
/// something for margins (take the free space), absolute offsets (unset) and
/// max sizes (no limit); for padding, border, gaps and min sizes it counts as
/// zero.
///
/// Viewport units (`Vw`, `Vh`, `Vmin`, `Vmax`) and `Rem` are fractions and
/// multiples like `Percent`: `Vw(0.5)` is CSS `50vw`, `Rem(1.5)` is `1.5rem`.
/// They refer to the [`UnitContext`] of the layout.
///
/// Adding, subtracting and scaling lengths gives a [`LengthArithmetic`],
/// CSS's `calc()`, which converts back into a `Length`:
/// `Length::Percent(1.0) - Length::Px(20.0)` is `calc(100% - 20px)`.
///
/// Built with `Length::Px(..)`, `Length::Percent(..)` and so on, and read
/// with [`Length::kind`]. A bare number converts into pixels, so `10.0` works
/// wherever a `Length` is expected.
#[repr(transparent)]
pub struct Length(u64);

/// What a [`Length`] holds, to match on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LengthKind<'a> {
    /// Logical pixels.
    Px(f32),
    /// A fraction (0.0 to 1.0) of the reference size.
    Percent(f32),
    /// A fraction of the viewport's width.
    Vw(f32),
    /// A fraction of the viewport's height.
    Vh(f32),
    /// A fraction of the viewport's smaller side.
    Vmin(f32),
    /// A fraction of the viewport's larger side.
    Vmax(f32),
    /// Multiples of the root font size.
    Rem(f32),
    /// A `calc()` expression, see [`LengthArithmetic`].
    Calc(&'a CalcProgram),
    /// Depends on the property, see [`Length`].
    Auto,
}

#[allow(non_snake_case, non_upper_case_globals)]
impl Length {
    #[inline(always)]
    const fn unit(tag: u64, value: f32) -> Self {
        Self(((value.to_bits() as u64) << 32) | tag)
    }

    /// Logical pixels.
    pub const fn Px(px: f32) -> Self {
        Self::unit(TAG_PX, px)
    }
    /// A fraction (0.0 to 1.0) of the reference size.
    pub const fn Percent(fraction: f32) -> Self {
        Self::unit(TAG_PERCENT, fraction)
    }
    /// A fraction of the viewport's width (`Vw(0.5)` is CSS `50vw`).
    pub const fn Vw(fraction: f32) -> Self {
        Self::unit(TAG_VW, fraction)
    }
    /// A fraction of the viewport's height (`Vh(0.5)` is CSS `50vh`).
    pub const fn Vh(fraction: f32) -> Self {
        Self::unit(TAG_VH, fraction)
    }
    /// A fraction of the viewport's smaller side.
    pub const fn Vmin(fraction: f32) -> Self {
        Self::unit(TAG_VMIN, fraction)
    }
    /// A fraction of the viewport's larger side.
    pub const fn Vmax(fraction: f32) -> Self {
        Self::unit(TAG_VMAX, fraction)
    }
    /// Multiples of the root font size.
    pub const fn Rem(rem: f32) -> Self {
        Self::unit(TAG_REM, rem)
    }
    /// Depends on the property, see [`Length`].
    pub const Auto: Length = Length(TAG_AUTO);
    /// Zero pixels.
    pub const ZERO: Length = Length::Px(0.0);

    /// The tag (`TAG_*`), for the layout's hot paths: no `LengthKind`
    /// built and matched again.
    #[inline(always)]
    pub(crate) fn tag(&self) -> u64 {
        self.0 & TAG_MASK
    }

    /// The unit's value (meaningless for a calc, `Auto`, `Fill` or `Fit`).
    #[inline(always)]
    pub(crate) fn value(&self) -> f32 {
        f32::from_bits((self.0 >> 32) as u32)
    }

    #[inline(always)]
    fn program_ptr(&self) -> Option<*const CalcProgram> {
        (self.tag() == TAG_CALC).then(|| std::ptr::with_exposed_provenance(self.0 as usize))
    }

    /// The calc program, if this is a calc.
    #[inline]
    fn program(&self) -> Option<&CalcProgram> {
        // SAFETY: a `TAG_CALC` word is the pointer of an `Arc<CalcProgram>`
        // this length holds a strong count of (see `From<LengthArithmetic>`
        // and `Clone`), so the program lives at least as long as `self`.
        self.program_ptr().map(|p| unsafe { &*p })
    }

    /// What the length holds.
    #[inline]
    pub fn kind(&self) -> LengthKind<'_> {
        let v = self.value();
        match self.tag() {
            TAG_PX => LengthKind::Px(v),
            TAG_PERCENT => LengthKind::Percent(v),
            TAG_VW => LengthKind::Vw(v),
            TAG_VH => LengthKind::Vh(v),
            TAG_VMIN => LengthKind::Vmin(v),
            TAG_VMAX => LengthKind::Vmax(v),
            TAG_REM => LengthKind::Rem(v),
            TAG_CALC => LengthKind::Calc(self.program().unwrap()),
            // `Fill` and `Fit` only exist inside a `Size`, which reads them
            // before giving out its length.
            _ => LengthKind::Auto,
        }
    }

    /// The pixel value, if the length is in pixels.
    #[inline]
    pub fn as_px(&self) -> Option<f32> {
        (self.tag() == TAG_PX).then(|| self.value())
    }

    /// The calc expression, if the length is one.
    pub fn calc(&self) -> Option<LengthArithmetic> {
        let p = self.program_ptr()?;
        // SAFETY: see `program`; the count taken here belongs to the new `Arc`.
        unsafe {
            Arc::increment_strong_count(p);
            Some(LengthArithmetic(Arc::from_raw(p)))
        }
    }

    /// Resolves to pixels against `basis`, the size a percentage refers to,
    /// and `units`. `Auto`, and a percentage of an unknown (non-finite)
    /// basis, give zero.
    #[inline]
    pub fn resolve(&self, basis: f32, units: &UnitContext) -> f32 {
        let (w, h) = (units.viewport_width, units.viewport_height);
        let v = self.value();
        match self.tag() {
            TAG_PX => v,
            TAG_PERCENT => percent_of(basis, v),
            TAG_VW => v * w,
            TAG_VH => v * h,
            TAG_VMIN => v * w.min(h),
            TAG_VMAX => v * w.max(h),
            TAG_REM => v * units.root_font_size,
            TAG_CALC => self.program().unwrap().eval(basis, units),
            _ => 0.0,
        }
    }

    #[inline]
    pub fn is_auto(&self) -> bool {
        self.tag() == TAG_AUTO
    }

    /// Whether the length depends on the reference size (a percentage, or a
    /// calc that holds one).
    #[inline]
    pub fn is_relative(&self) -> bool {
        match self.tag() {
            TAG_PERCENT => true,
            TAG_CALC => self.program().unwrap().is_relative(),
            _ => false,
        }
    }

    /// The same unit with its value changed by `f`; `None` for a calc or
    /// `Auto`.
    fn map_value(&self, f: impl Fn(f32) -> f32) -> Option<Length> {
        matches!(self.tag(), TAG_PX..=TAG_REM).then(|| Self::unit(self.tag(), f(self.value())))
    }
}

// Clone and drop are a tag test inline, and the reference count out of line
// and cold: a style holds some thirty lengths, almost never a calc, and is
// copied and dropped often. Inlining the `Arc` work at every one of them
// would bloat every copy of a style.

impl Clone for Length {
    #[inline(always)]
    fn clone(&self) -> Self {
        if self.tag() == TAG_CALC {
            self.retain();
        }
        Self(self.0)
    }
}

impl Drop for Length {
    #[inline(always)]
    fn drop(&mut self) {
        if self.tag() == TAG_CALC {
            self.release();
        }
    }
}

impl Length {
    /// The smaller of `self` and `other`, like CSS `min()`.
    ///
    /// ```rust
    /// use mtk_layout::types::{Length, UnitContext};
    ///
    /// // min(50%, 300px): half the width, up to 300 px.
    /// let w = Length::Percent(0.5).min(Length::Px(300.0));
    /// let units = UnitContext::default();
    /// assert_eq!(w.resolve(400.0, &units), 200.0);
    /// assert_eq!(w.resolve(1000.0, &units), 300.0);
    /// ```
    pub fn min(self, other: impl Into<Length>) -> LengthArithmetic {
        LengthArithmetic::folding(&self, &other.into(), CalcOp::Min)
    }

    /// The larger of `self` and `other`, like CSS `max()`.
    pub fn max(self, other: impl Into<Length>) -> LengthArithmetic {
        LengthArithmetic::folding(&self, &other.into(), CalcOp::Max)
    }

    /// `self`, kept between `min` and `max`, like CSS
    /// `clamp(min, self, max)`: `max(min, min(self, max))`, so `min` wins
    /// when the bounds cross.
    pub fn clamp(self, min: impl Into<Length>, max: impl Into<Length>) -> LengthArithmetic {
        min.into().max(self.min(max))
    }

    /// `self` rounded to a multiple of `step`, like CSS
    /// `round(<mode>, self, step)`.
    ///
    /// ```rust
    /// use mtk_layout::types::{Length, Rounding, UnitContext};
    ///
    /// // A third of the width, down to a multiple of 8 px.
    /// let column = (Length::Percent(1.0) / 3.0).round(Rounding::Down, Length::Px(8.0));
    /// assert_eq!(column.resolve(1000.0, &UnitContext::default()), 328.0);
    /// ```
    pub fn round(self, mode: Rounding, step: impl Into<Length>) -> LengthArithmetic {
        LengthArithmetic::folding(&self, &step.into(), CalcOp::Round(mode))
    }

    /// Takes one more strong count on the calc program.
    #[cold]
    #[inline(never)]
    fn retain(&self) {
        if let Some(p) = self.program_ptr() {
            // SAFETY: see `Length::program`; the clone owns the new count.
            unsafe { Arc::increment_strong_count(p) };
        }
    }

    /// Gives back the strong count this length holds on its calc program.
    #[cold]
    #[inline(never)]
    fn release(&mut self) {
        if let Some(p) = self.program_ptr() {
            // SAFETY: the count this length holds, given back once: `drop`
            // calls this, and nothing else.
            unsafe { drop(Arc::from_raw(p)) };
        }
    }
}

impl PartialEq for Length {
    #[inline(always)]
    fn eq(&self, other: &Self) -> bool {
        // The common case first: the same word is the same length (the same
        // program for a calc, the same unit and value otherwise). Unless the
        // high half reads as a NaN: a NaN value equals nothing, as for floats,
        // and the full comparison below decides (a calc whose pointer happens
        // to look like one still equals itself there).
        if self.0 == other.0 && ((self.0 >> 32) as u32 & 0x7FFF_FFFF) <= 0x7F80_0000 {
            return true;
        }
        let tag = self.tag();
        if tag != other.tag() {
            false
        } else if tag == TAG_CALC {
            // The same program, or two with equal ops.
            self.0 == other.0 || self.calc_eq(other)
        } else {
            // The same unit: compare the values as floats (`0 == -0`, NaNs
            // unequal).
            self.value() == other.value()
        }
    }
}

impl Length {
    #[cold]
    #[inline(never)]
    fn calc_eq(&self, other: &Self) -> bool {
        self.program() == other.program()
    }
}

/// A number as CSS writes it, with at most three decimals.
fn css_number(v: f32) -> f32 {
    let rounded = (v * 1000.0).round() / 1000.0;
    // Not "-0".
    if rounded == 0.0 { 0.0 } else { rounded }
}

/// As CSS writes it: `12px`, `50%`, `calc(100% - 12px)`.
impl fmt::Display for Length {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let n = css_number;
        match self.kind() {
            LengthKind::Px(v) => write!(f, "{}px", n(v)),
            LengthKind::Percent(v) => write!(f, "{}%", n(v * 100.0)),
            LengthKind::Vw(v) => write!(f, "{}vw", n(v * 100.0)),
            LengthKind::Vh(v) => write!(f, "{}vh", n(v * 100.0)),
            LengthKind::Vmin(v) => write!(f, "{}vmin", n(v * 100.0)),
            LengthKind::Vmax(v) => write!(f, "{}vmax", n(v * 100.0)),
            LengthKind::Rem(v) => write!(f, "{}rem", n(v)),
            LengthKind::Calc(p) => write!(f, "calc({p})"),
            LengthKind::Auto => write!(f, "auto"),
        }
    }
}

/// Why a text is not a length.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseLengthError;

impl fmt::Display for ParseLengthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "needs a length such as 12px, 50%, 1.5rem, 10vw or auto")
    }
}

impl std::error::Error for ParseLengthError {}

/// Reads what [`Display`](fmt::Display) writes, but for `calc()`. A number
/// alone is in pixels.
impl std::str::FromStr for Length {
    type Err = ParseLengthError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let text = text.trim();
        if text == "auto" {
            return Ok(Length::Auto);
        }
        let is_unit = |c: char| c == '%' || c.is_ascii_alphabetic();
        let number = text.trim_end_matches(is_unit);
        let value: f32 = number.parse().map_err(|_| ParseLengthError)?;
        if !value.is_finite() {
            return Err(ParseLengthError);
        }
        Ok(match &text[number.len()..] {
            "" | "px" => Length::Px(value),
            "%" => Length::Percent(value / 100.0),
            "vw" => Length::Vw(value / 100.0),
            "vh" => Length::Vh(value / 100.0),
            "vmin" => Length::Vmin(value / 100.0),
            "vmax" => Length::Vmax(value / 100.0),
            "rem" => Length::Rem(value),
            _ => return Err(ParseLengthError),
        })
    }
}

impl fmt::Debug for Length {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind() {
            LengthKind::Px(v) => write!(f, "Px({v:?})"),
            LengthKind::Percent(v) => write!(f, "Percent({v:?})"),
            LengthKind::Vw(v) => write!(f, "Vw({v:?})"),
            LengthKind::Vh(v) => write!(f, "Vh({v:?})"),
            LengthKind::Vmin(v) => write!(f, "Vmin({v:?})"),
            LengthKind::Vmax(v) => write!(f, "Vmax({v:?})"),
            LengthKind::Rem(v) => write!(f, "Rem({v:?})"),
            LengthKind::Calc(p) => write!(f, "Calc({:?})", p.ops()),
            LengthKind::Auto => write!(f, "Auto"),
        }
    }
}

impl Default for Length {
    fn default() -> Self {
        Length::ZERO
    }
}

impl From<f32> for Length {
    fn from(px: f32) -> Self {
        Length::Px(px)
    }
}

/// How a node is sized along one axis (width, height or flex basis): a
/// [`Length`], `Fill` or `Fit`. Packed in one word, like `Length`.
#[repr(transparent)]
#[derive(Clone, PartialEq)]
pub struct Size(Length);

/// What a [`Size`] holds, to match on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SizeKind<'a> {
    /// A definite length, in any unit; a percentage is a fraction of the
    /// parent's size.
    Length(&'a Length),
    /// Takes the space left in the parent after its siblings.
    Fill,
    /// Wraps its content.
    Fit,
}

#[allow(non_snake_case, non_upper_case_globals)]
impl Size {
    /// The length inside, whatever the tag (`Fill` and `Fit` included),
    /// for the layout's hot paths.
    #[inline(always)]
    pub(crate) fn raw(&self) -> &Length {
        &self.0
    }

    /// The element consumes all remaining available space inside the parent
    /// after other siblings are measured.
    pub const Fill: Size = Size(Length(TAG_FILL));
    /// The element shrinks to tightly wrap its internal contents or children.
    pub const Fit: Size = Size(Length(TAG_FIT));

    /// A definite length, in any unit (see [`Length`]); a percentage is a
    /// fraction of the parent's size. `Auto` gives `Fit`.
    pub fn Length(length: Length) -> Self {
        if length.is_auto() {
            Size::Fit
        } else {
            Size(length)
        }
    }

    /// Logical pixels.
    pub const fn px(px: f32) -> Self {
        Size(Length::Px(px))
    }
    /// A fraction (0.0 to 1.0) of the parent's size.
    pub const fn percent(fraction: f32) -> Self {
        Size(Length::Percent(fraction))
    }
    /// A fraction of the viewport's width (`vw(0.5)` is CSS `50vw`).
    pub const fn vw(fraction: f32) -> Self {
        Size(Length::Vw(fraction))
    }
    /// A fraction of the viewport's height (`vh(0.5)` is CSS `50vh`).
    pub const fn vh(fraction: f32) -> Self {
        Size(Length::Vh(fraction))
    }
    /// A fraction of the viewport's smaller side.
    pub const fn vmin(fraction: f32) -> Self {
        Size(Length::Vmin(fraction))
    }
    /// A fraction of the viewport's larger side.
    pub const fn vmax(fraction: f32) -> Self {
        Size(Length::Vmax(fraction))
    }
    /// Multiples of the root font size.
    pub const fn rem(rem: f32) -> Self {
        Size(Length::Rem(rem))
    }

    /// What the size holds.
    #[inline]
    pub fn kind(&self) -> SizeKind<'_> {
        match self.0.tag() {
            TAG_FILL => SizeKind::Fill,
            TAG_FIT | TAG_AUTO => SizeKind::Fit,
            _ => SizeKind::Length(&self.0),
        }
    }

    /// The definite length, if any: `None` for `Fill` and `Fit`.
    #[inline]
    pub fn length(&self) -> Option<&Length> {
        match self.kind() {
            SizeKind::Length(l) => Some(l),
            _ => None,
        }
    }

    /// Whether the size is a length (not `Fill` or `Fit`).
    #[inline]
    pub fn is_definite(&self) -> bool {
        self.length().is_some()
    }
}

/// As CSS writes it; `fill` and `fit` for the sizes it has no word for.
impl fmt::Display for Size {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind() {
            SizeKind::Length(l) => l.fmt(f),
            SizeKind::Fill => write!(f, "fill"),
            SizeKind::Fit => write!(f, "fit"),
        }
    }
}

impl fmt::Debug for Size {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind() {
            SizeKind::Length(l) => write!(f, "Length({l:?})"),
            SizeKind::Fill => write!(f, "Fill"),
            SizeKind::Fit => write!(f, "Fit"),
        }
    }
}

impl From<Length> for Size {
    fn from(l: Length) -> Self {
        Size::Length(l)
    }
}

impl From<LengthArithmetic> for Size {
    fn from(calc: LengthArithmetic) -> Self {
        Size::Length(calc.into())
    }
}

impl From<f32> for Size {
    fn from(px: f32) -> Self {
        Size::px(px)
    }
}

/// One instruction of a [`LengthArithmetic`] program.
///
/// Pushes resolve to pixels as they are read (a percentage against the
/// reference size); the operators pop their operands and push the result.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CalcOp {
    /// Pushes logical pixels.
    Px(f32),
    /// Pushes a fraction of the reference size.
    Percent(f32),
    /// Pushes a fraction of the viewport's width.
    Vw(f32),
    /// Pushes a fraction of the viewport's height.
    Vh(f32),
    /// Pushes a fraction of the viewport's smaller side.
    Vmin(f32),
    /// Pushes a fraction of the viewport's larger side.
    Vmax(f32),
    /// Pushes multiples of the root font size.
    Rem(f32),
    /// Pushes a plain number, a factor for `Mul` or a divisor for `Div`.
    Num(f32),
    /// Pops `b`, then `a`, pushes `a + b`.
    Add,
    /// Pops `b`, then `a`, pushes `a - b`.
    Sub,
    /// Pops `b`, then `a`, pushes `a * b`.
    Mul,
    /// Pops `b`, then `a`, pushes `a / b`.
    Div,
    /// Negates the top of the stack.
    Neg,
    /// Pops `b`, then `a`, pushes the smaller, like CSS `min(a, b)`.
    Min,
    /// Pops `b`, then `a`, pushes the larger, like CSS `max(a, b)`.
    Max,
    /// Pops the step `b`, then `a`, pushes `a` rounded to a multiple of `b`,
    /// like CSS `round(<mode>, a, b)`.
    Round(Rounding),
}

/// How [`Length::round`] picks a multiple of the step, like the strategies
/// of CSS `round()`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Rounding {
    /// The closest multiple; halfway goes up (towards +∞), as in CSS.
    #[default]
    Nearest,
    /// The multiple above (towards +∞).
    Up,
    /// The multiple below (towards −∞).
    Down,
    /// The multiple towards zero.
    ToZero,
}

impl Rounding {
    /// `value` rounded to a multiple of `step` (its size: the sign does not
    /// count). A zero or infinite step leaves `value` as it is, where CSS
    /// would give NaN or a limit: a length must stay usable.
    #[inline]
    pub fn apply(self, value: f32, step: f32) -> f32 {
        let step = step.abs();
        if step == 0.0 || !step.is_finite() {
            return value;
        }
        let n = value / step;
        let n = match self {
            Rounding::Nearest => (n + 0.5).floor(),
            Rounding::Up => n.ceil(),
            Rounding::Down => n.floor(),
            Rounding::ToZero => n.trunc(),
        };
        n * step
    }
}

/// The program behind a [`LengthArithmetic`]: its ops in postfix order and
/// the stack depth they need. Aligned to 16 bytes, which leaves a
/// [`Length`] the low 4 bits of its pointer for a tag.
#[derive(Debug, PartialEq)]
#[repr(align(16))]
pub struct CalcProgram {
    ops: Box<[CalcOp]>,
    depth: usize,
    relative: bool,
}

/// The expression in infix order, with only the parentheses it needs.
impl fmt::Display for CalcProgram {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const SUM: u8 = 1;
        const PRODUCT: u8 = 2;
        const VALUE: u8 = 3;
        let group = |(text, level): (String, u8), needed: u8| {
            if level < needed {
                format!("({text})")
            } else {
                text
            }
        };
        let mut stack: Vec<(String, u8)> = Vec::new();
        for op in &self.ops {
            let length = match *op {
                CalcOp::Px(v) => Some(Length::Px(v)),
                CalcOp::Percent(v) => Some(Length::Percent(v)),
                CalcOp::Vw(v) => Some(Length::Vw(v)),
                CalcOp::Vh(v) => Some(Length::Vh(v)),
                CalcOp::Vmin(v) => Some(Length::Vmin(v)),
                CalcOp::Vmax(v) => Some(Length::Vmax(v)),
                CalcOp::Rem(v) => Some(Length::Rem(v)),
                _ => None,
            };
            if let Some(length) = length {
                stack.push((length.to_string(), VALUE));
                continue;
            }
            if let CalcOp::Num(v) = *op {
                stack.push((css_number(v).to_string(), VALUE));
                continue;
            }
            let b = stack.pop().ok_or(fmt::Error)?;
            if *op == CalcOp::Neg {
                stack.push((format!("-{}", group(b, VALUE)), PRODUCT));
                continue;
            }
            let a = stack.pop().ok_or(fmt::Error)?;
            stack.push(match *op {
                CalcOp::Add => (format!("{} + {}", group(a, SUM), group(b, SUM)), SUM),
                CalcOp::Sub => (format!("{} - {}", group(a, SUM), group(b, PRODUCT)), SUM),
                CalcOp::Mul => (
                    format!("{} * {}", group(a, PRODUCT), group(b, PRODUCT)),
                    PRODUCT,
                ),
                CalcOp::Div => (
                    format!("{} / {}", group(a, PRODUCT), group(b, VALUE)),
                    PRODUCT,
                ),
                CalcOp::Min => (format!("min({}, {})", a.0, b.0), VALUE),
                CalcOp::Max => (format!("max({}, {})", a.0, b.0), VALUE),
                CalcOp::Round(mode) => {
                    let mode = match mode {
                        Rounding::Nearest => "nearest",
                        Rounding::Up => "up",
                        Rounding::Down => "down",
                        Rounding::ToZero => "to-zero",
                    };
                    (format!("round({mode}, {}, {})", a.0, b.0), VALUE)
                }
                _ => return Err(fmt::Error),
            });
        }
        f.write_str(&stack.pop().ok_or(fmt::Error)?.0)
    }
}

impl CalcProgram {
    /// Deepest stack the evaluator keeps inline; deeper programs (rare:
    /// nesting this deep needs explicit grouping) use the heap.
    const INLINE_DEPTH: usize = 16;

    pub fn ops(&self) -> &[CalcOp] {
        &self.ops
    }

    /// Whether the program holds a percentage, so needs the reference size.
    /// Without one it resolves from the units alone, like a plain length.
    #[inline]
    pub fn is_relative(&self) -> bool {
        self.relative
    }

    /// Runs the program, in one pass over its ops.
    pub fn eval(&self, basis: f32, units: &UnitContext) -> f32 {
        if self.depth <= Self::INLINE_DEPTH {
            let mut stack = [0.0f32; Self::INLINE_DEPTH];
            Self::run(&self.ops, &mut stack, basis, units)
        } else {
            let mut stack = vec![0.0f32; self.depth];
            Self::run(&self.ops, &mut stack, basis, units)
        }
    }

    #[inline]
    fn run(ops: &[CalcOp], stack: &mut [f32], basis: f32, units: &UnitContext) -> f32 {
        let (w, h) = (units.viewport_width, units.viewport_height);
        let mut sp = 0;
        for op in ops {
            let push = match *op {
                CalcOp::Px(v) | CalcOp::Num(v) => v,
                CalcOp::Percent(p) => percent_of(basis, p),
                CalcOp::Vw(v) => v * w,
                CalcOp::Vh(v) => v * h,
                CalcOp::Vmin(v) => v * w.min(h),
                CalcOp::Vmax(v) => v * w.max(h),
                CalcOp::Rem(r) => r * units.root_font_size,
                CalcOp::Neg => {
                    stack[sp - 1] = -stack[sp - 1];
                    continue;
                }
                binary => {
                    sp -= 1;
                    let (a, b) = (stack[sp - 1], stack[sp]);
                    stack[sp - 1] = match binary {
                        CalcOp::Add => a + b,
                        CalcOp::Sub => a - b,
                        CalcOp::Mul => a * b,
                        CalcOp::Div => a / b,
                        CalcOp::Min => a.min(b),
                        CalcOp::Max => a.max(b),
                        CalcOp::Round(mode) => mode.apply(a, b),
                        _ => unreachable!("not a binary op"),
                    };
                    continue;
                }
            };
            stack[sp] = push;
            sp += 1;
        }
        stack[0]
    }
}

/// An arithmetic expression over lengths, like CSS `calc()`: what adding,
/// subtracting, scaling (`* f32`, `/ f32`) and negating [`Length`]s gives,
/// along with [`min`](Length::min), [`max`](Length::max) and
/// [`clamp`](Length::clamp), and what a calc `Length` holds.
///
/// It is a flat program for a stack machine, in postfix order: no tree, and
/// one linear pass to evaluate, at layout time against the real reference
/// size. `calc(100% - 2rem + 10px)` is
/// `[Percent(1), Rem(2), Sub, Px(10), Add]`. The program is shared
/// (`Arc`): cloning a length is cheap. `Auto` counts as zero in an
/// expression.
///
/// ```rust
/// use mtk_layout::types::{Length, UnitContext};
///
/// let gutter = Length::Percent(1.0) - Length::Px(20.0) - Length::Rem(1.0);
/// let units = UnitContext::default(); // 16 px per rem
/// assert_eq!(gutter.resolve(400.0, &units), 364.0);
/// ```
#[derive(Clone, Debug)]
pub struct LengthArithmetic(Arc<CalcProgram>);

impl PartialEq for LengthArithmetic {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0 == other.0
    }
}

impl LengthArithmetic {
    fn new(ops: Vec<CalcOp>) -> Self {
        let mut depth = 0usize;
        let mut max = 0;
        for op in &ops {
            match op {
                CalcOp::Add
                | CalcOp::Sub
                | CalcOp::Mul
                | CalcOp::Div
                | CalcOp::Min
                | CalcOp::Max
                | CalcOp::Round(_) => depth -= 1,
                CalcOp::Neg => {}
                _ => depth += 1,
            }
            max = max.max(depth);
        }
        debug_assert_eq!(depth, 1, "a calc program leaves one value");
        let relative = ops.iter().any(|op| matches!(op, CalcOp::Percent(_)));
        Self(Arc::new(CalcProgram {
            ops: ops.into_boxed_slice(),
            depth: max,
            relative,
        }))
    }

    /// The program.
    pub fn program(&self) -> &Arc<CalcProgram> {
        &self.0
    }

    /// The ops, in postfix order.
    pub fn ops(&self) -> &[CalcOp] {
        self.0.ops()
    }

    /// Pixels against `basis`, the size a percentage refers to, and `units`
    /// (see [`Length::resolve`]).
    pub fn resolve(&self, basis: f32, units: &UnitContext) -> f32 {
        self.0.eval(basis, units)
    }

    /// The smaller of `self` and `other`, like CSS `min()`.
    pub fn min(self, other: impl Into<Length>) -> Self {
        Length::from(self).min(other)
    }

    /// The larger of `self` and `other`, like CSS `max()`.
    pub fn max(self, other: impl Into<Length>) -> Self {
        Length::from(self).max(other)
    }

    /// `self`, kept between `min` and `max`, like CSS
    /// `clamp(min, self, max)`: `max(min, min(self, max))`, so `min` wins
    /// when the bounds cross.
    pub fn clamp(self, min: impl Into<Length>, max: impl Into<Length>) -> Self {
        Length::from(self).clamp(min, max)
    }

    /// `self` rounded to a multiple of `step`, like CSS
    /// `round(<mode>, self, step)`.
    pub fn round(self, mode: Rounding, step: impl Into<Length>) -> Self {
        Length::from(self).round(mode, step)
    }

    /// A binary op on two lengths that two plain lengths of the same unit
    /// fold to one, computed now: the result stays a plain length, with no
    /// program to run. Right for `min`, `max` and `round`, which scale with
    /// the unit (a percentage of a basis, a fraction of the viewport).
    fn folding(a: &Length, b: &Length, op: CalcOp) -> Self {
        if a.tag() == b.tag() {
            let y = b.value();
            let folded = a.map_value(|x| match op {
                CalcOp::Min => x.min(y),
                CalcOp::Max => x.max(y),
                CalcOp::Round(mode) => mode.apply(x, y),
                _ => unreachable!("not a folding op"),
            });
            if let Some(l) = folded {
                return Self::from(l);
            }
        }
        Self::binary(a, b, op)
    }

    /// `self`'s ops, then `more`, then `tail`.
    fn then(&self, more: &[CalcOp], tail: CalcOp) -> Self {
        let mut ops = Vec::with_capacity(self.ops().len() + more.len() + 1);
        ops.extend_from_slice(self.ops());
        ops.extend_from_slice(more);
        ops.push(tail);
        Self::new(ops)
    }

    /// Appends the program of a length: a single push, or a calc's own ops.
    fn push_ops(ops: &mut Vec<CalcOp>, l: &Length) {
        match l.kind() {
            LengthKind::Px(v) => ops.push(CalcOp::Px(v)),
            LengthKind::Percent(v) => ops.push(CalcOp::Percent(v)),
            LengthKind::Vw(v) => ops.push(CalcOp::Vw(v)),
            LengthKind::Vh(v) => ops.push(CalcOp::Vh(v)),
            LengthKind::Vmin(v) => ops.push(CalcOp::Vmin(v)),
            LengthKind::Vmax(v) => ops.push(CalcOp::Vmax(v)),
            LengthKind::Rem(v) => ops.push(CalcOp::Rem(v)),
            LengthKind::Calc(p) => ops.extend_from_slice(p.ops()),
            LengthKind::Auto => ops.push(CalcOp::Px(0.0)),
        }
    }

    fn binary(a: &Length, b: &Length, op: CalcOp) -> Self {
        let mut ops = Vec::new();
        Self::push_ops(&mut ops, a);
        Self::push_ops(&mut ops, b);
        ops.push(op);
        Self::new(ops)
    }
}

impl From<Length> for LengthArithmetic {
    fn from(l: Length) -> Self {
        if let Some(calc) = l.calc() {
            return calc;
        }
        let mut ops = Vec::with_capacity(1);
        Self::push_ops(&mut ops, &l);
        Self::new(ops)
    }
}

/// A program that only pushes one length is that length.
impl From<LengthArithmetic> for Length {
    fn from(c: LengthArithmetic) -> Self {
        match *c.ops() {
            [CalcOp::Px(v)] => Length::Px(v),
            [CalcOp::Percent(v)] => Length::Percent(v),
            [CalcOp::Vw(v)] => Length::Vw(v),
            [CalcOp::Vh(v)] => Length::Vh(v),
            [CalcOp::Vmin(v)] => Length::Vmin(v),
            [CalcOp::Vmax(v)] => Length::Vmax(v),
            [CalcOp::Rem(v)] => Length::Rem(v),
            _ => {
                let addr = Arc::into_raw(c.0).expose_provenance() as u64;
                debug_assert_eq!(addr & TAG_MASK, TAG_CALC, "programs are 16-byte aligned");
                // The strong count `c` held now belongs to the length.
                Length(addr)
            }
        }
    }
}

/// `+` and `-` between `Length`s and `LengthArithmetic`s, owned or
/// borrowed, give a `LengthArithmetic`.
macro_rules! length_arithmetic_ops {
    ($($lhs:ty, $rhs:ty);* $(;)?) => {$(
        impl Add<$rhs> for $lhs {
            type Output = LengthArithmetic;
            fn add(self, o: $rhs) -> LengthArithmetic {
                LengthArithmetic::binary(&self.clone().into(), &o.clone().into(), CalcOp::Add)
            }
        }
        impl Sub<$rhs> for $lhs {
            type Output = LengthArithmetic;
            fn sub(self, o: $rhs) -> LengthArithmetic {
                LengthArithmetic::binary(&self.clone().into(), &o.clone().into(), CalcOp::Sub)
            }
        }
    )*};
}
length_arithmetic_ops!(
    Length, Length;
    Length, LengthArithmetic;
    LengthArithmetic, Length;
    LengthArithmetic, LengthArithmetic;
    &Length, &Length;
);

impl Mul<f32> for LengthArithmetic {
    type Output = LengthArithmetic;
    fn mul(self, k: f32) -> Self {
        self.then(&[CalcOp::Num(k)], CalcOp::Mul)
    }
}

impl Div<f32> for LengthArithmetic {
    type Output = LengthArithmetic;
    fn div(self, k: f32) -> Self {
        self.then(&[CalcOp::Num(k)], CalcOp::Div)
    }
}

impl Neg for LengthArithmetic {
    type Output = LengthArithmetic;
    fn neg(self) -> Self {
        self.then(&[], CalcOp::Neg)
    }
}

/// Scales a length: a single unit stays that unit, a calc gets a `Mul`.
/// `Auto` stays `Auto`.
impl Mul<f32> for Length {
    type Output = Length;
    fn mul(self, k: f32) -> Length {
        if self.is_auto() {
            return self;
        }
        match self.calc() {
            Some(c) => (c * k).into(),
            None => self.map_value(|v| v * k).unwrap(),
        }
    }
}

/// Divides a length: a single unit stays that unit, a calc gets a `Div`.
/// `Auto` stays `Auto`.
impl Div<f32> for Length {
    type Output = Length;
    fn div(self, k: f32) -> Length {
        if self.is_auto() {
            return self;
        }
        match self.calc() {
            Some(c) => (c / k).into(),
            None => self.map_value(|v| v / k).unwrap(),
        }
    }
}

/// Negates a length; `Auto` stays `Auto`.
impl Neg for Length {
    type Output = Length;
    fn neg(self) -> Length {
        if self.is_auto() {
            return self;
        }
        match self.calc() {
            Some(c) => (-c).into(),
            None => self.map_value(|v| -v).unwrap(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_compact_sizes() {
        assert_eq!(std::mem::size_of::<Length>(), 8);
        assert_eq!(std::mem::size_of::<Size>(), 8);
        assert_eq!(std::mem::size_of::<Option<Length>>(), 16);
    }

    #[test]
    fn test_displays_as_css() {
        let calc = |l: LengthArithmetic| Length::from(l).to_string();
        assert_eq!(Length::Px(12.0).to_string(), "12px");
        assert_eq!(Length::Percent(1.0 / 3.0).to_string(), "33.333%");
        assert_eq!(Length::Rem(-1.5).to_string(), "-1.5rem");
        assert_eq!(Length::Auto.to_string(), "auto");
        assert_eq!(Size::Fill.to_string(), "fill");
        assert_eq!(Size::px(3.0).to_string(), "3px");
        assert_eq!(
            calc(Length::Percent(1.0) - Length::Px(12.0)),
            "calc(100% - 12px)"
        );
        assert_eq!(
            calc((Length::Percent(1.0) - Length::Px(12.0)) / 2.0),
            "calc((100% - 12px) / 2)"
        );
        assert_eq!(
            calc(Length::Percent(1.0) - (Length::Vw(0.1) + Length::Px(2.0))),
            "calc(100% - (10vw + 2px))"
        );
        assert_eq!(
            calc(Length::Percent(0.5).min(Length::Px(300.0))),
            "calc(min(50%, 300px))"
        );
    }

    #[test]
    fn test_parses_what_it_displays() {
        for text in [
            "12px", "-1.5rem", "50%", "10vw", "10vh", "5vmin", "5vmax", "auto",
        ] {
            assert_eq!(text.parse::<Length>().unwrap().to_string(), text);
        }
        assert_eq!(" 7 ".parse(), Ok(Length::Px(7.0)));
        for text in ["", "px", "12 px", "12em", "nan", "inf", "1e99", "%", "é"] {
            assert_eq!(text.parse::<Length>(), Err(ParseLengthError), "{text:?}");
        }
    }

    #[test]
    fn test_kinds_round_trip() {
        assert_eq!(Length::Px(-3.5).kind(), LengthKind::Px(-3.5));
        assert_eq!(Length::Rem(2.0).kind(), LengthKind::Rem(2.0));
        assert_eq!(Length::Auto.kind(), LengthKind::Auto);
        assert_eq!(Size::Fill.kind(), SizeKind::Fill);
        assert_eq!(Size::Length(Length::Auto), Size::Fit);
        assert_eq!(Size::px(4.0).length(), Some(&Length::Px(4.0)));
        assert_eq!(Length::Px(0.0), Length::Px(-0.0));
        assert_ne!(Length::Px(f32::NAN), Length::Px(f32::NAN));
        assert_ne!(Length::Px(1.0), Length::Percent(1.0));
        assert_ne!(Size::Fill, Size::Fit);
    }

    /// A calc's program lives as long as any length holding it.
    #[test]
    fn test_calc_reference_counting() {
        let calc = Length::Percent(1.0) - Length::Px(8.0);
        let program = calc.program().clone();
        assert_eq!(Arc::strong_count(&program), 2);
        let a = Length::from(calc);
        assert_eq!(Arc::strong_count(&program), 2);
        let b = a.clone();
        let size = Size::Length(b.clone());
        assert_eq!(Arc::strong_count(&program), 4);
        assert_eq!(a, b);
        assert!(matches!(a.kind(), LengthKind::Calc(p) if std::ptr::eq(p, &*program)));
        drop((a, b, size));
        assert_eq!(Arc::strong_count(&program), 1);
    }
}
