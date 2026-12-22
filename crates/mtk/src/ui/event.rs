//! Event handling wrappers, event consumption states, and view extension traits.
//!
//! This module provides declarative event listener wrappers ([`EventHandler`]), event results
//! ([`EventResult`]), interaction kinds ([`EventKind`]), and the [`ViewEventExt`] extension trait
//! for attaching click, hover, press, and release handlers to views.

use super::{Event, View};
use crate::{Context, Node, style::Rect};
use std::rc::Rc;

fn merge_messages<Msg: 'static>(
    inner_msg: Option<Msg>,
    outer_msg: Option<Msg>,
    ctx: &mut Context,
) -> Option<Msg> {
    match (inner_msg, outer_msg) {
        (Some(inner), Some(outer)) => {
            ctx.push_extra_message(outer);
            Some(inner)
        }
        (Some(inner), None) => Some(inner),
        (None, outer) => outer,
    }
}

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

/// Indicates whether a view successfully processed or ignored an incoming event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventResult {
    /// The event was processed by the view.
    Handled,
    /// The event was not consumed by the view and may propagate further.
    Ignored,
}

impl EventResult {
    /// Combines two [`EventResult`] values. Returns [`EventResult::Handled`] if either result is handled.
    pub fn or(self, other: EventResult) -> EventResult {
        match (self, other) {
            (EventResult::Handled, _) | (_, EventResult::Handled) => EventResult::Handled,
            _ => EventResult::Ignored,
        }
    }
}

/// A wrapper view that attaches an event listener closure to an inner view.
///
/// Created via [`ViewEventExt::on_event`].
pub struct EventHandler<State, V, F> {
    pub(crate) inner: V,
    pub(crate) kind: EventKind,
    pub(crate) handler: Rc<F>,
    pub(crate) _marker: std::marker::PhantomData<State>,
}

/// Persistent element state for an [`EventHandler`], tracking current hover state and inner element state.
pub struct EventElement<VEl> {
    pub(crate) inner_element: VEl,
    pub(crate) is_hovered: bool,
    pub(crate) is_pressed: bool,
    pub(crate) pressed_buttons: Vec<winit::event::MouseButton>,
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
            is_pressed: false,
            pressed_buttons: Vec::new(),
        }
    }

    fn rebuild(&self, prev: &Self, ctx: &mut Context, element: &mut Self::Element) {
        self.inner
            .rebuild(&prev.inner, ctx, &mut element.inner_element);
    }

    fn rebuild_with_parent(
        &self,
        prev: &Self,
        ctx: &mut Context,
        element: &mut Self::Element,
        parent: Node,
        next_sibling: Option<Node>,
    ) {
        self.inner.rebuild_with_parent(
            &prev.inner,
            ctx,
            &mut element.inner_element,
            parent,
            next_sibling,
        );
    }

    fn teardown(&self, ctx: &mut Context, element: &mut Self::Element) {
        self.inner.teardown(ctx, &mut element.inner_element);
    }

    fn get_node(&self, element: &Self::Element) -> Node {
        self.inner.get_node(&element.inner_element)
    }

    fn handle_event(
        &self,
        element: &mut Self::Element,
        state: &State,
        event: Event,
        ctx: &mut Context,
    ) -> (EventResult, Option<Self::Message>) {
        let self_node = self.get_node(element);

        // Pre-track is_pressed and pressed_buttons on mouse-down for this node regardless of whether inner handles it
        if let Event::MouseInput {
            button,
            pressed,
            hit_nodes,
            ..
        } = &event
            && *pressed
            && hit_nodes.contains(&self_node)
        {
            if !element.pressed_buttons.contains(button) {
                element.pressed_buttons.push(*button);
            }
            element.is_pressed = true;
        }

        let (inner_res, inner_msg) =
            self.inner
                .handle_event(&mut element.inner_element, state, event.clone(), ctx);

        // If a descendant child (different node) already produced a message, prioritize child and avoid duplicate parent actions
        if inner_msg.is_some() && ctx.event_handled_node != Some(self_node) {
            if let Event::MouseInput {
                pressed: false,
                button,
                ..
            } = &event
            {
                if let Some(pos) = element.pressed_buttons.iter().position(|b| b == button) {
                    element.pressed_buttons.swap_remove(pos);
                }
                element.is_pressed = !element.pressed_buttons.is_empty();
            }
            return (inner_res, inner_msg);
        }

        // If inner handled the event, check if this handler should still inspect and process it:
        // 1. Submit on KeyboardInput when this node is focused
        // 2. Release / Click on MouseInput release when this node was previously pressed
        // 3. FocusLost when this node was previously focused
        if inner_res == EventResult::Handled {
            let allow_outer_processing = match &event {
                Event::KeyboardInput { .. } => self.kind == EventKind::Submit,
                Event::MouseInput {
                    pressed: false,
                    button,
                    ..
                } => {
                    element.pressed_buttons.contains(button)
                        && matches!(
                            self.kind,
                            EventKind::Release
                                | EventKind::ReleaseAny
                                | EventKind::Click
                                | EventKind::DoubleClick
                                | EventKind::RightClick
                                | EventKind::MiddleClick
                                | EventKind::ClickAny
                        )
                }
                Event::FocusLost { .. } => self.kind == EventKind::FocusLost,
                _ => false,
            };

            if !allow_outer_processing {
                if let Event::MouseInput {
                    pressed: false,
                    button,
                    ..
                } = &event
                {
                    if let Some(pos) = element.pressed_buttons.iter().position(|b| b == button) {
                        element.pressed_buttons.swap_remove(pos);
                    }
                    element.is_pressed = !element.pressed_buttons.is_empty();
                }
                return (inner_res, inner_msg);
            }
        }

        let mut handled = EventResult::Ignored;
        let mut emitted_msg = None;

        match &event {
            Event::FocusLost { node } => {
                if self.kind == EventKind::FocusLost && *node == self_node {
                    emitted_msg = (self.handler)(state);
                    handled = EventResult::Handled;
                }
            }
            Event::CursorMoved { hit_nodes, .. } => {
                let newly_hovered = hit_nodes.contains(&self_node);

                if newly_hovered != element.is_hovered {
                    element.is_hovered = newly_hovered;
                    let fires = if newly_hovered {
                        self.kind == EventKind::HoverIn
                    } else {
                        self.kind == EventKind::HoverOut
                    };
                    if fires {
                        emitted_msg = (self.handler)(state);
                        handled = EventResult::Handled;
                    }
                }
            }
            Event::MouseInput {
                button,
                pressed,
                hit_nodes,
                ..
            } => {
                let is_hit = hit_nodes.contains(&self_node);
                if *pressed {
                    if is_hit {
                        if !element.pressed_buttons.contains(button) {
                            element.pressed_buttons.push(*button);
                        }
                        element.is_pressed = true;
                        let matches_press = match self.kind {
                            EventKind::Press => *button == winit::event::MouseButton::Left,
                            EventKind::PressAny => true,
                            _ => false,
                        };
                        if matches_press {
                            emitted_msg = (self.handler)(state);
                        }
                        // A handler that answers this button's release takes
                        // its press too: an ancestor (an `os_draggable` that
                        // would move the window, losing the release) leaves it.
                        let answers_release = match self.kind {
                            EventKind::Click | EventKind::DoubleClick | EventKind::Release => {
                                *button == winit::event::MouseButton::Left
                            }
                            EventKind::RightClick => *button == winit::event::MouseButton::Right,
                            EventKind::MiddleClick => *button == winit::event::MouseButton::Middle,
                            EventKind::ClickAny | EventKind::ReleaseAny => true,
                            _ => false,
                        };
                        if matches_press || answers_release {
                            handled = EventResult::Handled;
                            ctx.claim_press(self_node);
                        }
                    }
                } else {
                    let was_pressed = if let Some(pos) =
                        element.pressed_buttons.iter().position(|b| b == button)
                    {
                        element.pressed_buttons.swap_remove(pos);
                        true
                    } else {
                        false
                    };
                    element.is_pressed = !element.pressed_buttons.is_empty();

                    if was_pressed {
                        if is_hit {
                            let matches_click = match self.kind {
                                EventKind::Click => *button == winit::event::MouseButton::Left,
                                EventKind::RightClick => {
                                    *button == winit::event::MouseButton::Right
                                }
                                EventKind::MiddleClick => {
                                    *button == winit::event::MouseButton::Middle
                                }
                                EventKind::ClickAny => true,
                                EventKind::DoubleClick => {
                                    *button == winit::event::MouseButton::Left
                                        && ctx.click_count() == 2
                                }
                                EventKind::Release => *button == winit::event::MouseButton::Left,
                                EventKind::ReleaseAny => true,
                                _ => false,
                            };
                            if matches_click {
                                emitted_msg = (self.handler)(state);
                                handled = EventResult::Handled;
                            }
                        } else if self.kind == EventKind::Release
                            || self.kind == EventKind::ReleaseAny
                        {
                            let matches_rel = self.kind == EventKind::ReleaseAny
                                || (self.kind == EventKind::Release
                                    && *button == winit::event::MouseButton::Left);
                            if matches_rel {
                                emitted_msg = (self.handler)(state);
                                handled = EventResult::Handled;
                            }
                        }
                    }
                }
            }
            Event::KeyboardInput {
                event: key_event, ..
            } => {
                if self.kind == EventKind::Submit
                    && key_event.state.is_pressed()
                    && Some(self_node) == ctx.focused_node()
                {
                    let is_enter = match key_event.logical_key.as_ref() {
                        winit::keyboard::Key::Named(winit::keyboard::NamedKey::Enter) => true,
                        winit::keyboard::Key::Character(s) => s == "\r" || s == "\n",
                        _ => false,
                    };
                    if is_enter {
                        emitted_msg = (self.handler)(state);
                        handled = EventResult::Handled;
                    }
                }
            }
            Event::ThemeChanged(_) if self.kind == EventKind::ThemeChanged => {
                emitted_msg = (self.handler)(state);
                handled = EventResult::Handled;
            }
            _ => {}
        }

        if inner_msg.is_none() && emitted_msg.is_some() {
            ctx.event_handled_node = Some(self_node);
        }
        (
            handled.or(inner_res),
            merge_messages(inner_msg, emitted_msg, ctx),
        )
    }

    fn on_layout(
        &self,
        element: &mut Self::Element,
        computed: crate::layout::Computed,
        ctx: &mut Context,
    ) {
        self.inner
            .on_layout(&mut element.inner_element, computed, ctx);
    }

    fn recompose(
        &self,
        element: &mut Self::Element,
        ctx: &mut Context,
        parent: Option<Node>,
        next_sibling: Option<Node>,
    ) {
        self.inner
            .recompose(&mut element.inner_element, ctx, parent, next_sibling);
    }
}

