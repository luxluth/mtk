use std::ops::{Add, AddAssign, Mul, MulAssign, Sub, SubAssign};

use super::sparse_set::NodeId;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Size {
    /// The element's size is a fraction of its parent's size
    Percent(f32),
    /// The element has a hardcoded size
    Fixed(u32),
    /// The element consumes all remaining available space inside the parent
    /// after other siblings are measured
    Fill,
    /// The element shrinks to tightly wrap its internal contents or children
    Fit,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Edges {
    pub top: f32,
    pub bottom: f32,
    pub left: f32,
    pub right: f32,
}

impl Default for Edges {
    fn default() -> Self {
        Self::all(0.0)
    }
}

impl Edges {
    pub fn all(v: f32) -> Self {
        Self {
            top: v,
            bottom: v,
            left: v,
            right: v,
        }
    }
    pub fn lr(v: f32) -> Self {
        Self {
            top: 0.0,
            bottom: 0.0,
            left: v,
            right: v,
        }
    }
    pub fn tb(v: f32) -> Self {
        Self {
            top: v,
            bottom: v,
            left: 0.0,
            right: 0.0,
        }
    }
    pub fn symmetric(horizontal: f32, vertical: f32) -> Self {
        Self {
            top: vertical,
            bottom: vertical,
            left: horizontal,
            right: horizontal,
        }
    }

    pub fn top(mut self, v: f32) -> Self {
        self.top = v;
        self
    }
    pub fn bottom(mut self, v: f32) -> Self {
        self.bottom = v;
        self
    }
    pub fn right(mut self, v: f32) -> Self {
        self.right = v;
        self
    }
    pub fn left(mut self, v: f32) -> Self {
        self.left = v;
        self
    }
}

/// A length: logical pixels, a fraction of a reference size, or `auto`.
///
/// What a percentage refers to follows CSS: padding, border and margin take a
/// fraction of the containing block's width (on all four sides), gaps of the
/// container's own inner size along their axis, min/max sizes and absolute
/// offsets of the containing block's size along theirs. `Auto` means
/// something for margins (take the free space), absolute offsets (unset) and
/// max sizes (no limit); for padding, border, gaps and min sizes it counts as
/// zero.
///
/// A bare number converts into pixels, so `10.0` works wherever a `Length`
/// is expected.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Length {
    /// Logical pixels.
    Px(f32),
    /// A fraction (0.0 to 1.0) of the reference size.
    Percent(f32),
    /// Depends on the property, see [`Length`].
    Auto,
}

impl Length {
    /// Zero pixels.
    pub const ZERO: Length = Length::Px(0.0);

    /// Resolves to pixels against `basis`, the size a percentage refers to.
    /// `Auto`, and a percentage of an unknown (non-finite) basis, give zero.
    pub fn resolve(self, basis: f32) -> f32 {
        match self {
            Length::Px(px) => px,
            Length::Percent(p) if basis.is_finite() => basis * p,
            Length::Percent(_) | Length::Auto => 0.0,
        }
    }

    /// The pixel value, for code that runs before layout, when there is no
    /// size for a percentage to refer to: percentages and `Auto` give zero.
    pub fn px(self) -> f32 {
        match self {
            Length::Px(px) => px,
            Length::Percent(_) | Length::Auto => 0.0,
        }
    }

    pub fn is_auto(self) -> bool {
        self == Length::Auto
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

/// Four [`Length`]s, one per side: padding, border and margin.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct LengthEdges {
    pub top: Length,
    pub bottom: Length,
    pub left: Length,
    pub right: Length,
}

impl LengthEdges {
    /// Zero on every side.
    pub const ZERO: LengthEdges = LengthEdges {
        top: Length::ZERO,
        bottom: Length::ZERO,
        left: Length::ZERO,
        right: Length::ZERO,
    };

