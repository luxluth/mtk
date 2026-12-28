//! [`ViewEventExt::on_event`](super::ViewEventExt::on_event): listeners that
//! are told an event happened, and nothing else about it.

use super::{EventResult, answer, answered_inside, forward_to_inner, mouse::HeldButtons};
use crate::{
    Context, KeyEvent, Node,
    ui::{Event, View},
};
use std::{marker::PhantomData, rc::Rc};
use winit::{
    event::MouseButton,
    keyboard::{Key, NamedKey},
};

/// Categorizes high-level user interaction gesture triggers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EventKind {
    /// Triggered on mouse primary (left) button release while the cursor is over the view.
    Click,
    /// Triggered on mouse secondary (right) button release while the cursor is over the view.
    RightClick,
    /// Triggered on mouse tertiary (middle) button release while the cursor is over the view.
    MiddleClick,
    /// Triggered on any mouse button release while the cursor is over the view.
    ClickAny,
    /// Triggered on the primary (left) button release that ends a double
    /// click: the second of two quick presses at the same place
    /// ([`Context::click_count`] is 2).
    DoubleClick,
    /// Triggered when the mouse cursor enters the view's layout bounds.
    HoverIn,
    /// Triggered when the mouse cursor exits the view's layout bounds.
    HoverOut,
    /// Triggered when the primary (left) mouse button is pressed down over the view.
    Press,
    /// Triggered when any mouse button is pressed down over the view.
    PressAny,
    /// Triggered when the primary (left) mouse button is released over the view.
    Release,
    /// Triggered when any mouse button is released over the view.
    ReleaseAny,
    /// Triggered when the user submits input (e.g., pressing Enter in a focused input field).
    Submit,
    /// Triggered when a scrollbar thumb is dragged or scrolled.
    ThumbScroll,
    /// Triggered when the view loses focus (e.g., on outside click or blur).
    FocusLost,
    /// Triggered when the view is scrolled (via mouse wheel, touchpad gesture, scrollbar thumb, or kinetic decay).
    Scroll,
    /// Triggered when the operating system interface theme changes (e.g. Light or Dark mode).
    ThemeChanged,
}

impl EventKind {
    /// Whether it happens when `button` is pressed.
    fn is_press_of(self, button: MouseButton) -> bool {
        match self {
            Self::Press => button == MouseButton::Left,
            Self::PressAny => true,
            _ => false,
        }
    }

    /// Whether it may happen when `button` is let go.
    fn is_release_of(self, button: MouseButton) -> bool {
        match self {
            Self::Click | Self::DoubleClick | Self::Release => button == MouseButton::Left,
            Self::RightClick => button == MouseButton::Right,
            Self::MiddleClick => button == MouseButton::Middle,
            Self::ClickAny | Self::ReleaseAny => true,
            _ => false,
        }
    }
}

/// A wrapper view that attaches an event listener closure to an inner view.
///
/// Created via [`ViewEventExt::on_event`](super::ViewEventExt::on_event).
pub struct EventHandler<State, V, F> {
    pub(crate) inner: V,
    kind: EventKind,
    handler: Rc<F>,
    _marker: PhantomData<State>,
}

/// Persistent element state for an [`EventHandler`], tracking current hover state and inner element state.
pub struct EventElement<VEl> {
    pub(crate) inner_element: VEl,
    is_hovered: bool,
    held: HeldButtons,
}

impl<State, V, F> EventHandler<State, V, F> {
    pub(super) fn new(inner: V, kind: EventKind, handler: F) -> Self {
        Self {
            inner,
            kind,
            handler: Rc::new(handler),
            _marker: PhantomData,
        }
    }
}

impl<State, V: View<State>, F> EventHandler<State, V, F> {
    /// Whether `event` is what this listener waits for. `node` is the view's.
    fn happens(
        &self,
        event: &Event,
        element: &mut EventElement<V::Element>,
        node: Node,
        ctx: &Context,
    ) -> bool {
        match event {
            Event::CursorMoved { hit_nodes, .. } => {
                let was_hovered = element.is_hovered;
                element.is_hovered = hit_nodes.contains(&node);
                match self.kind {
                    EventKind::HoverIn => !was_hovered && element.is_hovered,
                    EventKind::HoverOut => was_hovered && !element.is_hovered,
                    _ => false,
                }
            }
            Event::MouseInput {
                button,
                pressed: true,
                hit_nodes,
                ..
            } => hit_nodes.contains(&node) && self.kind.is_press_of(*button),
            Event::MouseInput {
                button,
                pressed: false,
                hit_nodes,
                ..
            } => {
                // A click ends where it began; a release may be anywhere.
                let ends_here = hit_nodes.contains(&node)
                    || matches!(self.kind, EventKind::Release | EventKind::ReleaseAny);
                element.held.let_go(*button)
                    && ends_here
                    && self.kind.is_release_of(*button)
                    && (self.kind != EventKind::DoubleClick || ctx.click_count() == 2)
            }
            Event::KeyboardInput { event, .. } => {
                self.kind == EventKind::Submit
                    && Some(node) == ctx.focused_node()
                    && is_enter_press(event)
            }
            Event::FocusLost { node: blurred } => {
                self.kind == EventKind::FocusLost && *blurred == node
            }
            Event::ThemeChanged(_) => self.kind == EventKind::ThemeChanged,
            _ => false,
        }
    }
}

fn is_enter_press(event: &KeyEvent) -> bool {
    event.state.is_pressed()
        && match event.logical_key.as_ref() {
            Key::Named(NamedKey::Enter) => true,
            Key::Character(s) => s == "\r" || s == "\n",
            _ => false,
        }
}

impl<State, V: View<State>, F> View<State> for EventHandler<State, V, F>
where
    V::Message: 'static,
    F: Fn(&State) -> Option<V::Message> + 'static,
{
    type Element = EventElement<V::Element>;
    type Message = V::Message;

    fn build(&self, ctx: &mut Context) -> Self::Element {
        EventElement {
            inner_element: self.inner.build(ctx),
            is_hovered: false,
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

        // What the inner view took is over for this one, except for what ends
        // something this one may have seen begin.
        let ends_something = matches!(
            event,
            Event::MouseInput { pressed: false, .. }
                | Event::KeyboardInput { .. }
                | Event::FocusLost { .. }
        );
        let is_taken = inner.0 == EventResult::Handled && !ends_something;
        // A move is never over: the pointer enters or leaves every view whose
        // edge it crosses, and no later move may come to tell them.
        let is_move = matches!(event, Event::CursorMoved { .. });
        if !is_move && (is_taken || answered_inside(&inner.1, node, ctx)) {
            element.held.note_release(&event);
            return inner;
        }

        let mut result = EventResult::Ignored;
        let mut msg = None;
        if self.happens(&event, element, node, ctx) {
            msg = (self.handler)(state);
            result = EventResult::Handled;
        }
        // A handler that answers this button's release takes its press too: an
        // ancestor (an `os_draggable` that would move the window, losing the
        // release) leaves it.
        if let Event::MouseInput {
            button,
            pressed: true,
            hit_nodes,
            ..
        } = &event
            && hit_nodes.contains(&node)
            && (self.kind.is_press_of(*button) || self.kind.is_release_of(*button))
        {
            result = EventResult::Handled;
            ctx.claim_press(node);
        }
        answer(node, inner, (result, msg), ctx)
    }
}