/// Contextual mouse event payload delivered to mouse click and button interaction listeners.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MouseEventContext {
    /// The mouse button involved in this interaction.
    pub button: winit::event::MouseButton,
    /// Absolute horizontal pixel position of the cursor in window coordinates.
    pub x: f32,
    /// Absolute vertical pixel position of the cursor in window coordinates.
    pub y: f32,
    /// Active keyboard modifier state (Shift, Ctrl, Alt, Super).
    pub modifiers: winit::keyboard::ModifiersState,
    /// The press's place in a series of quick presses at the same place: 1
    /// for a single click, 2 for a double click, and so on
    /// ([`Context::click_count`]).
    pub click_count: u32,
}

impl MouseEventContext {
    /// Returns true if the interaction was triggered by the primary (left) mouse button.
    #[inline]
    pub fn is_left(&self) -> bool {
        self.button == winit::event::MouseButton::Left
    }

    /// Returns true if the interaction was triggered by the secondary (right) mouse button.
    #[inline]
    pub fn is_right(&self) -> bool {
        self.button == winit::event::MouseButton::Right
    }

    /// Returns true if the interaction was triggered by the tertiary (middle) mouse button.
    #[inline]
    pub fn is_middle(&self) -> bool {
        self.button == winit::event::MouseButton::Middle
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

/// A wrapper view that attaches a contextual mouse event listener closure to an inner view.
///
/// Created via [`ViewEventExt::on_click`], [`ViewEventExt::on_right_click`],
/// [`ViewEventExt::on_click_any`], etc.
pub struct MouseHandler<State, V, F> {
    pub(crate) inner: V,
    pub(crate) action: MouseActionKind,
    pub(crate) handler: Rc<F>,
    pub(crate) _marker: std::marker::PhantomData<State>,
}

/// Persistent element state for a [`MouseHandler`].
pub struct MouseElement<VEl> {
    pub(crate) inner_element: VEl,
    pub(crate) pressed_buttons: Vec<winit::event::MouseButton>,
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
            pressed_buttons: Vec::new(),
        }
    }

    fn rebuild(&self, prev: &Self, ctx: &mut Context, element: &mut Self::Element) {
        self.inner
            .rebuild(&prev.inner, ctx, &mut element.inner_element);
    }

    fn rebuild_with_parent(
        &self,
        prev: &Self,
        ctx: &mut Context,
        element: &mut Self::Element,
        parent: Node,
        next_sibling: Option<Node>,
    ) {
        self.inner.rebuild_with_parent(
            &prev.inner,
            ctx,
            &mut element.inner_element,
            parent,
            next_sibling,
        );
    }

    fn teardown(&self, ctx: &mut Context, element: &mut Self::Element) {
        self.inner.teardown(ctx, &mut element.inner_element);
    }

    fn get_node(&self, element: &Self::Element) -> Node {
        self.inner.get_node(&element.inner_element)
    }