    pub fn all(v: impl Into<Length>) -> Self {
        let v = v.into();
        Self {
            top: v,
            bottom: v,
            left: v,
            right: v,
        }
    }
    pub fn lr(v: impl Into<Length>) -> Self {
        let v = v.into();
        Self {
            left: v,
            right: v,
            ..Self::ZERO
        }
    }
    pub fn tb(v: impl Into<Length>) -> Self {
        let v = v.into();
        Self {
            top: v,
            bottom: v,
            ..Self::ZERO
        }
    }
    pub fn symmetric(horizontal: impl Into<Length>, vertical: impl Into<Length>) -> Self {
        let (h, v) = (horizontal.into(), vertical.into());
        Self {
            top: v,
            bottom: v,
            left: h,
            right: h,
        }
    }

    pub fn top(mut self, v: impl Into<Length>) -> Self {
        self.top = v.into();
        self
    }
    pub fn bottom(mut self, v: impl Into<Length>) -> Self {
        self.bottom = v.into();
        self
    }
    pub fn right(mut self, v: impl Into<Length>) -> Self {
        self.right = v.into();
        self
    }
    pub fn left(mut self, v: impl Into<Length>) -> Self {
        self.left = v.into();
        self
    }

    /// Resolves every side against `basis` (see [`Length::resolve`]).
    pub fn resolve(self, basis: f32) -> Edges {
        Edges {
            top: self.top.resolve(basis),
            bottom: self.bottom.resolve(basis),
            left: self.left.resolve(basis),
            right: self.right.resolve(basis),
        }
    }

