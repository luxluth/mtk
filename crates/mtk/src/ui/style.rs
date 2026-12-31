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
    /// What the node was when the style was last applied to it, for this state.
    applied: Option<Applied>,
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

/// See [`StyledViewState::applied`].
#[derive(Clone, Copy, PartialEq)]
struct Applied {
    node: Node,
    /// See [`LayoutEngine::style_writes`](crate::layout::LayoutEngine::style_writes).
    writes: u32,
    suppressed: bool,
}

impl Applied {
    fn now(ctx: &Context, node: Node) -> Self {
        Self {
            node,
            writes: ctx.layout.style_writes(node.0),
            suppressed: ctx.morph_suppressed_nodes.contains(&node),
        }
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
            applied: None,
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
        Self::apply_scrollbar(ctx, node, style);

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

        // Applied here for a view that has no focus.
        if !view_state.is_focused {
            view_state.applied = Some(Applied::now(ctx, node));
        }

        (child_el, view_state)
    }

    fn rebuild(&self, prev: &Self, ctx: &mut Context, element: &mut Self::Element) {
        self.inner.rebuild(&prev.inner, ctx, &mut element.0);
        let node = self.inner.get_node(&element.0);
        if self.style != prev.style || !Self::still_applied(ctx, &element.1, node) {
            element.1.is_focused = Some(node) == ctx.focused_node();
            element.1.is_animating = self.apply_style(ctx, &mut element.1, node);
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
        if self.style != prev.style || !Self::still_applied(ctx, &element.1, node) {
            element.1.is_focused = Some(node) == ctx.focused_node();
            element.1.is_animating = self.apply_style(ctx, &mut element.1, node);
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
        if !Self::still_applied(ctx, &element.1, node) {
            element.1.is_focused = Some(node) == ctx.focused_node();
            element.1.is_animating = self.apply_style(ctx, &mut element.1, node);
        }
    }
}

impl<V> StyledView<V> {
    /// Whether `node` still looks as the style last made it, so that applying
    /// the same style again would change nothing.
    fn still_applied(ctx: &Context, view_state: &StyledViewState, node: Node) -> bool {
        !view_state.is_animating
            && view_state.is_focused == (Some(node) == ctx.focused_node())
            && view_state.applied == Some(Applied::now(ctx, node))
            // Among several, each is applied over the others.
            && ctx.style_layer_count(node) == 1
    }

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

    fn apply_scrollbar(ctx: &mut Context, node: Node, style: &Style) {
        if let Some(sb) = &style.scrollbar {
            node.set_scrollbar_style(ctx, (**sb).clone());
            node.update_constraints(ctx, |c| {
                c.scrollbar_visible = sb.visibility != ScrollbarVisibility::Never;
            });
        }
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

        Self::apply_scrollbar(ctx, node, active_style);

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
        view_state.applied = Some(Applied::now(ctx, node));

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
mod tests;