    fn handle_event(
        &self,
        element: &mut Self::Element,
        state: &State,
        event: Event,
        ctx: &mut Context,
    ) -> (EventResult, Option<Self::Message>) {
        let self_node = self.get_node(element);

        if let Event::MouseInput {
            button,
            pressed,
            hit_nodes,
            ..
        } = &event
            && *pressed
            && hit_nodes.contains(&self_node)
            && !element.pressed_buttons.contains(button)
        {
            element.pressed_buttons.push(*button);
        }

        let (inner_res, inner_msg) =
            self.inner
                .handle_event(&mut element.inner_element, state, event.clone(), ctx);

        if inner_msg.is_some() && ctx.event_handled_node != Some(self_node) {
            if let Event::MouseInput {
                pressed: false,
                button,
                ..
            } = &event
                && let Some(pos) = element.pressed_buttons.iter().position(|b| b == button)
            {
                element.pressed_buttons.swap_remove(pos);
            }
            return (inner_res, inner_msg);
        }

        if inner_res == EventResult::Handled {
            let allow_outer_processing = match &event {
                Event::MouseInput {
                    pressed: false,
                    button,
                    ..
                } => element.pressed_buttons.contains(button),
                _ => false,
            };

            if !allow_outer_processing {
                if let Event::MouseInput {
                    pressed: false,
                    button,
                    ..
                } = &event
                    && let Some(pos) = element.pressed_buttons.iter().position(|b| b == button)
                {
                    element.pressed_buttons.swap_remove(pos);
                }
                return (inner_res, inner_msg);
            }
        }

        let mut handled = EventResult::Ignored;
        let mut emitted_msg = None;

        if let Event::MouseInput {
            button,
            pressed,
            hit_nodes,
            x,
            y,
        } = &event
        {
            let is_hit = hit_nodes.contains(&self_node);
            let mouse_ctx = MouseEventContext {
                button: *button,
                x: *x,
                y: *y,
                modifiers: ctx.modifiers,
                click_count: ctx.click_count(),
            };

            if *pressed {
                if is_hit {
                    if !element.pressed_buttons.contains(button) {
                        element.pressed_buttons.push(*button);
                    }
                    if self.action == MouseActionKind::Down {
                        emitted_msg = (self.handler)(state, mouse_ctx);
                    }
                    // A handler that answers this button's release takes its
                    // press too (see `EventHandler`).
                    let takes_press = match self.action {
                        MouseActionKind::Click | MouseActionKind::DoubleClick => {
                            *button == winit::event::MouseButton::Left
                        }
                        MouseActionKind::RightClick => *button == winit::event::MouseButton::Right,
                        MouseActionKind::MiddleClick => {
                            *button == winit::event::MouseButton::Middle
                        }
                        MouseActionKind::ClickAny | MouseActionKind::Up | MouseActionKind::Down => {
                            true
                        }
                    };
                    if takes_press {
                        handled = EventResult::Handled;
                        ctx.claim_press(self_node);
                    }
                }
            } else {
                let was_pressed =
                    if let Some(pos) = element.pressed_buttons.iter().position(|b| b == button) {
                        element.pressed_buttons.swap_remove(pos);
                        true
                    } else {
                        false
                    };

                if was_pressed {
                    if is_hit {
                        let matches_action = match self.action {
                            MouseActionKind::Click => *button == winit::event::MouseButton::Left,
                            MouseActionKind::RightClick => {
                                *button == winit::event::MouseButton::Right
                            }
                            MouseActionKind::MiddleClick => {
                                *button == winit::event::MouseButton::Middle
                            }
                            MouseActionKind::ClickAny => true,
                            MouseActionKind::DoubleClick => {
                                *button == winit::event::MouseButton::Left && ctx.click_count() == 2
                            }
                            MouseActionKind::Up => true,
                            MouseActionKind::Down => false,
                        };
                        if matches_action {
                            emitted_msg = (self.handler)(state, mouse_ctx);
                            handled = EventResult::Handled;
                        }
                    } else if self.action == MouseActionKind::Up {
                        emitted_msg = (self.handler)(state, mouse_ctx);
                        handled = EventResult::Handled;
                    }
                }
            }
        }

        if inner_msg.is_none() && emitted_msg.is_some() {
            ctx.event_handled_node = Some(self_node);
        }
        (
            handled.or(inner_res),
            merge_messages(inner_msg, emitted_msg, ctx),
        )
    }

    fn on_layout(
        &self,
        element: &mut Self::Element,
        computed: crate::layout::Computed,
        ctx: &mut Context,
    ) {
        self.inner
            .on_layout(&mut element.inner_element, computed, ctx);
    }

    fn recompose(
        &self,
        element: &mut Self::Element,
        ctx: &mut Context,
        parent: Option<Node>,
        next_sibling: Option<Node>,
    ) {
        self.inner
            .recompose(&mut element.inner_element, ctx, parent, next_sibling);
    }
}

/// Extension trait for [`View`] providing event handling combinators.
pub trait ViewEventExt<State>: View<State> + Sized {
    /// Attaches an event listener closure that runs when `event` occurs on this view.
    ///
    /// # Parameters
    /// - `event`: The [`EventKind`] trigger (e.g. `EventKind::Click`, `EventKind::HoverIn`).
    /// - `handler`: A closure evaluating current application state and optionally returning a message.
    fn on_event<F>(self, event: EventKind, handler: F) -> EventHandler<State, Self, F>
    where
        F: Fn(&State) -> Option<Self::Message> + 'static;

    /// Attaches a primary (left) mouse click listener receiving current state and mouse context.
    fn on_click<F>(self, handler: F) -> MouseHandler<State, Self, F>
    where
        F: Fn(&State, MouseEventContext) -> Option<Self::Message> + 'static;

    /// Attaches a secondary (right) mouse click listener receiving current state and mouse context.
    fn on_right_click<F>(self, handler: F) -> MouseHandler<State, Self, F>
    where
        F: Fn(&State, MouseEventContext) -> Option<Self::Message> + 'static;

    /// Attaches a tertiary (middle) mouse click listener receiving current state and mouse context.
    fn on_middle_click<F>(self, handler: F) -> MouseHandler<State, Self, F>
    where
        F: Fn(&State, MouseEventContext) -> Option<Self::Message> + 'static;

    /// Attaches a click listener triggered by any mouse button receiving current state and mouse context.
    fn on_click_any<F>(self, handler: F) -> MouseHandler<State, Self, F>
    where
        F: Fn(&State, MouseEventContext) -> Option<Self::Message> + 'static;

    /// Attaches a double-click listener (primary button) receiving current
    /// state and mouse context. It fires on the release of the second of two
    /// presses less than [`MULTI_CLICK_INTERVAL`](crate::MULTI_CLICK_INTERVAL)
    /// apart at the same place. Both clicks still reach `on_click`
    /// listeners, as in CSS.
    fn on_double_click<F>(self, handler: F) -> MouseHandler<State, Self, F>
    where
        F: Fn(&State, MouseEventContext) -> Option<Self::Message> + 'static;

    /// Attaches a mouse-down listener triggered on button press receiving current state and mouse context.
    fn on_mouse_down<F>(self, handler: F) -> MouseHandler<State, Self, F>
    where
        F: Fn(&State, MouseEventContext) -> Option<Self::Message> + 'static;

    /// Attaches a mouse-up listener triggered on button release receiving current state and mouse context.
    fn on_mouse_up<F>(self, handler: F) -> MouseHandler<State, Self, F>
    where
        F: Fn(&State, MouseEventContext) -> Option<Self::Message> + 'static;

    /// Attaches an automatic pointer-captured drag gesture to this view.
    fn on_drag<F>(self, handler: F) -> DragHandler<State, Self, F>
    where
        F: Fn(&State, DragContext) -> Option<Self::Message> + 'static;

    /// Attaches a relative-motion drag gesture (cursor locked & hidden) for continuous scrubbing.
    fn on_drag_relative<F>(self, handler: F) -> DragHandler<State, Self, F>
    where
        F: Fn(&State, DragContext) -> Option<Self::Message> + 'static;

    /// Attaches a key-down listener fired when this view has keyboard focus.
    fn on_key_down<F>(self, handler: F) -> KeyHandler<State, Self, F>
    where
        F: Fn(&State, KeyEventContext) -> Option<Self::Message> + 'static;

    /// Attaches a key-up listener fired when this view has keyboard focus.
    fn on_key_up<F>(self, handler: F) -> KeyHandler<State, Self, F>
    where
        F: Fn(&State, KeyEventContext) -> Option<Self::Message> + 'static;

    /// Attaches a continuous key-press listener (initial press and auto-repeats) when focused.
    fn on_key_press<F>(self, handler: F) -> KeyHandler<State, Self, F>
    where
        F: Fn(&State, KeyEventContext) -> Option<Self::Message> + 'static;

    /// Attaches a global window-level shortcut listener regardless of focus.
    fn on_global_key_down<F>(self, handler: F) -> KeyHandler<State, Self, F>
    where
        F: Fn(&State, KeyEventContext) -> Option<Self::Message> + 'static;

    /// Attaches a frame tick listener that runs on every render frame tick with elapsed delta time `dt` (seconds).
    fn on_tick<F>(self, handler: F) -> TickHandler<State, Self, F>
    where
        F: Fn(&State, f32) -> Option<Self::Message> + 'static;

    /// Attaches a scrollbar thumb scroll listener fired when the scroll thumb moves or is scrubbed.
    fn on_thumb_scroll<F>(self, handler: F) -> ThumbScrollHandler<State, Self, F>
    where
        F: Fn(&State, ThumbScrollContext) -> Option<Self::Message> + 'static;

    /// Attaches a scroll listener fired when this view is scrolled via mouse wheel, touchpad, thumb drag, or kinetic momentum.
    fn on_scroll<F>(self, handler: F) -> ScrollHandler<State, Self, F>
    where
        F: Fn(&State, ScrollContext) -> Option<Self::Message> + 'static;

