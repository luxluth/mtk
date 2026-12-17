use std::marker::PhantomData;

use crate::colors::Color;
use crate::debugger::SourceLocation;
use crate::style::{AlignItems, Edges, JustifyContent, Style, TextStyle};
use crate::text_property::FontWeight;
use crate::ui::event::EventResult;
use crate::ui::{Event, View};
use crate::{Background, Context, Node, rgb};

/// A compact status indicator or pill badge.
pub struct Badge<Msg> {
    pub(crate) text: String,
    pub(crate) background: Background,
    pub(crate) text_color: Color,
    pub(crate) source_loc: Option<SourceLocation>,
    _marker: PhantomData<Msg>,
}

/// Creates a new `Badge` with the given text.
///
/// # Examples
/// ```no_run
/// # use mtk::*;
/// # use mtk::ui::*;
/// # use mtk::ui::widgets::*;
/// # fn _doc() -> impl View<(), Message = ()> {
/// badge("Active").success()
/// # }
/// ```
#[track_caller]
pub fn badge<Msg>(text: impl Into<String>) -> Badge<Msg> {
    Badge {
        text: text.into(),
        background: rgb!(241, 245, 249).into(),
        text_color: rgb!(71, 85, 105),
        source_loc: Some(SourceLocation::here("Badge")),
        _marker: PhantomData,
    }
}

impl<Msg> Badge<Msg> {
    /// Sets the badge to a success green appearance.
    pub fn success(mut self) -> Self {
        self.background = rgb!(220, 252, 231).into();
        self.text_color = rgb!(22, 101, 52);
        self
    }

    /// Sets the badge to a warning yellow/orange appearance.
    pub fn warning(mut self) -> Self {
        self.background = rgb!(254, 243, 199).into();
        self.text_color = rgb!(146, 64, 14);
        self
    }

    /// Sets the badge to an error red appearance.
    pub fn error(mut self) -> Self {
        self.background = rgb!(254, 226, 226).into();
        self.text_color = rgb!(153, 27, 27);
        self
    }

    /// Sets the badge to an informative blue appearance.
    pub fn info(mut self) -> Self {
        self.background = rgb!(219, 234, 254).into();
        self.text_color = rgb!(30, 64, 175);
        self
    }

    /// Sets custom background and text colors.
    pub fn custom(mut self, bg: impl Into<Background>, text: Color) -> Self {
        self.background = bg.into();
        self.text_color = text;
        self
    }
}

pub struct BadgeElement {
    node: Node,
}

impl<State, Msg> View<State> for Badge<Msg> {
    type Element = BadgeElement;
    type Message = Msg;

    fn build(&self, ctx: &mut Context) -> Self::Element {
        let node = ctx.create_node();
        if let Some(loc) = self.source_loc {
            ctx.set_node_source(node, loc);
        }

        node.set_text_with_userdata(
            ctx,
            &self.text,
            TextStyle {
                font_size: crate::style::Length::Px(11.0),
                font_weight: FontWeight::SEMI_BOLD,
                color: self.text_color,
                wrap: false,
                ..Default::default()
            },
        );

        Style::new()
            .padding(Edges::symmetric(8.0, 3.0))
            .corner_radius(12.0)
            .background(self.background.clone())
            .align_items(AlignItems::Center)
            .justify_content(JustifyContent::Center)
            .apply_to_node(ctx, node);

        BadgeElement { node }
    }

    fn rebuild(&self, prev: &Self, ctx: &mut Context, element: &mut Self::Element) {
        if self.text != prev.text || self.text_color != prev.text_color {
            element.node.set_text_with_userdata(
                ctx,
                &self.text,
                TextStyle {
                    font_size: crate::style::Length::Px(11.0),
                    font_weight: FontWeight::SEMI_BOLD,
                    color: self.text_color,
                    wrap: false,
                    ..Default::default()
                },
            );
        }
        if self.background != prev.background {
            element.node.update_effects(ctx, |e| {
                e.background = self.background.clone();
            });
        }
    }

    fn teardown(&self, ctx: &mut Context, element: &mut Self::Element) {
        element.node.remove(ctx);
        ctx.destroy_node(element.node);
    }

    fn get_node(&self, element: &Self::Element) -> Node {
        element.node
    }

    fn handle_event(
        &self,
        _element: &mut Self::Element,
        _state: &State,
        _event: Event,
        _ctx: &mut Context,
    ) -> (EventResult, Option<Self::Message>) {
        (EventResult::Ignored, None)
    }
}

/// An interactive tag chip widget with an optional delete action.
pub struct Chip<Msg, F = fn() -> Msg> {
    pub(crate) label: String,
    pub(crate) on_delete: Option<F>,
    pub(crate) background: Background,
    pub(crate) text_color: Color,
    pub(crate) source_loc: Option<SourceLocation>,
    _marker: std::marker::PhantomData<Msg>,
}

