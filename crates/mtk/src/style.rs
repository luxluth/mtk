use parley::layout::Alignment;
use parley::style::{FontStyle, FontWeight, OverflowWrap};
use std::borrow::Cow;

pub use mtk_layout::{
    AbsoluteBuilder, AlignItems, AlignSelf, Computed, Constraints, Edges, FlexDirection, FlexWrap,
    GridAutoFlow, GridPlacement, GridTemplate, GridTrack, GridTrackMax, IntoPositionStrategy,
    JustifyContent, LayoutMode, Length, LengthArithmetic, LengthEdges, LengthKind, Overflow,
    PointerEvents, PositionStrategy, Rect, Rounding, Size, SizeKind, UnitContext, Vector2,
};

use crate::animation::Curve;
use crate::clr;
use crate::colors::{Background, Color};
pub use crate::effects::{
    BackgroundClip, BoxShadow, Effects, Filter, FocusRing, Radius, Transform, TransformParts,
};

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum LineHeight {
    Relative(f32),
    #[default]
    Auto,
}

impl LineHeight {
    pub fn resolve(&self) -> f32 {
        match self {
            LineHeight::Relative(f) => *f,
            LineHeight::Auto => 1.2, // I think this was 1.2
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum VerticalAlignment {
    Top,
    Center,
    Bottom,
}

/// Where a line that is too wide for its box is shortened: what does not fit is
/// left out, and an ellipsis (`…`) takes its place.
///
/// Set it with [`Style::ellipsis`] or [`TextStyle::ellipsis`]. Without one,
/// text runs past its box, or is cut there by `overflow(Overflow::Hidden)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Ellipsis {
    /// `…Music/2026/song.mp3`: keeps the end, such as a folder's.
    Start,
    /// `/home/lux…/song.mp3`: keeps both ends, for paths and file names.
    Middle,
    /// `When the rain st…`: keeps the beginning, for titles and names.
    End,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextStyle {
    /// The font size: any length, resolved when the text is shaped (see
    /// [`TextStyle::font_px`]). `rem`, viewport units and calcs make fluid
    /// type: `Length::Vw(0.02).clamp(Length::Rem(1.0), Length::Rem(2.0))`.
    pub font_size: Length,
    pub line_height: LineHeight,
    pub color: Color,
    pub font_family: Cow<'static, str>,
    pub font_weight: FontWeight,
    pub font_style: FontStyle,
    pub alignment: Alignment,
    pub vertical_alignment: VerticalAlignment,
    pub wrap: bool,
    pub overflow_wrap: OverflowWrap,
    /// How a line too wide for its box is shortened; see
    /// [`TextStyle::ellipsis`].
    pub ellipsis: Option<Ellipsis>,
    pub selection_color: Color,
    pub selection_bg: Color,
    /// The caret's color. `None` (the default) draws it in the text's
    /// [`color`](Self::color), like CSS `caret-color: auto`.
    pub caret_color: Option<Color>,
    pub strikethrough: bool,
    pub underline: bool,
}

impl TextStyle {
    /// Returns `true` if `self` and `other` differ in any metric that can
    /// change glyph advances, line breaking, alignment, or box measurement.
    pub fn layout_differs(&self, other: &Self) -> bool {
        self.font_size != other.font_size
            || self.line_height != other.line_height
            || self.font_family != other.font_family
            || self.font_weight != other.font_weight
            || self.font_style != other.font_style
            || self.alignment != other.alignment
            || self.vertical_alignment != other.vertical_alignment
            || self.wrap != other.wrap
            || self.overflow_wrap != other.overflow_wrap
            || self.ellipsis != other.ellipsis
    }
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            font_size: Length::Px(16.0),
            line_height: LineHeight::Auto,
            color: clr!(black),
            font_family: Cow::Borrowed("system-ui"),
            font_weight: FontWeight::default(),
            font_style: FontStyle::default(),
            alignment: Alignment::Start,
            vertical_alignment: VerticalAlignment::Top,
            wrap: false,
            overflow_wrap: OverflowWrap::default(),
            ellipsis: None,
            selection_color: clr!(white),
            selection_bg: clr!(ll_blue),
            caret_color: None,
            strikethrough: false,
            underline: false,
        }
    }
}

/// Target properties that can be transitioned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransitionProperty {
    /// Transitions all changing properties simultaneously.
    All,
    Padding,
    Border,
    Width,
    Height,
    Size,
    Gap,
    Background,
    BorderColor,
    CornerRadius,
    /// Every part of the transform (translate, rotate, scale, skew, origin).
    Transform,
    Opacity,
    BoxShadow,
    TextColor,
    FontSize,
    Scrollbar,
    BackgroundClip,
    /// The insets of an absolutely positioned box (`top`, `left`, `bottom`,
    /// `right`). They move only between two absolute positions that set the
    /// same sides; any other change jumps.
    Position,
    /// The content blur radius ([`Style::blur`]).
    Blur,
}

/// Backwards compatibility alias for [`TransitionProperty`].
pub type AnimationTarget = TransitionProperty;

/// Configuration for a smooth property transition.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transition {
    pub property: TransitionProperty,
    pub duration_ms: f64,
    pub curve: Curve,
}

impl Transition {
    pub fn new(property: TransitionProperty, duration_ms: f64, curve: Curve) -> Self {
        Self {
            property,
            duration_ms,
            curve,
        }
    }
}

impl Effects {
    /// Merges non-default visual effects from `other` into `self`.
    pub fn merge(&mut self, other: &Effects) {
        if !other.background.is_transparent() {
            self.background = other.background.clone();
        }
        if other.background_clip != BackgroundClip::BorderBox {
            self.background_clip = other.background_clip;
        }
        if other.border.color != Color::transparent {
            self.border.color = other.border.color;
        }
        if !other.border.radius.is_zero() {
            self.border.radius = other.border.radius.clone();
        }
        // Against a static: a default shadow would be built and dropped on
        // every merge.
        static NO_SHADOW: BoxShadow = BoxShadow::none();
        if other.box_shadow != NO_SHADOW {
            self.box_shadow = other.box_shadow.clone();
        }
        if !other.additional_shadows.is_empty() {
            self.additional_shadows = other.additional_shadows.clone();
        }
        if !other.filters.is_empty() {
            self.filters = other.filters.clone();
        }
        if other.blur > 0.0 {
            self.blur = other.blur;
        }
        if other.focus_ring != FocusRing::DEFAULT {
            self.focus_ring = other.focus_ring;
        }
        if other.explicit_opacity || (other.opacity - 1.0).abs() > 1e-4 {
            self.opacity = other.opacity;
            self.explicit_opacity = true;
        }
        if !other.transform_parts.is_empty() {
            self.transform
                .merge_parts(&other.transform, other.transform_parts);
            self.transform_parts = self.transform_parts.union(other.transform_parts);
        }
    }
}

impl TextStyle {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn font_size(mut self, size: impl Into<Length>) -> Self {
        self.font_size = size.into();
        self
    }

    pub fn size(self, size: impl Into<Length>) -> Self {
        self.font_size(size)
    }

    /// The font size in pixels for `units`. A percentage is one of the root
    /// font size (no size is inherited from a parent, so there is no `em`).
    pub fn font_px(&self, units: &UnitContext) -> f32 {
        self.font_size.resolve(units.root_font_size, units).max(0.0)
    }

    pub fn line_height(mut self, line_height: LineHeight) -> Self {
        self.line_height = line_height;
        self
    }

    pub fn color(mut self, color: Color) -> Self {
        self.color = color;
        self
    }

    pub fn font_family(mut self, family: impl Into<Cow<'static, str>>) -> Self {
        self.font_family = family.into();
        self
    }

    pub fn family(self, family: impl Into<Cow<'static, str>>) -> Self {
        self.font_family(family)
    }

    pub fn font_weight(mut self, weight: FontWeight) -> Self {
        self.font_weight = weight;
        self
    }

    pub fn weight(self, weight: FontWeight) -> Self {
        self.font_weight(weight)
    }

    pub fn font_style(mut self, style: FontStyle) -> Self {
        self.font_style = style;
        self
    }

    pub fn italic(self) -> Self {
        self.font_style(FontStyle::Italic)
    }

    pub fn alignment(mut self, alignment: Alignment) -> Self {
        self.alignment = alignment;
        self
    }