    /// Attaches a raw wheel listener, fired for each wheel notch or touchpad
    /// scroll step while the pointer is over this view, with the deltas
    /// before any scroll view uses them: for a view that moves its own
    /// content (a translated column, a zoomable canvas).
    ///
    /// When the closure returns a message, the scroll is this view's: no
    /// scroll view around it (or inside it) scrolls, and no `on_wheel`
    /// further out fires, as when a web page cancels a `wheel` event. When it
    /// returns `None`, the scroll goes on as if the listener were not there.
    /// Of nested listeners, the innermost answers first.
    fn on_wheel<F>(self, handler: F) -> WheelHandler<State, Self, F>
    where
        F: Fn(&State, WheelContext) -> Option<Self::Message> + 'static;

    /// Attaches a focus blur listener fired when this view loses keyboard focus.
    fn on_focus_lost<F>(self, handler: F) -> EventHandler<State, Self, F>
    where
        F: Fn(&State) -> Option<Self::Message> + 'static;

    /// Attaches a focus blur listener fired when this view loses keyboard focus (alias for [`on_focus_lost`](Self::on_focus_lost)).
    fn on_blur<F>(self, handler: F) -> EventHandler<State, Self, F>
    where
        F: Fn(&State) -> Option<Self::Message> + 'static;

    /// Attaches an OS theme change listener fired when the system switches between Light and Dark mode.
    fn on_theme_changed<F>(self, handler: F) -> ThemeHandler<State, Self, F>
    where
        F: Fn(&State, ::winit::window::Theme) -> Option<Self::Message> + 'static;

    /// Fires a closure whenever this view's resolved layout dimensions change after a layout pass.
    ///
    /// The closure receives the current application state and the new [`Computed`](crate::layout::Computed)
    /// geometry, and optionally emits a message to drive application state updates.
    fn on_resize<F>(self, handler: F) -> ResizeHandler<State, Self, F>
    where
        F: Fn(&State, crate::layout::Computed) -> Option<Self::Message> + 'static;
}

impl<State, V: View<State>> ViewEventExt<State> for V {
    fn on_event<F>(self, event: EventKind, handler: F) -> EventHandler<State, Self, F>
    where
        F: Fn(&State) -> Option<Self::Message> + 'static,
    {
        EventHandler {
            inner: self,
            kind: event,
            handler: Rc::new(handler),
            _marker: std::marker::PhantomData,
        }
    }

    fn on_click<F>(self, handler: F) -> MouseHandler<State, Self, F>
    where
        F: Fn(&State, MouseEventContext) -> Option<Self::Message> + 'static,
    {
        MouseHandler {
            inner: self,
            action: MouseActionKind::Click,
            handler: Rc::new(handler),
            _marker: std::marker::PhantomData,
        }
    }

    fn on_right_click<F>(self, handler: F) -> MouseHandler<State, Self, F>
    where
        F: Fn(&State, MouseEventContext) -> Option<Self::Message> + 'static,
    {
        MouseHandler {
            inner: self,
            action: MouseActionKind::RightClick,
            handler: Rc::new(handler),
            _marker: std::marker::PhantomData,
        }
    }

    fn on_middle_click<F>(self, handler: F) -> MouseHandler<State, Self, F>
    where
        F: Fn(&State, MouseEventContext) -> Option<Self::Message> + 'static,
    {
        MouseHandler {
            inner: self,
            action: MouseActionKind::MiddleClick,
            handler: Rc::new(handler),
            _marker: std::marker::PhantomData,
        }
    }

    fn on_click_any<F>(self, handler: F) -> MouseHandler<State, Self, F>
    where
        F: Fn(&State, MouseEventContext) -> Option<Self::Message> + 'static,
    {
        MouseHandler {
            inner: self,
            action: MouseActionKind::ClickAny,
            handler: Rc::new(handler),
            _marker: std::marker::PhantomData,
        }
    }

    fn on_double_click<F>(self, handler: F) -> MouseHandler<State, Self, F>
    where
        F: Fn(&State, MouseEventContext) -> Option<Self::Message> + 'static,
    {
        MouseHandler {
            inner: self,
            action: MouseActionKind::DoubleClick,
            handler: Rc::new(handler),
            _marker: std::marker::PhantomData,
        }
    }

    fn on_mouse_down<F>(self, handler: F) -> MouseHandler<State, Self, F>
    where
        F: Fn(&State, MouseEventContext) -> Option<Self::Message> + 'static,
    {
        MouseHandler {
            inner: self,
            action: MouseActionKind::Down,
            handler: Rc::new(handler),
            _marker: std::marker::PhantomData,
        }
    }

    fn on_mouse_up<F>(self, handler: F) -> MouseHandler<State, Self, F>
    where
        F: Fn(&State, MouseEventContext) -> Option<Self::Message> + 'static,
    {
        MouseHandler {
            inner: self,
            action: MouseActionKind::Up,
            handler: Rc::new(handler),
            _marker: std::marker::PhantomData,
        }
    }

    fn on_drag<F>(self, handler: F) -> DragHandler<State, Self, F>
    where
        F: Fn(&State, DragContext) -> Option<Self::Message> + 'static,
    {
        DragHandler {
            inner: self,
            policy: crate::CursorGrabPolicy::Normal,
            handler: Rc::new(handler),
            _marker: std::marker::PhantomData,
        }
    }

    fn on_drag_relative<F>(self, handler: F) -> DragHandler<State, Self, F>
    where
        F: Fn(&State, DragContext) -> Option<Self::Message> + 'static,
    {
        DragHandler {
            inner: self,
            policy: crate::CursorGrabPolicy::Locked,
            handler: Rc::new(handler),
            _marker: std::marker::PhantomData,
        }
    }

    fn on_key_down<F>(self, handler: F) -> KeyHandler<State, Self, F>
    where
        F: Fn(&State, KeyEventContext) -> Option<Self::Message> + 'static,
    {
        KeyHandler {
            inner: self,
            action: KeyActionKind::Down,
            scope: KeyScope::Focused,
            handler: Rc::new(handler),
            _marker: std::marker::PhantomData,
        }
    }

    fn on_key_up<F>(self, handler: F) -> KeyHandler<State, Self, F>
    where
        F: Fn(&State, KeyEventContext) -> Option<Self::Message> + 'static,
    {
        KeyHandler {
            inner: self,
            action: KeyActionKind::Up,
            scope: KeyScope::Focused,
            handler: Rc::new(handler),
            _marker: std::marker::PhantomData,
        }
    }

    fn on_key_press<F>(self, handler: F) -> KeyHandler<State, Self, F>
    where
        F: Fn(&State, KeyEventContext) -> Option<Self::Message> + 'static,
    {
        KeyHandler {
            inner: self,
            action: KeyActionKind::Press,
            scope: KeyScope::Focused,
            handler: Rc::new(handler),
            _marker: std::marker::PhantomData,
        }
    }

    fn on_global_key_down<F>(self, handler: F) -> KeyHandler<State, Self, F>
    where
        F: Fn(&State, KeyEventContext) -> Option<Self::Message> + 'static,
    {
        KeyHandler {
            inner: self,
            action: KeyActionKind::Down,
            scope: KeyScope::Global,
            handler: Rc::new(handler),
            _marker: std::marker::PhantomData,
        }
    }

    fn on_tick<F>(self, handler: F) -> TickHandler<State, Self, F>
    where
        F: Fn(&State, f32) -> Option<Self::Message> + 'static,
    {
        TickHandler {
            inner: self,
            handler: Rc::new(handler),
            _marker: std::marker::PhantomData,
        }
    }

    fn on_thumb_scroll<F>(self, handler: F) -> ThumbScrollHandler<State, Self, F>
    where
        F: Fn(&State, ThumbScrollContext) -> Option<Self::Message> + 'static,
    {
        ThumbScrollHandler {
            inner: self,
            handler: Rc::new(handler),
            _marker: std::marker::PhantomData,
        }
    }

