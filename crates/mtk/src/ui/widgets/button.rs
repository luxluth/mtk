use std::marker::PhantomData;
use winit::keyboard::{Key, NamedKey};

use crate::animation::Curve;
use crate::debugger::SourceLocation;
use crate::style::{Edges, Style, TextStyle, VerticalAlignment};
use crate::text_property::{Alignment, FontWeight};
use crate::ui::event::EventResult;
use crate::ui::{Event, View};
use crate::{AccessibleInfo, Context, Node, rgb};

/// A clickable button widget with built-in hover, focus, and press feedback.
pub struct Button<Msg> {
    pub(crate) label: String,
    pub(crate) on_click: Option<Msg>,
    pub(crate) disabled: bool,
    pub(crate) custom_style: Option<Style>,
    pub(crate) source_loc: Option<SourceLocation>,
    _marker: PhantomData<Msg>,
}

/// Creates a new `Button` widget with the provided text label.
///
/// # Examples
/// ```no_run
/// # use mtk::*;
/// # use mtk::ui::*;
/// # use mtk::ui::widgets::*;
/// # #[derive(Clone, Debug)] enum AppMsg { SubmitForm }
/// # fn _doc() -> impl View<(), Message = AppMsg> {
/// button("Submit").on_click(AppMsg::SubmitForm)
/// # }
/// ```
#[track_caller]
pub fn button<S: ToString, Msg>(label: S) -> Button<Msg> {
    Button {
        label: label.to_string(),
        on_click: None,
        disabled: false,
        custom_style: None,
        source_loc: Some(SourceLocation::here("Button")),
        _marker: PhantomData,
    }
}

impl<Msg: Clone> Button<Msg> {
    /// Sets the message to emit when the button is clicked.
    pub fn on_click(mut self, msg: Msg) -> Self {
        self.on_click = Some(msg);
        self
    }

    /// Disables or enables the button. Disabled buttons ignore click events and render with reduced opacity.
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Applies custom styling to the button container.
    pub fn style(mut self, style: Style) -> Self {
        self.custom_style = Some(style);
        self
    }

    /// Sets a custom background color or gradient for the button.
    pub fn background(mut self, bg: impl Into<crate::colors::Background>) -> Self {
        let mut st = self.custom_style.unwrap_or_default();
        st = st.background(bg);
        self.custom_style = Some(st);
        self
    }

    /// Sets the button to a secondary light/neutral style.
    pub fn secondary(mut self) -> Self {
        self.custom_style = Some(
            Style::new()
                .corner_radius(6.0)
                .bg_color(rgb!(241, 245, 249))
                .border(1.0, rgb!(203, 213, 225))
                .on_hover(|s| s.bg_color(rgb!(226, 232, 240)))
                .set_text_style(TextStyle {
                    color: rgb!(51, 65, 85),
                    font_size: crate::style::Length::Px(14.0),
                    font_weight: FontWeight::MEDIUM,
                    ..Default::default()
                }),
        );
        self
    }

    /// Sets the button to a danger red style.
    pub fn danger(mut self) -> Self {
        self.custom_style = Some(
            Style::new()
                .corner_radius(6.0)
                .bg_color(rgb!(239, 68, 68))
                .on_hover(|s| s.bg_color(rgb!(220, 38, 38)))
                .set_text_style(TextStyle {
                    color: rgb!(255, 255, 255),
                    font_size: crate::style::Length::Px(14.0),
                    font_weight: FontWeight::SEMI_BOLD,
                    ..Default::default()
                }),
        );
        self
    }
}

pub struct ButtonElement {
    node: Node,
    is_pressed: bool,
    is_hovered: bool,
}

impl<State, Msg: Clone> View<State> for Button<Msg> {
    type Element = ButtonElement;
    type Message = Msg;

    fn build(&self, ctx: &mut Context) -> Self::Element {
        let node = ctx.create_node();
        if let Some(loc) = self.source_loc {
            ctx.set_node_source(node, loc);
        }

        let default_text_style = TextStyle {
            font_size: crate::style::Length::Px(14.0),
            font_weight: FontWeight::SEMI_BOLD,
            alignment: Alignment::Center,
            vertical_alignment: VerticalAlignment::Center,
            color: if self.disabled {
                rgb!(148, 163, 184)
            } else {
                rgb!(255, 255, 255)
            },
            wrap: false,
            ..Default::default()
        };

        let default_style = Style::new()
            .padding(Edges::symmetric(16.0, 8.0))
            .corner_radius(6.0)
            .bg_color(if self.disabled {
                rgb!(226, 232, 240)
            } else {
                rgb!(59, 130, 246)
            })
            .border(
                1.0,
                if self.disabled {
                    rgb!(203, 213, 225)
                } else {
                    rgb!(37, 99, 235)
                },
            )
            .set_text_style(default_text_style)
            .transition_all(100.0, Curve::ease_out());

        let final_style = if let Some(custom) = &self.custom_style {
            default_style.merge(custom.clone())
        } else {
            default_style
        };

        final_style.apply_to_node(ctx, node);
        node.set_text_with_userdata(ctx, &self.label, final_style.base_text_style.clone());

        if !self.disabled {
            ctx.register_focusable(node);
        }

        ctx.set_accessible(
            node,
            AccessibleInfo::new(accesskit::Role::Button)
                .with_label(&self.label)
                .with_disabled(self.disabled)
                .with_action(accesskit::Action::Click)
                .with_action(accesskit::Action::Focus),
        );

        ButtonElement {
            node,
            is_pressed: false,
            is_hovered: false,
        }
    }