    pub fn align(self, alignment: Alignment) -> Self {
        self.alignment(alignment)
    }

    pub fn vertical_alignment(mut self, alignment: VerticalAlignment) -> Self {
        self.vertical_alignment = alignment;
        self
    }

    pub fn vertical_align(self, alignment: VerticalAlignment) -> Self {
        self.vertical_alignment(alignment)
    }

    pub fn wrap(mut self, wrap: bool) -> Self {
        self.wrap = wrap;
        self
    }

    pub fn overflow_wrap(mut self, overflow_wrap: OverflowWrap) -> Self {
        self.overflow_wrap = overflow_wrap;
        self
    }

    /// Shortens each line that is too wide for its box with an ellipsis.
    ///
    /// Only what is drawn is shorter: the text itself stays whole for screen
    /// readers and for the spans of rich text. Text that wraps is never too
    /// wide, so this does nothing with [`wrap(true)`](Self::wrap), nor in text
    /// inputs, which scroll.
    pub fn ellipsis(mut self, at: Ellipsis) -> Self {
        self.ellipsis = Some(at);
        self
    }

    pub fn selection_color(mut self, color: Color) -> Self {
        self.selection_color = color;
        self
    }

    pub fn selection_bg(mut self, color: Color) -> Self {
        self.selection_bg = color;
        self
    }

    pub fn caret_color(mut self, color: Color) -> Self {
        self.caret_color = Some(color);
        self
    }

    pub fn strikethrough(mut self, strikethrough: bool) -> Self {
        self.strikethrough = strikethrough;
        self
    }

    pub fn underline(mut self, underline: bool) -> Self {
        self.underline = underline;
        self
    }

    /// The color the caret is drawn in: [`caret_color`](Self::caret_color)
    /// when set, the text's color otherwise.
    pub fn resolved_caret_color(&self) -> Color {
        self.caret_color.unwrap_or(self.color)
    }

    /// Merges non-default typography styling from `other` into `self`.
    pub fn merge(&mut self, other: &TextStyle) {
        if other.font_size != Length::Px(16.0) {
            self.font_size = other.font_size.clone();
        }
        if other.line_height != LineHeight::Auto {
            self.line_height = other.line_height;
        }
        if other.color != clr!(black) {
            self.color = other.color;
        }
        if other.font_family != "system-ui" {
            self.font_family = other.font_family.clone();
        }
        if other.font_weight != FontWeight::default() {
            self.font_weight = other.font_weight;
        }
        if other.font_style != FontStyle::default() {
            self.font_style = other.font_style;
        }
        if other.alignment != Alignment::Start {
            self.alignment = other.alignment;
        }
        if other.vertical_alignment != VerticalAlignment::Top {
            self.vertical_alignment = other.vertical_alignment;
        }
        if other.wrap {
            self.wrap = other.wrap;
        }
        if other.ellipsis.is_some() {
            self.ellipsis = other.ellipsis;
        }
        if other.strikethrough {
            self.strikethrough = other.strikethrough;
        }
        if other.underline {
            self.underline = other.underline;
        }
        if other.caret_color.is_some() {
            self.caret_color = other.caret_color;
        }
    }
}

/// Visibility mode for a container's scrollbar.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ScrollbarVisibility {
    /// Shown automatically when content overflows the viewport.
    #[default]
    Auto,
    /// Always visible even if content fits without overflowing.
    Always,
    /// Never visible (disables rendering and hit-testing; same as `no_scrollbar`).
    Never,
}

/// Declarative styling parameters for Material-style segmented scrollbars.
#[derive(Clone, Debug, PartialEq)]
pub struct ScrollbarStyle {
    /// Thickness of the scrollbar thumb and track in logical pixels.
    pub width: f32,
    /// Inset margin from the viewport edge in logical pixels.
    pub margin: f32,
    /// Air gap between the thumb and the top/bottom track segments.
    pub gap: f32,
    /// Color of the draggable thumb pill.
    pub thumb_color: Color,
    /// Optional color for the top/bottom track segments (None = no track rendered).
    pub track_color: Option<Color>,
    /// Corner border radii for the thumb and track pieces.
    pub radius: Radius,
    /// Minimum thumb length in logical pixels.
    pub min_thumb_len: f32,
    /// Visibility mode.
    pub visibility: ScrollbarVisibility,
}

impl Default for ScrollbarStyle {
    fn default() -> Self {
        Self {
            width: 4.0,
            margin: 2.0,
            gap: 2.0,
            thumb_color: Color::from_rgba8(102, 102, 102, 128),
            track_color: None,
            radius: Radius::all(2.0),
            min_thumb_len: 20.0,
            visibility: ScrollbarVisibility::Auto,
        }
    }
}

impl ScrollbarStyle {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn merge(&mut self, other: &ScrollbarStyle) {
        if (other.width - 4.0).abs() > 1e-4 {
            self.width = other.width;
        }
        if (other.margin - 2.0).abs() > 1e-4 {
            self.margin = other.margin;
        }
        if (other.gap - 2.0).abs() > 1e-4 {
            self.gap = other.gap;
        }
        if other.thumb_color != Color::from_rgba8(102, 102, 102, 128) {
            self.thumb_color = other.thumb_color;
        }
        if other.track_color.is_some() {
            self.track_color = other.track_color;
        }
        static DEFAULT_RADIUS: std::sync::LazyLock<Radius> =
            std::sync::LazyLock::new(|| Radius::all(2.0));
        if other.radius != *DEFAULT_RADIUS {
            self.radius = other.radius.clone();
        }
        if (other.min_thumb_len - 20.0).abs() > 1e-4 {
            self.min_thumb_len = other.min_thumb_len;
        }
        if other.visibility != ScrollbarVisibility::Auto {
            self.visibility = other.visibility;
        }
    }
}

/// Compact bitmask tracking which properties have been explicitly set on a [`Style`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct StyleFlags(pub u64);

impl StyleFlags {
    pub const EMPTY: Self = Self(0);
    pub const WIDTH: Self = Self(1 << 0);
    pub const HEIGHT: Self = Self(1 << 1);
    pub const MIN_WIDTH: Self = Self(1 << 2);
    pub const MAX_WIDTH: Self = Self(1 << 3);
    pub const MIN_HEIGHT: Self = Self(1 << 4);
    pub const MAX_HEIGHT: Self = Self(1 << 5);
    pub const PADDING: Self = Self(1 << 6);
    pub const BORDER_WIDTH: Self = Self(1 << 7);
    pub const GAP: Self = Self(1 << 8);
    pub const FLEX_GROW: Self = Self(1 << 9);
    pub const FLEX_SHRINK: Self = Self(1 << 10);
    pub const FLEX_BASIS: Self = Self(1 << 11);
    pub const FLEX_DIRECTION: Self = Self(1 << 12);
    pub const FLEX_WRAP: Self = Self(1 << 13);
    pub const JUSTIFY_CONTENT: Self = Self(1 << 14);
    pub const ALIGN_ITEMS: Self = Self(1 << 15);
    pub const ALIGN_SELF: Self = Self(1 << 16);
    pub const ASPECT_RATIO: Self = Self(1 << 17);
    pub const OVERFLOW: Self = Self(1 << 18);
    pub const POSITIONING: Self = Self(1 << 19);
    pub const Z_INDEX: Self = Self(1 << 20);

    pub const BG_COLOR: Self = Self(1 << 21);
    pub const BORDER_COLOR: Self = Self(1 << 22);
    pub const BORDER_RADIUS: Self = Self(1 << 23);
    pub const BOX_SHADOW: Self = Self(1 << 24);
    pub const OPACITY: Self = Self(1 << 25);
    /// Any part of the transform (see [`TransformParts`] for which).
    pub const TRANSFORM: Self = Self(1 << 26);
    pub const FILTERS: Self = Self(1 << 27);

    pub const FONT_SIZE: Self = Self(1 << 28);
    pub const FONT_FAMILY: Self = Self(1 << 29);
    pub const FONT_WEIGHT: Self = Self(1 << 30);
    pub const FONT_STYLE: Self = Self(1 << 31);
    pub const TEXT_COLOR: Self = Self(1 << 32);
    pub const TEXT_ALIGN: Self = Self(1 << 33);
    pub const VERTICAL_ALIGN: Self = Self(1 << 34);
    pub const WRAP: Self = Self(1 << 35);
    pub const LINE_HEIGHT: Self = Self(1 << 36);
    pub const UNDERLINE: Self = Self(1 << 37);
    pub const STRIKETHROUGH: Self = Self(1 << 38);
    pub const CARET_COLOR: Self = Self(1 << 39);
    pub const SELECTION_COLOR: Self = Self(1 << 40);
    pub const SELECTION_BG: Self = Self(1 << 41);

