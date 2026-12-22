use std::marker::PhantomData;
use std::time::Instant;
use winit::keyboard::{Key, NamedKey};

use crate::animation::{Animatable, AnimatedValue, Curve};
use crate::colors::Color;
use crate::debugger::SourceLocation;
use crate::effects::BoxShadow;
use crate::style::{
    AlignItems, Edges, FlexDirection, JustifyContent, Size, Style, TextStyle, VerticalAlignment,
};
use crate::text_property::FontWeight;
use crate::ui::event::EventResult;
use crate::ui::{Event, View};
use crate::{AccessibleInfo, Background, Context, Node, clr, rgb, rgba};

/// Visual styling configuration for a [`Switch`] widget.
#[derive(Clone, Debug, PartialEq)]
pub struct SwitchStyle {
    pub on_bg: Background,
    pub off_bg: Background,
    pub disabled_bg: Background,
    pub knob_color: Color,
    pub label_style: Option<TextStyle>,
    pub gap: f32,
}

impl Default for SwitchStyle {
    fn default() -> Self {
        Self {
            on_bg: rgb!(59, 130, 246).into(),
            off_bg: rgb!(226, 232, 240).into(),
            disabled_bg: rgb!(203, 213, 225).into(),
            knob_color: clr!(white),
            label_style: None,
            gap: 10.0,
        }
    }
}

impl SwitchStyle {
    /// Creates a new `SwitchStyle` with default visual properties.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the background of the track when the switch is active (on).
    pub fn on_bg(mut self, bg: impl Into<Background>) -> Self {
        self.on_bg = bg.into();
        self
    }

    /// Sets the active (on) background of the track.
    pub fn active_color(mut self, bg: impl Into<Background>) -> Self {
        self.on_bg = bg.into();
        self
    }

    /// Sets the background of the track when the switch is inactive (off).
    pub fn off_bg(mut self, bg: impl Into<Background>) -> Self {
        self.off_bg = bg.into();
        self
    }

    /// Sets the inactive (off) background of the track.
    pub fn inactive_color(mut self, bg: impl Into<Background>) -> Self {
        self.off_bg = bg.into();
        self
    }

    /// Sets the background of the track when the switch is disabled.
    pub fn disabled_bg(mut self, bg: impl Into<Background>) -> Self {
        self.disabled_bg = bg.into();
        self
    }

    /// Sets the color of the sliding knob circle.
    pub fn knob_color(mut self, color: Color) -> Self {
        self.knob_color = color;
        self
    }

    /// Sets custom styling for the label text.
    pub fn label_style(mut self, style: TextStyle) -> Self {
        self.label_style = Some(style);
        self
    }

    /// Sets the text color of the label.
    pub fn label_color(mut self, color: Color) -> Self {
        let mut style = self.label_style.unwrap_or_default();
        style.color = color;
        self.label_style = Some(style);
        self
    }

    /// Sets the gap between the switch track and its label.
    pub fn gap(mut self, gap: f32) -> Self {
        self.gap = gap;
        self
    }
}

/// A smooth pill-shaped toggle switch widget with fluid animation and optional label.
pub struct Switch<Msg, F = fn(bool) -> Msg> {
    pub(crate) is_on: bool,
    pub(crate) label: Option<String>,
    pub(crate) on_toggle: Option<F>,
    pub(crate) disabled: bool,
    pub(crate) style: SwitchStyle,
    pub(crate) source_loc: Option<SourceLocation>,
    _marker: PhantomData<Msg>,
}

/// Creates a new `Switch` widget with the given boolean toggle state.
///
/// # Examples
/// ```no_run
/// # use mtk::*;
/// # use mtk::ui::*;
/// # use mtk::ui::widgets::*;
/// # #[derive(Clone, Debug)] enum AppMsg { SetNotifications(bool) }
/// # struct AppState { notifications_enabled: bool }
/// # fn _doc(state: &AppState) -> impl View<AppState, Message = AppMsg> {
/// switch(state.notifications_enabled)
///     .label("Notifications")
///     .active_color(rgb!(16, 185, 129))
///     .on_toggle(|on| AppMsg::SetNotifications(on))
/// # }
/// ```
#[track_caller]
pub fn switch<Msg>(is_on: bool) -> Switch<Msg, fn(bool) -> Msg> {
    Switch {
        is_on,
        label: None,
        on_toggle: None,
        disabled: false,
        style: SwitchStyle::default(),
        source_loc: Some(SourceLocation::here("Switch")),
        _marker: PhantomData,
    }
}

