//! Listeners for the mouse's buttons.

use super::{EventResult, answer, answered_inside, forward_to_inner};
use crate::{
    Context, Node,
    ui::{Event, View},
};
use std::{marker::PhantomData, rc::Rc};
use winit::{event::MouseButton, keyboard::ModifiersState};

/// Contextual mouse event payload delivered to mouse click and button interaction listeners.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MouseEventContext {
    /// The mouse button involved in this interaction.
    pub button: MouseButton,
    /// Absolute horizontal pixel position of the cursor in window coordinates.
    pub x: f32,
    /// Absolute vertical pixel position of the cursor in window coordinates.
    pub y: f32,
    /// Active keyboard modifier state (Shift, Ctrl, Alt, Super).
    pub modifiers: ModifiersState,
    /// The press's place in a series of quick presses at the same place: 1
    /// for a single click, 2 for a double click, and so on
    /// ([`Context::click_count`]).
    pub click_count: u32,
}

impl MouseEventContext {
    /// Returns true if the interaction was triggered by the primary (left) mouse button.
    #[inline]
    pub fn is_left(&self) -> bool {
        self.button == MouseButton::Left
    }

    /// Returns true if the interaction was triggered by the secondary (right) mouse button.
    #[inline]
    pub fn is_right(&self) -> bool {
        self.button == MouseButton::Right
    }

    /// Returns true if the interaction was triggered by the tertiary (middle) mouse button.
    #[inline]
    pub fn is_middle(&self) -> bool {
        self.button == MouseButton::Middle
    }

    /// Returns the absolute cursor position as `(x, y)`.
    #[inline]
    pub fn pos(&self) -> (f32, f32) {
        (self.x, self.y)
    }

    /// Returns true if the Shift modifier key was pressed during the event.
    #[inline]
    pub fn shift(&self) -> bool {
        self.modifiers.shift_key()
    }

    /// Returns true if the Control modifier key was pressed during the event.
    #[inline]
    pub fn control(&self) -> bool {
        self.modifiers.control_key()
    }

    /// Returns true if the Alt modifier key was pressed during the event.
    #[inline]
    pub fn alt(&self) -> bool {
        self.modifiers.alt_key()
    }

    /// Returns true if the Super / Command / Windows modifier key was pressed during the event.
    #[inline]
    pub fn super_key(&self) -> bool {
        self.modifiers.meta_key()
    }
}

/// Interaction kind filter for mouse events with context.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MouseActionKind {
    /// Primary (left) button click.
    Click,
    /// Secondary (right) button click.
    RightClick,
    /// Tertiary (middle) button click.
    MiddleClick,
    /// Any mouse button click.
    ClickAny,
    /// Primary (left) button double click, on the release of its second press.
    DoubleClick,
    /// Any mouse button pressed down.
    Down,
    /// Any mouse button released.
    Up,
}

impl MouseActionKind {
    /// Whether `button` can do it.
    fn is_by(self, button: MouseButton) -> bool {
        match self {
            Self::Click | Self::DoubleClick => button == MouseButton::Left,
            Self::RightClick => button == MouseButton::Right,
            Self::MiddleClick => button == MouseButton::Middle,
            Self::ClickAny | Self::Down | Self::Up => true,
        }
    }
}

/// The mouse buttons pressed on a view that are still down: a click is a
/// release of one of them.
#[derive(Default)]
pub(super) struct HeldButtons(Vec<MouseButton>);

impl HeldButtons {
    /// Holds the button that `event` presses on `node`, if it does.
    pub(super) fn note_press(&mut self, event: &Event, node: Node) {
        if let Event::MouseInput {
            button,
            pressed: true,
            hit_nodes,
            ..
        } = event
            && hit_nodes.contains(&node)
            && !self.0.contains(button)
        {
            self.0.push(*button);
        }
    }

    /// Lets go of the button that `event` releases, if it does.
    pub(super) fn note_release(&mut self, event: &Event) {
        if let Event::MouseInput {
            button,
            pressed: false,
            ..
        } = event
        {
            self.let_go(*button);
        }
    }

    /// Returns whether `button` was held.
    pub(super) fn let_go(&mut self, button: MouseButton) -> bool {
        let held = self.0.iter().position(|b| *b == button);
        held.map(|i| self.0.swap_remove(i)).is_some()
    }
}

/// A wrapper view that attaches a contextual mouse event listener closure to an inner view.
///
/// Created via `on_click`, `on_right_click`, `on_click_any` and the others of
/// [`ViewEventExt`](super::ViewEventExt).
pub struct MouseHandler<State, V, F> {
    pub(crate) inner: V,
    action: MouseActionKind,
    handler: Rc<F>,
    _marker: PhantomData<State>,
}

/// Persistent element state for a [`MouseHandler`].
pub struct MouseElement<VEl> {
    pub(crate) inner_element: VEl,
    held: HeldButtons,
}

impl<State, V, F> MouseHandler<State, V, F> {
    pub(super) fn new(inner: V, action: MouseActionKind, handler: F) -> Self {
        Self {
            inner,
            action,
            handler: Rc::new(handler),
            _marker: PhantomData,
        }
    }
}

impl<State, V: View<State>, F> View<State> for MouseHandler<State, V, F>
where
    V::Message: 'static,
    F: Fn(&State, MouseEventContext) -> Option<V::Message> + 'static,
{
    type Element = MouseElement<V::Element>;
    type Message = V::Message;

    fn build(&self, ctx: &mut Context) -> Self::Element {
        MouseElement {
            inner_element: self.inner.build(ctx),
            held: HeldButtons::default(),
        }
    }

    forward_to_inner!(
        element.inner_element =>
        rebuild, rebuild_with_parent, teardown, get_node, on_layout, recompose
    );

    fn handle_event(
        &self,
        element: &mut Self::Element,
        state: &State,
        event: Event,
        ctx: &mut Context,
    ) -> (EventResult, Option<Self::Message>) {
        let node = self.get_node(element);
        // Before the inner view, which may take the press.
        element.held.note_press(&event, node);

        let inner = self
            .inner
            .handle_event(&mut element.inner_element, state, event.clone(), ctx);

        // A release still ends the press this view saw, even if the inner view
        // took it.
        let is_release = matches!(event, Event::MouseInput { pressed: false, .. });
        let is_taken = inner.0 == EventResult::Handled && !is_release;
        if is_taken || answered_inside(&inner.1, node, ctx) {
            element.held.note_release(&event);
            return inner;
        }

        let Event::MouseInput {
            button,
            pressed,
            x,
            y,
            hit_nodes,
        } = event
        else {
            return inner;
        };
        let is_hit = hit_nodes.contains(&node);
        let happens = if pressed {
            is_hit && self.action == MouseActionKind::Down
        } else {
            // A click ends where it began; a release may be anywhere.
            element.held.let_go(button)
                && (is_hit || self.action == MouseActionKind::Up)
                && self.action != MouseActionKind::Down
                && self.action.is_by(button)
                && (self.action != MouseActionKind::DoubleClick || ctx.click_count() == 2)
        };

        let mut result = EventResult::Ignored;
        let mut msg = None;
        if happens {
            let context = MouseEventContext {
                button,
                x,
                y,
                modifiers: ctx.modifiers,
                click_count: ctx.click_count(),
            };
            msg = (self.handler)(state, context);
            result = EventResult::Handled;
        }
        // A handler that answers this button's release takes its press too
        // (see `EventHandler`).
        if pressed && is_hit && self.action.is_by(button) {
            result = EventResult::Handled;
            ctx.claim_press(node);
        }
        answer(node, inner, (result, msg), ctx)
    }
}