    pub const SCROLLBAR: Self = Self(1 << 42);
    pub const UNCLIPPED: Self = Self(1 << 43);
    pub const BG_CLIP: Self = Self(1 << 44);

    pub const LAYOUT_MODE: Self = Self(1 << 45);
    pub const GRID_AUTO_FLOW: Self = Self(1 << 46);
    pub const GRID_COLUMN: Self = Self(1 << 47);
    pub const GRID_ROW: Self = Self(1 << 48);
    pub const JUSTIFY_ITEMS: Self = Self(1 << 49);
    pub const JUSTIFY_SELF: Self = Self(1 << 50);
    pub const GRID_TEMPLATE_COLUMNS: Self = Self(1 << 51);
    pub const GRID_TEMPLATE_ROWS: Self = Self(1 << 52);
    pub const GRID_AUTO_COLUMNS: Self = Self(1 << 53);
    pub const GRID_AUTO_ROWS: Self = Self(1 << 54);
    /// Scrollbar visibility was set explicitly (`scrollbar`, `scrollbar_visibility`,
    /// `no_scrollbar`). Separate from `SCROLLBAR`, which cosmetic setters also record.
    pub const SCROLLBAR_VISIBLE: Self = Self(1 << 55);
    pub const MARGIN: Self = Self(1 << 56);
    pub const POINTER_EVENTS: Self = Self(1 << 57);
    pub const OVERFLOW_CLIP_MARGIN: Self = Self(1 << 58);
    /// The content blur ([`Style::blur`]).
    pub const BLUR: Self = Self(1 << 59);
    pub const ELLIPSIS: Self = Self(1 << 60);
    pub const FOCUS_RING: Self = Self(1 << 61);

    /// All flags describing individual parts of a [`GridTemplate`].
    pub const GRID_TEMPLATE_PARTS: Self = Self(
        Self::GRID_TEMPLATE_COLUMNS.0
            | Self::GRID_TEMPLATE_ROWS.0
            | Self::GRID_AUTO_COLUMNS.0
            | Self::GRID_AUTO_ROWS.0,
    );

    #[inline]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    #[inline]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    #[inline]
    pub fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }

    #[inline]
    pub fn remove(&mut self, other: Self) {
        self.0 &= !other.0;
    }
}

impl std::ops::BitOr for StyleFlags {
    type Output = Self;
    #[inline]
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl std::ops::BitOrAssign for StyleFlags {
    #[inline]
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl std::ops::BitAnd for StyleFlags {
    type Output = Self;
    #[inline]
    fn bitand(self, rhs: Self) -> Self {
        Self(self.0 & rhs.0)
    }
}

/// Declarative styling overrides for interactive pseudo-states (hover, active, focus, disabled).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InteractiveStyles {
    pub hover: Option<Style>,
    pub active: Option<Style>,
    pub focus: Option<Style>,
    pub disabled: Option<Style>,
}

/// Declarative styling container defining layout constraints, visual effects, typography, pseudo-states, and transitions.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Style {
    pub base_constraints: Constraints,
    pub base_effects: Effects,
    pub base_text_style: TextStyle,
    pub flex_direction: Option<FlexDirection>,
    pub grid_template: Option<Box<GridTemplate>>,
    pub scrollbar: Option<Box<ScrollbarStyle>>,
    pub flags: StyleFlags,
    pub interaction: Option<Box<InteractiveStyles>>,
    pub transitions: Vec<Transition>,
    /// The pointer's shape over the view (CSS `cursor`); `None` leaves it to
    /// the views below.
    pub cursor: Option<crate::CursorIcon>,
}

impl Style {
    pub fn new() -> Self {
        Self::default()
    }

    #[inline]
    pub fn hover(&self) -> Option<&Style> {
        self.interaction.as_ref().and_then(|i| i.hover.as_ref())
    }

    #[inline]
    pub fn active(&self) -> Option<&Style> {
        self.interaction.as_ref().and_then(|i| i.active.as_ref())
    }

    #[inline]
    pub fn focus(&self) -> Option<&Style> {
        self.interaction.as_ref().and_then(|i| i.focus.as_ref())
    }

    #[inline]
    pub fn disabled(&self) -> Option<&Style> {
        self.interaction.as_ref().and_then(|i| i.disabled.as_ref())
    }