    /// The pixel values, for code that runs before layout (see [`Length::px`]).
    pub fn px(self) -> Edges {
        Edges {
            top: self.top.px(),
            bottom: self.bottom.px(),
            left: self.left.px(),
            right: self.right.px(),
        }
    }
}

impl From<Edges> for LengthEdges {
    fn from(e: Edges) -> Self {
        Self {
            top: Length::Px(e.top),
            bottom: Length::Px(e.bottom),
            left: Length::Px(e.left),
            right: Length::Px(e.right),
        }
    }
}

impl From<f32> for LengthEdges {
    fn from(v: f32) -> Self {
        Self::all(v)
    }
}

impl From<Length> for LengthEdges {
    fn from(v: Length) -> Self {
        Self::all(v)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vector2 {
    pub x: f32,
    pub y: f32,
}

impl From<f32> for Vector2 {
    fn from(value: f32) -> Self {
        Vector2 { x: value, y: value }
    }
}

impl From<(f32, f32)> for Vector2 {
    fn from((x, y): (f32, f32)) -> Self {
        Vector2 { x, y }
    }
}

impl Add<Vector2> for Vector2 {
    type Output = Vector2;

    fn add(self, rhs: Vector2) -> Self::Output {
        Vector2 {
            x: self.x + rhs.x,
            y: self.y + rhs.y,
        }
    }
}

impl Add<f32> for Vector2 {
    type Output = Vector2;

    fn add(self, rhs: f32) -> Self::Output {
        self + Vector2::from(rhs)
    }
}

impl Sub<Vector2> for Vector2 {
    type Output = Vector2;

    fn sub(self, rhs: Vector2) -> Self::Output {
        Vector2 {
            x: self.x - rhs.x,
            y: self.y - rhs.y,
        }
    }
}

impl Sub<f32> for Vector2 {
    type Output = Vector2;

    fn sub(self, rhs: f32) -> Self::Output {
        self - Vector2::from(rhs)
    }
}

impl AddAssign<Vector2> for Vector2 {
    fn add_assign(&mut self, rhs: Vector2) {
        *self = *self + rhs;
    }
}

impl AddAssign<f32> for Vector2 {
    fn add_assign(&mut self, rhs: f32) {
        *self = *self + rhs;
    }
}

impl SubAssign<Vector2> for Vector2 {
    fn sub_assign(&mut self, rhs: Vector2) {
        *self = *self - rhs;
    }
}

impl SubAssign<f32> for Vector2 {
    fn sub_assign(&mut self, rhs: f32) {
        *self = *self - rhs;
    }
}

impl Mul<f32> for Vector2 {
    type Output = Vector2;

    fn mul(self, rhs: f32) -> Self::Output {
        Vector2 {
            x: self.x * rhs,
            y: self.y * rhs,
        }
    }
}

impl MulAssign<f32> for Vector2 {
    fn mul_assign(&mut self, rhs: f32) {
        *self = *self * rhs;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum LayoutMode {
    #[default]
    Flex,
    Grid,
    None,
}

/// Sizing function of one grid track (a column or a row).
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum GridTrack {
    /// A fixed size in logical pixels.
    Fixed(f32),
    /// A share of the free space, weighted against the other `fr` tracks.
    Fr(f32),
    /// A fraction (0.0 to 1.0) of the container's inner size.
    Percent(f32),
    /// Sized to the items it contains.
    #[default]
    Auto,
    /// At least the minimum (logical pixels), and at most the maximum, like CSS `minmax()`.
    MinMax(f32, GridTrackMax),
}

/// Maximum of a [`GridTrack::MinMax`] track.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GridTrackMax {
    /// Grows with its items up to this size in logical pixels.
    Fixed(f32),
    /// Takes a weighted share of the free space, never shrinking below the minimum.
    Fr(f32),
    /// Grows with its items without limit.
    Auto,
}

impl GridTrack {
    /// A track of at least `min` logical pixels and at most `max`, like CSS `minmax()`.
    pub fn minmax(min: f32, max: GridTrackMax) -> Self {
        Self::MinMax(min, max)
    }

    /// `count` copies of `track`, like CSS `repeat()`.
    pub fn repeat(count: usize, track: GridTrack) -> Vec<GridTrack> {
        vec![track; count]
    }

    /// Whether the track takes a share of the free space (`fr`).
    pub fn is_flexible(self) -> bool {
        matches!(
            self,
            GridTrack::Fr(_) | GridTrack::MinMax(_, GridTrackMax::Fr(_))
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum GridAutoFlow {
    #[default]
    Row,
    Column,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridPlacement {
    pub start: Option<u16>,
    pub span: u16,
}

impl Default for GridPlacement {
    fn default() -> Self {
        Self {
            start: None,
            span: 1,
        }
    }
}

impl GridPlacement {
    pub fn auto() -> Self {
        Self::default()
    }

    pub fn at(index: u16) -> Self {
        Self {
            start: Some(index),
            span: 1,
        }
    }

    pub fn span(span: u16) -> Self {
        Self {
            start: None,
            span: span.max(1),
        }
    }

    pub fn at_span(index: u16, span: u16) -> Self {
        Self {
            start: Some(index),
            span: span.max(1),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct GridTemplate {
    pub columns: Vec<GridTrack>,
    pub rows: Vec<GridTrack>,
    pub auto_columns: GridTrack,
    pub auto_rows: GridTrack,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FlexDirection {
    Row,
    Column,
    RowReverse,
    ColumnReverse,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum JustifyContent {
    Start,
    Center,
    End,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AlignItems {
    Start,
    Center,
    End,
    Stretch,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AlignSelf {
    Auto,
    Start,
    Center,
    End,
    Stretch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FlexWrap {
    #[default]
    NoWrap,
    Wrap,
    WrapReverse,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Overflow {
    Visible,
    Hidden,
    Scroll,
    Auto,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PositionStrategy {
    Inflow,
    /// Placed against the parent's padding box. A side left `Auto` is unset.
    Absolute {
        top: Length,
        left: Length,
        bottom: Length,
        right: Length,
    },
}

impl IntoPositionStrategy for PositionStrategy {
    fn into_strategy(self) -> PositionStrategy {
        self
    }
}

impl IntoPositionStrategy for AbsoluteBuilder {
    fn into_strategy(self) -> PositionStrategy {
        self.build()
    }
}

pub trait IntoPositionStrategy {
    fn into_strategy(self) -> PositionStrategy;
}

#[derive(Default)]
pub struct AbsoluteBuilder {
    top: Option<Length>,
    left: Option<Length>,
    bottom: Option<Length>,
    right: Option<Length>,
}

macro_rules! builder_part {
    ($what:ident) => {
        pub fn $what(mut self, value: impl Into<Length>) -> Self {
            self.$what = Some(value.into());
            self
        }
    };
}

impl AbsoluteBuilder {
    builder_part!(top);
    builder_part!(left);
    builder_part!(bottom);
    builder_part!(right);

    pub fn build(self) -> PositionStrategy {
        PositionStrategy::Absolute {
            top: self.top.unwrap_or(Length::Auto),
            left: self.left.unwrap_or(Length::Auto),
            bottom: self.bottom.unwrap_or(Length::Auto),
            right: self.right.unwrap_or(Length::Auto),
        }
    }
}

impl PositionStrategy {
    pub fn absolute() -> AbsoluteBuilder {
        AbsoluteBuilder::default()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Constraints {
    pub width: Size,
    pub height: Size,
    /// `Auto` counts as zero.
    pub min_width: Length,
    /// `Auto` means no limit.
    pub max_width: Length,
    /// `Auto` counts as zero.
    pub min_height: Length,
    /// `Auto` means no limit.
    pub max_height: Length,
    pub aspect_ratio: f32,

    pub layout_mode: LayoutMode,
    pub positioning: PositionStrategy,
    pub flex_direction: FlexDirection,
    pub flex_wrap: FlexWrap,
    pub justify_content: JustifyContent,
    pub justify_items: AlignItems,
    pub justify_self: AlignSelf,
    pub align_items: AlignItems,
    pub align_self: AlignSelf,
    pub row_gap: Length,
    pub column_gap: Length,

    pub grid_auto_flow: GridAutoFlow,
    pub grid_column: GridPlacement,
    pub grid_row: GridPlacement,

    pub flex_grow: f32,
    pub flex_shrink: f32,
    pub flex_basis: Size,

    pub padding: LengthEdges,
    pub border: LengthEdges,
    /// Space around the node. An `Auto` margin takes the free space on its
    /// side, which pushes the node away from it (or centers it, with both).
    pub margin: LengthEdges,

    pub overflow: Overflow,
    pub unclipped: bool,
    pub scroll: Vector2,
    pub scrollbar_visible: bool,
    pub z_index: i32,
    /// Whether the node can be the target of pointer input (see [`PointerEvents`]).
    pub pointer_events: PointerEvents,
}

/// Whether a node can be the target of pointer input, like CSS `pointer-events`.
///
/// A node with `None` is skipped when picking what lies under the pointer, so
/// input reaches whatever is beneath it. Its ancestors still see the input of a
/// target inside them, as CSS events bubble and `:hover` matches ancestors.
/// The value is inherited, as in CSS: a child of a `None` node is not a target
/// either unless it sets `Auto` itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PointerEvents {
    /// Takes the parent's value; the root counts as `Auto`.
    #[default]
    Inherit,
    /// The node can be the target of pointer input.
    Auto,
    /// The node is never the target of pointer input.
    None,
}

impl Default for Constraints {
    fn default() -> Self {
        Self {
            width: Size::Fit,
            height: Size::Fit,
            min_width: Length::ZERO,
            max_width: Length::Auto,
            min_height: Length::ZERO,
            max_height: Length::Auto,
            aspect_ratio: 0.0,

            layout_mode: LayoutMode::Flex,
            positioning: PositionStrategy::Inflow,
            flex_direction: FlexDirection::Column,
            flex_wrap: FlexWrap::NoWrap,
            justify_content: JustifyContent::Start,
            justify_items: AlignItems::Start,
            justify_self: AlignSelf::Auto,
            align_items: AlignItems::Start,
            align_self: AlignSelf::Auto,
            row_gap: Length::ZERO,
            column_gap: Length::ZERO,

            grid_auto_flow: GridAutoFlow::Row,
            grid_column: GridPlacement::default(),
            grid_row: GridPlacement::default(),

            flex_grow: 0.0,
            flex_shrink: 0.0,
            flex_basis: Size::Fit,

            padding: LengthEdges::ZERO,
            border: LengthEdges::ZERO,
            margin: LengthEdges::ZERO,

            overflow: Overflow::Visible,
            unclipped: false,
            scroll: Vector2 { x: 0.0, y: 0.0 },
            scrollbar_visible: true,
            z_index: 0,
            pointer_events: PointerEvents::Inherit,
        }
    }
}

impl Constraints {
    /// Sets both `row_gap` and `column_gap` to `gap`.
    pub fn with_gap(mut self, gap: impl Into<Length>) -> Self {
        let gap = gap.into();
        self.row_gap = gap;
        self.column_gap = gap;
        self
    }

    /// Sets both `row_gap` and `column_gap` to `gap` in place.
    pub fn set_gap(&mut self, gap: impl Into<Length>) {
        let gap = gap.into();
        self.row_gap = gap;
        self.column_gap = gap;
    }

    /// Sets whether this node bypasses ancestor scissor clipping, escaping to viewport boundaries.
    pub fn with_unclipped(mut self, unclipped: bool) -> Self {
        self.unclipped = unclipped;
        self
    }
    /// Resolves the vertical scroll offset in pixels, decoding percentage-encoded values (`< 0.0`) against `max_scroll_y`.
    pub fn resolved_scroll_y(&self, max_scroll_y: f32) -> f32 {
        if self.scroll.y < 0.0 {
            let pct = (-self.scroll.y - 0.0001).clamp(0.0, 1.0);
            pct * max_scroll_y
        } else {
            self.scroll.y
        }
    }

    /// Resolves the horizontal scroll offset in pixels, decoding percentage-encoded values (`< 0.0`) against `max_scroll_x`.
    pub fn resolved_scroll_x(&self, max_scroll_x: f32) -> f32 {
        if self.scroll.x < 0.0 {
            let pct = (-self.scroll.x - 0.0001).clamp(0.0, 1.0);
            pct * max_scroll_x
        } else {
            self.scroll.x
        }
    }

    /// Merges non-default properties from `other` into `self`.
    pub fn merge(&mut self, other: &Constraints) {
        if other.width != Size::Fit {
            self.width = other.width;
        }
        if other.height != Size::Fit {
            self.height = other.height;
        }
        if other.min_width != Length::ZERO {
            self.min_width = other.min_width;
        }
        if other.max_width != Length::Auto {
            self.max_width = other.max_width;
        }
        if other.min_height != Length::ZERO {
            self.min_height = other.min_height;
        }
        if other.max_height != Length::Auto {
            self.max_height = other.max_height;
        }
        if other.aspect_ratio != 0.0 {
            self.aspect_ratio = other.aspect_ratio;
        }
        if other.layout_mode != LayoutMode::Flex {
            self.layout_mode = other.layout_mode;
        }
        if other.positioning != PositionStrategy::Inflow {
            self.positioning = other.positioning;
        }
        if other.flex_direction != FlexDirection::Column {
            self.flex_direction = other.flex_direction;
        }
        if other.flex_wrap != FlexWrap::NoWrap {
            self.flex_wrap = other.flex_wrap;
        }
        if other.justify_content != JustifyContent::Start {
            self.justify_content = other.justify_content;
        }
        if other.justify_items != AlignItems::Start {
            self.justify_items = other.justify_items;
        }
        if other.justify_self != AlignSelf::Auto {
            self.justify_self = other.justify_self;
        }
        if other.align_items != AlignItems::Start {
            self.align_items = other.align_items;
        }
        if other.align_self != AlignSelf::Auto {
            self.align_self = other.align_self;
        }
        if other.row_gap != Length::ZERO {
            self.row_gap = other.row_gap;
        }
        if other.column_gap != Length::ZERO {
            self.column_gap = other.column_gap;
        }
        if other.grid_auto_flow != GridAutoFlow::Row {
            self.grid_auto_flow = other.grid_auto_flow;
        }
        if other.grid_column != GridPlacement::default() {
            self.grid_column = other.grid_column;
        }
        if other.grid_row != GridPlacement::default() {
            self.grid_row = other.grid_row;
        }
        if other.flex_grow != 0.0 {
            self.flex_grow = other.flex_grow;
        }
        if other.flex_shrink != 0.0 {
            self.flex_shrink = other.flex_shrink;
        }
        if other.flex_basis != Size::Fit {
            self.flex_basis = other.flex_basis;
        }
        if other.padding != LengthEdges::ZERO {
            self.padding = other.padding;
        }
        if other.border != LengthEdges::ZERO {
            self.border = other.border;
        }
        if other.margin != LengthEdges::ZERO {
            self.margin = other.margin;
        }
        if other.overflow != Overflow::Visible {
            self.overflow = other.overflow;
        }
        if other.unclipped {
            self.unclipped = true;
        }
        if !other.scrollbar_visible {
            self.scrollbar_visible = false;
        }
        if other.z_index != 0 {
            self.z_index = other.z_index;
        }
        if other.pointer_events != PointerEvents::Inherit {
            self.pointer_events = other.pointer_events;
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Computed {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub content_w: f32,
    pub content_h: f32,
    /// Resolved padding, in pixels.
    pub padding: Edges,
    /// Resolved border widths, in pixels.
    pub border: Edges,
    /// Resolved margins, in pixels (`Auto` ones included).
    pub margin: Edges,
}

impl Computed {
    /// Horizontal padding plus border.
    pub fn inset_w(&self) -> f32 {
        self.padding.left + self.padding.right + self.border.left + self.border.right
    }

    /// Vertical padding plus border.
    pub fn inset_h(&self) -> f32 {
        self.padding.top + self.padding.bottom + self.border.top + self.border.bottom
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

macro_rules! with {
    ($name:ident, $value:expr) => {
        pub fn $name(mut self, value: f32) -> Self {
            self.$name = value;
            self
        }
    };
}

impl Rect {
    pub const ZERO: Self = Self {
        x: 0.0,
        y: 0.0,
        w: 0.0,
        h: 0.0,
    };

    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    with!(x, f32);
    with!(y, f32);
    with!(w, f32);
    with!(h, f32);

    #[inline]
    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }

    #[inline]
    pub fn intersect(&self, other: &Rect) -> Option<Rect> {
        let x1 = self.x.max(other.x);
        let y1 = self.y.max(other.y);
        let x2 = (self.x + self.w).min(other.x + other.w);
        let y2 = (self.y + self.h).min(other.y + other.h);
        if x2 >= x1 && y2 >= y1 {
            Some(Rect {
                x: x1,
                y: y1,
                w: x2 - x1,
                h: y2 - y1,
            })
        } else {
            None
        }
    }

    #[inline]
    pub fn union(&self, other: &Rect) -> Rect {
        let x1 = self.x.min(other.x);
        let y1 = self.y.min(other.y);
        let x2 = (self.x + self.w).max(other.x + other.w);
        let y2 = (self.y + self.h).max(other.y + other.h);
        Rect {
            x: x1,
            y: y1,
            w: (x2 - x1).max(0.0),
            h: (y2 - y1).max(0.0),
        }
    }
}

impl Default for Rect {
    fn default() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 0.0,
        }
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Hierarchy {
    pub parent: Option<NodeId>,
    pub first_child: Option<NodeId>,
    pub last_child: Option<NodeId>,
    pub next_sibling: Option<NodeId>,
    pub prev_sibling: Option<NodeId>,
}

#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct TextMetrics {
    pub width: f32,
    pub height: f32,
    pub baseline_offset: f32,
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct CachedTextMeasurement {
    pub avail_w: f32,
    pub avail_h: f32,
    pub metrics: TextMetrics,
}

#[derive(Default)]
pub struct TextNode {
    pub content: String,
    pub userdata: Option<Box<dyn std::any::Any>>,
    pub cache: Option<CachedTextMeasurement>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum RenderCommandKind {
    DrawQuad,
    Text,
    ScrollbarV,
    ScrollbarH,
}

#[derive(Clone, Debug, PartialEq, Copy)]
pub struct RenderCommand {
    pub node: NodeId,
    pub kind: RenderCommandKind,
    pub computed: Computed,
    pub clip: Rect,
    pub z_index: i32,
    pub has_clip: bool,
    /// The innermost `overflow: hidden`/`scroll` ancestor that `clip` comes
    /// from (`None` when it is the viewport): its rounded corners, if any,
    /// round the clip too.
    pub clip_node: Option<NodeId>,
    /// Layout space to screen space for this node (its own and its ancestors'
    /// transforms); `computed` stays in layout space.
    pub transform: crate::Affine,
}
