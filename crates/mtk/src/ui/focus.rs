//! Focus management wrappers and declarative focus extension traits.
//!
//! Provides [`FocusableExt`] and [`Focusable`] for enabling keyboard and click focus
//! on arbitrary views and container layouts.

use crate::{
    Context, Node,
    ui::{Event, EventResult, View},
};

/// Extension trait for making any view focusable via Tab navigation and mouse clicks.
pub trait FocusableExt: Sized {
    /// Registers this view as a focusable element that gains focus on mouse click and Tab navigation.
    fn focusable(self) -> Focusable<Self> {
        Focusable { inner: self }
    }
}

impl<V> FocusableExt for V {}

/// A wrapper view that registers an underlying node as focusable and requests focus on click.
pub struct Focusable<V> {
    pub(crate) inner: V,
}

/// Makes `node` focusable in place of `old_node`, which it replaced.
fn follow_node(ctx: &mut Context, old_node: Node, node: Node) {
    if node != old_node {
        ctx.unregister_focusable(old_node);
        ctx.register_focusable(node);
    }
}

impl<State, V: View<State>> View<State> for Focusable<V> {
    type Element = V::Element;
    type Message = V::Message;

    fn build(&self, ctx: &mut Context) -> Self::Element {
        let element = self.inner.build(ctx);
        let node = self.inner.get_node(&element);
        ctx.register_focusable(node);
        element
    }

    fn rebuild(&self, prev: &Self, ctx: &mut Context, element: &mut Self::Element) {
        let old_node = prev.inner.get_node(element);
        self.inner.rebuild(&prev.inner, ctx, element);
        follow_node(ctx, old_node, self.inner.get_node(element));
    }

    fn rebuild_with_parent(
        &self,
        prev: &Self,
        ctx: &mut Context,
        element: &mut Self::Element,
        parent: Node,
        next_sibling: Option<Node>,
    ) {
        let old_node = prev.inner.get_node(element);
        self.inner
            .rebuild_with_parent(&prev.inner, ctx, element, parent, next_sibling);
        follow_node(ctx, old_node, self.inner.get_node(element));
    }

    fn teardown(&self, ctx: &mut Context, element: &mut Self::Element) {
        let node = self.inner.get_node(element);
        ctx.unregister_focusable(node);
        self.inner.teardown(ctx, element);
    }

    fn get_node(&self, element: &Self::Element) -> Node {
        self.inner.get_node(element)
    }

    fn handle_event(
        &self,
        element: &mut Self::Element,
        state: &State,
        event: Event,
        ctx: &mut Context,
    ) -> (EventResult, Option<Self::Message>) {
        let node = self.inner.get_node(element);
        let (inner_res, inner_msg) = self.inner.handle_event(element, state, event.clone(), ctx);
        if inner_msg.is_some() {
            return (inner_res, inner_msg);
        }

        let mut handled = EventResult::Ignored;

        if let Event::MouseInput {
            button: winit::event::MouseButton::Left,
            pressed: true,
            hit_nodes,
            ..
        } = &event
            && hit_nodes.contains(&node)
        {
            ctx.request_focus(node);
            handled = EventResult::Handled;
        }

        (handled.or(inner_res), inner_msg)
    }

    fn on_layout(
        &self,
        element: &mut Self::Element,
        computed: crate::layout::Computed,
        ctx: &mut Context,
    ) {
        self.inner.on_layout(element, computed, ctx);
    }

    fn recompose(
        &self,
        element: &mut Self::Element,
        ctx: &mut Context,
        parent: Option<Node>,
        next_sibling: Option<Node>,
    ) {
        let old_node = self.inner.get_node(element);
        self.inner.recompose(element, ctx, parent, next_sibling);
        follow_node(ctx, old_node, self.inner.get_node(element));
    }
}

#[cfg(test)]
mod tests;