    fn on_scroll<F>(self, handler: F) -> ScrollHandler<State, Self, F>
    where
        F: Fn(&State, ScrollContext) -> Option<Self::Message> + 'static,
    {
        ScrollHandler {
            inner: self,
            handler: Rc::new(handler),
            _marker: std::marker::PhantomData,
        }
    }

    fn on_wheel<F>(self, handler: F) -> WheelHandler<State, Self, F>
    where
        F: Fn(&State, WheelContext) -> Option<Self::Message> + 'static,
    {
        WheelHandler {
            inner: self,
            handler: Rc::new(handler),
            _marker: std::marker::PhantomData,
        }
    }

    fn on_focus_lost<F>(self, handler: F) -> EventHandler<State, Self, F>
    where
        F: Fn(&State) -> Option<Self::Message> + 'static,
    {
        self.on_event(EventKind::FocusLost, handler)
    }

    fn on_blur<F>(self, handler: F) -> EventHandler<State, Self, F>
    where
        F: Fn(&State) -> Option<Self::Message> + 'static,
    {
        self.on_focus_lost(handler)
    }

    fn on_theme_changed<F>(self, handler: F) -> ThemeHandler<State, Self, F>
    where
        F: Fn(&State, ::winit::window::Theme) -> Option<Self::Message> + 'static,
    {
        ThemeHandler {
            inner: self,
            handler: Rc::new(handler),
            _marker: std::marker::PhantomData,
        }
    }

    fn on_resize<F>(self, handler: F) -> ResizeHandler<State, Self, F>
    where
        F: Fn(&State, crate::layout::Computed) -> Option<Self::Message> + 'static,
    {
        ResizeHandler {
            inner: self,
            handler: Rc::new(handler),
            _marker: std::marker::PhantomData,
        }
    }
}

/// Contextual payload passed to scrollbar thumb scroll event listeners.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ThumbScrollContext {
    /// Bounding rectangle (x, y, w, h) of the scrollbar thumb in logical pixels.
    pub thumb: Rect,
    /// Normalized scroll progress from 0.0 (top/left) to 1.0 (bottom/right).
    pub scroll_pct: f32,
    /// Whether the thumb is currently actively being dragged.
    pub is_dragging: bool,
}

/// A wrapper view that attaches a scrollbar thumb scroll event listener to an inner view.
pub struct ThumbScrollHandler<State, V, F> {
    pub(crate) inner: V,
    pub(crate) handler: Rc<F>,
    pub(crate) _marker: std::marker::PhantomData<State>,
}

impl<State, V: View<State>, F> View<State> for ThumbScrollHandler<State, V, F>
where
    V::Message: 'static,
    F: Fn(&State, ThumbScrollContext) -> Option<V::Message> + 'static,
{
    type Element = V::Element;
    type Message = V::Message;

    fn build(&self, ctx: &mut Context) -> Self::Element {
        self.inner.build(ctx)
    }

    fn rebuild(&self, prev: &Self, ctx: &mut Context, element: &mut Self::Element) {
        self.inner.rebuild(&prev.inner, ctx, element);
    }

    fn rebuild_with_parent(
        &self,
        prev: &Self,
        ctx: &mut Context,
        element: &mut Self::Element,
        parent: Node,
        next_sibling: Option<Node>,
    ) {
        self.inner
            .rebuild_with_parent(&prev.inner, ctx, element, parent, next_sibling);
    }

    fn teardown(&self, ctx: &mut Context, element: &mut Self::Element) {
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
        let (inner_res, inner_msg) = self.inner.handle_event(element, state, event.clone(), ctx);
        let self_node = self.get_node(element);
        if inner_msg.is_some() && ctx.event_handled_node != Some(self_node) {
            return (inner_res, inner_msg);
        }

        if let Event::ThumbScroll { node, context } = event
            && node == self_node
        {
            let msg = (self.handler)(state, context);
            if inner_msg.is_none() && msg.is_some() {
                ctx.event_handled_node = Some(self_node);
            }
            return (EventResult::Handled, merge_messages(inner_msg, msg, ctx));
        }

        (inner_res, inner_msg)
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
        self.inner.recompose(element, ctx, parent, next_sibling);
    }
}

/// Describes the input origin that initiated or sustained a scroll action.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ScrollSource {
    /// Generated by mouse wheel interaction.
    Wheel,
    /// Generated by direct touchpad gesture pan/swipe.
    Touchpad,
    /// Generated by dragging or scrubbing a scrollbar thumb.
    Thumb,
    /// Generated by decaying kinetic momentum / fling physics after gesture release.
    Kinetic,
}

/// Contextual layout and motion payload delivered to scroll event listeners.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollContext {
    /// Horizontal scroll offset in logical pixels.
    pub scroll_x: f32,
    /// Vertical scroll offset in logical pixels.
    pub scroll_y: f32,
    /// Maximum reachable horizontal scroll offset (`content_w - viewport_w`).
    pub max_scroll_x: f32,
    /// Maximum reachable vertical scroll offset (`content_h - viewport_h`).
    pub max_scroll_y: f32,
    /// Width of the viewport container in logical pixels.
    pub viewport_w: f32,
    /// Height of the viewport container in logical pixels.
    pub viewport_h: f32,
    /// Total width of the scrollable content in logical pixels.
    pub content_w: f32,
    /// Total height of the scrollable content in logical pixels.
    pub content_h: f32,
    /// Normalized horizontal scroll progress from 0.0 (left) to 1.0 (right).
    pub scroll_pct_x: f32,
    /// Normalized vertical scroll progress from 0.0 (top) to 1.0 (bottom).
    pub scroll_pct_y: f32,
    /// Horizontal pixel delta scrolled since the previous scroll event.
    pub delta_x: f32,
    /// Vertical pixel delta scrolled since the previous scroll event.
    pub delta_y: f32,
    /// Origin input mechanism that produced this scroll motion.
    pub source: ScrollSource,
}

impl ScrollContext {
    /// Constructs a `ScrollContext` from the layout and constraint metrics of a node.
    pub fn from_node(
        node: Node,
        context: &Context,
        prev_scroll_x: f32,
        prev_scroll_y: f32,
        source: ScrollSource,
    ) -> Option<Self> {
        let computed = node.get_computed(context)?;
        let constraints = node.get_constraints(context).unwrap_or_default();
        let content_w = computed.content_w.max(computed.w);
        let content_h = node.compute_content_height(context);
        let max_scroll_x = (content_w - computed.w).max(0.0);
        let max_scroll_y = (content_h - computed.h).max(0.0);

        let scroll_x = constraints.resolved_scroll_x(max_scroll_x);
        let scroll_y = constraints.resolved_scroll_y(max_scroll_y);

        let scroll_pct_x = if max_scroll_x > 0.0 {
            (scroll_x / max_scroll_x).clamp(0.0, 1.0)
        } else {
            0.0
        };

        let scroll_pct_y = if max_scroll_y > 0.0 {
            (scroll_y / max_scroll_y).clamp(0.0, 1.0)
        } else {
            0.0
        };

        let prev_x = if prev_scroll_x < 0.0 {
            let pct = (-prev_scroll_x - 0.0001).clamp(0.0, 1.0);
            pct * max_scroll_x
        } else {
            prev_scroll_x
        };
        let prev_y = if prev_scroll_y < 0.0 {
            let pct = (-prev_scroll_y - 0.0001).clamp(0.0, 1.0);
            pct * max_scroll_y
        } else {
            prev_scroll_y
        };

        let delta_x = scroll_x - prev_x;
        let delta_y = scroll_y - prev_y;

        Some(Self {
            scroll_x,
            scroll_y,
            max_scroll_x,
            max_scroll_y,
            viewport_w: computed.w,
            viewport_h: computed.h,
            content_w,
            content_h,
            scroll_pct_x,
            scroll_pct_y,
            delta_x,
            delta_y,
            source,
        })
    }