    /// Merges `other` into `self`, overriding conflicting properties while preserving non-conflicting base styles.
    pub fn merge(mut self, other: Style) -> Self {
        if !other.base_constraints.is_default() {
            self.base_constraints.merge(&other.base_constraints);
        }
        // Compared against statics: building (and dropping) the defaults on
        // every merge costs more than the comparison.
        static DEFAULT_EFFECTS: std::sync::LazyLock<Effects> =
            std::sync::LazyLock::new(Effects::default);
        static DEFAULT_TEXT: std::sync::LazyLock<TextStyle> =
            std::sync::LazyLock::new(TextStyle::default);
        if other.base_effects != *DEFAULT_EFFECTS {
            self.base_effects.merge(&other.base_effects);
        }
        if other.base_text_style != *DEFAULT_TEXT {
            self.base_text_style.merge(&other.base_text_style);
        }

        if let Some(dir) = other.flex_direction {
            self.flex_direction = Some(dir);
            self.base_constraints.flex_direction = dir;
        }
        if let Some(gt) = other.grid_template {
            if other.flags.0 & StyleFlags::GRID_TEMPLATE_PARTS.0 == 0 {
                // Template assigned directly (no per-part flags): replace it wholesale.
                self.grid_template = Some(gt);
            } else {
                // Only override the template parts `other` explicitly set.
                let target = self.grid_template.get_or_insert_with(Default::default);
                let GridTemplate {
                    columns,
                    rows,
                    auto_columns,
                    auto_rows,
                } = *gt;
                if other.flags.contains(StyleFlags::GRID_TEMPLATE_COLUMNS) {
                    target.columns = columns;
                }
                if other.flags.contains(StyleFlags::GRID_TEMPLATE_ROWS) {
                    target.rows = rows;
                }
                if other.flags.contains(StyleFlags::GRID_AUTO_COLUMNS) {
                    target.auto_columns = auto_columns;
                }
                if other.flags.contains(StyleFlags::GRID_AUTO_ROWS) {
                    target.auto_rows = auto_rows;
                }
            }
        }

        if !other.flags.is_empty() {
            if other.flags.contains(StyleFlags::WIDTH) {
                self.base_constraints.width = other.base_constraints.width;
            }
            if other.flags.contains(StyleFlags::HEIGHT) {
                self.base_constraints.height = other.base_constraints.height;
            }
            if other.flags.contains(StyleFlags::MIN_WIDTH) {
                self.base_constraints.min_width = other.base_constraints.min_width;
            }
            if other.flags.contains(StyleFlags::MAX_WIDTH) {
                self.base_constraints.max_width = other.base_constraints.max_width;
            }
            if other.flags.contains(StyleFlags::MIN_HEIGHT) {
                self.base_constraints.min_height = other.base_constraints.min_height;
            }
            if other.flags.contains(StyleFlags::MAX_HEIGHT) {
                self.base_constraints.max_height = other.base_constraints.max_height;
            }
            if other.flags.contains(StyleFlags::ASPECT_RATIO) {
                self.base_constraints.aspect_ratio = other.base_constraints.aspect_ratio;
            }
            if other.flags.contains(StyleFlags::PADDING) {
                self.base_constraints.padding = other.base_constraints.padding;
            }
            if other.flags.contains(StyleFlags::BORDER_WIDTH) {
                self.base_constraints.border = other.base_constraints.border;
            }
            if other.flags.contains(StyleFlags::MARGIN) {
                self.base_constraints.margin = other.base_constraints.margin;
            }
            if other.flags.contains(StyleFlags::GAP) {
                self.base_constraints.row_gap = other.base_constraints.row_gap;
                self.base_constraints.column_gap = other.base_constraints.column_gap;
            }
            if other.flags.contains(StyleFlags::FLEX_GROW) {
                self.base_constraints.flex_grow = other.base_constraints.flex_grow;
            }
            if other.flags.contains(StyleFlags::FLEX_SHRINK) {
                self.base_constraints.flex_shrink = other.base_constraints.flex_shrink;
            }
            if other.flags.contains(StyleFlags::FLEX_BASIS) {
                self.base_constraints.flex_basis = other.base_constraints.flex_basis;
            }
            if other.flags.contains(StyleFlags::FLEX_DIRECTION) {
                self.flex_direction = other.flex_direction;
                if let Some(dir) = other.flex_direction {
                    self.base_constraints.flex_direction = dir;
                }
            }
            if other.flags.contains(StyleFlags::FLEX_WRAP) {
                self.base_constraints.flex_wrap = other.base_constraints.flex_wrap;
            }
            if other.flags.contains(StyleFlags::JUSTIFY_CONTENT) {
                self.base_constraints.justify_content = other.base_constraints.justify_content;
            }
            if other.flags.contains(StyleFlags::ALIGN_ITEMS) {
                self.base_constraints.align_items = other.base_constraints.align_items;
            }
            if other.flags.contains(StyleFlags::ALIGN_SELF) {
                self.base_constraints.align_self = other.base_constraints.align_self;
            }
            if other.flags.contains(StyleFlags::JUSTIFY_ITEMS) {
                self.base_constraints.justify_items = other.base_constraints.justify_items;
            }
            if other.flags.contains(StyleFlags::JUSTIFY_SELF) {
                self.base_constraints.justify_self = other.base_constraints.justify_self;
            }
            if other.flags.contains(StyleFlags::LAYOUT_MODE) {
                self.base_constraints.layout_mode = other.base_constraints.layout_mode;
            }
            if other.flags.contains(StyleFlags::GRID_AUTO_FLOW) {
                self.base_constraints.grid_auto_flow = other.base_constraints.grid_auto_flow;
            }
            if other.flags.contains(StyleFlags::GRID_COLUMN) {
                self.base_constraints.grid_column = other.base_constraints.grid_column;
            }
            if other.flags.contains(StyleFlags::GRID_ROW) {
                self.base_constraints.grid_row = other.base_constraints.grid_row;
            }
            if other.flags.contains(StyleFlags::OVERFLOW) {
                self.base_constraints.overflow = other.base_constraints.overflow;
            }
            if other.flags.contains(StyleFlags::OVERFLOW_CLIP_MARGIN) {
                self.base_constraints.overflow_clip_margin =
                    other.base_constraints.overflow_clip_margin;
            }
            if other.flags.contains(StyleFlags::UNCLIPPED) {
                self.base_constraints.unclipped = other.base_constraints.unclipped;
            }
            if other.flags.contains(StyleFlags::POINTER_EVENTS) {
                self.base_constraints.pointer_events = other.base_constraints.pointer_events;
            }
            if other.flags.contains(StyleFlags::POSITIONING) {
                self.base_constraints.positioning = other.base_constraints.positioning;
            }
            if other.flags.contains(StyleFlags::Z_INDEX) {
                self.base_constraints.z_index = other.base_constraints.z_index;
            }

            if other.flags.contains(StyleFlags::BG_COLOR) {
                self.base_effects.background = other.base_effects.background.clone();
            }
            if other.flags.contains(StyleFlags::BG_CLIP) {
                self.base_effects.background_clip = other.base_effects.background_clip;
            }
            if other.flags.contains(StyleFlags::BORDER_COLOR) {
                self.base_effects.border.color = other.base_effects.border.color;
            }
            if other.flags.contains(StyleFlags::BORDER_RADIUS) {
                self.base_effects.border.radius = other.base_effects.border.radius;
            }
            if other.flags.contains(StyleFlags::BOX_SHADOW) {
                self.base_effects.box_shadow = other.base_effects.box_shadow;
                self.base_effects.additional_shadows = other.base_effects.additional_shadows;
            }
            if other.flags.contains(StyleFlags::OPACITY) {
                self.base_effects.opacity = other.base_effects.opacity;
                self.base_effects.explicit_opacity = true;
            }
            if other.flags.contains(StyleFlags::TRANSFORM) {
                self.base_effects.transform.merge_parts(
                    &other.base_effects.transform,
                    other.base_effects.transform_parts,
                );
                self.base_effects.transform_parts = self
                    .base_effects
                    .transform_parts
                    .union(other.base_effects.transform_parts);
            }
            if other.flags.contains(StyleFlags::FILTERS) {
                self.base_effects.filters = other.base_effects.filters;
            }
            if other.flags.contains(StyleFlags::BLUR) {
                self.base_effects.blur = other.base_effects.blur;
            }
            if other.flags.contains(StyleFlags::FOCUS_RING) {
                self.base_effects.focus_ring = other.base_effects.focus_ring;
            }

            if other.flags.contains(StyleFlags::FONT_SIZE) {
                self.base_text_style.font_size = other.base_text_style.font_size;
            }
            if other.flags.contains(StyleFlags::FONT_FAMILY) {
                self.base_text_style.font_family = other.base_text_style.font_family;
            }
            if other.flags.contains(StyleFlags::FONT_WEIGHT) {
                self.base_text_style.font_weight = other.base_text_style.font_weight;
            }
            if other.flags.contains(StyleFlags::FONT_STYLE) {
                self.base_text_style.font_style = other.base_text_style.font_style;
            }
            if other.flags.contains(StyleFlags::TEXT_COLOR) {
                self.base_text_style.color = other.base_text_style.color;
            }
            if other.flags.contains(StyleFlags::TEXT_ALIGN) {
                self.base_text_style.alignment = other.base_text_style.alignment;
            }
            if other.flags.contains(StyleFlags::VERTICAL_ALIGN) {
                self.base_text_style.vertical_alignment = other.base_text_style.vertical_alignment;
            }
            if other.flags.contains(StyleFlags::WRAP) {
                self.base_text_style.wrap = other.base_text_style.wrap;
            }
            if other.flags.contains(StyleFlags::ELLIPSIS) {
                self.base_text_style.ellipsis = other.base_text_style.ellipsis;
            }
            if other.flags.contains(StyleFlags::LINE_HEIGHT) {
                self.base_text_style.line_height = other.base_text_style.line_height;
            }
            if other.flags.contains(StyleFlags::UNDERLINE) {
                self.base_text_style.underline = other.base_text_style.underline;
            }
            if other.flags.contains(StyleFlags::STRIKETHROUGH) {
                self.base_text_style.strikethrough = other.base_text_style.strikethrough;
            }
            if other.flags.contains(StyleFlags::CARET_COLOR) {
                self.base_text_style.caret_color = other.base_text_style.caret_color;
            }
            if other.flags.contains(StyleFlags::SELECTION_COLOR) {
                self.base_text_style.selection_color = other.base_text_style.selection_color;
            }
            if other.flags.contains(StyleFlags::SELECTION_BG) {
                self.base_text_style.selection_bg = other.base_text_style.selection_bg;
            }
            if other.flags.contains(StyleFlags::SCROLLBAR_VISIBLE) {
                self.base_constraints.scrollbar_visible = other.base_constraints.scrollbar_visible;
            }
            self.flags |= other.flags;
        }

        if let Some(sb) = other.scrollbar {
            self.scrollbar = Some(match self.scrollbar {
                Some(mut existing) => {
                    existing.merge(&sb);
                    existing
                }
                None => sb,
            });
            self.flags.insert(StyleFlags::SCROLLBAR);
        }

        if let Some(other_inter) = other.interaction {
            let mut my_inter = self.interaction.take().unwrap_or_default();
            if let Some(h) = other_inter.hover {
                my_inter.hover = Some(match my_inter.hover {
                    Some(existing) => existing.merge(h),
                    None => h,
                });
            }
            if let Some(a) = other_inter.active {
                my_inter.active = Some(match my_inter.active {
                    Some(existing) => existing.merge(a),
                    None => a,
                });
            }
            if let Some(f) = other_inter.focus {
                my_inter.focus = Some(match my_inter.focus {
                    Some(existing) => existing.merge(f),
                    None => f,
                });
            }
            if let Some(d) = other_inter.disabled {
                my_inter.disabled = Some(match my_inter.disabled {
                    Some(existing) => existing.merge(d),
                    None => d,
                });
            }
            self.interaction = Some(my_inter);
        }

        self.transitions.extend(other.transitions);
        if other.cursor.is_some() {
            self.cursor = other.cursor;
        }
        self
    }

