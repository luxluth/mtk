//! Listeners for drags: a press, and the pointer's moves until its release.

use super::{EventResult, answer, answered_inside, forward_to_inner};
use crate::{
    Context, CursorGrabPolicy,
    ui::{Event, View},
};
use std::{marker::PhantomData, rc::Rc};
use winit::{event::MouseButton, keyboard::ModifiersState};

/// Lifecycle phase of an active drag gesture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragPhase {
    /// Initial pointer press down starting the drag gesture.
    Start,
    /// Continuous pointer motion during drag.
    Move,
    /// Pointer button released terminating the drag gesture.
    End,
}

/// Contextual payload passed to drag event listeners.
#[derive(Clone, Debug)]
pub struct DragContext {
    /// The current lifecycle phase of the drag gesture.
    pub phase: DragPhase,
    /// The initial pointer position where the drag started.
    pub start_pos: (f32, f32),
    /// The current pointer position.
    pub current_pos: (f32, f32),
    /// Incremental delta (dx, dy) moved since the previous frame.
    pub delta: (f32, f32),
    /// Cumulative delta (dx, dy) moved since the drag started.
    pub total_delta: (f32, f32),
    /// Keyboard modifier keys active during this drag interaction.
    pub modifiers: ModifiersState,
}

/// A wrapper view that attaches a pointer-captured drag gesture to an inner view.
pub struct DragHandler<State, V, F> {
    pub(crate) inner: V,
    policy: CursorGrabPolicy,
    handler: Rc<F>,
    _marker: PhantomData<State>,
}

/// Persistent element state for [`DragHandler`].
pub struct DragElement<VEl> {
    pub(crate) inner_element: VEl,
    is_dragging: bool,
    start_pos: (f32, f32),
    last_pos: (f32, f32),
    total_delta: (f32, f32),
}

impl<VEl> DragElement<VEl> {
    /// Moves the drag by `delta`, to `pos`, and tells about it.
    fn advance(
        &mut self,
        phase: DragPhase,
        pos: (f32, f32),
        delta: (f32, f32),
        modifiers: ModifiersState,
    ) -> DragContext {
        self.last_pos = pos;
        self.total_delta.0 += delta.0;
        self.total_delta.1 += delta.1;
        DragContext {
            phase,
            start_pos: self.start_pos,
            current_pos: pos,
            delta,
            total_delta: self.total_delta,
            modifiers,
        }
    }

    /// How far `pos` is from where the drag was last.
    fn delta_to(&self, pos: (f32, f32)) -> (f32, f32) {
        (pos.0 - self.last_pos.0, pos.1 - self.last_pos.1)
    }
}

impl<State, V, F> DragHandler<State, V, F> {
    pub(super) fn new(inner: V, policy: CursorGrabPolicy, handler: F) -> Self {
        Self {
            inner,
            policy,
            handler: Rc::new(handler),
            _marker: PhantomData,
        }
    }
}

impl<State, V: View<State>, F> View<State> for DragHandler<State, V, F>
where
    V::Message: 'static,
    F: Fn(&State, DragContext) -> Option<V::Message> + 'static,
{
    type Element = DragElement<V::Element>;
    type Message = V::Message;

    fn build(&self, ctx: &mut Context) -> Self::Element {
        DragElement {
            inner_element: self.inner.build(ctx),
            is_dragging: false,
            start_pos: (0.0, 0.0),
            last_pos: (0.0, 0.0),
            total_delta: (0.0, 0.0),
        }
    }

    forward_to_inner!(
        element.inner_element =>
        rebuild, rebuild_with_parent, get_node, on_layout, recompose
    );

    fn teardown(&self, ctx: &mut Context, element: &mut Self::Element) {
        if element.is_dragging {
            element.is_dragging = false;
            ctx.release_pointer();
        }
        self.inner.teardown(ctx, &mut element.inner_element);
    }

    fn handle_event(
        &self,
        element: &mut Self::Element,
        state: &State,
        event: Event,
        ctx: &mut Context,
    ) -> (EventResult, Option<Self::Message>) {
        let node = self.get_node(element);
        let inner = self
            .inner
            .handle_event(&mut element.inner_element, state, event.clone(), ctx);

        // A drag goes on whatever the inner view answers.
        let is_of_drag = element.is_dragging
            && matches!(
                event,
                Event::CursorMoved { .. }
                    | Event::MouseInput {
                        button: MouseButton::Left,
                        pressed: false,
                        ..
                    }
            );
        if answered_inside(&inner.1, node, ctx) && !is_of_drag {
            return inner;
        }

        let context = match event {
            Event::MouseInput {
                button: MouseButton::Left,
                pressed: true,
                x,
                y,
                hit_nodes,
            } if hit_nodes.contains(&node) && !element.is_dragging => {
                element.is_dragging = true;
                element.start_pos = (x, y);
                element.total_delta = (0.0, 0.0);
                ctx.capture_pointer(node, self.policy);
                element.advance(DragPhase::Start, (x, y), (0.0, 0.0), ctx.modifiers)
            }
            Event::CursorMoved {
                x,
                y,
                delta_x,
                delta_y,
                ..
            } if element.is_dragging => {
                // A locked pointer stays where it is: only its motion tells.
                let delta = match self.policy {
                    CursorGrabPolicy::Locked => (delta_x, delta_y),
                    _ => element.delta_to((x, y)),
                };
                element.advance(DragPhase::Move, (x, y), delta, ctx.modifiers)
            }
            Event::MouseInput {
                button: MouseButton::Left,
                pressed: false,
                x,
                y,
                ..
            } if element.is_dragging => {
                element.is_dragging = false;
                ctx.release_pointer();
                let delta = element.delta_to((x, y));
                element.advance(DragPhase::End, (x, y), delta, ctx.modifiers)
            }
            _ => return inner,
        };
        let msg = (self.handler)(state, context);
        answer(node, inner, (EventResult::Handled, msg), ctx)
    }
}
