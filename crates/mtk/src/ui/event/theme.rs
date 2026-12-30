//! Listeners for the system's light and dark modes.

use super::{EventResult, answer, forward_to_inner};
use crate::{
    Context,
    ui::{Event, View},
};
use std::{marker::PhantomData, rc::Rc};

/// A wrapper view that attaches an OS theme change listener to an inner view.
pub struct ThemeHandler<State, V, F> {
    pub(crate) inner: V,
    handler: Rc<F>,
    _marker: PhantomData<State>,
}

impl<State, V, F> ThemeHandler<State, V, F> {
    pub(super) fn new(inner: V, handler: F) -> Self {
        Self {
            inner,
            handler: Rc::new(handler),
            _marker: PhantomData,
        }
    }
}

impl<State, V: View<State>, F> View<State> for ThemeHandler<State, V, F>
where
    V::Message: 'static,
    F: Fn(&State, Option<::winit::window::Theme>) -> Option<V::Message> + 'static,
{
    type Element = V::Element;
    type Message = V::Message;

    forward_to_inner!(
        element =>
        build, rebuild, rebuild_with_parent, teardown, get_node, on_layout, recompose
    );

    fn handle_event(
        &self,
        element: &mut Self::Element,
        state: &State,
        event: Event,
        ctx: &mut Context,
    ) -> (EventResult, Option<Self::Message>) {
        let inner = self.inner.handle_event(element, state, event.clone(), ctx);
        if let Event::ThemeChanged(theme) = event
            && let Some(msg) = (self.handler)(state, theme)
        {
            let node = self.get_node(element);
            return answer(node, inner, (EventResult::Handled, Some(msg)), ctx);
        }
        inner
    }
}
