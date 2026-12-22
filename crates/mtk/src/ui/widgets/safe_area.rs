use crate::debugger::SourceLocation;
use crate::style::{Edges, Size, Style};
use crate::ui::event::EventResult;
use crate::ui::{Event, View};
use crate::{Background, Context, Node};

/// A container widget that insets its child by the window's safe area insets (e.g. status bar, camera notch, navigation bar).
pub struct SafeArea<Child> {
    pub(crate) child: Child,
    pub(crate) top: bool,
    pub(crate) bottom: bool,
    pub(crate) left: bool,
    pub(crate) right: bool,
    pub(crate) background: Option<Background>,
    pub(crate) source_loc: Option<SourceLocation>,
}

/// Creates a new `SafeArea` widget that insets its child based on the current window safe area.
#[track_caller]
pub fn safe_area<Child>(child: Child) -> SafeArea<Child> {
    SafeArea {
        child,
        top: true,
        bottom: true,
        left: true,
        right: true,
        background: None,
        source_loc: Some(SourceLocation::here("SafeArea")),
    }
}

impl<Child> SafeArea<Child> {
    /// Enable or disable safe area inset on the top edge (e.g. status bar, camera cutout).
    pub fn top(mut self, enabled: bool) -> Self {
        self.top = enabled;
        self
    }

    /// Enable or disable safe area inset on the bottom edge (e.g. navigation bar, home indicator).
    pub fn bottom(mut self, enabled: bool) -> Self {
        self.bottom = enabled;
        self
    }

    /// Enable or disable safe area inset on the left edge.
    pub fn left(mut self, enabled: bool) -> Self {
        self.left = enabled;
        self
    }

    /// Enable or disable safe area inset on the right edge.
    pub fn right(mut self, enabled: bool) -> Self {
        self.right = enabled;
        self
    }

    /// Sets the background of the safe area container, filling the entire window including the inset regions.
    pub fn background(mut self, bg: impl Into<Background>) -> Self {
        self.background = Some(bg.into());
        self
    }
}

impl<State, Child: View<State>> View<State> for SafeArea<Child> {
    type Element = (Node, Child::Element);
    type Message = Child::Message;

    fn build(&self, ctx: &mut Context) -> Self::Element {
        let parent = ctx.create_node();
        if let Some(loc) = self.source_loc {
            ctx.set_node_source(parent, loc);
        }

        let insets = ctx.safe_area;
        let padding = Edges {
            top: if self.top { insets.top } else { 0.0 },
            bottom: if self.bottom { insets.bottom } else { 0.0 },
            left: if self.left { insets.left } else { 0.0 },
            right: if self.right { insets.right } else { 0.0 },
        };

        let mut style = Style::new()
            .width(Size::percent(1.0))
            .height(Size::percent(1.0))
            .padding(padding);

        if let Some(bg) = &self.background {
            style = style.background(bg.clone());
        }

        style.apply_to_node(ctx, parent);

        let child_el = self.child.build(ctx);
        parent.append(ctx, self.child.get_node(&child_el));
        (parent, child_el)
    }

    fn rebuild(&self, prev: &Self, ctx: &mut Context, element: &mut Self::Element) {
        let insets = ctx.safe_area;
        let padding = Edges {
            top: if self.top { insets.top } else { 0.0 },
            bottom: if self.bottom { insets.bottom } else { 0.0 },
            left: if self.left { insets.left } else { 0.0 },
            right: if self.right { insets.right } else { 0.0 },
        };

        element.0.update_constraints(ctx, |c| {
            c.padding = padding.into();
        });

        if self.background != prev.background
            && let Some(bg) = &self.background
        {
            element.0.update_effects(ctx, |e| {
                e.background = bg.clone();
            });
        }

        self.child
            .rebuild_with_parent(&prev.child, ctx, &mut element.1, element.0, None);
    }

    fn teardown(&self, ctx: &mut Context, element: &mut Self::Element) {
        self.child.teardown(ctx, &mut element.1);
        element.0.remove(ctx);
        ctx.destroy_node(element.0);
    }

    fn get_node(&self, element: &Self::Element) -> Node {
        element.0
    }

    fn handle_event(
        &self,
        element: &mut Self::Element,
        state: &State,
        event: Event,
        ctx: &mut Context,
    ) -> (EventResult, Option<Self::Message>) {
        self.child.handle_event(&mut element.1, state, event, ctx)
    }

    fn on_layout(
        &self,
        element: &mut Self::Element,
        _computed: crate::layout::Computed,
        ctx: &mut Context,
    ) {
        // The child has a node of its own: hand it its own box.
        let child = self
            .child
            .get_node(&element.1)
            .get_computed(ctx)
            .unwrap_or_default();
        self.child.on_layout(&mut element.1, child, ctx);
    }

    fn recompose(
        &self,
        element: &mut Self::Element,
        ctx: &mut Context,
        _parent: Option<Node>,
        _next_sibling: Option<Node>,
    ) {
        self.child
            .recompose(&mut element.1, ctx, Some(element.0), None);
    }
}