    /// Normalized vertical scroll progress from 0.0 (top) to 1.0 (bottom) (alias for [`scroll_pct_y`](Self::scroll_pct_y)).
    pub fn scroll_pct(&self) -> f32 {
        self.scroll_pct_y
    }

    /// Whether the view is scrolled to the top edge (within 0.001 logical pixel tolerance).
    pub fn is_at_top(&self) -> bool {
        self.scroll_y <= 0.001
    }

    /// Whether the view is scrolled to the bottom edge (within 0.001 logical pixel tolerance).
    pub fn is_at_bottom(&self) -> bool {
        self.scroll_y >= self.max_scroll_y - 0.001
    }

    /// Whether the view is scrolled to the left/start edge (within 0.001 logical pixel tolerance).
    pub fn is_at_start(&self) -> bool {
        self.scroll_x <= 0.001
    }

    /// Whether the view is scrolled to the right/end edge (within 0.001 logical pixel tolerance).
    pub fn is_at_end(&self) -> bool {
        self.scroll_x >= self.max_scroll_x - 0.001
    }
}

/// A wrapper view that attaches a general scroll event listener to an inner view.
pub struct ScrollHandler<State, V, F> {
    pub(crate) inner: V,
    pub(crate) handler: Rc<F>,
    pub(crate) _marker: std::marker::PhantomData<State>,
}

impl<State, V: View<State>, F> View<State> for ScrollHandler<State, V, F>
where
    V::Message: 'static,
    F: Fn(&State, ScrollContext) -> Option<V::Message> + 'static,
{
    type Element = V::Element;
    type Message = V::Message;

    fn build(&self, ctx: &mut Context) -> Self::Element {
        self.inner.build(ctx)
    }

    fn rebuild(&self, prev: &Self, ctx: &mut Context, element: &mut Self::Element) {
        self.inner.rebuild(&prev.inner, ctx, element);
    }

    fn rebuild_with_parent(
        &self,
        prev: &Self,
        ctx: &mut Context,
        element: &mut Self::Element,
        parent: Node,
        next_sibling: Option<Node>,
    ) {
        self.inner
            .rebuild_with_parent(&prev.inner, ctx, element, parent, next_sibling);
    }

    fn teardown(&self, ctx: &mut Context, element: &mut Self::Element) {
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
        let (inner_res, inner_msg) = self.inner.handle_event(element, state, event.clone(), ctx);
        let self_node = self.get_node(element);
        if inner_msg.is_some() && ctx.event_handled_node != Some(self_node) {
            return (inner_res, inner_msg);
        }

        if let Event::Scroll { node, context } = event
            && node == self_node
        {
            let msg = (self.handler)(state, context);
            if inner_msg.is_none() && msg.is_some() {
                ctx.event_handled_node = Some(self_node);
            }
            return (EventResult::Handled, merge_messages(inner_msg, msg, ctx));
        }

        (inner_res, inner_msg)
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
        self.inner.recompose(element, ctx, parent, next_sibling);
    }
}

/// The raw wheel or touchpad scroll delivered to [`ViewEventExt::on_wheel`]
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
/// Created via [`ViewEventExt::on_wheel`].
pub struct WheelHandler<State, V, F> {
    pub(crate) inner: V,
    pub(crate) handler: Rc<F>,
    pub(crate) _marker: std::marker::PhantomData<State>,
}

impl<State, V: View<State>, F> View<State> for WheelHandler<State, V, F>
where
    V::Message: 'static,
    F: Fn(&State, WheelContext) -> Option<V::Message> + 'static,
{
    type Element = V::Element;
    type Message = V::Message;

    fn build(&self, ctx: &mut Context) -> Self::Element {
        self.inner.build(ctx)
    }

    fn rebuild(&self, prev: &Self, ctx: &mut Context, element: &mut Self::Element) {
        self.inner.rebuild(&prev.inner, ctx, element);
    }

    fn rebuild_with_parent(
        &self,
        prev: &Self,
        ctx: &mut Context,
        element: &mut Self::Element,
        parent: Node,
        next_sibling: Option<Node>,
    ) {
        self.inner
            .rebuild_with_parent(&prev.inner, ctx, element, parent, next_sibling);
    }

    fn teardown(&self, ctx: &mut Context, element: &mut Self::Element) {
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
        let (inner_res, inner_msg) = self.inner.handle_event(element, state, event.clone(), ctx);
        let self_node = self.get_node(element);
        if inner_msg.is_some() && ctx.event_handled_node != Some(self_node) {
            return (inner_res, inner_msg);
        }
        // A wheel listener deeper in the tree took this scroll.
        if ctx.wheel_claimed_by.is_some_and(|n| n != self_node) {
            return (inner_res, inner_msg);
        }

        if let Event::MouseWheel {
            delta_x,
            delta_y,
            is_touchpad,
            phase,
            hit_nodes,
        } = &event
            && hit_nodes.contains(&self_node)
        {
            let msg = (self.handler)(
                state,
                WheelContext {
                    delta_x: *delta_x,
                    delta_y: *delta_y,
                    is_touchpad: *is_touchpad,
                    phase: *phase,
                    modifiers: ctx.modifiers,
                },
            );
            if msg.is_none() {
                return (inner_res, inner_msg);
            }
            ctx.wheel_claimed_by = Some(self_node);
            if inner_msg.is_none() {
                ctx.event_handled_node = Some(self_node);
            }
            return (EventResult::Handled, merge_messages(inner_msg, msg, ctx));
        }

        (inner_res, inner_msg)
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
        self.inner.recompose(element, ctx, parent, next_sibling);
    }
}

/// A wrapper view that attaches a frame tick listener to an inner view.
pub struct TickHandler<State, V, F> {
    pub(crate) inner: V,
    pub(crate) handler: Rc<F>,
    pub(crate) _marker: std::marker::PhantomData<State>,
}

impl<State, V: View<State>, F> View<State> for TickHandler<State, V, F>
where
    V::Message: 'static,
    F: Fn(&State, f32) -> Option<V::Message> + 'static,
{
    type Element = V::Element;
    type Message = V::Message;

    fn build(&self, ctx: &mut Context) -> Self::Element {
        self.inner.build(ctx)
    }

    fn rebuild(&self, prev: &Self, ctx: &mut Context, element: &mut Self::Element) {
        self.inner.rebuild(&prev.inner, ctx, element);
    }

    fn rebuild_with_parent(
        &self,
        prev: &Self,
        ctx: &mut Context,
        element: &mut Self::Element,
        parent: Node,
        next_sibling: Option<Node>,
    ) {
        self.inner
            .rebuild_with_parent(&prev.inner, ctx, element, parent, next_sibling);
    }

    fn teardown(&self, ctx: &mut Context, element: &mut Self::Element) {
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
        let (inner_res, inner_msg) = self.inner.handle_event(element, state, event.clone(), ctx);

        if let Event::Tick { dt } = event
            && let Some(msg) = (self.handler)(state, dt)
        {
            if inner_msg.is_none() {
                ctx.event_handled_node = Some(self.get_node(element));
            }
            return (
                EventResult::Handled,
                merge_messages(inner_msg, Some(msg), ctx),
            );
        }

        (inner_res, inner_msg)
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
        self.inner.recompose(element, ctx, parent, next_sibling);
    }
}

/// A wrapper view that attaches an OS theme change listener to an inner view.
pub struct ThemeHandler<State, V, F> {
    pub(crate) inner: V,
    pub(crate) handler: Rc<F>,
    pub(crate) _marker: std::marker::PhantomData<State>,
}