impl<Msg, F> Switch<Msg, F> {
    /// Sets a text label next to the switch.
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Sets the visual style configuration for the switch.
    pub fn style(mut self, style: SwitchStyle) -> Self {
        self.style = style;
        self
    }

    /// Sets the active (on) background color of the track.
    pub fn active_color(mut self, color: Color) -> Self {
        self.style = self.style.active_color(color);
        self
    }

    /// Sets the inactive (off) background color of the track.
    pub fn inactive_color(mut self, color: Color) -> Self {
        self.style = self.style.inactive_color(color);
        self
    }

    /// Sets the color of the sliding knob circle.
    pub fn knob_color(mut self, color: Color) -> Self {
        self.style = self.style.knob_color(color);
        self
    }

    /// Sets custom styling for the label text.
    pub fn label_style(mut self, style: TextStyle) -> Self {
        self.style = self.style.label_style(style);
        self
    }

    /// Sets the text color of the label.
    pub fn label_color(mut self, color: Color) -> Self {
        self.style = self.style.label_color(color);
        self
    }

    /// Sets the gap between the switch track and its label.
    pub fn gap(mut self, gap: f32) -> Self {
        self.style = self.style.gap(gap);
        self
    }

    /// Sets the callback invoked when the switch is toggled.
    pub fn on_toggle<NewF: Fn(bool) -> Msg>(self, on_toggle: NewF) -> Switch<Msg, NewF> {
        Switch {
            is_on: self.is_on,
            label: self.label,
            on_toggle: Some(on_toggle),
            disabled: self.disabled,
            style: self.style,
            source_loc: self.source_loc,
            _marker: PhantomData,
        }
    }