/// Creates a new interactive `Chip` tag widget.
#[track_caller]
pub fn chip<Msg>(label: impl Into<String>) -> Chip<Msg, fn() -> Msg> {
    Chip {
        label: label.into(),
        on_delete: None,
        background: rgb!(241, 245, 249).into(),
        text_color: rgb!(30, 41, 59),
        source_loc: Some(SourceLocation::here("Chip")),
        _marker: std::marker::PhantomData,
    }
}

impl<Msg, F> Chip<Msg, F> {
    /// Sets the callback to emit when the user clicks the delete button.
    pub fn on_delete<NewF: Fn() -> Msg>(self, on_delete: NewF) -> Chip<Msg, NewF> {
        Chip {
            label: self.label,
            on_delete: Some(on_delete),
            background: self.background,
            text_color: self.text_color,
            source_loc: self.source_loc,
            _marker: std::marker::PhantomData,
        }
    }

    /// Sets custom background color.
    pub fn background(mut self, bg: impl Into<Background>) -> Self {
        self.background = bg.into();
        self
    }

    /// Sets custom text color.
    pub fn text_color(mut self, color: Color) -> Self {
        self.text_color = color;
        self
    }
}

/// Draws the chip's delete cross as the internal close icon. A "✕" text
/// glyph is missing from most UI fonts, and finding a fallback font for it
/// cost tens of milliseconds on first use.
fn set_close_icon(ctx: &mut Context, node: Node, color: Color) {
    if let Ok(data) = crate::image::SvgData::from_str_with_color(super::csd::CLOSE_ICON_SVG, color)
    {
        ctx.svgs
            .borrow_mut()
            .insert(node, (data, crate::image::ObjectFit::Contain));
        node.set_dirty(ctx);
    }
}

pub struct ChipElement {
    pub(crate) container_node: Node,
    pub(crate) label_node: Node,
    pub(crate) delete_node: Option<Node>,
}

impl<State, Msg, F> View<State> for Chip<Msg, F>
where
    F: Fn() -> Msg,
{
    type Element = ChipElement;
    type Message = Msg;

    fn build(&self, ctx: &mut Context) -> Self::Element {
        let container_node = ctx.create_node();
        if let Some(loc) = self.source_loc {
            ctx.set_node_source(container_node, loc);
        }
        let label_node = ctx.create_node();

        label_node.set_text_with_userdata(
            ctx,
            &self.label,
            TextStyle {
                font_size: crate::style::Length::Px(13.0),
                font_weight: FontWeight::MEDIUM,
                color: self.text_color,
                wrap: false,
                ..Default::default()
            },
        );

        Style::new()
            .flex_direction(crate::style::FlexDirection::Row)
            .align_items(AlignItems::Center)
            .padding(Edges::symmetric(10.0, 5.0))
            .gap(6.0)
            .corner_radius(14.0)
            .background(self.background.clone())
            .border(1.0, rgb!(203, 213, 225))
            .apply_to_node(ctx, container_node);

        container_node.append(ctx, label_node);

        let delete_node = if self.on_delete.is_some() {
            let del_node = ctx.create_node();
            del_node.update_constraints(ctx, |c| {
                c.width = crate::style::Size::px(10.0);
                c.height = crate::style::Size::px(10.0);
            });
            set_close_icon(ctx, del_node, self.text_color);
            container_node.append(ctx, del_node);
            Some(del_node)
        } else {
            None
        };

        ChipElement {
            container_node,
            label_node,
            delete_node,
        }
    }

    fn rebuild(&self, prev: &Self, ctx: &mut Context, element: &mut Self::Element) {
        if self.label != prev.label || self.text_color != prev.text_color {
            element.label_node.set_text_with_userdata(
                ctx,
                &self.label,
                TextStyle {
                    font_size: crate::style::Length::Px(13.0),
                    font_weight: FontWeight::MEDIUM,
                    color: self.text_color,
                    wrap: false,
                    ..Default::default()
                },
            );
            if let Some(del) = element.delete_node
                && self.text_color != prev.text_color
            {
                set_close_icon(ctx, del, self.text_color);
            }
        }
        if self.background != prev.background {
            element.container_node.update_effects(ctx, |e| {
                e.background = self.background.clone();
            });
        }
    }

    fn teardown(&self, ctx: &mut Context, element: &mut Self::Element) {
        if let Some(del) = element.delete_node {
            ctx.svgs.borrow_mut().remove(&del);
            del.remove(ctx);
            ctx.destroy_node(del);
        }
        element.label_node.remove(ctx);
        ctx.destroy_node(element.label_node);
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
        _ctx: &mut Context,
    ) -> (EventResult, Option<Self::Message>) {
        if let Event::MouseInput {
            pressed: true,
            hit_nodes,
            ..
        } = event
            && let Some(del_node) = element.delete_node
            && hit_nodes.contains(&del_node)
            && let Some(ref on_del) = self.on_delete
        {
            return (EventResult::Handled, Some(on_del()));
        }

        (EventResult::Ignored, None)
    }
}
