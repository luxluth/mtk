//! Listeners for a view's size.

use super::{EventResult, answer, forward_to_inner};
use crate::{
    Context,
    layout::Computed,
    ui::{Event, View},
};
use std::{marker::PhantomData, rc::Rc};

/// Persistent element state for a [`ResizeHandler`], tracking the last observed size so the
/// handler fires only when dimensions actually change.
pub struct ResizeElement<VEl> {
    pub(crate) inner_element: VEl,
    last_computed: Option<Computed>,
    pending_computed: Option<Computed>,
}

/// A wrapper view that fires a closure whenever the wrapped view's resolved layout dimensions change.
///
/// Created via [`ViewEventExt::on_resize`](super::ViewEventExt::on_resize).
pub struct ResizeHandler<State, V, F> {
    pub(crate) inner: V,
    handler: Rc<F>,
    _marker: PhantomData<State>,
}

impl<State, V, F> ResizeHandler<State, V, F> {
    pub(super) fn new(inner: V, handler: F) -> Self {
        Self {
            inner,
            handler: Rc::new(handler),
            _marker: PhantomData,
        }
    }
}

impl<State, V: View<State>, F> View<State> for ResizeHandler<State, V, F>
where
    V::Message: 'static,
    F: Fn(&State, Computed) -> Option<V::Message> + 'static,
{
    type Element = ResizeElement<V::Element>;
    type Message = V::Message;

    fn build(&self, ctx: &mut Context) -> Self::Element {
        ResizeElement {
            inner_element: self.inner.build(ctx),
            last_computed: None,
            pending_computed: None,
        }
    }

    forward_to_inner!(
        element.inner_element =>
        rebuild, rebuild_with_parent, teardown, get_node, recompose
    );

    fn on_layout(&self, element: &mut Self::Element, computed: Computed, ctx: &mut Context) {
        self.inner
            .on_layout(&mut element.inner_element, computed, ctx);

        let changed = match element.last_computed {
            Some(prev) => (prev.w - computed.w).abs() > 0.5 || (prev.h - computed.h).abs() > 0.5,
            None => true,
        };
        if changed {
            element.last_computed = Some(computed);
            element.pending_computed = Some(computed);
            ctx.request_frame();
        }
    }

    fn handle_event(
        &self,
        element: &mut Self::Element,
        state: &State,
        event: Event,
        ctx: &mut Context,
    ) -> (EventResult, Option<Self::Message>) {
        // A layout cannot answer with a message: the first tick after it does.
        let msg = match event {
            Event::Tick { .. } => element
                .pending_computed
                .take()
                .and_then(|computed| (self.handler)(state, computed)),
            _ => None,
        };
        let inner = self
            .inner
            .handle_event(&mut element.inner_element, state, event, ctx);
        if msg.is_none() {
            return inner;
        }
        let node = self.get_node(element);
        answer(node, inner, (EventResult::Handled, msg), ctx)
    }
}