    /// Applies a reusable style mixin function `f`.
    pub fn apply(self, f: impl FnOnce(Style) -> Style) -> Self {
        f(self)
    }

    /// Applies this style's base constraints, effects, and text style directly to a layout node.
    pub fn apply_to_node(&self, ctx: &mut crate::Context, node: crate::Node) {
        node.update_constraints(ctx, |c| {
            let overflow = c.overflow;
            let scroll = c.scroll;
            let flex_dir = self.flex_direction.unwrap_or(c.flex_direction);
            let positioning = c.positioning.clone();
            let unclipped = c.unclipped;
            let z_index = c.z_index;

            *c = self.base_constraints.clone();
            c.flex_direction = flex_dir;
            if self.base_constraints.overflow == Overflow::Visible && overflow != Overflow::Visible
            {
                c.overflow = overflow;
            }
            c.scroll = scroll;

            if !self.flags.contains(StyleFlags::UNCLIPPED) && unclipped {
                c.unclipped = true;
            }
            if !self.flags.contains(StyleFlags::Z_INDEX) && z_index != 0 {
                c.z_index = z_index;
            }
            if !self.flags.contains(StyleFlags::POSITIONING)
                && !matches!(positioning, PositionStrategy::Inflow)
            {
                c.positioning = positioning;
            }
        });

        node.set_effects(ctx, self.base_effects.clone());
        self.sync_grid_template(ctx, node);
        self.sync_cursor(ctx, node);

        if node
            .get_text_userdata::<crate::TextRenderInfo>(ctx)
            .is_none()
            && node.get_text_userdata::<TextStyle>(ctx).is_none()
        {
            node.sync_text_style(ctx, &self.base_text_style);
        }
    }

    /// Makes the node's grid template match this style: sets it when the style has one,
    /// removes a previously applied one when it does not. Only touches the layout engine
    /// (and dirties the node) when the template actually changes.
    pub(crate) fn sync_grid_template(&self, ctx: &mut crate::Context, node: crate::Node) {
        let current = ctx.layout.get_grid(node.0);
        match self.grid_template.as_deref() {
            Some(gt) if current != Some(gt) => ctx.layout.set_grid(node.0, gt.clone()),
            None if current.is_some() => ctx.layout.unset_grid(node.0),
            _ => {}
        }
    }

    /// Gives the node this style's pointer shape, or clears it.
    pub(crate) fn sync_cursor(&self, ctx: &mut crate::Context, node: crate::Node) {
        if ctx.node_cursors.get(&node).copied() != self.cursor {
            ctx.set_node_cursor(node, self.cursor);
        }
    }

    /// The pointer's shape while it is over the view (CSS `cursor`), held
    /// while the view keeps pointer capture (during a drag that began on
    /// it). Set it in `on_hover` to change it on hover only; the default
    /// arrow shows where no view sets one.
    pub fn cursor(mut self, icon: crate::CursorIcon) -> Self {
        self.cursor = Some(icon);
        self
    }

    /// Conditionally applies style modifications when `condition` is `true`.
    pub fn when(self, condition: bool, f: impl FnOnce(Style) -> Style) -> Self {
        if condition { f(self) } else { self }
    }

    /// Padding on each side: [`Edges`] in pixels, or [`LengthEdges`] for
    /// percentages of the containing block's width.
    pub fn padding(mut self, edges: impl Into<LengthEdges>) -> Self {
        self.base_constraints.padding = edges.into();
        self.flags.insert(StyleFlags::PADDING);
        self
    }

    /// Space around the node: [`Edges`] in pixels, or [`LengthEdges`] for
    /// percentages and `auto`. An `auto` margin takes the free space on its
    /// side: `margin_left(Length::Auto)` in a row pushes the node to the end.
    pub fn margin(mut self, edges: impl Into<LengthEdges>) -> Self {
        self.base_constraints.margin = edges.into();
        self.flags.insert(StyleFlags::MARGIN);
        self
    }

    pub fn margin_top(mut self, v: impl Into<Length>) -> Self {
        self.base_constraints.margin.top = v.into();
        self.flags.insert(StyleFlags::MARGIN);
        self
    }

    pub fn margin_bottom(mut self, v: impl Into<Length>) -> Self {
        self.base_constraints.margin.bottom = v.into();
        self.flags.insert(StyleFlags::MARGIN);
        self
    }

    pub fn margin_left(mut self, v: impl Into<Length>) -> Self {
        self.base_constraints.margin.left = v.into();
        self.flags.insert(StyleFlags::MARGIN);
        self
    }

    pub fn margin_right(mut self, v: impl Into<Length>) -> Self {
        self.base_constraints.margin.right = v.into();
        self.flags.insert(StyleFlags::MARGIN);
        self
    }

    pub fn border(mut self, width: impl Into<Length>, color: Color) -> Self {
        self.base_constraints.border = LengthEdges::all(width);
        self.base_effects.border.color = color;
        self.flags
            .insert(StyleFlags::BORDER_WIDTH | StyleFlags::BORDER_COLOR);
        self
    }

    pub fn border_color(mut self, color: Color) -> Self {
        self.base_effects.border.color = color;
        self.flags.insert(StyleFlags::BORDER_COLOR);
        self
    }

    pub fn flex_wrap(mut self, wrap: FlexWrap) -> Self {
        self.base_constraints.flex_wrap = wrap;
        self.flags.insert(StyleFlags::FLEX_WRAP);
        self
    }

    pub fn wrap(self) -> Self {
        self.flex_wrap(FlexWrap::Wrap)
    }

    pub fn border_edges(mut self, edges: impl Into<LengthEdges>, color: Color) -> Self {
        self.base_constraints.border = edges.into();
        self.base_effects.border.color = color;
        self.flags
            .insert(StyleFlags::BORDER_WIDTH | StyleFlags::BORDER_COLOR);
        self
    }

    pub fn border_bottom(mut self, width: impl Into<Length>, color: Color) -> Self {
        self.base_constraints.border.bottom = width.into();
        self.base_effects.border.color = color;
        self.flags
            .insert(StyleFlags::BORDER_WIDTH | StyleFlags::BORDER_COLOR);
        self
    }

    pub fn border_top(mut self, width: impl Into<Length>, color: Color) -> Self {
        self.base_constraints.border.top = width.into();
        self.base_effects.border.color = color;
        self.flags
            .insert(StyleFlags::BORDER_WIDTH | StyleFlags::BORDER_COLOR);
        self
    }

    pub fn border_left(mut self, width: impl Into<Length>, color: Color) -> Self {
        self.base_constraints.border.left = width.into();
        self.base_effects.border.color = color;
        self.flags
            .insert(StyleFlags::BORDER_WIDTH | StyleFlags::BORDER_COLOR);
        self
    }

    pub fn border_right(mut self, width: impl Into<Length>, color: Color) -> Self {
        self.base_constraints.border.right = width.into();
        self.base_effects.border.color = color;
        self.flags
            .insert(StyleFlags::BORDER_WIDTH | StyleFlags::BORDER_COLOR);
        self
    }

    /// The radius of every corner: any length, resolved when painted, a
    /// percentage against the box's shorter side (`Length::Percent(0.5)`
    /// makes a pill).
    pub fn corner_radius(mut self, radius: impl Into<Length>) -> Self {
        self.base_effects.border.radius = Radius::all(radius);
        self.flags.insert(StyleFlags::BORDER_RADIUS);
        self
    }

    pub fn corner_radius_top(mut self, radius: impl Into<Length>) -> Self {
        let radius = radius.into();
        self.base_effects.border.radius.tl = radius.clone();
        self.base_effects.border.radius.tr = radius;
        self.flags.insert(StyleFlags::BORDER_RADIUS);
        self
    }

    pub fn corner_radius_bottom(mut self, radius: impl Into<Length>) -> Self {
        let radius = radius.into();
        self.base_effects.border.radius.bl = radius.clone();
        self.base_effects.border.radius.br = radius;
        self.flags.insert(StyleFlags::BORDER_RADIUS);
        self
    }

    pub fn corner_radius_precise(mut self, radius: Radius) -> Self {
        self.base_effects.border.radius = radius;
        self.flags.insert(StyleFlags::BORDER_RADIUS);
        self
    }