impl<State, V: View<State>, F> View<State> for ThemeHandler<State, V, F>
where
    V::Message: 'static,
    F: Fn(&State, ::winit::window::Theme) -> Option<V::Message> + 'static,
{
    type Element = V::Element;
    type Message = V::Message;

    fn build(&self, ctx: &mut Context) -> Self::Element {
        self.inner.build(ctx)
    }

    fn rebuild(&self, prev: &Self, ctx: &mut Context, element: &mut Self::Element) {
        self.inner.rebuild(&prev.inner, ctx, element);
    }

    fn rebuild_with_parent(
        &self,
        prev: &Self,
        ctx: &mut Context,
        element: &mut Self::Element,
        parent: Node,
        next_sibling: Option<Node>,
    ) {
        self.inner
            .rebuild_with_parent(&prev.inner, ctx, element, parent, next_sibling);
    }

    fn teardown(&self, ctx: &mut Context, element: &mut Self::Element) {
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
        let (inner_res, inner_msg) = self.inner.handle_event(element, state, event.clone(), ctx);

        if let Event::ThemeChanged(theme) = event
            && let Some(msg) = (self.handler)(state, theme)
        {
            if inner_msg.is_none() {
                ctx.event_handled_node = Some(self.get_node(element));
            }
            return (
                EventResult::Handled,
                merge_messages(inner_msg, Some(msg), ctx),
            );
        }

        (inner_res, inner_msg)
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
        self.inner.recompose(element, ctx, parent, next_sibling);
    }
}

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
    pub modifiers: winit::keyboard::ModifiersState,
}

/// A wrapper view that attaches a pointer-captured drag gesture to an inner view.
pub struct DragHandler<State, V, F> {
    pub(crate) inner: V,
    pub(crate) policy: crate::CursorGrabPolicy,
    pub(crate) handler: Rc<F>,
    pub(crate) _marker: std::marker::PhantomData<State>,
}

/// Persistent element state for [`DragHandler`].
pub struct DragElement<VEl> {
    pub(crate) inner_element: VEl,
    pub(crate) is_dragging: bool,
    pub(crate) start_pos: (f32, f32),
    pub(crate) last_pos: (f32, f32),
    pub(crate) total_delta: (f32, f32),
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

    fn rebuild(&self, prev: &Self, ctx: &mut Context, element: &mut Self::Element) {
        self.inner
            .rebuild(&prev.inner, ctx, &mut element.inner_element);
    }

    fn rebuild_with_parent(
        &self,
        prev: &Self,
        ctx: &mut Context,
        element: &mut Self::Element,
        parent: Node,
        next_sibling: Option<Node>,
    ) {
        self.inner.rebuild_with_parent(
            &prev.inner,
            ctx,
            &mut element.inner_element,
            parent,
            next_sibling,
        );
    }

    fn teardown(&self, ctx: &mut Context, element: &mut Self::Element) {
        if element.is_dragging {
            element.is_dragging = false;
            ctx.release_pointer();
        }
        self.inner.teardown(ctx, &mut element.inner_element);
    }

    fn get_node(&self, element: &Self::Element) -> Node {
        self.inner.get_node(&element.inner_element)
    }

    fn handle_event(
        &self,
        element: &mut Self::Element,
        state: &State,
        event: Event,
        ctx: &mut Context,
    ) -> (EventResult, Option<Self::Message>) {
        let self_node = self.get_node(element);

        let (inner_res, inner_msg) =
            self.inner
                .handle_event(&mut element.inner_element, state, event.clone(), ctx);
        let bypass_for_active_drag = element.is_dragging
            && matches!(
                &event,
                Event::MouseInput {
                    button: winit::event::MouseButton::Left,
                    pressed: false,
                    ..
                } | Event::CursorMoved { .. }
            );
        if inner_msg.is_some()
            && ctx.event_handled_node != Some(self_node)
            && !bypass_for_active_drag
        {
            return (inner_res, inner_msg);
        }

        let mut handled = EventResult::Ignored;
        let mut emitted_msg = None;

        match &event {
            Event::MouseInput {
                button,
                pressed,
                x,
                y,
                hit_nodes,
            } => {
                if *button == winit::event::MouseButton::Left {
                    if *pressed {
                        if hit_nodes.contains(&self_node) && !element.is_dragging {
                            element.is_dragging = true;
                            element.start_pos = (*x, *y);
                            element.last_pos = (*x, *y);
                            element.total_delta = (0.0, 0.0);
                            ctx.capture_pointer(self_node, self.policy);

                            let drag_ctx = DragContext {
                                phase: DragPhase::Start,
                                start_pos: element.start_pos,
                                current_pos: (*x, *y),
                                delta: (0.0, 0.0),
                                total_delta: (0.0, 0.0),
                                modifiers: ctx.modifiers,
                            };
                            emitted_msg = (self.handler)(state, drag_ctx);
                            handled = EventResult::Handled;
                        }
                    } else if element.is_dragging {
                        element.is_dragging = false;
                        ctx.release_pointer();

                        let delta = (*x - element.last_pos.0, *y - element.last_pos.1);
                        element.total_delta.0 += delta.0;
                        element.total_delta.1 += delta.1;

                        let drag_ctx = DragContext {
                            phase: DragPhase::End,
                            start_pos: element.start_pos,
                            current_pos: (*x, *y),
                            delta,
                            total_delta: element.total_delta,
                            modifiers: ctx.modifiers,
                        };
                        emitted_msg = (self.handler)(state, drag_ctx);
                        handled = EventResult::Handled;
                    }
                }
            }
            Event::CursorMoved {
                x,
                y,
                delta_x,
                delta_y,
                ..
            } if element.is_dragging => {
                let delta = if self.policy == crate::CursorGrabPolicy::Locked {
                    (*delta_x, *delta_y)
                } else {
                    (*x - element.last_pos.0, *y - element.last_pos.1)
                };
                element.last_pos = (*x, *y);
                element.total_delta.0 += delta.0;
                element.total_delta.1 += delta.1;

                let drag_ctx = DragContext {
                    phase: DragPhase::Move,
                    start_pos: element.start_pos,
                    current_pos: (*x, *y),
                    delta,
                    total_delta: element.total_delta,
                    modifiers: ctx.modifiers,
                };
                emitted_msg = (self.handler)(state, drag_ctx);
                handled = EventResult::Handled;
            }
            _ => {}
        }

        if inner_msg.is_none() && emitted_msg.is_some() {
            ctx.event_handled_node = Some(self_node);
        }
        (
            handled.or(inner_res),
            merge_messages(inner_msg, emitted_msg, ctx),
        )
    }

    fn on_layout(
        &self,
        element: &mut Self::Element,
        computed: crate::layout::Computed,
        ctx: &mut Context,
    ) {
        self.inner
            .on_layout(&mut element.inner_element, computed, ctx);
    }

    fn recompose(
        &self,
        element: &mut Self::Element,
        ctx: &mut Context,
        parent: Option<Node>,
        next_sibling: Option<Node>,
    ) {
        self.inner
            .recompose(&mut element.inner_element, ctx, parent, next_sibling);
    }
}

/// Contextual payload passed to keyboard event listeners.
#[derive(Clone, Debug)]
pub struct KeyEventContext {
    /// The resolved logical key representation (character or named key).
    pub logical_key: winit::keyboard::Key,
    /// Physical scancode on the hardware keyboard, independent of OS keyboard layout.
    pub physical_key: winit::keyboard::PhysicalKey,
    /// UTF-8 text representation generated by this key event, if any.
    pub text: Option<String>,
    /// `true` if generated by the OS key-repeat timer while holding down the key.
    pub repeat: bool,
    /// Active keyboard modifier state (Shift, Ctrl, Alt, Meta).
    pub modifiers: winit::keyboard::ModifiersState,
}

impl KeyEventContext {
    /// Returns `true` if the logical key matches `key_str` (case-insensitive for characters).
    pub fn key_matches(&self, key_str: &str) -> bool {
        match &self.logical_key {
            winit::keyboard::Key::Character(c) => c.eq_ignore_ascii_case(key_str),
            winit::keyboard::Key::Named(named) => {
                let name = format!("{:?}", named);
                name.eq_ignore_ascii_case(key_str)
            }
            _ => false,
        }
    }

    /// Returns `true` if the Escape key was pressed.
    pub fn is_escape(&self) -> bool {
        self.logical_key == winit::keyboard::Key::Named(winit::keyboard::NamedKey::Escape)
    }