    fn rebuild(&self, prev: &Self, ctx: &mut Context, element: &mut Self::Element) {
        if self.disabled != prev.disabled || self.custom_style != prev.custom_style {
            let default_text_style = TextStyle {
                font_size: crate::style::Length::Px(14.0),
                font_weight: FontWeight::SEMI_BOLD,
                alignment: Alignment::Center,
                vertical_alignment: VerticalAlignment::Center,
                color: if self.disabled {
                    rgb!(148, 163, 184)
                } else {
                    rgb!(255, 255, 255)
                },
                wrap: false,
                ..Default::default()
            };

            let default_style = Style::new()
                .padding(Edges::symmetric(16.0, 8.0))
                .corner_radius(6.0)
                .bg_color(if self.disabled {
                    rgb!(226, 232, 240)
                } else {
                    rgb!(59, 130, 246)
                })
                .border(
                    1.0,
                    if self.disabled {
                        rgb!(203, 213, 225)
                    } else {
                        rgb!(37, 99, 235)
                    },
                )
                .set_text_style(default_text_style)
                .transition_all(100.0, Curve::ease_out());

            let final_style = if let Some(custom) = &self.custom_style {
                default_style.merge(custom.clone())
            } else {
                default_style
            };

            final_style.apply_to_node(ctx, element.node);
            element.node.set_text_with_userdata(
                ctx,
                &self.label,
                final_style.base_text_style.clone(),
            );
        } else if self.label != prev.label {
            if let Some(info) = element.node.get_text_userdata::<TextStyle>(ctx).cloned() {
                element.node.set_text_with_userdata(ctx, &self.label, info);
            } else {
                element.node.set_text(ctx, &self.label);
            }
        }

        if self.label != prev.label || self.disabled != prev.disabled {
            ctx.set_accessible(
                element.node,
                AccessibleInfo::new(accesskit::Role::Button)
                    .with_label(&self.label)
                    .with_disabled(self.disabled)
                    .with_action(accesskit::Action::Click)
                    .with_action(accesskit::Action::Focus),
            );
        }
    }

    fn teardown(&self, ctx: &mut Context, element: &mut Self::Element) {
        ctx.remove_accessible(element.node);
        ctx.unregister_focusable(element.node);
        element.node.remove(ctx);
        ctx.destroy_node(element.node);
    }

    fn get_node(&self, element: &Self::Element) -> Node {
        element.node
    }

    fn handle_event(
        &self,
        element: &mut Self::Element,
        _state: &State,
        event: Event,
        ctx: &mut Context,
    ) -> (EventResult, Option<Self::Message>) {
        if self.disabled {
            return (EventResult::Ignored, None);
        }

        match event {
            Event::CursorMoved { hit_nodes, .. } => {
                let is_hit = hit_nodes.contains(&element.node);
                if is_hit != element.is_hovered {
                    element.is_hovered = is_hit;
                    let default_bg = if element.is_hovered {
                        rgb!(37, 99, 235)
                    } else {
                        rgb!(59, 130, 246)
                    }
                    .into();
                    element.node.update_effects(ctx, |e| {
                        if let Some(custom) = &self.custom_style {
                            if let Some(hover) = custom.hover() {
                                if element.is_hovered {
                                    if hover.flags.contains(crate::style::StyleFlags::BG_COLOR) {
                                        e.background = hover.base_effects.background.clone();
                                    }
                                } else if custom.flags.contains(crate::style::StyleFlags::BG_COLOR)
                                {
                                    e.background = custom.base_effects.background.clone();
                                }
                            }
                        } else {
                            e.background = default_bg;
                        }
                    });
                    ctx.request_frame();
                }
                (EventResult::Ignored, None)
            }
            Event::MouseInput {
                pressed, hit_nodes, ..
            } => {
                let is_hit = hit_nodes.contains(&element.node);
                if is_hit && pressed {
                    element.is_pressed = true;
                    ctx.request_focus(element.node);
                    element.node.update_effects(ctx, |e| {
                        e.transform.scale = [0.96; 2];
                    });
                    ctx.request_frame();
                    (EventResult::Handled, None)
                } else if !pressed && element.is_pressed {
                    element.is_pressed = false;
                    element.node.update_effects(ctx, |e| {
                        e.transform.scale = [1.0; 2];
                    });
                    ctx.request_frame();
                    if is_hit {
                        (EventResult::Handled, self.on_click.clone())
                    } else {
                        (EventResult::Handled, None)
                    }
                } else {
                    (EventResult::Ignored, None)
                }
            }
            Event::KeyboardInput { event: k_event, .. } => {
                if Some(element.node) == ctx.focused_node() && k_event.state.is_pressed() {
                    match k_event.logical_key {
                        Key::Named(NamedKey::Enter) => {
                            (EventResult::Handled, self.on_click.clone())
                        }
                        Key::Character(ref s) if s == " " => {
                            (EventResult::Handled, self.on_click.clone())
                        }
                        _ => (EventResult::Ignored, None),
                    }
                } else {
                    (EventResult::Ignored, None)
                }
            }
            Event::Action { node, action, .. } => {
                if node == element.node {
                    match action {
                        accesskit::Action::Click => (EventResult::Handled, self.on_click.clone()),
                        accesskit::Action::Focus => {
                            ctx.request_focus(element.node);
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