    pub fn box_shadow(mut self, shadow: BoxShadow) -> Self {
        self.base_effects.box_shadow = shadow;
        self.flags.insert(StyleFlags::BOX_SHADOW);
        self
    }

    pub fn add_box_shadow(mut self, shadow: BoxShadow) -> Self {
        self.base_effects.additional_shadows.push(shadow);
        self.flags.insert(StyleFlags::BOX_SHADOW);
        self
    }

    pub fn box_shadows(mut self, shadows: impl IntoIterator<Item = BoxShadow>) -> Self {
        let mut iter = shadows.into_iter();
        if let Some(first) = iter.next() {
            self.base_effects.box_shadow = first;
            self.base_effects.additional_shadows = iter.collect();
        } else {
            self.base_effects.box_shadow = BoxShadow::default();
            self.base_effects.additional_shadows.clear();
        }
        self.flags.insert(StyleFlags::BOX_SHADOW);
        self
    }

    /// Blurs what is drawn behind the box, through its background, as
    /// frosted glass (CSS's `backdrop-filter: blur()`), by `radius` logical
    /// pixels; 0 for none. The box itself and what it holds stay sharp; to
    /// blur those, see [`Style::blur`].
    pub fn backdrop_blur(mut self, radius: f32) -> Self {
        *self.base_effects.backdrop_mut().0 = radius.max(0.0);
        self.flags.insert(StyleFlags::FILTERS);
        self
    }

    /// Makes the colors behind the box stronger, as a vibrant glass does: 0
    /// for as they are, 1 for much stronger. Goes with
    /// [`Style::backdrop_blur`].
    pub fn backdrop_vibrancy(mut self, vibrancy: f32) -> Self {
        *self.base_effects.backdrop_mut().1 = vibrancy.max(0.0);
        self.flags.insert(StyleFlags::FILTERS);
        self
    }

    /// The outline drawn around the box while it holds the focus, in place of
    /// the usual 2 pixels of blue. It follows the box's corners, and jumps
    /// rather than eases.
    ///
    /// A width of 0 draws none: show the focus some other way then, as with
    /// [`Style::on_focus`], or those who move with the keyboard are lost.
    pub fn focus_ring(mut self, width: f32, color: Color) -> Self {
        self.base_effects.focus_ring = FocusRing::new(width, color);
        self.flags.insert(StyleFlags::FOCUS_RING);
        self
    }

    /// Blurs the box and everything it holds, as CSS's `filter: blur()`:
    /// `radius` is the Gaussian's standard deviation in logical pixels, 0
    /// (the default) for none. The blur spreads past the box by about three
    /// times the radius, and is clipped as the box's own drawing is. Eases
    /// with [`TransitionProperty::Blur`]. To blur what is behind the box
    /// instead, see [`Style::backdrop_blur`].
    pub fn blur(mut self, radius: f32) -> Self {
        self.base_effects.blur = radius.max(0.0);
        self.flags.insert(StyleFlags::BLUR);
        self
    }

    pub fn opacity(mut self, opacity: f32) -> Self {
        self.base_effects.opacity = opacity;
        self.base_effects.explicit_opacity = true;
        self.flags.insert(StyleFlags::OPACITY);
        self
    }

    pub fn z_index(mut self, z_index: i32) -> Self {
        self.base_constraints.z_index = z_index;
        self.flags.insert(StyleFlags::Z_INDEX);
        self
    }

    pub fn absolute(mut self, left: impl Into<Length>, top: impl Into<Length>) -> Self {
        self.base_constraints.positioning = PositionStrategy::Absolute {
            left: left.into(),
            top: top.into(),
            right: Length::Auto,
            bottom: Length::Auto,
        };
        self.flags.insert(StyleFlags::POSITIONING);
        self
    }

    pub fn position(mut self, positioning: impl IntoPositionStrategy) -> Self {
        self.base_constraints.positioning = positioning.into_strategy();
        self.flags.insert(StyleFlags::POSITIONING);
        self
    }

    /// Width: a [`Size`], or anything that converts into one (a [`Length`] in any
    /// unit, a calc such as `Length::Percent(1.0) - Length::Px(20.0)`, or pixels
    /// as an `f32`).
    pub fn width(mut self, size: impl Into<Size>) -> Self {
        self.base_constraints.width = size.into();
        self.flags.insert(StyleFlags::WIDTH);
        self
    }

    pub fn min_width(mut self, min_w: impl Into<Length>) -> Self {
        self.base_constraints.min_width = min_w.into();
        self.flags.insert(StyleFlags::MIN_WIDTH);
        self
    }

    pub fn max_width(mut self, max_w: impl Into<Length>) -> Self {
        self.base_constraints.max_width = max_w.into();
        self.flags.insert(StyleFlags::MAX_WIDTH);
        self
    }

    /// Height: see [`Style::width`] for what it takes.
    pub fn height(mut self, size: impl Into<Size>) -> Self {
        self.base_constraints.height = size.into();
        self.flags.insert(StyleFlags::HEIGHT);
        self
    }

    pub fn min_height(mut self, min_h: impl Into<Length>) -> Self {
        self.base_constraints.min_height = min_h.into();
        self.flags.insert(StyleFlags::MIN_HEIGHT);
        self
    }

    pub fn max_height(mut self, max_h: impl Into<Length>) -> Self {
        self.base_constraints.max_height = max_h.into();
        self.flags.insert(StyleFlags::MAX_HEIGHT);
        self
    }

    pub fn aspect_ratio(mut self, ratio: f32) -> Self {
        self.base_constraints.aspect_ratio = ratio;
        self.flags.insert(StyleFlags::ASPECT_RATIO);
        self
    }

    pub fn justify_content(mut self, j: JustifyContent) -> Self {
        self.base_constraints.justify_content = j;
        self.flags.insert(StyleFlags::JUSTIFY_CONTENT);
        self
    }

    pub fn align_items(mut self, a: AlignItems) -> Self {
        self.base_constraints.align_items = a;
        self.flags.insert(StyleFlags::ALIGN_ITEMS);
        self
    }

    pub fn align_self(mut self, a: AlignSelf) -> Self {
        self.base_constraints.align_self = a;
        self.flags.insert(StyleFlags::ALIGN_SELF);
        self
    }

    pub fn flex_shrink(mut self, shrink: f32) -> Self {
        self.base_constraints.flex_shrink = shrink;
        self.flags.insert(StyleFlags::FLEX_SHRINK);
        self
    }

    /// Flex basis: see [`Style::width`] for what it takes.
    pub fn flex_basis(mut self, basis: impl Into<Size>) -> Self {
        self.base_constraints.flex_basis = basis.into();
        self.flags.insert(StyleFlags::FLEX_BASIS);
        self
    }

    pub fn gap(mut self, val: impl Into<Length>) -> Self {
        self.base_constraints.set_gap(val);
        self.flags.insert(StyleFlags::GAP);
        self
    }

    pub fn row_gap(mut self, val: impl Into<Length>) -> Self {
        self.base_constraints.row_gap = val.into();
        self.flags.insert(StyleFlags::GAP);
        self
    }

    pub fn column_gap(mut self, val: impl Into<Length>) -> Self {
        self.base_constraints.column_gap = val.into();
        self.flags.insert(StyleFlags::GAP);
        self
    }

    pub fn layout_mode(mut self, mode: LayoutMode) -> Self {
        self.base_constraints.layout_mode = mode;
        self.flags.insert(StyleFlags::LAYOUT_MODE);
        self
    }

    pub fn grid(mut self) -> Self {
        self.base_constraints.layout_mode = LayoutMode::Grid;
        self.flags.insert(StyleFlags::LAYOUT_MODE);
        self
    }

    pub fn grid_columns(mut self, tracks: impl Into<Vec<GridTrack>>) -> Self {
        self.base_constraints.layout_mode = LayoutMode::Grid;
        let gt = self
            .grid_template
            .get_or_insert_with(|| Box::new(GridTemplate::default()));
        gt.columns = tracks.into();
        self.flags.insert(StyleFlags::LAYOUT_MODE);
        self.flags.insert(StyleFlags::GRID_TEMPLATE_COLUMNS);
        self
    }

