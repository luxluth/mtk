//! Declarative styling wrappers, animated property transitions, and view extension traits.
//!
//! This module provides the [`StyledView`] component, persistent [`StyledViewState`] animation
//! tracking, [`KeyframedView`], and the [`ViewStyleExt`] extension trait for attaching [`Style`]
//! declarations and keyframe animations to any view.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::animation::{Animatable, AnimatedValue, Curve, Keyframes};
use crate::colors::{Background, Color};
use crate::effects::{BackgroundClip, BoxShadow, Radius, Transform};
use crate::style::{Length, LengthEdges, PositionStrategy, ScrollbarStyle, Size, StyleFlags};
use crate::ui::event::EventResult;
use crate::ui::{Event, View};
use crate::{
    Context, Node, Overflow, ScrollbarVisibility, Style, TextRenderInfo, TextStyle,
    TransitionProperty,
};

/// Extension trait for [`View`] that enables fluid `.style(...)` and `.animate_keyframes(...)` method chaining.
pub trait ViewStyleExt: Sized {
    /// Attaches a [`Style`] configuration to this view.
    ///
    /// # Examples
    /// ```no_run
    /// # use mtk::Edges;
    /// use mtk::style::Style;
    /// use mtk::ui::ViewStyleExt;
    /// use mtk::ui::widgets::text;
    ///
    /// let styled_text = text("Hello").style(Style::new().padding(Edges::all(10.0)));
    /// # fn check<V: mtk::ui::View<(), Message = ()>>(_: &V) {}
    /// # check(&styled_text);
    /// ```
    fn style(self, style: Style) -> StyledView<Self>;

    /// Attaches a [`Keyframes`] timeline animation sequence to this view.
    fn animate_keyframes(self, keyframes: Keyframes<Style>) -> KeyframedView<Self>;

    /// Wraps this view with a hover [`Tooltip`](crate::ui::widgets::Tooltip).
    fn tooltip(self, text: impl Into<String>) -> crate::ui::widgets::Tooltip<Self> {
        crate::ui::widgets::tooltip(self, text)
    }
}

impl<V> ViewStyleExt for V {
    fn style(self, style: Style) -> StyledView<Self> {
        StyledView { inner: self, style }
    }

    fn animate_keyframes(self, keyframes: Keyframes<Style>) -> KeyframedView<Self> {
        KeyframedView {
            inner: self,
            keyframes,
        }
    }
}

