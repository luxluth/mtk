//! Listeners for the wheel itself, before it scrolls anything.

use super::{EventResult, answer, answered_inside, forward_to_inner};
use crate::{
    Context,
    ui::{Event, View},
};
use std::{marker::PhantomData, rc::Rc};

/// The raw wheel or touchpad scroll delivered to [`ViewEventExt::on_wheel`](super::ViewEventExt::on_wheel)
/// listeners, before any scroll view turns it into an offset.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WheelContext {
    /// Horizontal displacement in logical pixels (a wheel's notch counts
    /// 20). Positive when the content should move right, as for
    /// [`Event::MouseWheel`].
    pub delta_x: f32,
    /// Vertical displacement in logical pixels (a wheel's notch counts 20).
    /// Positive when the content should move down: a scroll view subtracts
    /// it from its offset.
    pub delta_y: f32,
    /// `true` if the scroll comes from a touchpad (or its momentum), `false`
    /// for a notched wheel.
    pub is_touchpad: bool,
    /// The touchpad gesture's phase: `Started`, `Moved`, then `Ended` when
    /// the fingers lift. A wheel's notches come as `Moved`.
    pub phase: winit::event::TouchPhase,
    /// Active keyboard modifier state (Shift, Ctrl, Alt, Super).
    pub modifiers: winit::keyboard::ModifiersState,
}

/// A wrapper view that attaches a raw wheel listener to an inner view.
///
/// Created via [`ViewEventExt::on_wheel`](super::ViewEventExt::on_wheel).
pub struct WheelHandler<State, V, F> {
    pub(crate) inner: V,
    handler: Rc<F>,
    _marker: PhantomData<State>,
}

impl<State, V, F> WheelHandler<State, V, F> {
    pub(super) fn new(inner: V, handler: F) -> Self {
        Self {
            inner,
            handler: Rc::new(handler),
            _marker: PhantomData,
        }
    }
}

impl<State, V: View<State>, F> View<State> for WheelHandler<State, V, F>
where
    V::Message: 'static,
    F: Fn(&State, WheelContext) -> Option<V::Message> + 'static,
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
        let node = self.get_node(element);
        let Event::MouseWheel {
            delta_x,
            delta_y,
            is_touchpad,
            phase,
            hit_nodes,
        } = event
        else {
            return inner;
        };
        // A wheel listener deeper in the tree may have taken this scroll.
        let is_claimed = ctx.wheel_claimed_by.is_some_and(|n| n != node);
        if is_claimed || !hit_nodes.contains(&node) || answered_inside(&inner.1, node, ctx) {
            return inner;
        }

        let context = WheelContext {
            delta_x,
            delta_y,
            is_touchpad,
            phase,
            modifiers: ctx.modifiers,
        };
        match (self.handler)(state, context) {
            Some(msg) => {
                ctx.wheel_claimed_by = Some(node);
                answer(node, inner, (EventResult::Handled, Some(msg)), ctx)
            }
            None => inner,
        }
    }
}