    pub fn grid_rows(mut self, tracks: impl Into<Vec<GridTrack>>) -> Self {
        self.base_constraints.layout_mode = LayoutMode::Grid;
        let gt = self
            .grid_template
            .get_or_insert_with(|| Box::new(GridTemplate::default()));
        gt.rows = tracks.into();
        self.flags.insert(StyleFlags::LAYOUT_MODE);
        self.flags.insert(StyleFlags::GRID_TEMPLATE_ROWS);
        self
    }

    pub fn grid_auto_columns(mut self, track: GridTrack) -> Self {
        let gt = self
            .grid_template
            .get_or_insert_with(|| Box::new(GridTemplate::default()));
        gt.auto_columns = track;
        self.flags.insert(StyleFlags::GRID_AUTO_COLUMNS);
        self
    }

    pub fn grid_auto_rows(mut self, track: GridTrack) -> Self {
        let gt = self
            .grid_template
            .get_or_insert_with(|| Box::new(GridTemplate::default()));
        gt.auto_rows = track;
        self.flags.insert(StyleFlags::GRID_AUTO_ROWS);
        self
    }

    pub fn grid_auto_flow(mut self, flow: GridAutoFlow) -> Self {
        self.base_constraints.grid_auto_flow = flow;
        self.flags.insert(StyleFlags::GRID_AUTO_FLOW);
        self
    }

    pub fn grid_column(mut self, placement: GridPlacement) -> Self {
        self.base_constraints.grid_column = placement;
        self.flags.insert(StyleFlags::GRID_COLUMN);
        self
    }

    pub fn grid_row(mut self, placement: GridPlacement) -> Self {
        self.base_constraints.grid_row = placement;
        self.flags.insert(StyleFlags::GRID_ROW);
        self
    }

    pub fn justify_items(mut self, align: AlignItems) -> Self {
        self.base_constraints.justify_items = align;
        self.flags.insert(StyleFlags::JUSTIFY_ITEMS);
        self
    }

    pub fn justify_self(mut self, align: AlignSelf) -> Self {
        self.base_constraints.justify_self = align;
        self.flags.insert(StyleFlags::JUSTIFY_SELF);
        self
    }

    pub fn overflow(mut self, overflow: Overflow) -> Self {
        self.base_constraints.overflow = overflow;
        self.flags.insert(StyleFlags::OVERFLOW);
        self
    }

    /// Lets an `overflow: hidden` view paint its children up to `margin`
    /// logical pixels past its padding box, like CSS `overflow-clip-margin`:
    /// a child's shadow keeps its spread while the clip stays. Rounded clip
    /// corners grow with the margin. Scroll containers ignore it.
    pub fn overflow_clip_margin(mut self, margin: f32) -> Self {
        self.base_constraints.overflow_clip_margin = margin.max(0.0);
        self.flags.insert(StyleFlags::OVERFLOW_CLIP_MARGIN);
        self
    }

    /// Sets whether this view escapes ancestor clipping (e.g. for floating overlays, flyouts, and tooltips).
    pub fn unclipped(mut self, unclipped: bool) -> Self {
        self.base_constraints.unclipped = unclipped;
        self.flags.insert(StyleFlags::UNCLIPPED);
        self
    }

    /// Sets whether this view can be the target of pointer input, like CSS
    /// `pointer-events`. With [`PointerEvents::None`] hover and clicks pass through
    /// it to what lies beneath; its children inherit that unless they set
    /// [`PointerEvents::Auto`].
    pub fn pointer_events(mut self, pointer_events: PointerEvents) -> Self {
        self.base_constraints.pointer_events = pointer_events;
        self.flags.insert(StyleFlags::POINTER_EVENTS);
        self
    }

    pub fn bg_color(mut self, color: Color) -> Self {
        self.base_effects.background = Background::Color(color);
        self.flags.insert(StyleFlags::BG_COLOR);
        self
    }

    /// Sets the background to a linear or radial gradient.
    pub fn bg_gradient(mut self, gradient: impl Into<Background>) -> Self {
        self.base_effects.background = gradient.into();
        self.flags.insert(StyleFlags::BG_COLOR);
        self
    }

    /// Sets the background fill (solid color or gradient).
    pub fn background(mut self, bg: impl Into<Background>) -> Self {
        self.base_effects.background = bg.into();
        self.flags.insert(StyleFlags::BG_COLOR);
        self
    }

    /// Sets the background clipping boundary (`BorderBox`, `PaddingBox`, or `ContentBox`).
    pub fn bg_clip(mut self, clip: BackgroundClip) -> Self {
        self.base_effects.background_clip = clip;
        self.flags.insert(StyleFlags::BG_CLIP);
        self
    }

    /// Sets the background clipping boundary (`BorderBox`, `PaddingBox`, or `ContentBox`).
    pub fn background_clip(self, clip: BackgroundClip) -> Self {
        self.bg_clip(clip)
    }

    fn transform_part(mut self, part: TransformParts, set: impl FnOnce(&mut Transform)) -> Self {
        set(&mut self.base_effects.transform);
        self.base_effects.transform_parts.insert(part);
        self.flags.insert(StyleFlags::TRANSFORM);
        self
    }

    /// Scales the view by `s` about its transform origin (the centre by
    /// default). Like every transform, it leaves layout alone.
    pub fn scale(self, s: f32) -> Self {
        self.scale_xy(s, s)
    }

    /// Scales the view along x and y separately; a negative value mirrors it.
    pub fn scale_xy(self, x: f32, y: f32) -> Self {
        self.transform_part(TransformParts::SCALE, |t| t.scale = [x, y])
    }

    /// Rotates the view clockwise by `degrees` about its transform origin.
    pub fn rotate_deg(self, degrees: f32) -> Self {
        self.transform_part(TransformParts::ROTATE, |t| t.rotate = degrees)
    }

    /// Moves the view by `(x, y)` without changing layout. Any length: a
    /// percentage is one of the view's own width (x) or height (y), as in
    /// CSS, so `translate(Length::Percent(-0.5), Length::Percent(-0.5))`
    /// centres it on its place.
    pub fn translate(self, x: impl Into<Length>, y: impl Into<Length>) -> Self {
        let (x, y) = (x.into(), y.into());
        self.transform_part(TransformParts::TRANSLATE, |t| t.translate = [x, y])
    }

    /// Skews the view by angles in degrees along x and y.
    pub fn skew_deg(self, x: f32, y: f32) -> Self {
        self.transform_part(TransformParts::SKEW, |t| t.skew = [x, y])
    }

    /// Sets the point transforms pivot around, from the view's top-left
    /// corner. Any length: a percentage is one of the view's width (x) or
    /// height (y), so `(Length::Percent(0.5), Length::Percent(0.5))` (the
    /// default) is the centre and `(0.0, 0.0)` the top-left corner.
    pub fn transform_origin(self, x: impl Into<Length>, y: impl Into<Length>) -> Self {
        let (x, y) = (x.into(), y.into());
        self.transform_part(TransformParts::ORIGIN, |t| t.origin = [x, y])
    }

    /// Sets every part of the transform at once.
    pub fn transform(self, transform: Transform) -> Self {
        self.transform_part(TransformParts::ALL, |t| *t = transform)
    }

    pub fn flex_direction(mut self, dir: FlexDirection) -> Self {
        self.base_constraints.flex_direction = dir;
        self.flex_direction = Some(dir);
        self.flags.insert(StyleFlags::FLEX_DIRECTION);
        self
    }

    /// Sets flex grow factor for layout flexing inside flex containers.
    pub fn flex_grow(mut self, val: f32) -> Self {
        self.base_constraints.flex_grow = val;
        self.flags.insert(StyleFlags::FLEX_GROW);
        self
    }

    pub fn set_constraints(mut self, c: Constraints) -> Self {
        self.base_constraints = c;
        self
    }

    pub fn update_constraints(mut self, f: impl FnOnce(&mut Constraints)) -> Self {
        f(&mut self.base_constraints);
        self
    }

    pub fn set_effects(mut self, e: Effects) -> Self {
        self.base_effects = e;
        self
    }

    pub fn update_effects(mut self, f: impl FnOnce(&mut Effects)) -> Self {
        f(&mut self.base_effects);
        self
    }

    pub fn set_text_style(mut self, t: TextStyle) -> Self {
        self.base_text_style = t;
        self.shrink_for_ellipsis();
        self
    }