    /// Disables or enables the switch.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

pub struct SwitchElement {
    container_node: Node,
    track_node: Node,
    knob_node: Node,
    label_node: Option<Node>,
    is_pressed: bool,
    anim_progress: AnimatedValue<f32>,
    anim_start: Instant,
}

impl<State, Msg, F> View<State> for Switch<Msg, F>
where
    F: Fn(bool) -> Msg,
{
    type Element = SwitchElement;
    type Message = Msg;

    fn build(&self, ctx: &mut Context) -> Self::Element {
        let container_node = ctx.create_node();
        if let Some(loc) = self.source_loc {
            ctx.set_node_source(container_node, loc);
        }
        let track_node = ctx.create_node();
        let knob_node = ctx.create_node();

        Style::new()
            .flex_direction(FlexDirection::Row)
            .align_items(AlignItems::Center)
            .gap(self.style.gap)
            .apply_to_node(ctx, container_node);

        let initial_progress = if self.is_on { 1.0f32 } else { 0.0f32 };
        let anim_progress = AnimatedValue::new(initial_progress);
        let anim_start = Instant::now();

        let track_bg = if self.disabled {
            self.style.disabled_bg.clone()
        } else {
            Background::interpolate(
                &self.style.off_bg,
                &self.style.on_bg,
                initial_progress as f64,
            )
        };

        let initial_pad_left = 2.0 + initial_progress * 20.0;

        Style::new()
            .flex_direction(FlexDirection::Row)
            .width(Size::px(44.0))
            .height(Size::px(24.0))
            .corner_radius(12.0)
            .background(track_bg)
            .padding(Edges::symmetric(2.0, 2.0))
            .justify_content(JustifyContent::Start)
            .align_items(AlignItems::Center)
            .apply_to_node(ctx, track_node);

        track_node.update_constraints(ctx, |c| {
            c.padding.left = initial_pad_left.into();
        });

        Style::new()
            .width(Size::px(20.0))
            .height(Size::px(20.0))
            .corner_radius(10.0)
            .bg_color(self.style.knob_color)
            .box_shadow(
                BoxShadow::new(rgba!(0, 0, 0, 40))
                    .blur(4.0)
                    .offset(0.0, 1.0),
            )
            .apply_to_node(ctx, knob_node);

        track_node.append(ctx, knob_node);
        container_node.append(ctx, track_node);

        let label_node = if let Some(ref text_str) = self.label {
            let l_node = ctx.create_node();
            let mut text_style = self.style.label_style.clone().unwrap_or_else(|| TextStyle {
                font_size: crate::style::Length::Px(14.0),
                font_weight: FontWeight::MEDIUM,
                vertical_alignment: VerticalAlignment::Center,
                color: rgb!(15, 23, 42),
                ..Default::default()
            });
            if self.disabled {
                text_style.color = rgb!(148, 163, 184);
            }
            l_node.set_text_with_userdata(ctx, text_str, text_style);
            container_node.append(ctx, l_node);
            Some(l_node)
        } else {
            None
        };

        if !self.disabled {
            ctx.register_focusable(track_node);
        }

        let mut a11y_info = AccessibleInfo::new(accesskit::Role::Switch)
            .with_toggled(self.is_on)
            .with_disabled(self.disabled)
            .with_action(accesskit::Action::Click)
            .with_action(accesskit::Action::Focus);
        if let Some(ref l) = self.label {
            a11y_info = a11y_info.with_label(l);
        }
        ctx.set_accessible(track_node, a11y_info);
        ctx.set_accessible_part(container_node, track_node);

        SwitchElement {
            container_node,
            track_node,
            knob_node,
            label_node,
            is_pressed: false,
            anim_progress,
            anim_start,
        }
    }

    fn rebuild(&self, prev: &Self, ctx: &mut Context, element: &mut Self::Element) {
        if self.is_on != prev.is_on {
            let target = if self.is_on { 1.0f32 } else { 0.0f32 };
            let now = element.anim_start.elapsed().as_secs_f64() * 1000.0;
            element
                .anim_progress
                .set_target(target, now, 160.0, Curve::ease_out());
            ctx.request_frame();
        }

        if self.style.gap != prev.style.gap {
            element.container_node.update_constraints(ctx, |c| {
                c.set_gap(self.style.gap);
            });
        }

        if self.style.knob_color != prev.style.knob_color {
            element.knob_node.update_effects(ctx, |e| {
                e.background = self.style.knob_color.into();
            });
        }

        if self.disabled != prev.disabled || self.style != prev.style {
            let track_bg = if self.disabled {
                self.style.disabled_bg.clone()
            } else {
                Background::interpolate(
                    &self.style.off_bg,
                    &self.style.on_bg,
                    element.anim_progress.get() as f64,
                )
            };

            element.track_node.update_effects(ctx, |e| {
                e.background = track_bg;
            });
        }

        if (self.label != prev.label
            || self.style.label_style != prev.style.label_style
            || self.disabled != prev.disabled)
            && let (Some(l_node), Some(text_str)) = (element.label_node, &self.label)
        {
            let mut text_style = self.style.label_style.clone().unwrap_or_else(|| TextStyle {
                font_size: crate::style::Length::Px(14.0),
                font_weight: FontWeight::MEDIUM,
                vertical_alignment: VerticalAlignment::Center,
                color: rgb!(15, 23, 42),
                ..Default::default()
            });
            if self.disabled {
                text_style.color = rgb!(148, 163, 184);
            }
            l_node.set_text_with_userdata(ctx, text_str, text_style);
        }

        if self.is_on != prev.is_on || self.disabled != prev.disabled || self.label != prev.label {
            let mut a11y_info = AccessibleInfo::new(accesskit::Role::Switch)
                .with_toggled(self.is_on)
                .with_disabled(self.disabled)
                .with_action(accesskit::Action::Click)
                .with_action(accesskit::Action::Focus);
            if let Some(ref l) = self.label {
                a11y_info = a11y_info.with_label(l);
            }
            ctx.set_accessible(element.track_node, a11y_info);
        }
    }

    fn teardown(&self, ctx: &mut Context, element: &mut Self::Element) {
        ctx.remove_accessible(element.track_node);
        ctx.unregister_focusable(element.track_node);
        if let Some(l_node) = element.label_node {
            l_node.remove(ctx);
            ctx.destroy_node(l_node);
        }
        element.knob_node.remove(ctx);
        ctx.destroy_node(element.knob_node);
        element.track_node.remove(ctx);
        ctx.destroy_node(element.track_node);
        element.container_node.remove(ctx);
        ctx.destroy_node(element.container_node);
    }

    fn get_node(&self, element: &Self::Element) -> Node {
        element.container_node
    }

    fn handle_event(
        &self,
        element: &mut Self::Element,
        _state: &State,
        event: Event,
        ctx: &mut Context,
    ) -> (EventResult, Option<Self::Message>) {
        if let Event::Tick { .. } = event {
            let now = element.anim_start.elapsed().as_secs_f64() * 1000.0;
            if element.anim_progress.tick(now) || element.anim_progress.is_animating() {
                let progress = element.anim_progress.get();
                let pad_left = 2.0 + progress * 20.0;

                element.track_node.update_constraints(ctx, |c| {
                    c.padding.left = pad_left.into();
                });

                if !self.disabled {
                    let bg = Background::interpolate(
                        &self.style.off_bg,
                        &self.style.on_bg,
                        progress as f64,
                    );
                    element.track_node.update_effects(ctx, |e| {
                        e.background = bg;
                    });
                }

                ctx.request_frame();
                return (EventResult::Handled, None);
            }
        }

        if self.disabled {
            return (EventResult::Ignored, None);
        }

        match event {
            Event::MouseInput {
                pressed, hit_nodes, ..
            } => {
                let is_hit = hit_nodes.contains(&element.container_node)
                    || hit_nodes.contains(&element.track_node)
                    || hit_nodes.contains(&element.knob_node)
                    || element
                        .label_node
                        .map(|l| hit_nodes.contains(&l))
                        .unwrap_or(false);

                if is_hit && pressed {
                    element.is_pressed = true;
                    ctx.request_focus(element.track_node);
                    (EventResult::Handled, None)
                } else if !pressed && element.is_pressed {
                    element.is_pressed = false;
                    if is_hit {
                        let new_val = !self.is_on;
                        let msg = self.on_toggle.as_ref().map(|f| f(new_val));
                        (EventResult::Handled, msg)
                    } else {
                        (EventResult::Handled, None)
                    }
                } else {
                    (EventResult::Ignored, None)
                }
            }
            Event::KeyboardInput { event: k_event, .. } => {
                if Some(element.track_node) == ctx.focused_node() && k_event.state.is_pressed() {
                    match k_event.logical_key {
                        Key::Named(NamedKey::Enter) => {
                            let new_val = !self.is_on;
                            let msg = self.on_toggle.as_ref().map(|f| f(new_val));
                            (EventResult::Handled, msg)
                        }
                        Key::Character(ref s) if s == " " => {
                            let new_val = !self.is_on;
                            let msg = self.on_toggle.as_ref().map(|f| f(new_val));
                            (EventResult::Handled, msg)
                        }
                        _ => (EventResult::Ignored, None),
                    }
                } else {
                    (EventResult::Ignored, None)
                }
            }
            Event::Action { node, action, .. } => {
                if node == element.track_node || node == element.container_node {
                    match action {
                        accesskit::Action::Click => {
                            let new_val = !self.is_on;
                            let msg = self.on_toggle.as_ref().map(|f| f(new_val));
                            (EventResult::Handled, msg)
                        }
                        accesskit::Action::Focus => {
                            ctx.request_focus(element.track_node);
                            (EventResult::Handled, None)
                        }
                        _ => (EventResult::Ignored, None),
                    }
                } else {
                    (EventResult::Ignored, None)
                }
            }
            _ => (EventResult::Ignored, None),
        }
    }
}