/// Persistent element state for a [`StyledView`], tracking hover, active, focus states and active property transition animations.
#[derive(Default)]
pub struct StyledViewState {
    /// `true` if the mouse cursor is currently hovering over the view's layout node.
    pub is_hovered: bool,
    /// `true` if the mouse button is pressed over the view's layout node (active state).
    pub is_active: bool,
    /// `true` if the layout node has input focus.
    pub is_focused: bool,
    /// `true` if the element is disabled.
    pub is_disabled: bool,
    /// `true` if any property transition animation is currently progressing.
    pub is_animating: bool,
    /// One running transition per declared property, each on its own clock
    /// and curve.
    pub transitions: Vec<StyleTransition>,
    /// This view's slot in the node's style layers.
    pub layer: Option<(Node, usize)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlurValue(pub f32);

impl Animatable for BlurValue {
    fn interpolate(start: &Self, end: &Self, t: f64) -> Self {
        Self((start.0 + (end.0 - start.0) * t as f32).max(0.0))
    }
    fn is_finished(&self, target: &Self) -> bool {
        (self.0 - target.0).abs() < 1e-3
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct BorderValue {
    pub widths: LengthEdges,
    pub color: Color,
}

impl Animatable for BorderValue {
    fn interpolate(start: &Self, end: &Self, t: f64) -> Self {
        Self {
            widths: LengthEdges::interpolate(&start.widths, &end.widths, t),
            color: Color::interpolate(&start.color, &end.color, t),
        }
    }
    fn is_finished(&self, target: &Self) -> bool {
        self.widths.is_finished(&target.widths) && self.color.is_finished(&target.color)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ShadowValue {
    pub primary: BoxShadow,
    pub additional: Vec<BoxShadow>,
}

impl Animatable for ShadowValue {
    fn interpolate(start: &Self, end: &Self, t: f64) -> Self {
        Self {
            primary: BoxShadow::interpolate(&start.primary, &end.primary, t),
            additional: if t >= 0.5 {
                end.additional.clone()
            } else {
                start.additional.clone()
            },
        }
    }
    fn is_finished(&self, target: &Self) -> bool {
        self.primary.is_finished(&target.primary) && self.additional == target.additional
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SizePair(pub Size, pub Size);

impl Animatable for SizePair {
    fn interpolate(start: &Self, end: &Self, t: f64) -> Self {
        Self(
            Size::interpolate(&start.0, &end.0, t),
            Size::interpolate(&start.1, &end.1, t),
        )
    }
    fn is_finished(&self, target: &Self) -> bool {
        self.0.is_finished(&target.0) && self.1.is_finished(&target.1)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct GapPair(pub Length, pub Length);

impl Animatable for GapPair {
    fn interpolate(start: &Self, end: &Self, t: f64) -> Self {
        Self(
            Length::interpolate(&start.0, &end.0, t),
            Length::interpolate(&start.1, &end.1, t),
        )
    }
    fn is_finished(&self, target: &Self) -> bool {
        self.0.is_finished(&target.0) && self.1.is_finished(&target.1)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ScrollbarValue(pub Option<Box<ScrollbarStyle>>);

impl Animatable for ScrollbarValue {
    fn interpolate(start: &Self, end: &Self, t: f64) -> Self {
        Self(match (&start.0, &end.0) {
            (Some(s), Some(e)) => Some(Box::new(ScrollbarStyle::interpolate(s, e, t))),
            (Some(s), None) => Some(s.clone()),
            (None, Some(e)) => Some(e.clone()),
            (None, None) => None,
        })
    }
    fn is_finished(&self, target: &Self) -> bool {
        match (&self.0, &target.0) {
            (Some(s), Some(t)) => s.is_finished(t),
            (None, None) => true,
            _ => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BackgroundClipValue(pub BackgroundClip);

impl Animatable for BackgroundClipValue {
    fn interpolate(start: &Self, end: &Self, t: f64) -> Self {
        if t >= 0.5 { *end } else { *start }
    }
    fn is_finished(&self, target: &Self) -> bool {
        self.0 == target.0
    }
}

/// Property-specific animated payload for a single [`StyleTransition`] lane.
pub enum TransitionLane {
    All(Box<AnimatedValue<Style>>),
    Opacity(AnimatedValue<f32>),
    Blur(AnimatedValue<BlurValue>),
    Transform(AnimatedValue<Transform>),
    Background(AnimatedValue<Background>),
    BorderColor(AnimatedValue<Color>),
    CornerRadius(AnimatedValue<Radius>),
    Border(AnimatedValue<BorderValue>),
    BoxShadow(AnimatedValue<ShadowValue>),
    Padding(AnimatedValue<LengthEdges>),
    Width(AnimatedValue<Size>),
    Height(AnimatedValue<Size>),
    Size(AnimatedValue<SizePair>),
    Gap(AnimatedValue<GapPair>),
    TextColor(AnimatedValue<Color>),
    FontSize(AnimatedValue<Length>),
    Scrollbar(AnimatedValue<ScrollbarValue>),
    BackgroundClip(AnimatedValue<BackgroundClipValue>),
    Position(AnimatedValue<PositionStrategy>),
}

impl TransitionLane {
    fn from_style(prop: TransitionProperty, s: &Style) -> Self {
        let e = &s.base_effects;
        let c = &s.base_constraints;
        match prop {
            TransitionProperty::All => Self::All(Box::new(AnimatedValue::new(s.clone()))),
            TransitionProperty::Opacity => Self::Opacity(AnimatedValue::new(e.opacity)),
            TransitionProperty::Blur => Self::Blur(AnimatedValue::new(BlurValue(e.blur))),
            TransitionProperty::Transform => {
                Self::Transform(AnimatedValue::new(e.transform.clone()))
            }
            TransitionProperty::Background => {
                Self::Background(AnimatedValue::new(e.background.clone()))
            }
            TransitionProperty::BorderColor => {
                Self::BorderColor(AnimatedValue::new(e.border.color))
            }
            TransitionProperty::CornerRadius => {
                Self::CornerRadius(AnimatedValue::new(e.border.radius.clone()))
            }
            TransitionProperty::Border => Self::Border(AnimatedValue::new(BorderValue {
                widths: c.border.clone(),
                color: e.border.color,
            })),
            TransitionProperty::BoxShadow => Self::BoxShadow(AnimatedValue::new(ShadowValue {
                primary: e.box_shadow.clone(),
                additional: e.additional_shadows.clone(),
            })),
            TransitionProperty::Padding => Self::Padding(AnimatedValue::new(c.padding.clone())),
            TransitionProperty::Width => Self::Width(AnimatedValue::new(c.width.clone())),
            TransitionProperty::Height => Self::Height(AnimatedValue::new(c.height.clone())),
            TransitionProperty::Size => Self::Size(AnimatedValue::new(SizePair(
                c.width.clone(),
                c.height.clone(),
            ))),
            TransitionProperty::Gap => Self::Gap(AnimatedValue::new(GapPair(
                c.row_gap.clone(),
                c.column_gap.clone(),
            ))),
            TransitionProperty::TextColor => {
                Self::TextColor(AnimatedValue::new(s.base_text_style.color))
            }
            TransitionProperty::FontSize => {
                Self::FontSize(AnimatedValue::new(s.base_text_style.font_size.clone()))
            }
            TransitionProperty::Scrollbar => {
                Self::Scrollbar(AnimatedValue::new(ScrollbarValue(s.scrollbar.clone())))
            }
            TransitionProperty::BackgroundClip => {
                Self::BackgroundClip(AnimatedValue::new(BackgroundClipValue(e.background_clip)))
            }
            TransitionProperty::Position => {
                Self::Position(AnimatedValue::new(c.positioning.clone()))
            }
        }
    }

    fn from_node(prop: TransitionProperty, ctx: &Context, node: Node, fallback: &Style) -> Self {
        if prop == TransitionProperty::All {
            return Self::from_style(prop, fallback);
        }
        let eff = ctx.effects.get(&node);
        let cons = node.get_constraints(ctx);
        let ts = node.get_text_userdata::<TextStyle>(ctx);
        match prop {
            TransitionProperty::Opacity => Self::Opacity(AnimatedValue::new(
                eff.map_or(fallback.base_effects.opacity, |e| e.opacity),
            )),
            TransitionProperty::Blur => Self::Blur(AnimatedValue::new(BlurValue(
                eff.map_or(fallback.base_effects.blur, |e| e.blur),
            ))),
            TransitionProperty::Transform => Self::Transform(AnimatedValue::new(eff.map_or_else(
                || fallback.base_effects.transform.clone(),
                |e| e.transform.clone(),
            ))),
            TransitionProperty::Background => {
                Self::Background(AnimatedValue::new(eff.map_or_else(
                    || fallback.base_effects.background.clone(),
                    |e| e.background.clone(),
                )))
            }
            TransitionProperty::BorderColor => Self::BorderColor(AnimatedValue::new(
                eff.map_or(fallback.base_effects.border.color, |e| e.border.color),
            )),
            TransitionProperty::CornerRadius => {
                Self::CornerRadius(AnimatedValue::new(eff.map_or_else(
                    || fallback.base_effects.border.radius.clone(),
                    |e| e.border.radius.clone(),
                )))
            }
            TransitionProperty::Border => Self::Border(AnimatedValue::new(BorderValue {
                widths: cons.as_ref().map_or_else(
                    || fallback.base_constraints.border.clone(),
                    |c| c.border.clone(),
                ),
                color: eff.map_or(fallback.base_effects.border.color, |e| e.border.color),
            })),
            TransitionProperty::BoxShadow => Self::BoxShadow(AnimatedValue::new(ShadowValue {
                primary: eff.map_or_else(
                    || fallback.base_effects.box_shadow.clone(),
                    |e| e.box_shadow.clone(),
                ),
                additional: eff.map_or_else(
                    || fallback.base_effects.additional_shadows.clone(),
                    |e| e.additional_shadows.clone(),
                ),
            })),
            TransitionProperty::Padding => {
                Self::Padding(AnimatedValue::new(cons.as_ref().map_or_else(
                    || fallback.base_constraints.padding.clone(),
                    |c| c.padding.clone(),
                )))
            }
            TransitionProperty::Width => {
                Self::Width(AnimatedValue::new(cons.as_ref().map_or_else(
                    || fallback.base_constraints.width.clone(),
                    |c| c.width.clone(),
                )))
            }
            TransitionProperty::Height => {
                Self::Height(AnimatedValue::new(cons.as_ref().map_or_else(
                    || fallback.base_constraints.height.clone(),
                    |c| c.height.clone(),
                )))
            }
            TransitionProperty::Size => Self::Size(AnimatedValue::new(SizePair(
                cons.as_ref().map_or_else(
                    || fallback.base_constraints.width.clone(),
                    |c| c.width.clone(),
                ),
                cons.as_ref().map_or_else(
                    || fallback.base_constraints.height.clone(),
                    |c| c.height.clone(),
                ),
            ))),
            TransitionProperty::Gap => Self::Gap(AnimatedValue::new(GapPair(
                cons.as_ref().map_or_else(
                    || fallback.base_constraints.row_gap.clone(),
                    |c| c.row_gap.clone(),
                ),
                cons.as_ref().map_or_else(
                    || fallback.base_constraints.column_gap.clone(),
                    |c| c.column_gap.clone(),
                ),
            ))),
            TransitionProperty::TextColor => Self::TextColor(AnimatedValue::new(
                ts.map_or(fallback.base_text_style.color, |t| t.color),
            )),
            TransitionProperty::FontSize => Self::FontSize(AnimatedValue::new(ts.map_or_else(
                || fallback.base_text_style.font_size.clone(),
                |t| t.font_size.clone(),
            ))),
            TransitionProperty::Scrollbar => Self::Scrollbar(AnimatedValue::new(ScrollbarValue(
                ctx.scrollbars
                    .get(&node)
                    .cloned()
                    .map(Box::new)
                    .or_else(|| fallback.scrollbar.clone()),
            ))),
            TransitionProperty::BackgroundClip => {
                Self::BackgroundClip(AnimatedValue::new(BackgroundClipValue(
                    eff.map_or(fallback.base_effects.background_clip, |e| e.background_clip),
                )))
            }
            TransitionProperty::Position => {
                Self::Position(AnimatedValue::new(cons.as_ref().map_or_else(
                    || fallback.base_constraints.positioning.clone(),
                    |c| c.positioning.clone(),
                )))
            }
            TransitionProperty::All => unreachable!(),
        }
    }

    fn update_target(&mut self, target: &Style, now: f64, duration_ms: f64, curve: Curve) {
        let e = &target.base_effects;
        let c = &target.base_constraints;
        match self {
            Self::All(a) => a.set_target(target.clone(), now, duration_ms, curve),
            Self::Opacity(a) => {
                if (a.target - e.opacity).abs() > 1e-4 {
                    a.start = a.current;
                    a.target = e.opacity;
                    a.start_time = now;
                    a.duration = duration_ms;
                    a.curve = curve;
                }
            }
            Self::Blur(a) => {
                if (a.target.0 - e.blur).abs() > 1e-4 {
                    a.start = a.current;
                    a.target = BlurValue(e.blur);
                    a.start_time = now;
                    a.duration = duration_ms;
                    a.curve = curve;
                }
            }
            Self::Transform(a) => {
                if a.target != e.transform {
                    a.start = a.current.clone();
                    a.target = e.transform.clone();
                    a.start_time = now;
                    a.duration = duration_ms;
                    a.curve = curve;
                }
            }
            Self::Background(a) => {
                if a.target != e.background {
                    a.start = a.current.clone();
                    a.target = e.background.clone();
                    a.start_time = now;
                    a.duration = duration_ms;
                    a.curve = curve;
                }
            }
            Self::BorderColor(a) => {
                if a.target != e.border.color {
                    a.start = a.current;
                    a.target = e.border.color;
                    a.start_time = now;
                    a.duration = duration_ms;
                    a.curve = curve;
                }
            }
            Self::CornerRadius(a) => {
                if a.target != e.border.radius {
                    a.start = a.current.clone();
                    a.target = e.border.radius.clone();
                    a.start_time = now;
                    a.duration = duration_ms;
                    a.curve = curve;
                }
            }
            Self::Border(a) => {
                if a.target.widths != c.border || a.target.color != e.border.color {
                    a.start = a.current.clone();
                    a.target = BorderValue {
                        widths: c.border.clone(),
                        color: e.border.color,
                    };
                    a.start_time = now;
                    a.duration = duration_ms;
                    a.curve = curve;
                }
            }
            Self::BoxShadow(a) => {
                if a.target.primary != e.box_shadow || a.target.additional != e.additional_shadows {
                    a.start = a.current.clone();
                    a.target = ShadowValue {
                        primary: e.box_shadow.clone(),
                        additional: e.additional_shadows.clone(),
                    };
                    a.start_time = now;
                    a.duration = duration_ms;
                    a.curve = curve;
                }
            }
            Self::Padding(a) => {
                if a.target != c.padding {
                    a.start = a.current.clone();
                    a.target = c.padding.clone();
                    a.start_time = now;
                    a.duration = duration_ms;
                    a.curve = curve;
                }
            }
            Self::Width(a) => {
                if a.target != c.width {
                    a.start = a.current.clone();
                    a.target = c.width.clone();
                    a.start_time = now;
                    a.duration = duration_ms;
                    a.curve = curve;
                }
            }
            Self::Height(a) => {
                if a.target != c.height {
                    a.start = a.current.clone();
                    a.target = c.height.clone();
                    a.start_time = now;
                    a.duration = duration_ms;
                    a.curve = curve;
                }
            }
            Self::Size(a) => {
                if a.target.0 != c.width || a.target.1 != c.height {
                    a.start = a.current.clone();
                    a.target = SizePair(c.width.clone(), c.height.clone());
                    a.start_time = now;
                    a.duration = duration_ms;
                    a.curve = curve;
                }
            }
            Self::Gap(a) => {
                if a.target.0 != c.row_gap || a.target.1 != c.column_gap {
                    a.start = a.current.clone();
                    a.target = GapPair(c.row_gap.clone(), c.column_gap.clone());
                    a.start_time = now;
                    a.duration = duration_ms;
                    a.curve = curve;
                }
            }
            Self::TextColor(a) => {
                if a.target != target.base_text_style.color {
                    a.start = a.current;
                    a.target = target.base_text_style.color;
                    a.start_time = now;
                    a.duration = duration_ms;
                    a.curve = curve;
                }
            }
            Self::FontSize(a) => {
                if a.target != target.base_text_style.font_size {
                    a.start = a.current.clone();
                    a.target = target.base_text_style.font_size.clone();
                    a.start_time = now;
                    a.duration = duration_ms;
                    a.curve = curve;
                }
            }
            Self::Scrollbar(a) => {
                if a.target.0 != target.scrollbar {
                    a.start = a.current.clone();
                    a.target = ScrollbarValue(target.scrollbar.clone());
                    a.start_time = now;
                    a.duration = duration_ms;
                    a.curve = curve;
                }
            }
            Self::BackgroundClip(a) => {
                if a.target.0 != e.background_clip {
                    a.start = a.current;
                    a.target = BackgroundClipValue(e.background_clip);
                    a.start_time = now;
                    a.duration = duration_ms;
                    a.curve = curve;
                }
            }
            Self::Position(a) => {
                if a.target != c.positioning {
                    a.start = a.current.clone();
                    a.target = c.positioning.clone();
                    a.start_time = now;
                    a.duration = duration_ms;
                    a.curve = curve;
                }
            }
        }
    }

    fn tick(&mut self, now: f64) -> bool {
        match self {
            Self::All(a) => a.tick(now),
            Self::Opacity(a) => a.tick(now),
            Self::Blur(a) => a.tick(now),
            Self::Transform(a) => a.tick(now),
            Self::Background(a) => a.tick(now),
            Self::BorderColor(a) => a.tick(now),
            Self::CornerRadius(a) => a.tick(now),
            Self::Border(a) => a.tick(now),
            Self::BoxShadow(a) => a.tick(now),
            Self::Padding(a) => a.tick(now),
            Self::Width(a) => a.tick(now),
            Self::Height(a) => a.tick(now),
            Self::Size(a) => a.tick(now),
            Self::Gap(a) => a.tick(now),
            Self::TextColor(a) => a.tick(now),
            Self::FontSize(a) => a.tick(now),
            Self::Scrollbar(a) => a.tick(now),
            Self::BackgroundClip(a) => a.tick(now),
            Self::Position(a) => a.tick(now),
        }
    }

    fn write_to_style(&self, to: &mut Style) {
        let te = &mut to.base_effects;
        let tc = &mut to.base_constraints;
        match self {
            Self::All(a) => *to = a.current.clone(),
            Self::Opacity(a) => te.opacity = a.current,
            Self::Blur(a) => te.blur = a.current.0,
            Self::Transform(a) => te.transform = a.current.clone(),
            Self::Background(a) => te.background = a.current.clone(),
            Self::BorderColor(a) => te.border.color = a.current,
            Self::CornerRadius(a) => te.border.radius = a.current.clone(),
            Self::Border(a) => {
                tc.border = a.current.widths.clone();
                te.border.color = a.current.color;
            }
            Self::BoxShadow(a) => {
                te.box_shadow = a.current.primary.clone();
                te.additional_shadows = a.current.additional.clone();
            }
            Self::Padding(a) => tc.padding = a.current.clone(),
            Self::Width(a) => tc.width = a.current.clone(),
            Self::Height(a) => tc.height = a.current.clone(),
            Self::Size(a) => {
                tc.width = a.current.0.clone();
                tc.height = a.current.1.clone();
            }
            Self::Gap(a) => {
                tc.row_gap = a.current.0.clone();
                tc.column_gap = a.current.1.clone();
            }
            Self::TextColor(a) => to.base_text_style.color = a.current,
            Self::FontSize(a) => to.base_text_style.font_size = a.current.clone(),
            Self::Scrollbar(a) => to.scrollbar = a.current.0.clone(),
            Self::BackgroundClip(a) => te.background_clip = a.current.0,
            Self::Position(a) => tc.positioning = a.current.clone(),
        }
    }

    fn meta(&self) -> (f64, Curve, f64) {
        match self {
            Self::All(a) => (a.duration, a.curve, a.start_time),
            Self::Opacity(a) => (a.duration, a.curve, a.start_time),
            Self::Blur(a) => (a.duration, a.curve, a.start_time),
            Self::Transform(a) => (a.duration, a.curve, a.start_time),
            Self::Background(a) => (a.duration, a.curve, a.start_time),
            Self::BorderColor(a) => (a.duration, a.curve, a.start_time),
            Self::CornerRadius(a) => (a.duration, a.curve, a.start_time),
            Self::Border(a) => (a.duration, a.curve, a.start_time),
            Self::BoxShadow(a) => (a.duration, a.curve, a.start_time),
            Self::Padding(a) => (a.duration, a.curve, a.start_time),
            Self::Width(a) => (a.duration, a.curve, a.start_time),
            Self::Height(a) => (a.duration, a.curve, a.start_time),
            Self::Size(a) => (a.duration, a.curve, a.start_time),
            Self::Gap(a) => (a.duration, a.curve, a.start_time),
            Self::TextColor(a) => (a.duration, a.curve, a.start_time),
            Self::FontSize(a) => (a.duration, a.curve, a.start_time),
            Self::Scrollbar(a) => (a.duration, a.curve, a.start_time),
            Self::BackgroundClip(a) => (a.duration, a.curve, a.start_time),
            Self::Position(a) => (a.duration, a.curve, a.start_time),
        }
    }
}

/// The transition of one property of a [`StyledView`]'s style. Each lane
/// holds only its property's animated value on its own clock and curve.
pub struct StyleTransition {
    pub property: TransitionProperty,
    pub lane: TransitionLane,
}

impl StyleTransition {
    pub fn duration(&self) -> f64 {
        self.lane.meta().0
    }

    pub fn curve(&self) -> Curve {
        self.lane.meta().1
    }

    pub fn start_time(&self) -> f64 {
        self.lane.meta().2
    }
}

impl StyledViewState {
    /// Creates a new unhovered, inactive [`StyledViewState`].
    pub fn new() -> Self {
        Self {
            is_hovered: false,
            is_active: false,
            is_focused: false,
            is_disabled: false,
            is_animating: false,
            transitions: Vec::new(),
            layer: None,
        }
    }
}

fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
        * 1000.0
}

/// A wrapper component that applies declarative [`Style`] properties, pseudo-classes, and smooth property transitions to an inner view `V`.
pub struct StyledView<V> {
    pub(crate) inner: V,
    pub(crate) style: Style,
}

fn commit_style_layer(
    ctx: &mut Context,
    layer: &mut Option<(Node, usize)>,
    node: Node,
    active: Style,
) {
    let index = match *layer {
        Some((n, i)) if n == node && i < ctx.style_layer_count(node) => i,
        _ => {
            let i = ctx.push_style_layer(node, Style::new());
            *layer = Some((node, i));
            i
        }
    };
    if ctx.style_layer_count(node) == 1 {
        StyledView::<()>::apply_resolved_style(ctx, node, &active);
        ctx.set_style_layer(node, index, active);
    } else {
        ctx.set_style_layer(node, index, active);
        if let Some(merged) = ctx.merged_style_layers(node) {
            StyledView::<()>::apply_resolved_style(ctx, node, &merged);
        }
    }
}

impl<V> StyledView<V> {
    /// Merges `style` over this view's style: what `style` sets wins, the rest
    /// is kept. Without this, `.style(a).style(b)` would wrap the view twice and
    /// the outer style would replace the inner one wholesale on the same node.
    pub fn style(mut self, style: Style) -> Self {
        self.style = self.style.merge(style);
        self
    }
}

impl<State, V: View<State>> View<State> for StyledView<V> {
    type Element = (V::Element, StyledViewState);
    type Message = V::Message;

    fn build(&self, ctx: &mut Context) -> Self::Element {
        let child_el = self.inner.build(ctx);
        let node = self.inner.get_node(&child_el);

        let layer = ctx.push_style_layer(node, self.style.clone());
        let merged = if layer == 0 {
            None
        } else {
            ctx.merged_style_layers(node)
        };
        let style = merged.as_ref().unwrap_or(&self.style);

        node.update_constraints(ctx, |c| {
            let overflow = c.overflow;
            let scroll = c.scroll;
            let flex_dir = style.flex_direction.unwrap_or(c.flex_direction);
            let is_both_fixed = style.base_constraints.width.length().is_some()
                && style.base_constraints.height.length().is_some();
            let aspect_ratio = if style.base_constraints.aspect_ratio > 0.0 {
                style.base_constraints.aspect_ratio
            } else if is_both_fixed {
                0.0
            } else {
                c.aspect_ratio
            };
            *c = style.base_constraints.clone();
            c.flex_direction = flex_dir;
            c.aspect_ratio = aspect_ratio;

            if style.base_constraints.overflow == Overflow::Visible && overflow != Overflow::Visible
            {
                c.overflow = overflow;
            }
            c.scroll = scroll;
        });

        node.set_effects(ctx, style.base_effects.clone());
        style.sync_grid_template(ctx, node);
        style.sync_cursor(ctx, node);

        if let Some(text) = node.get_text(ctx) {
            let text_owned = text.to_string();
            if style.base_text_style != TextStyle::default() {
                if let Some(mut info) = node.get_text_userdata::<TextRenderInfo>(ctx).cloned() {
                    info.style = style.base_text_style.clone();
                    node.set_text_with_userdata(ctx, &text_owned, info);
                } else {
                    node.set_text_with_userdata(ctx, &text_owned, style.base_text_style.clone());
                }
            }
        }

        let mut view_state = StyledViewState::new();
        view_state.layer = Some((node, layer));
        view_state.is_focused = Some(node) == ctx.focused_node();
        let declared = &self.style.transitions;
        for (i, t) in declared.iter().enumerate() {
            if declared[i + 1..].iter().any(|u| u.property == t.property) {
                continue;
            }
            view_state.transitions.push(StyleTransition {
                property: t.property,
                lane: TransitionLane::from_style(t.property, &self.style),
            });
        }

        (child_el, view_state)
    }

    fn rebuild(&self, prev: &Self, ctx: &mut Context, element: &mut Self::Element) {
        self.inner.rebuild(&prev.inner, ctx, &mut element.0);
        let node = self.inner.get_node(&element.0);
        element.1.is_focused = Some(node) == ctx.focused_node();
        element.1.is_animating = self.apply_style(ctx, &mut element.1, node);

        if element.1.is_animating {
            ctx.request_frame();
        }
    }

    fn rebuild_with_parent(
        &self,
        prev: &Self,
        ctx: &mut Context,
        element: &mut Self::Element,
        parent: Node,
        next_sibling: Option<Node>,
    ) {
        self.inner
            .rebuild_with_parent(&prev.inner, ctx, &mut element.0, parent, next_sibling);
        let node = self.inner.get_node(&element.0);
        element.1.is_focused = Some(node) == ctx.focused_node();
        element.1.is_animating = self.apply_style(ctx, &mut element.1, node);

        if element.1.is_animating {
            ctx.request_frame();
        }
    }

    fn teardown(&self, ctx: &mut Context, element: &mut Self::Element) {
        let node = self.inner.get_node(&element.0);
        self.inner.teardown(ctx, &mut element.0);
        ctx.style_layers.remove(&node);
    }

    fn get_node(&self, element: &Self::Element) -> Node {
        self.inner.get_node(&element.0)
    }

    fn handle_event(
        &self,
        element: &mut Self::Element,
        state: &State,
        event: Event,
        ctx: &mut Context,
    ) -> (EventResult, Option<Self::Message>) {
        let node = self.inner.get_node(&element.0);
        let res = self
            .inner
            .handle_event(&mut element.0, state, event.clone(), ctx);
        let (inner_handled, _) = res;

        let mut state_changed = false;

        let newly_focused = Some(node) == ctx.focused_node();
        if element.1.is_focused != newly_focused {
            element.1.is_focused = newly_focused;
            state_changed = true;
        }

        match &event {
            Event::CursorMoved { hit_nodes, .. } => {
                let newly_hovered = hit_nodes.contains(&node);
                if element.1.is_hovered != newly_hovered {
                    element.1.is_hovered = newly_hovered;
                    state_changed = true;
                }
            }
            Event::MouseInput {
                pressed, hit_nodes, ..
            } => {
                let is_hit = hit_nodes.contains(&node);
                // A press a child took (a button in a card) does not press
                // the view; one its own handler took (`on_click` on it) does.
                let own_press = ctx.press_claimed_by == Some(node);
                let new_active = if inner_handled == EventResult::Handled && !own_press {
                    false
                } else {
                    *pressed && is_hit
                };
                if element.1.is_active != new_active {
                    element.1.is_active = new_active;
                    state_changed = true;
                }
            }
            _ => {}
        }

        let is_tick = matches!(event, Event::Tick { .. });

        if state_changed {
            element.1.is_animating = self.apply_style(ctx, &mut element.1, node);
            ctx.request_frame();
        } else if is_tick && element.1.is_animating {
            element.1.is_animating = self.tick_transitions(ctx, &mut element.1, node);
        }

        res
    }

    fn on_layout(
        &self,
        element: &mut Self::Element,
        computed: crate::layout::Computed,
        ctx: &mut Context,
    ) {
        self.inner.on_layout(&mut element.0, computed, ctx);
    }

    fn recompose(
        &self,
        element: &mut Self::Element,
        ctx: &mut Context,
        parent: Option<Node>,
        next_sibling: Option<Node>,
    ) {
        let evaluations = ctx.reactive.evaluations();
        self.inner
            .recompose(&mut element.0, ctx, parent, next_sibling);
        let node = self.inner.get_node(&element.0);
        // A scope inside may have replaced the node, or set its own properties
        // on it again: the style goes back on top, as after a rebuild.
        if ctx.reactive.evaluations() == evaluations || !node.is_valid() {
            return;
        }
        element.1.is_focused = Some(node) == ctx.focused_node();
        element.1.is_animating = self.apply_style(ctx, &mut element.1, node);
    }
}

impl<V> StyledView<V> {
    fn compute_target_style(&self, view_state: &StyledViewState) -> Style {
        if self.style.interaction.is_none() {
            return self.style.clone();
        }

        let inter = self.style.interaction.as_ref().unwrap();
        let mut target = self.style.clone();

        if view_state.is_disabled
            && let Some(disabled) = &inter.disabled
        {
            target = target.merge(disabled.clone());
        }

        if view_state.is_focused
            && let Some(focus) = &inter.focus
        {
            target = target.merge(focus.clone());
        }

        if view_state.is_hovered
            && let Some(hover) = &inter.hover
        {
            target = target.merge(hover.clone());
        }

        if view_state.is_active
            && let Some(active) = &inter.active
        {
            target = target.merge(active.clone());
        }

        target
    }

    fn apply_resolved_style(ctx: &mut Context, node: Node, active_style: &Style) {
        node.update_constraints(ctx, |c| {
            let overflow = c.overflow;
            let scroll = c.scroll;
            let flex_dir = active_style.flex_direction.unwrap_or(c.flex_direction);
            let positioning = c.positioning.clone();
            let unclipped = c.unclipped;
            let z_index = c.z_index;
            let is_both_fixed = active_style.base_constraints.width.length().is_some()
                && active_style.base_constraints.height.length().is_some();
            let aspect_ratio = if active_style.base_constraints.aspect_ratio > 0.0 {
                active_style.base_constraints.aspect_ratio
            } else if is_both_fixed {
                0.0
            } else {
                c.aspect_ratio
            };
            *c = active_style.base_constraints.clone();
            c.flex_direction = flex_dir;
            c.aspect_ratio = aspect_ratio;

            if active_style.base_constraints.overflow == Overflow::Visible
                && overflow != Overflow::Visible
            {
                c.overflow = overflow;
            }
            c.scroll = scroll;

            if !active_style.flags.contains(StyleFlags::UNCLIPPED) && unclipped {
                c.unclipped = true;
            }
            if !active_style.flags.contains(StyleFlags::Z_INDEX) && z_index != 0 {
                c.z_index = z_index;
            }
            if !active_style.flags.contains(StyleFlags::POSITIONING)
                && !matches!(positioning, PositionStrategy::Inflow)
            {
                c.positioning = positioning;
            }
        });

        if ctx.morph_suppressed_nodes.contains(&node) {
            let mut suppressed = active_style.base_effects.clone();
            suppressed.background = crate::Color::transparent.into();
            suppressed.box_shadow = crate::BoxShadow::default();
            suppressed.additional_shadows.clear();
            suppressed.border.color = crate::Color::transparent;
            node.set_effects(ctx, suppressed);
        } else {
            node.set_effects(ctx, active_style.base_effects.clone());
        }

        active_style.sync_grid_template(ctx, node);
        active_style.sync_cursor(ctx, node);

        if let Some(sb) = &active_style.scrollbar {
            node.set_scrollbar_style(ctx, (**sb).clone());
            node.update_constraints(ctx, |c| {
                c.scrollbar_visible = sb.visibility != ScrollbarVisibility::Never;
            });
        }

        node.sync_text_style(ctx, &active_style.base_text_style);
    }

    fn commit_style(
        ctx: &mut Context,
        view_state: &mut StyledViewState,
        node: Node,
        active: Style,
    ) {
        commit_style_layer(ctx, &mut view_state.layer, node, active);
    }

    fn apply_style(&self, ctx: &mut Context, view_state: &mut StyledViewState, node: Node) -> bool {
        let target_style = self.compute_target_style(view_state);
        let mut is_animating = false;

        let active_style = if self.style.transitions.is_empty() {
            view_state.transitions.clear();
            target_style
        } else {
            let now = now_ms();
            let declared = &self.style.transitions;
            // A property no longer declared stops where its target is.
            view_state
                .transitions
                .retain(|l| declared.iter().any(|t| t.property == l.property));

            for (i, t) in declared.iter().enumerate() {
                // As in CSS, the last rule for a property wins.
                if declared[i + 1..].iter().any(|u| u.property == t.property) {
                    continue;
                }
                let k = match view_state
                    .transitions
                    .iter()
                    .position(|l| l.property == t.property)
                {
                    Some(k) => k,
                    None => {
                        let initial =
                            TransitionLane::from_node(t.property, ctx, node, &target_style);
                        view_state.transitions.push(StyleTransition {
                            property: t.property,
                            lane: initial,
                        });
                        view_state.transitions.len() - 1
                    }
                };
                let entry = &mut view_state.transitions[k];
                entry
                    .lane
                    .update_target(&target_style, now, t.duration_ms, t.curve);
                if entry.lane.tick(now) {
                    is_animating = true;
                }
            }

            // Undeclared properties jump to their target; `All` moves the
            // ones no rule of their own claims.
            let mut active = match view_state.transitions.iter().find_map(|l| match &l.lane {
                TransitionLane::All(all) => Some(all.current.clone()),
                _ => None,
            }) {
                Some(all) => all,
                None => target_style,
            };
            for entry in &view_state.transitions {
                if entry.property != TransitionProperty::All {
                    entry.lane.write_to_style(&mut active);
                }
            }
            active
        };

        Self::commit_style(ctx, view_state, node, active_style);

        if is_animating {
            ctx.request_frame();
        }

        is_animating
    }

    /// Advances running transition lanes on `Event::Tick` without cloning or
    /// re-merging the full [`Style`] when no `TransitionProperty::All` lane is active.
    fn tick_transitions(
        &self,
        ctx: &mut Context,
        view_state: &mut StyledViewState,
        node: Node,
    ) -> bool {
        let now = now_ms();
        let mut is_animating = false;
        let mut has_all = false;
        let mut has_effects = false;
        let mut has_constraints = false;
        let mut has_text = false;
        let mut has_scrollbar = false;

        for entry in &mut view_state.transitions {
            if entry.lane.tick(now) {
                is_animating = true;
            }
            match &entry.lane {
                TransitionLane::All(_) => has_all = true,
                TransitionLane::Opacity(_)
                | TransitionLane::Blur(_)
                | TransitionLane::Transform(_)
                | TransitionLane::Background(_)
                | TransitionLane::BorderColor(_)
                | TransitionLane::CornerRadius(_)
                | TransitionLane::BoxShadow(_)
                | TransitionLane::BackgroundClip(_) => has_effects = true,
                TransitionLane::Border(_) => {
                    has_effects = true;
                    has_constraints = true;
                }
                TransitionLane::Padding(_)
                | TransitionLane::Width(_)
                | TransitionLane::Height(_)
                | TransitionLane::Size(_)
                | TransitionLane::Gap(_)
                | TransitionLane::Position(_) => has_constraints = true,
                TransitionLane::TextColor(_) | TransitionLane::FontSize(_) => has_text = true,
                TransitionLane::Scrollbar(_) => has_scrollbar = true,
            }
        }

        if has_all || ctx.style_layer_count(node) > 1 {
            let mut active = view_state
                .transitions
                .iter()
                .find_map(|l| match &l.lane {
                    TransitionLane::All(all) => Some(all.current.clone()),
                    _ => None,
                })
                .unwrap_or_else(|| self.compute_target_style(view_state));
            for entry in &view_state.transitions {
                if entry.property != TransitionProperty::All {
                    entry.lane.write_to_style(&mut active);
                }
            }
            Self::commit_style(ctx, view_state, node, active);
            if is_animating {
                ctx.request_frame();
            }
            return is_animating;
        }

        if has_effects {
            let suppressed = ctx.morph_suppressed_nodes.contains(&node);
            node.update_effects(ctx, |eff| {
                for entry in &view_state.transitions {
                    match &entry.lane {
                        TransitionLane::Opacity(a) => eff.opacity = a.current,
                        TransitionLane::Blur(a) => eff.blur = a.current.0,
                        TransitionLane::Transform(a) => eff.transform = a.current.clone(),
                        TransitionLane::Background(a) if !suppressed => {
                            eff.background = a.current.clone();
                        }
                        TransitionLane::BorderColor(a) if !suppressed => {
                            eff.border.color = a.current;
                        }
                        TransitionLane::Border(a) if !suppressed => {
                            eff.border.color = a.current.color;
                        }
                        TransitionLane::CornerRadius(a) => {
                            eff.border.radius = a.current.clone();
                        }
                        TransitionLane::BoxShadow(a) if !suppressed => {
                            eff.box_shadow = a.current.primary.clone();
                            eff.additional_shadows = a.current.additional.clone();
                        }
                        TransitionLane::BackgroundClip(a) => {
                            eff.background_clip = a.current.0;
                        }
                        _ => {}
                    }
                }
            });
        }

        if has_constraints {
            node.update_constraints(ctx, |c| {
                for entry in &view_state.transitions {
                    match &entry.lane {
                        TransitionLane::Border(a) => c.border = a.current.widths.clone(),
                        TransitionLane::Padding(a) => c.padding = a.current.clone(),
                        TransitionLane::Width(a) => c.width = a.current.clone(),
                        TransitionLane::Height(a) => c.height = a.current.clone(),
                        TransitionLane::Size(a) => {
                            c.width = a.current.0.clone();
                            c.height = a.current.1.clone();
                        }
                        TransitionLane::Gap(a) => {
                            c.row_gap = a.current.0.clone();
                            c.column_gap = a.current.1.clone();
                        }
                        TransitionLane::Position(a) => c.positioning = a.current.clone(),
                        _ => {}
                    }
                }
            });
        }

        if has_scrollbar {
            for entry in &view_state.transitions {
                if let TransitionLane::Scrollbar(a) = &entry.lane
                    && let Some(sb) = &a.current.0
                {
                    node.set_scrollbar_style(ctx, (**sb).clone());
                    node.update_constraints(ctx, |c| {
                        c.scrollbar_visible = sb.visibility != ScrollbarVisibility::Never;
                    });
                }
            }
        }

        if has_text {
            let mut ts = node
                .get_text_userdata::<TextStyle>(ctx)
                .cloned()
                .unwrap_or_else(|| self.style.base_text_style.clone());
            for entry in &view_state.transitions {
                match &entry.lane {
                    TransitionLane::TextColor(a) => ts.color = a.current,
                    TransitionLane::FontSize(a) => ts.font_size = a.current.clone(),
                    _ => {}
                }
            }
            node.sync_text_style(ctx, &ts);
        }

        if is_animating {
            ctx.request_frame();
        }
        is_animating
    }
}

/// A wrapper component that applies a [`Keyframes`] timeline animation sequence to an inner view `V`.
pub struct KeyframedView<V> {
    pub(crate) inner: V,
    pub(crate) keyframes: Keyframes<Style>,
}

#[derive(Default)]
pub struct KeyframedViewState {
    pub start_time: f64,
    pub is_active: bool,
    pub(crate) layer: Option<(Node, usize)>,
}

impl<State, V: View<State>> View<State> for KeyframedView<V> {
    type Element = (V::Element, KeyframedViewState);
    type Message = V::Message;

    fn build(&self, ctx: &mut Context) -> Self::Element {
        let child_el = self.inner.build(ctx);
        let node = self.inner.get_node(&child_el);
        let start_time = now_ms();

        let (style, is_active) = self.keyframes.evaluate(0.0);
        let mut layer = None;
        commit_style_layer(ctx, &mut layer, node, style);

        if is_active {
            ctx.request_frame();
        }

        (
            child_el,
            KeyframedViewState {
                start_time,
                is_active,
                layer,
            },
        )
    }

    fn rebuild(&self, prev: &Self, ctx: &mut Context, element: &mut Self::Element) {
        self.inner.rebuild(&prev.inner, ctx, &mut element.0);
        let node = self.inner.get_node(&element.0);
        let elapsed = now_ms() - element.1.start_time;
        let (style, is_active) = self.keyframes.evaluate(elapsed);
        element.1.is_active = is_active;
        commit_style_layer(ctx, &mut element.1.layer, node, style);

        if is_active {
            ctx.request_frame();
        }
    }

    fn rebuild_with_parent(
        &self,
        prev: &Self,
        ctx: &mut Context,
        element: &mut Self::Element,
        parent: Node,
        next_sibling: Option<Node>,
    ) {
        self.inner
            .rebuild_with_parent(&prev.inner, ctx, &mut element.0, parent, next_sibling);
        let node = self.inner.get_node(&element.0);
        let elapsed = now_ms() - element.1.start_time;
        let (style, is_active) = self.keyframes.evaluate(elapsed);
        element.1.is_active = is_active;
        commit_style_layer(ctx, &mut element.1.layer, node, style);

        if is_active {
            ctx.request_frame();
        }
    }

    fn teardown(&self, ctx: &mut Context, element: &mut Self::Element) {
        let node = self.inner.get_node(&element.0);
        self.inner.teardown(ctx, &mut element.0);
        ctx.style_layers.remove(&node);
    }

    fn get_node(&self, element: &Self::Element) -> Node {
        self.inner.get_node(&element.0)
    }

    fn handle_event(
        &self,
        element: &mut Self::Element,
        state: &State,
        event: Event,
        ctx: &mut Context,
    ) -> (EventResult, Option<Self::Message>) {
        if matches!(event, Event::Tick { .. }) && element.1.is_active {
            let node = self.inner.get_node(&element.0);
            let elapsed = now_ms() - element.1.start_time;
            let (style, is_active) = self.keyframes.evaluate(elapsed);
            element.1.is_active = is_active;
            commit_style_layer(ctx, &mut element.1.layer, node, style);

            if is_active {
                ctx.request_frame();
            }
        }

        self.inner.handle_event(&mut element.0, state, event, ctx)
    }

    fn on_layout(
        &self,
        element: &mut Self::Element,
        computed: crate::layout::Computed,
        ctx: &mut Context,
    ) {
        self.inner.on_layout(&mut element.0, computed, ctx);
    }

    fn recompose(
        &self,
        element: &mut Self::Element,
        ctx: &mut Context,
        parent: Option<Node>,
        next_sibling: Option<Node>,
    ) {
        let evaluations = ctx.reactive.evaluations();
        self.inner
            .recompose(&mut element.0, ctx, parent, next_sibling);
        let node = self.inner.get_node(&element.0);
        // A scope inside may have replaced the node, or set its own properties
        // on it again: the style goes back on top, as after a rebuild.
        if ctx.reactive.evaluations() == evaluations || !node.is_valid() {
            return;
        }
        let elapsed = now_ms() - element.1.start_time;
        let (style, is_active) = self.keyframes.evaluate(elapsed);
        element.1.is_active = is_active;
        commit_style_layer(ctx, &mut element.1.layer, node, style);
        if is_active {
            ctx.request_frame();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Edges;
    use crate::FlexDirection;
    use crate::animation::{Curve, Spring};
    use crate::ui::widgets::{column, row, text};

    #[test]
    fn test_row_flex_direction_preserved_when_styled() {
        let mut ctx = Context::new();
        let row_view = row((text::<_, ()>("Left"), text::<_, ()>("Right")))
            .style(Style::new().padding(Edges::all(10.0)));

        let element = View::<()>::build(&row_view, &mut ctx);
        let node = View::<()>::get_node(&row_view, &element);
        let constraints = node.get_constraints(&ctx).unwrap();

        assert_eq!(constraints.flex_direction, FlexDirection::Row);
    }

    #[test]
    fn test_column_flex_direction_preserved_when_styled() {
        let mut ctx = Context::new();
        let col_view = column((text::<_, ()>("Top"), text::<_, ()>("Bottom")))
            .style(Style::new().padding(Edges::all(10.0)));

        let element = View::<()>::build(&col_view, &mut ctx);
        let node = View::<()>::get_node(&col_view, &element);
        let constraints = node.get_constraints(&ctx).unwrap();

        assert_eq!(constraints.flex_direction, FlexDirection::Column);
    }

    #[test]
    fn test_row_flex_direction_explicit_override() {
        let mut ctx = Context::new();
        let row_view = row((text::<_, ()>("A"), text::<_, ()>("B")))
            .style(Style::new().flex_direction(FlexDirection::Column));

        let element = View::<()>::build(&row_view, &mut ctx);
        let node = View::<()>::get_node(&row_view, &element);
        let constraints = node.get_constraints(&ctx).unwrap();

        assert_eq!(constraints.flex_direction, FlexDirection::Column);
    }

    #[test]
    fn test_style_merge_and_mixins() {
        let base = Style::new().padding(Edges::all(10.0)).corner_radius(12.0);
        let mixin = |s: Style| s.scale(1.2).opacity(0.8);
        let combined = base.apply(mixin).when(true, |s| s.gap(8.0));

        assert_eq!(
            combined.base_constraints.padding,
            crate::style::LengthEdges::all(10.0)
        );
        assert_eq!(combined.base_effects.transform.scale[0], 1.2);
        assert_eq!(combined.base_effects.opacity, 0.8);
        assert_eq!(
            combined.base_constraints.row_gap,
            crate::style::Length::Px(8.0)
        );
        assert_eq!(
            combined.base_constraints.column_gap,
            crate::style::Length::Px(8.0)
        );
    }

    #[test]
    fn test_frosted_glass_layout() {
        use crate::rgb;
        use crate::style::{AlignItems, JustifyContent, Size, Style, TextStyle};
        use crate::text_property::FontWeight;
        use crate::ui::ViewStyleExt;
        use crate::ui::widgets::{column, row, text};

        let mut ctx = Context::new();
        ctx.set_text_sizing_func(move |ctx, _node, text, userdata, avail_w, avail_h| {
            let default_style = TextStyle::default();
            let (style, spans) = if let Some(info) =
                userdata.and_then(|u| u.downcast_ref::<crate::TextRenderInfo>())
            {
                (&info.style, &info.spans[..])
            } else if let Some(style) = userdata.and_then(|u| u.downcast_ref::<TextStyle>()) {
                (style, &[][..])
            } else {
                (&default_style, &[][..])
            };

            let text_ctx = ctx.text_context.clone();
            crate::text::measure_text(text, style, avail_w, avail_h, &text_ctx, spans)
        });

        let view = row((column((
            // Window Top Title Bar
            row((
                text::<_, ()>("Frosted Acrylic Glass Inspector").style(
                    Style::new().set_text_style(TextStyle {
                        font_size: crate::style::Length::Px(16.0),
                        color: rgb!(15, 23, 42),
                        font_weight: FontWeight::BOLD,
                        ..Default::default()
                    }),
                ),
                text::<_, ()>("Blur Active").style(
                    Style::new()
                        .padding(Edges::symmetric(10.0, 4.0))
                        .set_text_style(TextStyle {
                            font_size: crate::style::Length::Px(11.5),
                            color: rgb!(5, 150, 105),
                            ..Default::default()
                        }),
                ),
            ))
            .style(
                Style::new()
                    .width(Size::percent(1.0))
                    .align_items(AlignItems::Center)
                    .justify_content(JustifyContent::SpaceBetween),
            ),
        ))
        .style(
            Style::new()
                .width(Size::px(720.0))
                .padding(Edges::all(22.0))
                .backdrop_blur(0.65),
        ),));

        let element = View::<()>::build(&view, &mut ctx);
        let root_node = View::<()>::get_node(&view, &element);
        ctx.root_attach(root_node);
        ctx.compute_layout(900.0, 720.0);
        ctx.build_render_list(crate::style::Rect {
            x: 0.0,
            y: 0.0,
            w: 900.0,
            h: 720.0,
        });

        for (idx, cmd) in ctx.render_list().enumerate() {
            println!(
                "CMD {}: kind={:?}, node={:?}, computed={:?}, clip={:?}",
                idx,
                cmd.kind(),
                cmd.node(),
                cmd.computed(),
                cmd.clip()
            );
            if let Some(txt) = cmd.node().get_text(&ctx) {
                println!("   -> text: {:?}", txt);
            }
        }

        println!(
            "Node 3 text: {:?}",
            crate::Node(crate::layout::NodeId {
                index: 3,
                generation: 0
            })
            .get_text(&ctx)
        );
        println!(
            "Node 3 computed: {:?}",
            crate::Node(crate::layout::NodeId {
                index: 3,
                generation: 0
            })
            .get_computed(&ctx)
        );
    }

    #[test]
    fn test_styled_view_focus_ring() {
        let mut ctx = Context::new();
        let view = crate::ui::widgets::input_text().style(
            Style::new()
                .border(1.0, crate::rgb!(100, 100, 100))
                .on_focus(|s| s.border(3.0, crate::rgb!(0, 120, 255))),
        );

        let mut el = view.build(&mut ctx);
        let node = view.get_node(&el);

        // Before focus: border is 1.0
        let cons_unfocused = node.get_constraints(&ctx).unwrap();
        assert_eq!(cons_unfocused.border.top, crate::style::Length::Px(1.0));

        // Request focus
        ctx.request_focus(node);
        view.rebuild(&view, &mut ctx, &mut el);

        // After focus: on_focus applied, border becomes 3.0
        let cons_focused = node.get_constraints(&ctx).unwrap();
        assert_eq!(cons_focused.border.top, crate::style::Length::Px(3.0));
    }

    #[test]
    fn test_nested_styled_view_active_suppression() {
        use crate::ui::widgets::button;

        let mut ctx = Context::new();

        let inner_btn = button::<_, ()>("Inner Button");
        let parent_card =
            row((inner_btn,)).style(Style::new().scale(1.0).on_active(|s| s.scale(0.8)));

        let mut el = View::<()>::build(&parent_card, &mut ctx);
        let parent_node = View::<()>::get_node(&parent_card, &el);
        let child_node = View::<()>::get_node(&parent_card.inner.children.0, &el.0.1.0);

        // 1. Click child button: both child and parent are in hit_nodes
        // Press on child button (button consumes press -> Handled)
        let _ = View::<()>::handle_event(
            &parent_card,
            &mut el,
            &(),
            Event::MouseInput {
                button: winit::event::MouseButton::Left,
                pressed: true,
                hit_nodes: vec![child_node, parent_node],
                x: 0.0,
                y: 0.0,
            },
            &mut ctx,
        );

        // Parent active state must be suppressed (scale remains 1.0)
        assert!(!el.1.is_active);
        let parent_eff = ctx.effects.get(&parent_node).cloned().unwrap_or_default();
        assert_eq!(parent_eff.transform.scale[0], 1.0);

        // Release on child button
        let _ = View::<()>::handle_event(
            &parent_card,
            &mut el,
            &(),
            Event::MouseInput {
                button: winit::event::MouseButton::Left,
                pressed: false,
                hit_nodes: vec![child_node, parent_node],
                x: 0.0,
                y: 0.0,
            },
            &mut ctx,
        );

        // 2. Click directly on parent (child not in hit_nodes)
        let _ = View::<()>::handle_event(
            &parent_card,
            &mut el,
            &(),
            Event::MouseInput {
                button: winit::event::MouseButton::Left,
                pressed: true,
                hit_nodes: vec![parent_node],
                x: 0.0,
                y: 0.0,
            },
            &mut ctx,
        );

        // Parent active state MUST trigger (scale becomes 0.8)
        assert!(el.1.is_active);
        let parent_eff = ctx.effects.get(&parent_node).cloned().unwrap_or_default();
        assert_eq!(parent_eff.transform.scale[0], 0.8);
    }

    #[test]
    fn test_calculator_button_hover_and_layout_stability() {
        use crate::Color;
        use crate::style::{AlignItems, JustifyContent, Size};
        use crate::ui::widgets::text;

        let mut ctx = Context::new();

        let btn0 = text::<_, ()>("7").style(
            Style::new()
                .padding(Edges::all(20.0))
                .width(Size::Fill)
                .height(Size::Fill)
                .justify_content(JustifyContent::Center)
                .align_items(AlignItems::Center)
                .on_hover(|s| s.bg_color(Color::white)),
        );
        let btn1 = text::<_, ()>("8").style(
            Style::new()
                .padding(Edges::all(20.0))
                .width(Size::Fill)
                .height(Size::Fill)
                .justify_content(JustifyContent::Center)
                .align_items(AlignItems::Center)
                .on_hover(|s| s.bg_color(Color::white)),
        );
        let btn2 = text::<_, ()>("9").style(
            Style::new()
                .padding(Edges::all(20.0))
                .width(Size::Fill)
                .height(Size::Fill)
                .justify_content(JustifyContent::Center)
                .align_items(AlignItems::Center)
                .on_hover(|s| s.bg_color(Color::white)),
        );
        let btn3 = text::<_, ()>("/").style(
            Style::new()
                .padding(Edges::all(20.0))
                .width(Size::Fill)
                .height(Size::Fill)
                .justify_content(JustifyContent::Center)
                .align_items(AlignItems::Center)
                .on_hover(|s| s.bg_color(Color::white)),
        );

        let row_view = row((btn0, btn1, btn2, btn3)).style(
            Style::new()
                .width(Size::percent(1.0))
                .height(Size::Fill)
                .gap(10.0)
                .flex_direction(FlexDirection::Row),
        );

        let root_view = column((row_view,)).style(
            Style::new()
                .width(Size::px(400.0))
                .height(Size::px(400.0))
                .flex_direction(FlexDirection::Column),
        );

        let mut el = View::<()>::build(&root_view, &mut ctx);
        let root_node = View::<()>::get_node(&root_view, &el);
        ctx.root_attach(root_node);
        // Exact flex geometry: no snapping to device pixels.
        ctx.layout.set_pixel_snapping(false);

        ctx.compute_layout(400.0, 400.0);

        let row_el = &el.0.1.0;
        let b0_node =
            View::<()>::get_node(&root_view.inner.children.0.inner.children.0, &row_el.0.1.0);
        let b1_node =
            View::<()>::get_node(&root_view.inner.children.0.inner.children.1, &row_el.0.1.1);

        let comp0 = b0_node.get_computed(&ctx).unwrap();
        let comp1 = b1_node.get_computed(&ctx).unwrap();
        assert!((comp0.w - 92.5).abs() < 1e-3, "comp0.w = {}", comp0.w);
        assert!((comp1.w - 92.5).abs() < 1e-3, "comp1.w = {}", comp1.w);

        // Hover over b0
        let _ = View::<()>::handle_event(
            &root_view,
            &mut el,
            &(),
            Event::CursorMoved {
                x: 10.0,
                y: 10.0,
                delta_x: 0.0,
                delta_y: 0.0,
                hit_nodes: vec![b0_node],
            },
            &mut ctx,
        );

        ctx.compute_layout(400.0, 400.0);

        let comp0_after = b0_node.get_computed(&ctx).unwrap();
        let comp1_after = b1_node.get_computed(&ctx).unwrap();
        assert!(
            (comp0_after.w - 92.5).abs() < 1e-3,
            "comp0_after.w = {}",
            comp0_after.w
        );
        assert!(
            (comp1_after.w - 92.5).abs() < 1e-3,
            "comp1_after.w = {}",
            comp1_after.w
        );

        // Hover over b1
        let _ = View::<()>::handle_event(
            &root_view,
            &mut el,
            &(),
            Event::CursorMoved {
                x: 110.0,
                y: 10.0,
                delta_x: 0.0,
                delta_y: 0.0,
                hit_nodes: vec![b1_node],
            },
            &mut ctx,
        );

        ctx.compute_layout(400.0, 400.0);

        let comp0_after2 = b0_node.get_computed(&ctx).unwrap();
        let comp1_after2 = b1_node.get_computed(&ctx).unwrap();
        assert!(
            (comp0_after2.w - 92.5).abs() < 1e-3,
            "comp0_after2.w = {}",
            comp0_after2.w
        );
        assert!(
            (comp1_after2.w - 92.5).abs() < 1e-3,
            "comp1_after2.w = {}",
            comp1_after2.w
        );
    }

    #[test]
    fn test_effects_merge_explicit_opacity_one() {
        let base = Style::new().opacity(0.7);
        let hover = Style::new().opacity(1.0);
        let merged = base.merge(hover);
        assert_eq!(merged.base_effects.opacity, 1.0);

        // When other did not explicitly set opacity, base opacity is preserved
        let base2 = Style::new().opacity(0.7);
        let active = Style::new().scale(0.95);
        let merged2 = base2.merge(active);
        assert_eq!(merged2.base_effects.opacity, 0.7);
        assert_eq!(merged2.base_effects.transform.scale[0], 0.95);
    }

    /// A view's pressed style shows when its own click handler takes the
    /// press: `on_click` under `.style(..on_active..)` still looks pressed.
    #[test]
    fn test_own_click_handler_keeps_the_pressed_style() {
        use crate::ui::event::{EventKind, ViewEventExt};
        let mut ctx = Context::new();
        let view = text::<_, ()>("Go")
            .on_event(EventKind::Click, |_| None)
            .style(Style::new().scale(1.0).on_active(|s| s.scale(0.9)));
        let mut el = View::<()>::build(&view, &mut ctx);
        let node = View::<()>::get_node(&view, &el);
        let (res, _) = View::<()>::handle_event(
            &view,
            &mut el,
            &(),
            Event::MouseInput {
                button: winit::event::MouseButton::Left,
                pressed: true,
                hit_nodes: vec![node],
                x: 0.0,
                y: 0.0,
            },
            &mut ctx,
        );
        assert_eq!(res, crate::ui::event::EventResult::Handled);
        assert!(el.1.is_active);
        View::<()>::teardown(&view, &mut ctx, &mut el);
    }

    #[test]
    fn test_opacity_hover_and_active_composition() {
        let mut ctx = Context::new();
        let styled = crate::ui::widgets::container((crate::ui::widgets::text::<_, ()>("test"),))
            .style(
                Style::new()
                    .opacity(0.7)
                    .on_hover(|s| s.opacity(1.0))
                    .on_active(|s| s.scale(0.98))
                    .transition(TransitionProperty::Opacity, 150.0, Curve::ease_in_out()),
            );

        let mut el = View::<()>::build(&styled, &mut ctx);
        let node = View::<()>::get_node(&styled, &el);

        // Initial state: opacity is 0.7
        let initial_effects = node.get_effects(&ctx).unwrap();
        assert_eq!(initial_effects.opacity, 0.7);
        assert_eq!(initial_effects.transform.scale[0], 1.0);

        // Hover event
        let _ = View::<()>::handle_event(
            &styled,
            &mut el,
            &(),
            Event::CursorMoved {
                x: 0.0,
                y: 0.0,
                delta_x: 0.0,
                delta_y: 0.0,
                hit_nodes: vec![node],
            },
            &mut ctx,
        );

        assert!(el.1.is_hovered);
        let target = styled.compute_target_style(&el.1);
        assert_eq!(target.base_effects.opacity, 1.0);
        assert_eq!(target.base_effects.transform.scale[0], 1.0);

        // Press down (Active + Hovered)
        let _ = View::<()>::handle_event(
            &styled,
            &mut el,
            &(),
            Event::MouseInput {
                button: winit::event::MouseButton::Left,
                pressed: true,
                x: 0.0,
                y: 0.0,
                hit_nodes: vec![node],
            },
            &mut ctx,
        );

        assert!(el.1.is_hovered);
        assert!(el.1.is_active);
        let target_active = styled.compute_target_style(&el.1);
        assert_eq!(target_active.base_effects.opacity, 1.0);
        assert_eq!(target_active.base_effects.transform.scale[0], 0.98);

        // Release mouse (Hovered, no longer Active)
        let _ = View::<()>::handle_event(
            &styled,
            &mut el,
            &(),
            Event::MouseInput {
                button: winit::event::MouseButton::Left,
                pressed: false,
                x: 0.0,
                y: 0.0,
                hit_nodes: vec![node],
            },
            &mut ctx,
        );

        assert!(el.1.is_hovered);
        assert!(!el.1.is_active);
        let target_hover_only = styled.compute_target_style(&el.1);
        assert_eq!(target_hover_only.base_effects.opacity, 1.0);
        assert_eq!(target_hover_only.base_effects.transform.scale[0], 1.0);

        // Move cursor away (neither Hovered nor Active)
        let _ = View::<()>::handle_event(
            &styled,
            &mut el,
            &(),
            Event::CursorMoved {
                x: 500.0,
                y: 500.0,
                delta_x: 0.0,
                delta_y: 0.0,
                hit_nodes: vec![],
            },
            &mut ctx,
        );

        assert!(!el.1.is_hovered);
        assert!(!el.1.is_active);
        let target_reset = styled.compute_target_style(&el.1);
        assert_eq!(target_reset.base_effects.opacity, 0.7);
        assert_eq!(target_reset.base_effects.transform.scale[0], 1.0);
    }

    #[test]
    fn test_property_specific_transition_matching() {
        let mut ctx = Context::new();
        let styled = crate::ui::widgets::container((crate::ui::widgets::text::<_, ()>("test"),))
            .style(
                Style::new()
                    .opacity(0.7)
                    .on_hover(|s| s.opacity(1.0))
                    .transition(TransitionProperty::Opacity, 150.0, Curve::ease_in_out()),
            );

        let mut el = View::<()>::build(&styled, &mut ctx);
        let node = View::<()>::get_node(&styled, &el);

        let _ = View::<()>::handle_event(
            &styled,
            &mut el,
            &(),
            Event::CursorMoved {
                x: 0.0,
                y: 0.0,
                delta_x: 0.0,
                delta_y: 0.0,
                hit_nodes: vec![node],
            },
            &mut ctx,
        );

        assert!(el.1.is_hovered);
        assert_eq!(el.1.transitions.len(), 1);
        let tr = &el.1.transitions[0];
        assert_eq!(tr.duration(), 150.0);
        assert_eq!(tr.curve(), Curve::ease_in_out());
    }

    fn hover<V: View<()>>(view: &V, el: &mut V::Element, ctx: &mut Context) {
        let node = view.get_node(el);
        let _ = view.handle_event(
            el,
            &(),
            Event::CursorMoved {
                x: 0.0,
                y: 0.0,
                delta_x: 0.0,
                delta_y: 0.0,
                hit_nodes: vec![node],
            },
            ctx,
        );
    }

    /// A content blur eases with `TransitionProperty::Blur`, jumps without
    /// it, and a hover style that sets no blur keeps the base one.
    #[test]
    fn test_blur_transitions() {
        let styled = |rule: bool| {
            let mut style = Style::new().blur(1.0).on_hover(|s| s.blur(6.0));
            if rule {
                style = style.transition(TransitionProperty::Blur, 4000.0, Curve::linear());
            }
            crate::ui::widgets::container((text::<_, ()>("test"),)).style(style)
        };

        let mut ctx = Context::new();
        let eased = styled(true);
        let mut el = View::<()>::build(&eased, &mut ctx);
        let node = View::<()>::get_node(&eased, &el);
        assert_eq!(node.get_effects(&ctx).unwrap().blur, 1.0);
        hover(&eased, &mut el, &mut ctx);
        let blur = node.get_effects(&ctx).unwrap().blur;
        assert!((1.0..6.0).contains(&blur), "blur {blur}");
        assert!(el.1.is_animating);

        let mut ctx = Context::new();
        let jumps = styled(false);
        let mut el = View::<()>::build(&jumps, &mut ctx);
        let node = View::<()>::get_node(&jumps, &el);
        hover(&jumps, &mut el, &mut ctx);
        assert_eq!(node.get_effects(&ctx).unwrap().blur, 6.0);

        let kept = Style::new().blur(3.0).merge(Style::new().opacity(0.5));
        assert_eq!(kept.base_effects.blur, 3.0);
    }

    /// Two rules, two clocks: a 4 s fade and a 350 ms spring changed
    /// together each keep their own duration and curve, and a property no
    /// rule names jumps to its target.
    #[test]
    fn test_each_transition_keeps_its_own_duration_and_curve() {
        let spring = Spring::new(1.0, 140.0, 21.0);
        let mut ctx = Context::new();
        let styled = crate::ui::widgets::container((text::<_, ()>("test"),)).style(
            Style::new()
                .opacity(0.2)
                .bg_color(crate::Color::from_rgba8(0, 0, 0, 255))
                .on_hover(|s| {
                    s.opacity(1.0)
                        .scale(1.5)
                        .bg_color(crate::Color::from_rgba8(255, 255, 255, 255))
                })
                .transition(TransitionProperty::Opacity, 4000.0, Curve::ease_out())
                .transition(TransitionProperty::Transform, 350.0, Curve::spring(spring)),
        );
        let mut el = View::<()>::build(&styled, &mut ctx);
        let node = View::<()>::get_node(&styled, &el);
        hover(&styled, &mut el, &mut ctx);

        let lane = |el: &(_, StyledViewState), p| {
            let l: &StyleTransition = el.1.transitions.iter().find(|l| l.property == p).unwrap();
            (l.duration(), l.curve(), l.start_time())
        };
        let (d, c, _) = lane(&el, TransitionProperty::Opacity);
        assert_eq!((d, c), (4000.0, Curve::ease_out()));
        let (d, c, started) = lane(&el, TransitionProperty::Transform);
        assert_eq!((d, c), (350.0, Curve::spring(spring)));

        // Background has no rule: it is already white, not fading in.
        let e = node.get_effects(&ctx).unwrap();
        assert_eq!(
            e.background,
            crate::Color::from_rgba8(255, 255, 255, 255).into()
        );
        // Both are still on their way.
        assert!(e.opacity < 1.0);
        assert!(el.1.is_animating);

        // A rebuild that changes only the opacity restarts the fade and
        // leaves the spring's clock alone.
        std::thread::sleep(std::time::Duration::from_millis(5));
        let refaded = crate::ui::widgets::container((text::<_, ()>("test"),)).style(
            Style::new()
                .opacity(0.2)
                .bg_color(crate::Color::from_rgba8(0, 0, 0, 255))
                .on_hover(|s| {
                    s.opacity(0.6)
                        .scale(1.5)
                        .bg_color(crate::Color::from_rgba8(255, 255, 255, 255))
                })
                .transition(TransitionProperty::Opacity, 4000.0, Curve::ease_out())
                .transition(TransitionProperty::Transform, 350.0, Curve::spring(spring)),
        );
        let (_, _, faded) = lane(&el, TransitionProperty::Opacity);
        View::<()>::rebuild(&refaded, &styled, &mut ctx, &mut el);
        assert_eq!(lane(&el, TransitionProperty::Transform).2, started);
        assert!(lane(&el, TransitionProperty::Opacity).2 > faded);
    }

    #[test]
    fn test_sizing_transition_width_and_height() {
        use crate::style::{Length, Size};
        let mut ctx = Context::new();
        let styled = crate::ui::widgets::container((crate::ui::widgets::text::<_, ()>("test"),))
            .style(
                Style::new()
                    .width(Size::px(100.0))
                    .height(Size::px(50.0))
                    .on_hover(|s| s.width(Size::px(200.0)).height(Size::px(100.0)))
                    .transition(TransitionProperty::Size, 200.0, Curve::ease_out()),
            );

        let mut el = View::<()>::build(&styled, &mut ctx);
        let node = View::<()>::get_node(&styled, &el);

        let cons_initial = node.get_constraints(&ctx).unwrap();
        assert_eq!(cons_initial.width, Size::px(100.0));
        assert_eq!(cons_initial.height, Size::px(50.0));

        // Hover over the container
        let _ = View::<()>::handle_event(
            &styled,
            &mut el,
            &(),
            Event::CursorMoved {
                x: 10.0,
                y: 10.0,
                delta_x: 0.0,
                delta_y: 0.0,
                hit_nodes: vec![node],
            },
            &mut ctx,
        );

        assert!(el.1.is_hovered);
        assert!(el.1.is_animating);
        assert_eq!(el.1.transitions.len(), 1);

        // Advance animation by tick
        let _ = View::<()>::handle_event(&styled, &mut el, &(), Event::Tick { dt: 0.05 }, &mut ctx);

        let cons_mid = node.get_constraints(&ctx).unwrap();
        if let (Some(w), Some(h)) = (
            cons_mid.width.length().and_then(Length::as_px),
            cons_mid.height.length().and_then(Length::as_px),
        ) {
            assert!(
                (100.0..=200.0).contains(&w),
                "w={w} should be between 100 and 200"
            );
            assert!(
                (50.0..=100.0).contains(&h),
                "h={h} should be between 50 and 100"
            );
        } else {
            panic!("Expected pixel sizes during interpolation");
        }
    }

    /// The pointer's shape comes from the topmost hovered view that sets
    /// one, stays with a view holding pointer capture, gives way to
    /// `set_cursor_icon`, and goes away with its node.
    /// Over a scroll container's scrollbar the pointer is an arrow: the
    /// bar is drawn over the container's content, so neither the container
    /// (an I-beam, like a text area) nor its content (a hand) decides.
    #[test]
    fn test_scrollbar_shows_the_arrow() {
        use crate::{CursorIcon, Size};
        let mut ctx = Context::new();
        let area = ctx.create_node();
        area.update_constraints(&mut ctx, |c| {
            c.width = Size::px(100.0);
            c.height = Size::px(40.0);
            c.overflow = crate::Overflow::Scroll;
        });
        let content = ctx.create_node();
        content.update_constraints(&mut ctx, |c| {
            c.width = Size::px(100.0);
            c.height = Size::px(200.0);
        });
        area.append(&mut ctx, content);
        ctx.root_attach(area);
        ctx.compute_layout(800.0, 600.0);
        ctx.set_widget_cursor(area, Some(CursorIcon::Text));
        ctx.set_node_cursor(content, Some(CursorIcon::Pointer));
        let hits = [content, area];

        assert_eq!(ctx.resolve_cursor(&hits, (20.0, 20.0)), CursorIcon::Pointer);
        assert_eq!(ctx.resolve_cursor(&[area], (20.0, 20.0)), CursorIcon::Text);
        // The vertical bar, along the right edge.
        assert_eq!(ctx.resolve_cursor(&hits, (95.0, 20.0)), CursorIcon::Default);
        assert_eq!(
            ctx.resolve_cursor(&[area], (95.0, 20.0)),
            CursorIcon::Default
        );
        // The content fits the width: no horizontal bar at the bottom.
        assert_eq!(ctx.resolve_cursor(&hits, (20.0, 38.0)), CursorIcon::Pointer);

        // Without overflow there is no bar.
        content.update_constraints(&mut ctx, |c| c.height = Size::px(20.0));
        ctx.compute_layout(800.0, 600.0);
        assert_eq!(ctx.resolve_cursor(&hits, (95.0, 10.0)), CursorIcon::Pointer);
        assert_eq!(ctx.resolve_cursor(&[area], (95.0, 30.0)), CursorIcon::Text);
    }

    #[test]
    fn test_style_cursor_resolution() {
        use crate::{CursorGrabPolicy, CursorIcon};
        let mut ctx = Context::new();
        let view = crate::ui::widgets::container((crate::ui::widgets::spacer::<()>()
            .style(Style::new().on_hover(|s| s.cursor(CursorIcon::ColResize))),))
        .style(Style::new().cursor(CursorIcon::Pointer));

        let mut el = View::<()>::build(&view, &mut ctx);
        let parent = View::<()>::get_node(&view, &el);
        let child = parent.children(&ctx)[0];
        let hits = [child, parent];

        // Nothing hovered yet: the child sets no shape, the parent does.
        assert_eq!(ctx.resolve_cursor(&hits, (1.0, 1.0)), CursorIcon::Pointer);
        assert_eq!(ctx.resolve_cursor(&[], (1.0, 1.0)), CursorIcon::Default);

        // Hovering the child gives it its hover shape.
        let _ = View::<()>::handle_event(
            &view,
            &mut el,
            &(),
            Event::CursorMoved {
                x: 1.0,
                y: 1.0,
                delta_x: 0.0,
                delta_y: 0.0,
                hit_nodes: hits.to_vec(),
            },
            &mut ctx,
        );
        assert_eq!(ctx.resolve_cursor(&hits, (1.0, 1.0)), CursorIcon::ColResize);

        // While the child holds capture, its shape stays wherever the pointer is.
        ctx.capture_pointer(child, CursorGrabPolicy::Normal);
        assert_eq!(ctx.resolve_cursor(&[], (1.0, 1.0)), CursorIcon::ColResize);
        ctx.release_pointer();

        // An override wins, and clearing it hands the pointer back.
        ctx.set_cursor_icon(Some(CursorIcon::Wait));
        assert_eq!(ctx.resolve_cursor(&hits, (1.0, 1.0)), CursorIcon::Wait);
        ctx.set_cursor_icon(None);
        assert_eq!(ctx.resolve_cursor(&hits, (1.0, 1.0)), CursorIcon::ColResize);

        View::<()>::teardown(&view, &mut ctx, &mut el);
        assert!(ctx.node_cursors.is_empty());
    }

    /// A rebuild that moves an absolute box starts a transition of its
    /// insets instead of jumping to the new place.
    #[test]
    fn test_absolute_position_transitions() {
        let placed = |x: f32| {
            crate::ui::widgets::spacer::<()>().style(
                Style::new()
                    .position(PositionStrategy::absolute().left(x).top(0.0))
                    .transition(TransitionProperty::Position, 60_000.0, Curve::linear()),
            )
        };
        let left = |ctx: &Context, node: Node| match node.get_constraints(ctx).unwrap().positioning
        {
            PositionStrategy::Absolute { left, .. } => left.as_px().unwrap(),
            PositionStrategy::Inflow => panic!("in flow"),
        };

        let mut ctx = Context::new();
        let a = placed(0.0);
        let mut el = View::<()>::build(&a, &mut ctx);
        let node = View::<()>::get_node(&a, &el);
        assert_eq!(left(&ctx, node), 0.0);

        let b = placed(100.0);
        View::<()>::rebuild(&b, &a, &mut ctx, &mut el);
        assert!(el.1.is_animating);
        let x = left(&ctx, node);
        assert!(x < 50.0, "left = {x}: the box jumped");
    }

    /// A view styled with `.style(...)` gets the style's grid template, which
    /// follows the style on rebuild and is removed when the style drops it.
    #[test]
    fn test_styled_view_syncs_grid_template() {
        use crate::style::GridTrack;
        use crate::ui::widgets::container;

        let grid_view = |columns: Option<Vec<GridTrack>>| {
            let style = match columns {
                Some(columns) => Style::new().grid_columns(columns).column_gap(10.0),
                None => Style::new(),
            };
            container((text::<_, ()>("A"), text::<_, ()>("B"))).style(style)
        };

        let mut ctx = Context::new();
        let two = grid_view(Some(GridTrack::repeat(2, GridTrack::Fr(1.0))));
        let mut el = View::<()>::build(&two, &mut ctx);
        let node = View::<()>::get_node(&two, &el);
        assert_eq!(
            ctx.layout.get_grid(node.0).map(|g| g.columns.clone()),
            Some(GridTrack::repeat(2, GridTrack::Fr(1.0)))
        );

        let three = grid_view(Some(GridTrack::repeat(3, GridTrack::Fr(1.0))));
        View::<()>::rebuild(&three, &two, &mut ctx, &mut el);
        assert_eq!(
            ctx.layout.get_grid(node.0).map(|g| g.columns.clone()),
            Some(GridTrack::repeat(3, GridTrack::Fr(1.0)))
        );

        let none = grid_view(None);
        View::<()>::rebuild(&none, &three, &mut ctx, &mut el);
        assert!(ctx.layout.get_grid(node.0).is_none());
    }

    /// `.style(a).style(b)` merges `b` over `a` instead of replacing `a`.
    #[test]
    fn test_chained_style_calls_merge() {
        use crate::ui::widgets::container;

        let view = container((text::<_, ()>("A"),))
            .style(
                Style::new()
                    .bg_color(crate::rgb!(200, 0, 0))
                    .padding(Edges::all(4.0)),
            )
            .style(Style::new().margin_left(crate::style::Length::Auto));
        let mut ctx = Context::new();
        let el = View::<()>::build(&view, &mut ctx);
        let node = View::<()>::get_node(&view, &el);

        let cons = node.get_constraints(&ctx).unwrap();
        assert_eq!(cons.margin.left, crate::style::Length::Auto);
        assert_eq!(cons.padding, crate::style::LengthEdges::all(4.0));
        let effects = ctx.effects.get(&node).cloned().unwrap();
        assert_eq!(
            effects.background,
            crate::Background::Color(crate::rgb!(200, 0, 0))
        );
    }

    #[test]
    fn test_paint_only_transition_skips_layout() {
        let make_lyrics = |active: usize| {
            let lines: Vec<_> = (0usize..80)
                .map(|i| {
                    let dist = i.abs_diff(active) as f32;
                    text::<_, ()>(format!("Lyric line number {i} across the harbour water")).style(
                        Style::new()
                            .font_size(22.0)
                            .text_color(crate::rgb!(241, 245, 249))
                            .opacity((1.0_f32 - dist * 0.15).max(0.2))
                            .blur((dist * 1.1).min(4.0))
                            .transition(TransitionProperty::Opacity, 320.0, Curve::ease_out())
                            .transition(TransitionProperty::Blur, 320.0, Curve::ease_out()),
                    )
                })
                .collect();
            column(lines)
        };

        let mut ctx = Context::new();
        let v1 = make_lyrics(10);
        let mut el = View::<()>::build(&v1, &mut ctx);
        ctx.root_attach(View::<()>::get_node(&v1, &el));
        ctx.compute_layout(800.0, 2000.0);
        assert!(!ctx.has_dirties());

        // Start a 320 ms opacity + blur + text-color transition across the lines.
        let v2 = make_lyrics(40);
        View::<()>::rebuild(&v2, &v1, &mut ctx, &mut el);
        assert!(
            !ctx.has_dirties(),
            "paint-only rebuild on styled text must not dirty layout"
        );

        let mut tick_total = std::time::Duration::ZERO;
        let mut layout_total = std::time::Duration::ZERO;
        for _ in 0..20 {
            std::thread::sleep(std::time::Duration::from_millis(2));
            let t0 = std::time::Instant::now();
            let _ =
                View::<()>::handle_event(&v2, &mut el, &(), Event::Tick { dt: 0.016 }, &mut ctx);
            tick_total += t0.elapsed();
            assert!(
                !ctx.has_dirties(),
                "paint-only transition tick on styled text must leave layout.dirties empty"
            );
            let t1 = std::time::Instant::now();
            ctx.compute_layout(800.0, 2000.0);
            layout_total += t1.elapsed();
        }
        eprintln!(
            "[bench 80-line opacity+blur 20 frames] tick avg {:.3}ms | layout avg {:.3}ms | dirtied_layout=false",
            tick_total.as_secs_f64() * 1000.0 / 20.0,
            layout_total.as_secs_f64() * 1000.0 / 20.0,
        );

        // Single styled text animating opacity + text color + shadow leaves has_dirties() false.
        let mut single_ctx = Context::new();
        let s1 = text::<_, ()>("Chorus").style(
            Style::new()
                .font_size(20.0)
                .text_color(crate::Color::white)
                .opacity(1.0)
                .blur(0.0)
                .box_shadow(crate::BoxShadow::new(crate::Color::black).blur(8.0))
                .on_hover(|s| {
                    s.opacity(0.3)
                        .blur(3.0)
                        .text_color(crate::rgb!(120, 180, 255))
                        .box_shadow(crate::BoxShadow::new(crate::Color::black).blur(16.0))
                })
                .transition(TransitionProperty::Opacity, 300.0, Curve::ease_out())
                .transition(TransitionProperty::Blur, 300.0, Curve::ease_out())
                .transition(TransitionProperty::TextColor, 300.0, Curve::ease_out())
                .transition(TransitionProperty::BoxShadow, 300.0, Curve::ease_out()),
        );
        let mut s_el = View::<()>::build(&s1, &mut single_ctx);
        let s_node = View::<()>::get_node(&s1, &s_el);
        single_ctx.root_attach(s_node);
        single_ctx.compute_layout(400.0, 200.0);
        assert!(!single_ctx.has_dirties());

        let _ = View::<()>::handle_event(
            &s1,
            &mut s_el,
            &(),
            Event::CursorMoved {
                x: 5.0,
                y: 5.0,
                delta_x: 0.0,
                delta_y: 0.0,
                hit_nodes: vec![s_node],
            },
            &mut single_ctx,
        );
        assert!(!single_ctx.has_dirties());
        std::thread::sleep(std::time::Duration::from_millis(5));
        let _ = View::<()>::handle_event(
            &s1,
            &mut s_el,
            &(),
            Event::Tick { dt: 0.016 },
            &mut single_ctx,
        );
        assert!(!single_ctx.has_dirties());
    }

    #[test]
    fn test_stacked_styled_views_keep_inner_text_style_on_hover() {
        let mut ctx = Context::new();
        let inner =
            text::<_, ()>("WORKSPACE").style(Style::new().font_size(11.0).text_color(Color::white));
        let view = ViewStyleExt::style(inner, Style::new().padding(Edges::all(4.0)));

        let mut el = View::<()>::build(&view, &mut ctx);
        let node = View::<()>::get_node(&view, &el);

        let ts = node.get_text_userdata::<TextStyle>(&ctx).unwrap();
        assert_eq!(ts.font_size, Length::Px(11.0));
        assert_eq!(ts.color, Color::white);
        let cons = node.get_constraints(&ctx).unwrap();
        assert_eq!(cons.padding.top, Length::Px(4.0));

        let _ = View::<()>::handle_event(
            &view,
            &mut el,
            &(),
            Event::CursorMoved {
                x: 0.0,
                y: 0.0,
                delta_x: 0.0,
                delta_y: 0.0,
                hit_nodes: vec![node],
            },
            &mut ctx,
        );

        let ts = node.get_text_userdata::<TextStyle>(&ctx).unwrap();
        assert_eq!(ts.font_size, Length::Px(11.0));
        assert_eq!(ts.color, Color::white);
        let cons = node.get_constraints(&ctx).unwrap();
        assert_eq!(cons.padding.top, Length::Px(4.0));
    }

    #[test]
    fn test_stacked_inner_hover_text_color_reverts() {
        let mut ctx = Context::new();
        let inner = text::<_, ()>("Item").style(
            Style::new()
                .font_size(11.0)
                .on_hover(|s| s.text_color(Color::white)),
        );
        let view = ViewStyleExt::style(inner, Style::new().padding(Edges::all(4.0)));

        let mut el = View::<()>::build(&view, &mut ctx);
        let node = View::<()>::get_node(&view, &el);

        let _ = View::<()>::handle_event(
            &view,
            &mut el,
            &(),
            Event::CursorMoved {
                x: 0.0,
                y: 0.0,
                delta_x: 0.0,
                delta_y: 0.0,
                hit_nodes: vec![node],
            },
            &mut ctx,
        );

        let ts = node.get_text_userdata::<TextStyle>(&ctx).unwrap();
        assert_eq!(ts.font_size, Length::Px(11.0));
        assert_eq!(ts.color, Color::white);

        let _ = View::<()>::handle_event(
            &view,
            &mut el,
            &(),
            Event::CursorMoved {
                x: 0.0,
                y: 0.0,
                delta_x: 0.0,
                delta_y: 0.0,
                hit_nodes: vec![],
            },
            &mut ctx,
        );

        let ts = node.get_text_userdata::<TextStyle>(&ctx).unwrap();
        assert_eq!(ts.font_size, Length::Px(11.0));
        assert_eq!(ts.color, TextStyle::default().color);
    }

    #[test]
    fn test_stacked_outer_layer_wins_on_conflict() {
        let mut ctx = Context::new();
        let inner = text::<_, ()>("Item").style(Style::new().padding(Edges::all(2.0)));
        let view = ViewStyleExt::style(inner, Style::new().padding(Edges::all(8.0)));

        let mut el = View::<()>::build(&view, &mut ctx);
        let node = View::<()>::get_node(&view, &el);

        let cons = node.get_constraints(&ctx).unwrap();
        assert_eq!(cons.padding.top, Length::Px(8.0));

        let _ = View::<()>::handle_event(
            &view,
            &mut el,
            &(),
            Event::CursorMoved {
                x: 0.0,
                y: 0.0,
                delta_x: 0.0,
                delta_y: 0.0,
                hit_nodes: vec![node],
            },
            &mut ctx,
        );

        let cons = node.get_constraints(&ctx).unwrap();
        assert_eq!(cons.padding.top, Length::Px(8.0));
    }

    #[test]
    fn test_styled_keyframed_view_rebuild_after_finish_is_noop() {
        let mut ctx = Context::new();
        let inner_style = Style::new()
            .width(Size::px(120.0))
            .bg_color(crate::rgb!(20, 30, 40));

        // 1. Final keyframe matching inner style (Orchestre's isle entrance pattern).
        let kf_same = Keyframes::new()
            .keyframe(0.0, inner_style.clone().opacity(0.0).scale(0.97))
            .keyframe(1.0, inner_style.clone().opacity(1.0).scale(1.0))
            .duration_ms(100.0);
        let view1 = column((text::<_, ()>("Row"),))
            .style(inner_style.clone())
            .animate_keyframes(kf_same.clone());

        let mut el1 = View::<()>::build(&view1, &mut ctx);
        let node1 = View::<()>::get_node(&view1, &el1);
        el1.1.start_time -= 500.0;

        let view1_next = column((text::<_, ()>("Row"),))
            .style(inner_style.clone())
            .animate_keyframes(kf_same);
        View::<()>::rebuild(&view1_next, &view1, &mut ctx, &mut el1);
        ctx.dirty_effects.clear();
        ctx.dirty_text.clear();

        View::<()>::rebuild(&view1_next, &view1_next, &mut ctx, &mut el1);
        assert!(ctx.dirty_effects.is_empty());
        assert!(ctx.dirty_text.is_empty());
        assert_eq!(ctx.style_layer_count(node1), 2);

        // 2. Final keyframe with a different opacity from inner style.
        let kf_fade = Keyframes::new()
            .keyframe(0.0, Style::new().opacity(0.0))
            .keyframe(1.0, Style::new().opacity(0.6))
            .duration_ms(100.0);
        let view2 = column((text::<_, ()>("Row"),))
            .style(inner_style.clone())
            .animate_keyframes(kf_fade.clone());
        let mut el2 = View::<()>::build(&view2, &mut ctx);
        let node2 = View::<()>::get_node(&view2, &el2);
        el2.1.start_time -= 500.0;

        let view2_next = column((text::<_, ()>("Row"),))
            .style(inner_style.clone())
            .animate_keyframes(kf_fade);
        View::<()>::rebuild(&view2_next, &view2, &mut ctx, &mut el2);
        ctx.dirty_effects.clear();
        ctx.dirty_text.clear();

        View::<()>::rebuild(&view2_next, &view2_next, &mut ctx, &mut el2);
        assert!(ctx.dirty_effects.is_empty());
        assert!(ctx.dirty_text.is_empty());
        assert!((ctx.effects.get(&node2).unwrap().opacity - 0.6).abs() < 1e-6);

        // 3. Partial keyframe preserves inner StyledView width and background.
        let kf_rot = Keyframes::new()
            .keyframe(0.0, Style::new().rotate_deg(0.0))
            .keyframe(1.0, Style::new().rotate_deg(45.0))
            .duration_ms(100.0);
        let view3 = column((text::<_, ()>("Row"),))
            .style(inner_style)
            .animate_keyframes(kf_rot);
        let mut el3 = View::<()>::build(&view3, &mut ctx);
        let node3 = View::<()>::get_node(&view3, &el3);
        el3.1.start_time -= 500.0;
        View::<()>::rebuild(&view3, &view3, &mut ctx, &mut el3);
        assert_eq!(node3.get_constraints(&ctx).unwrap().width, Size::px(120.0));
        assert_eq!(
            ctx.effects.get(&node3).unwrap().background,
            crate::Background::Color(crate::rgb!(20, 30, 40))
        );
        assert!((ctx.effects.get(&node3).unwrap().transform.rotate - 45.0).abs() < 1e-4);

        View::<()>::teardown(&view3, &mut ctx, &mut el3);
        assert_eq!(ctx.style_layer_count(node3), 0);
    }
}