    pub fn update_text_style(mut self, f: impl FnOnce(&mut TextStyle)) -> Self {
        f(&mut self.base_text_style);
        self.shrink_for_ellipsis();
        self
    }

    /// The font size: any length, resolved when the text is shaped. A
    /// percentage is one of the root font size.
    pub fn font_size(mut self, size: impl Into<Length>) -> Self {
        self.base_text_style.font_size = size.into();
        self.flags.insert(StyleFlags::FONT_SIZE);
        self
    }

    pub fn font_family(mut self, family: impl Into<Cow<'static, str>>) -> Self {
        self.base_text_style.font_family = family.into();
        self.flags.insert(StyleFlags::FONT_FAMILY);
        self
    }

    pub fn text_color(mut self, color: Color) -> Self {
        self.base_text_style.color = color;
        self.flags.insert(StyleFlags::TEXT_COLOR);
        self
    }

    /// Sets whether text should wrap across multiple lines when width is constrained.
    pub fn text_wrap(mut self, wrap: bool) -> Self {
        self.base_text_style.wrap = wrap;
        self.flags.insert(StyleFlags::WRAP);
        self
    }

    /// Shortens each line that is too wide for its box with an ellipsis:
    /// `text(title).style(Style::new().ellipsis(Ellipsis::End))`. See
    /// [`TextStyle::ellipsis`] for the details.
    ///
    /// Such a text also gives way when its row lacks room, as if with
    /// `flex_shrink(1.0)`, unless [`flex_shrink`](Self::flex_shrink) says
    /// otherwise.
    ///
    /// Rich text has its own text style: give it a [`TextStyle`] with an
    /// ellipsis, and `flex_shrink(1.0)` for it to give way in a row.
    pub fn ellipsis(mut self, at: Ellipsis) -> Self {
        self.base_text_style.ellipsis = Some(at);
        self.flags.insert(StyleFlags::ELLIPSIS);
        self.shrink_for_ellipsis();
        self
    }

    /// Lets a text with an ellipsis shrink, unless told whether it should.
    fn shrink_for_ellipsis(&mut self) {
        if self.base_text_style.ellipsis.is_some() && !self.flags.contains(StyleFlags::FLEX_SHRINK)
        {
            self.base_constraints.flex_shrink = 1.0;
        }
    }

    /// Disables text wrapping, forcing text to render on a single line.
    pub fn text_nowrap(self) -> Self {
        self.text_wrap(false)
    }

    /// Declares style overrides applied when the mouse cursor hovers over the element.
    pub fn on_hover(mut self, hover_fn: impl FnOnce(Style) -> Style) -> Self {
        let hover_style = hover_fn(Style::new());
        let mut inter = self.interaction.take().map(|b| *b).unwrap_or_default();
        inter.hover = Some(hover_style);
        self.interaction = Some(Box::new(inter));
        self
    }

    /// Declares style overrides applied when the mouse button is pressed over the element (active state).
    pub fn on_active(mut self, active_fn: impl FnOnce(Style) -> Style) -> Self {
        let active_style = active_fn(Style::new());
        let mut inter = self.interaction.take().map(|b| *b).unwrap_or_default();
        inter.active = Some(active_style);
        self.interaction = Some(Box::new(inter));
        self
    }

    /// Declares style overrides applied when the element receives focus.
    pub fn on_focus(mut self, focus_fn: impl FnOnce(Style) -> Style) -> Self {
        let focus_style = focus_fn(Style::new());
        let mut inter = self.interaction.take().map(|b| *b).unwrap_or_default();
        inter.focus = Some(focus_style);
        self.interaction = Some(Box::new(inter));
        self
    }

    /// Declares style overrides applied when the element is disabled.
    pub fn on_disabled(mut self, disabled_fn: impl FnOnce(Style) -> Style) -> Self {
        let disabled_style = disabled_fn(Style::new());
        let mut inter = self.interaction.take().map(|b| *b).unwrap_or_default();
        inter.disabled = Some(disabled_style);
        self.interaction = Some(Box::new(inter));
        self
    }

    /// Smoothly transitions all changing properties over `duration_ms` with easing/spring `curve`.
    pub fn transition_all(mut self, duration_ms: f64, curve: Curve) -> Self {
        self.transitions
            .push(Transition::new(TransitionProperty::All, duration_ms, curve));
        self
    }

    /// Smoothly transitions a specific property over `duration_ms` with easing/spring `curve`.
    pub fn transition(
        mut self,
        property: TransitionProperty,
        duration_ms: f64,
        curve: Curve,
    ) -> Self {
        self.transitions
            .push(Transition::new(property, duration_ms, curve));
        self
    }

    /// Backwards-compatible animation transition builder.
    pub fn animate(mut self, target: TransitionProperty, duration_ms: f64, curve: Curve) -> Self {
        self.transitions
            .push(Transition::new(target, duration_ms, curve));
        self
    }

    pub fn scrollbar(mut self, style: ScrollbarStyle) -> Self {
        self.base_constraints.scrollbar_visible = style.visibility != ScrollbarVisibility::Never;
        self.scrollbar = Some(Box::new(style));
        self.flags
            .insert(StyleFlags::SCROLLBAR | StyleFlags::SCROLLBAR_VISIBLE);
        self
    }

    pub fn scrollbar_width(mut self, width: f32) -> Self {
        let mut sb = self.scrollbar.take().map(|b| *b).unwrap_or_default();
        sb.width = width;
        self.scrollbar = Some(Box::new(sb));
        self.flags.insert(StyleFlags::SCROLLBAR);
        self
    }

    pub fn scrollbar_margin(mut self, margin: f32) -> Self {
        let mut sb = self.scrollbar.take().map(|b| *b).unwrap_or_default();
        sb.margin = margin;
        self.scrollbar = Some(Box::new(sb));
        self.flags.insert(StyleFlags::SCROLLBAR);
        self
    }

    pub fn scrollbar_gap(mut self, gap: f32) -> Self {
        let mut sb = self.scrollbar.take().map(|b| *b).unwrap_or_default();
        sb.gap = gap;
        self.scrollbar = Some(Box::new(sb));
        self.flags.insert(StyleFlags::SCROLLBAR);
        self
    }

    pub fn scrollbar_thumb(mut self, color: Color) -> Self {
        let mut sb = self.scrollbar.take().map(|b| *b).unwrap_or_default();
        sb.thumb_color = color;
        self.scrollbar = Some(Box::new(sb));
        self.flags.insert(StyleFlags::SCROLLBAR);
        self
    }

    pub fn scrollbar_thumb_color(self, color: Color) -> Self {
        self.scrollbar_thumb(color)
    }

    pub fn scrollbar_track(mut self, color: Color) -> Self {
        let mut sb = self.scrollbar.take().map(|b| *b).unwrap_or_default();
        sb.track_color = Some(color);
        self.scrollbar = Some(Box::new(sb));
        self.flags.insert(StyleFlags::SCROLLBAR);
        self
    }

    pub fn scrollbar_track_color(self, color: Color) -> Self {
        self.scrollbar_track(color)
    }

    pub fn scrollbar_radius(mut self, radius: Radius) -> Self {
        let mut sb = self.scrollbar.take().map(|b| *b).unwrap_or_default();
        sb.radius = radius;
        self.scrollbar = Some(Box::new(sb));
        self.flags.insert(StyleFlags::SCROLLBAR);
        self
    }

    pub fn scrollbar_visibility(mut self, visibility: ScrollbarVisibility) -> Self {
        let mut sb = self.scrollbar.take().map(|b| *b).unwrap_or_default();
        sb.visibility = visibility;
        self.base_constraints.scrollbar_visible = visibility != ScrollbarVisibility::Never;
        self.scrollbar = Some(Box::new(sb));
        self.flags
            .insert(StyleFlags::SCROLLBAR | StyleFlags::SCROLLBAR_VISIBLE);
        self
    }

    pub fn no_scrollbar(mut self) -> Self {
        let mut sb = self.scrollbar.take().map(|b| *b).unwrap_or_default();
        sb.visibility = ScrollbarVisibility::Never;
        self.scrollbar = Some(Box::new(sb));
        self.base_constraints.scrollbar_visible = false;
        self.flags
            .insert(StyleFlags::SCROLLBAR | StyleFlags::SCROLLBAR_VISIBLE);
        self
    }
}

#[cfg(test)]
pub(crate) mod tests;