    /// Returns `true` if the Enter or Return key was pressed.
    pub fn is_enter(&self) -> bool {
        matches!(
            self.logical_key,
            winit::keyboard::Key::Named(winit::keyboard::NamedKey::Enter)
        ) || matches!(self.text.as_deref(), Some("\r") | Some("\n"))
    }

    /// Returns `true` if the Space key was pressed.
    pub fn is_space(&self) -> bool {
        self.logical_key == " "
            || matches!(self.logical_key, winit::keyboard::Key::Character(ref s) if s == " ")
    }

    /// Returns `true` if the Tab key was pressed.
    pub fn is_tab(&self) -> bool {
        self.logical_key == winit::keyboard::Key::Named(winit::keyboard::NamedKey::Tab)
    }

    /// Returns `true` if the Control key is currently held.
    pub fn with_ctrl(&self) -> bool {
        self.modifiers.control_key()
    }

    /// Returns `true` if the Shift key is currently held.
    pub fn with_shift(&self) -> bool {
        self.modifiers.shift_key()
    }

    /// Returns `true` if the Alt / Option key is currently held.
    pub fn with_alt(&self) -> bool {
        self.modifiers.alt_key()
    }

    /// Returns `true` if the Super / Meta / Windows / Command key is currently held.
    pub fn with_super(&self) -> bool {
        self.modifiers.meta_key()
    }
}

/// Action trigger kind for keyboard handlers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyActionKind {
    /// Fired when key is initially pressed down (excluding repeat).
    Down,
    /// Fired when key is released.
    Up,
    /// Fired on initial press and auto-repeat keystrokes.
    Press,
}

/// Scope of keyboard listening.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyScope {
    /// Fired only when the attached view's node has keyboard focus.
    Focused,
    /// Fired globally across the window regardless of focus.
    Global,
}

/// A wrapper view that attaches a keyboard listener to an inner view.
pub struct KeyHandler<State, V, F> {
    pub(crate) inner: V,
    pub(crate) action: KeyActionKind,
    pub(crate) scope: KeyScope,
    pub(crate) handler: Rc<F>,
    pub(crate) _marker: std::marker::PhantomData<State>,
}

impl<State, V: View<State>, F> View<State> for KeyHandler<State, V, F>
where
    V::Message: 'static,
    F: Fn(&State, KeyEventContext) -> Option<V::Message> + 'static,
{
    type Element = V::Element;
    type Message = V::Message;

    fn build(&self, ctx: &mut Context) -> Self::Element {
        self.inner.build(ctx)
    }

    fn rebuild(&self, prev: &Self, ctx: &mut Context, element: &mut Self::Element) {
        self.inner.rebuild(&prev.inner, ctx, element);
    }

    fn rebuild_with_parent(
        &self,
        prev: &Self,
        ctx: &mut Context,
        element: &mut Self::Element,
        parent: Node,
        next_sibling: Option<Node>,
    ) {
        self.inner
            .rebuild_with_parent(&prev.inner, ctx, element, parent, next_sibling);
    }

    fn teardown(&self, ctx: &mut Context, element: &mut Self::Element) {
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
        let (inner_res, inner_msg) = self.inner.handle_event(element, state, event.clone(), ctx);
        let self_node = self.get_node(element);
        if inner_msg.is_some() && ctx.event_handled_node != Some(self_node) {
            return (inner_res, inner_msg);
        }

        let mut handled = EventResult::Ignored;
        let mut emitted_msg = None;

        if let Event::KeyboardInput { event: k_event, .. } = &event {
            let is_focused = Some(self.get_node(element)) == ctx.focused_node();
            let scope_ok = match self.scope {
                KeyScope::Focused => is_focused,
                KeyScope::Global => true,
            };

            if scope_ok {
                let matches_action = match self.action {
                    KeyActionKind::Down => k_event.state.is_pressed() && !k_event.repeat,
                    KeyActionKind::Up => !k_event.state.is_pressed(),
                    KeyActionKind::Press => k_event.state.is_pressed(),
                };

                if matches_action {
                    let key_ctx = KeyEventContext {
                        logical_key: k_event.logical_key.clone(),
                        physical_key: k_event.physical_key,
                        text: k_event.text.as_ref().map(|s| s.to_string()),
                        repeat: k_event.repeat,
                        modifiers: ctx.modifiers,
                    };
                    emitted_msg = (self.handler)(state, key_ctx);
                    if emitted_msg.is_some() {
                        handled = EventResult::Handled;
                    }
                }
            }
        }

        if inner_msg.is_none() && emitted_msg.is_some() {
            ctx.event_handled_node = Some(self_node);
        }
        (
            handled.or(inner_res),
            merge_messages(inner_msg, emitted_msg, ctx),
        )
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
        self.inner.recompose(element, ctx, parent, next_sibling);
    }
}

#[cfg(test)]
mod tests;

/// Persistent element state for a [`ResizeHandler`], tracking the last observed size so the
/// handler fires only when dimensions actually change.
pub struct ResizeElement<VEl> {
    pub(crate) inner_element: VEl,
    pub(crate) last_computed: Option<crate::layout::Computed>,
    pub(crate) pending_computed: Option<crate::layout::Computed>,
}

/// A wrapper view that fires a closure whenever the wrapped view's resolved layout dimensions change.
///
/// Created via [`ViewEventExt::on_resize`].
pub struct ResizeHandler<State, V, F> {
    pub(crate) inner: V,
    pub(crate) handler: Rc<F>,
    pub(crate) _marker: std::marker::PhantomData<State>,
}

impl<State, V: View<State>, F> View<State> for ResizeHandler<State, V, F>
where
    V::Message: 'static,
    F: Fn(&State, crate::layout::Computed) -> Option<V::Message> + 'static,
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

    fn rebuild(&self, prev: &Self, ctx: &mut Context, element: &mut Self::Element) {
        self.inner
            .rebuild(&prev.inner, ctx, &mut element.inner_element);
    }

    fn rebuild_with_parent(
        &self,
        prev: &Self,
        ctx: &mut Context,
        element: &mut Self::Element,
        parent: Node,
        next_sibling: Option<Node>,
    ) {
        self.inner.rebuild_with_parent(
            &prev.inner,
            ctx,
            &mut element.inner_element,
            parent,
            next_sibling,
        );
    }

    fn teardown(&self, ctx: &mut Context, element: &mut Self::Element) {
        self.inner.teardown(ctx, &mut element.inner_element);
    }

    fn get_node(&self, element: &Self::Element) -> Node {
        self.inner.get_node(&element.inner_element)
    }

    fn handle_event(
        &self,
        element: &mut Self::Element,
        state: &State,
        event: Event,
        ctx: &mut Context,
    ) -> (EventResult, Option<Self::Message>) {
        // On the first Tick after a layout pass, emit the resize message if dimensions changed.
        if let Event::Tick { .. } = event
            && let Some(computed) = element.pending_computed.take()
            && let Some(msg) = (self.handler)(state, computed)
        {
            let (_inner_res, inner_msg) =
                self.inner
                    .handle_event(&mut element.inner_element, state, event, ctx);
            if inner_msg.is_none() {
                ctx.event_handled_node = Some(self.get_node(element));
            }
            return (
                EventResult::Handled,
                merge_messages(inner_msg, Some(msg), ctx),
            );
        }
        self.inner
            .handle_event(&mut element.inner_element, state, event, ctx)
    }

    fn on_layout(
        &self,
        element: &mut Self::Element,
        computed: crate::layout::Computed,
        ctx: &mut Context,
    ) {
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

    fn recompose(
        &self,
        element: &mut Self::Element,
        ctx: &mut Context,
        parent: Option<Node>,
        next_sibling: Option<Node>,
    ) {
        self.inner
            .recompose(&mut element.inner_element, ctx, parent, next_sibling);
    }
}

#[cfg(test)]
mod resize_tests;
