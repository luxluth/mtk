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
mod tests {
    use super::*;
    use crate::KeyEvent;
    use crate::ui::widgets::{row, text};

    #[derive(Clone, Debug, PartialEq)]
    enum TestMsg {
        ParentClick,
        ChildClick,
    }

    #[test]
    fn test_nested_event_handler_child_priority() {
        let mut ctx = Context::new();

        let child_view = row((text::<_, TestMsg>("Child"),))
            .on_event(EventKind::Click, |_| Some(TestMsg::ChildClick));

        let parent_view = row((child_view, text::<_, TestMsg>("Parent Text")))
            .on_event(EventKind::Click, |_| Some(TestMsg::ParentClick));

        let mut element = View::<()>::build(&parent_view, &mut ctx);
        let parent_node = View::<()>::get_node(&parent_view, &element);
        let child_node =
            View::<()>::get_node(&parent_view.inner.children.0, &element.inner_element.1.0);

        // 1. Click child node: both child and parent are in hit_nodes
        // Press on child
        let (res_down, msg_down) = View::<()>::handle_event(
            &parent_view,
            &mut element,
            &(),
            Event::MouseInput {
                button: winit::event::MouseButton::Left,
                pressed: true,
                hit_nodes: vec![child_node, parent_node],
                x: 0.0,
                y: 0.0,
            },
            &mut ctx,
        );
        // The child's click handler takes the press (an `os_draggable` around
        // them leaves it), but sends nothing yet.
        assert_eq!(res_down, EventResult::Handled);
        assert_eq!(msg_down, None);

        // Release on child: child handler must fire, parent handler must NOT fire
        let (res_up, msg_up) = View::<()>::handle_event(
            &parent_view,
            &mut element,
            &(),
            Event::MouseInput {
                button: winit::event::MouseButton::Left,
                pressed: false,
                hit_nodes: vec![child_node, parent_node],
                x: 0.0,
                y: 0.0,
            },
            &mut ctx,
        );
        assert_eq!(res_up, EventResult::Handled);
        assert_eq!(msg_up, Some(TestMsg::ChildClick));

        // 2. Click parent node directly (child not hit)
        let (p_down_res, p_down_msg) = View::<()>::handle_event(
            &parent_view,
            &mut element,
            &(),
            Event::MouseInput {
                button: winit::event::MouseButton::Left,
                pressed: true,
                hit_nodes: vec![parent_node],
                x: 0.0,
                y: 0.0,
            },
            &mut ctx,
        );
        assert_eq!(p_down_res, EventResult::Handled);
        assert_eq!(p_down_msg, None);

        let (p_up_res, p_up_msg) = View::<()>::handle_event(
            &parent_view,
            &mut element,
            &(),
            Event::MouseInput {
                button: winit::event::MouseButton::Left,
                pressed: false,
                hit_nodes: vec![parent_node],
                x: 0.0,
                y: 0.0,
            },
            &mut ctx,
        );
        assert_eq!(p_up_res, EventResult::Handled);
        assert_eq!(p_up_msg, Some(TestMsg::ParentClick));
    }

    #[test]
    fn test_chained_press_and_release() {
        #[derive(Clone, Debug, PartialEq)]
        enum BtnMsg {
            Press,
            Release,
        }

        let mut ctx = Context::new();
        let btn_view = text::<_, BtnMsg>("7")
            .on_event(EventKind::Press, |_| Some(BtnMsg::Press))
            .on_event(EventKind::Release, |_| Some(BtnMsg::Release));

        let mut element = View::<()>::build(&btn_view, &mut ctx);
        let btn_node = View::<()>::get_node(&btn_view, &element);

        // 1. Mouse down on button
        let (down_res, down_msg) = View::<()>::handle_event(
            &btn_view,
            &mut element,
            &(),
            Event::MouseInput {
                button: winit::event::MouseButton::Left,
                pressed: true,
                hit_nodes: vec![btn_node],
                x: 0.0,
                y: 0.0,
            },
            &mut ctx,
        );
        assert_eq!(down_res, EventResult::Handled);
        assert_eq!(down_msg, Some(BtnMsg::Press));

        // 2. Mouse up on button -> Release MUST fire
        let (up_res, up_msg) = View::<()>::handle_event(
            &btn_view,
            &mut element,
            &(),
            Event::MouseInput {
                button: winit::event::MouseButton::Left,
                pressed: false,
                hit_nodes: vec![btn_node],
                x: 0.0,
                y: 0.0,
            },
            &mut ctx,
        );
        assert_eq!(up_res, EventResult::Handled);
        assert_eq!(up_msg, Some(BtnMsg::Release));
    }

    #[test]
    fn test_drag_gesture_lifecycle() {
        #[derive(Clone, Debug, PartialEq)]
        enum DragMsg {
            Drag(DragPhase, (f32, f32), (f32, f32)),
        }

        let mut ctx = Context::new();
        let target = text::<_, DragMsg>("Draggable")
            .on_drag(|_state, d| Some(DragMsg::Drag(d.phase, d.delta, d.total_delta)));

        let mut element = View::<()>::build(&target, &mut ctx);
        let node = View::<()>::get_node(&target, &element);

        assert!(!ctx.has_pointer_capture());
        assert!(!ctx.is_pointer_captured(node));

        // 1. Mouse down on draggable target -> Starts drag and captures pointer
        let (start_res, start_msg) = View::<()>::handle_event(
            &target,
            &mut element,
            &(),
            Event::MouseInput {
                button: winit::event::MouseButton::Left,
                pressed: true,
                hit_nodes: vec![node],
                x: 50.0,
                y: 50.0,
            },
            &mut ctx,
        );
        assert_eq!(start_res, EventResult::Handled);
        assert_eq!(
            start_msg,
            Some(DragMsg::Drag(DragPhase::Start, (0.0, 0.0), (0.0, 0.0)))
        );
        assert!(ctx.has_pointer_capture());
        assert!(ctx.is_pointer_captured(node));
        assert_eq!(ctx.captured_node(), Some(node));

        // 2. Mouse move (even if hit_nodes doesn't include node, pointer is captured)
        let (move_res, move_msg) = View::<()>::handle_event(
            &target,
            &mut element,
            &(),
            Event::CursorMoved {
                x: 75.0,
                y: 60.0,
                delta_x: 25.0,
                delta_y: 10.0,
                hit_nodes: vec![],
            },
            &mut ctx,
        );
        assert_eq!(move_res, EventResult::Handled);
        assert_eq!(
            move_msg,
            Some(DragMsg::Drag(DragPhase::Move, (25.0, 10.0), (25.0, 10.0)))
        );

        // 3. Second mouse move
        let (move2_res, move2_msg) = View::<()>::handle_event(
            &target,
            &mut element,
            &(),
            Event::CursorMoved {
                x: 80.0,
                y: 70.0,
                delta_x: 5.0,
                delta_y: 10.0,
                hit_nodes: vec![],
            },
            &mut ctx,
        );
        assert_eq!(move2_res, EventResult::Handled);
        assert_eq!(
            move2_msg,
            Some(DragMsg::Drag(DragPhase::Move, (5.0, 10.0), (30.0, 20.0)))
        );

        // 4. Mouse up -> Ends drag and releases pointer
        let (end_res, end_msg) = View::<()>::handle_event(
            &target,
            &mut element,
            &(),
            Event::MouseInput {
                button: winit::event::MouseButton::Left,
                pressed: false,
                hit_nodes: vec![],
                x: 80.0,
                y: 70.0,
            },
            &mut ctx,
        );
        assert_eq!(end_res, EventResult::Handled);
        assert_eq!(
            end_msg,
            Some(DragMsg::Drag(DragPhase::End, (0.0, 0.0), (30.0, 20.0)))
        );
        assert!(!ctx.has_pointer_capture());
        assert_eq!(ctx.captured_node(), None);
    }

    #[test]
    fn test_drag_relative_gesture() {
        #[derive(Clone, Debug, PartialEq)]
        enum RelMsg {
            Delta(f32, f32),
        }

        let mut ctx = Context::new();
        let dial = text::<_, RelMsg>("Dial")
            .on_drag_relative(|_state, d| Some(RelMsg::Delta(d.delta.0, d.delta.1)));

        let mut element = View::<()>::build(&dial, &mut ctx);
        let node = View::<()>::get_node(&dial, &element);

        // Mouse down
        let _ = View::<()>::handle_event(
            &dial,
            &mut element,
            &(),
            Event::MouseInput {
                button: winit::event::MouseButton::Left,
                pressed: true,
                hit_nodes: vec![node],
                x: 100.0,
                y: 100.0,
            },
            &mut ctx,
        );
        assert!(ctx.has_pointer_capture());
        assert_eq!(
            ctx.captured_pointer.as_ref().map(|c| c.policy),
            Some(crate::CursorGrabPolicy::Locked)
        );

        // Mouse motion with raw hardware delta
        let (res, msg) = View::<()>::handle_event(
            &dial,
            &mut element,
            &(),
            Event::CursorMoved {
                x: 100.0,
                y: 100.0,
                delta_x: 12.5,
                delta_y: -4.0,
                hit_nodes: vec![],
            },
            &mut ctx,
        );
        assert_eq!(res, EventResult::Handled);
        assert_eq!(msg, Some(RelMsg::Delta(12.5, -4.0)));

        // Release
        let _ = View::<()>::handle_event(
            &dial,
            &mut element,
            &(),
            Event::MouseInput {
                button: winit::event::MouseButton::Left,
                pressed: false,
                hit_nodes: vec![],
                x: 100.0,
                y: 100.0,
            },
            &mut ctx,
        );
        assert!(!ctx.has_pointer_capture());
    }

    #[test]
    fn test_key_events_focused_and_global() {
        #[derive(Clone, Debug, PartialEq)]
        enum KeyMsg {
            EscPressed,
            EnterUp,
            GlobalA,
        }

        let mut ctx = Context::new();
        let editor_input = text::<_, KeyMsg>("Input")
            .on_key_down(|_state, key| {
                if key.is_escape() {
                    Some(KeyMsg::EscPressed)
                } else {
                    None
                }
            })
            .on_key_up(|_state, key| {
                if key.is_enter() {
                    Some(KeyMsg::EnterUp)
                } else {
                    None
                }
            })
            .on_global_key_down(|_state, key| {
                if key.key_matches("a") {
                    Some(KeyMsg::GlobalA)
                } else {
                    None
                }
            });

        let mut element = View::<()>::build(&editor_input, &mut ctx);
        let node = View::<()>::get_node(&editor_input, &element);

        // 1. Without focus, on_key_down(Escape) should NOT fire
        let esc_event = KeyEvent::new(
            winit::keyboard::Key::Named(winit::keyboard::NamedKey::Escape),
            winit::event::ElementState::Pressed,
        );
        let (esc_res, esc_msg) = View::<()>::handle_event(
            &editor_input,
            &mut element,
            &(),
            Event::KeyboardInput {
                event: esc_event.clone(),
                is_synthetic: false,
            },
            &mut ctx,
        );
        assert_eq!(esc_res, EventResult::Ignored);
        assert_eq!(esc_msg, None);

        // 2. Global key down SHOULD fire even without focus
        let mut a_event = KeyEvent::new(
            winit::keyboard::Key::Character("a".into()),
            winit::event::ElementState::Pressed,
        );
        a_event.text = Some("a".into());
        let (a_res, a_msg) = View::<()>::handle_event(
            &editor_input,
            &mut element,
            &(),
            Event::KeyboardInput {
                event: a_event,
                is_synthetic: false,
            },
            &mut ctx,
        );
        assert_eq!(a_res, EventResult::Handled);
        assert_eq!(a_msg, Some(KeyMsg::GlobalA));

        // 3. Now request focus on element
        ctx.request_focus(node);

        // Now on_key_down(Escape) MUST fire
        let (f_res, f_msg) = View::<()>::handle_event(
            &editor_input,
            &mut element,
            &(),
            Event::KeyboardInput {
                event: esc_event,
                is_synthetic: false,
            },
            &mut ctx,
        );
        assert_eq!(f_res, EventResult::Handled);
        assert_eq!(f_msg, Some(KeyMsg::EscPressed));

        // on_key_up(Enter) when released
        let enter_up_event = KeyEvent::new(
            winit::keyboard::Key::Named(winit::keyboard::NamedKey::Enter),
            winit::event::ElementState::Released,
        );
        let (enter_res, enter_msg) = View::<()>::handle_event(
            &editor_input,
            &mut element,
            &(),
            Event::KeyboardInput {
                event: enter_up_event,
                is_synthetic: false,
            },
            &mut ctx,
        );
        assert_eq!(enter_res, EventResult::Handled);
        assert_eq!(enter_msg, Some(KeyMsg::EnterUp));
    }

    #[test]
    fn test_thumb_scroll_handler() {
        use crate::style::Rect;
        use crate::ui::widgets::button;
        let mut ctx = Context::new();

        #[derive(Debug, PartialEq, Clone)]
        struct ScrolledData {
            pct: f32,
            dragging: bool,
            y: f32,
        }

        let inner = button("test");
        let handled = inner.on_thumb_scroll(|_state, ctx| {
            Some(ScrolledData {
                pct: ctx.scroll_pct,
                dragging: ctx.is_dragging,
                y: ctx.thumb.y,
            })
        });

        let mut element = View::<()>::build(&handled, &mut ctx);
        let node = View::<()>::get_node(&handled, &element);

        // Matching node receives event
        let (res, msg) = View::<()>::handle_event(
            &handled,
            &mut element,
            &(),
            Event::ThumbScroll {
                node,
                context: ThumbScrollContext {
                    thumb: Rect {
                        x: 95.0,
                        y: 45.0,
                        w: 5.0,
                        h: 20.0,
                    },
                    scroll_pct: 0.5,
                    is_dragging: true,
                },
            },
            &mut ctx,
        );
        assert_eq!(res, EventResult::Handled);
        assert_eq!(
            msg,
            Some(ScrolledData {
                pct: 0.5,
                dragging: true,
                y: 45.0,
            })
        );

        // Unrelated node does not trigger handler
        let other_node = ctx.create_node();
        let (other_res, other_msg) = View::<()>::handle_event(
            &handled,
            &mut element,
            &(),
            Event::ThumbScroll {
                node: other_node,
                context: ThumbScrollContext {
                    thumb: Rect::default(),
                    scroll_pct: 0.0,
                    is_dragging: false,
                },
            },
            &mut ctx,
        );
        assert_eq!(other_res, EventResult::Ignored);
        assert_eq!(other_msg, None);
    }

    /// `on_wheel` fires over its view only; of nested listeners the innermost
    /// that returns a message takes the wheel, and one returning `None`
    /// leaves it to the next one out.
    #[test]
    fn test_wheel_handler() {
        let mut ctx = Context::new();
        // Whether the inner listener takes the wheel.
        let view = row((
            row((text::<_, &'static str>("inner"),)).on_wheel(|takes: &bool, w| {
                takes.then_some(if w.delta_y < 0.0 {
                    "inner down"
                } else {
                    "inner up"
                })
            }),
        ))
        .on_wheel(|_, _| Some("outer"));
        let mut element = View::<bool>::build(&view, &mut ctx);
        let outer = View::<bool>::get_node(&view, &element);
        let inner = View::<bool>::get_node(&view.inner.children.0, &element.1.0);

        let mut wheel = |takes: bool, hit_nodes: Vec<Node>| {
            ctx.event_handled_node = None;
            ctx.wheel_claimed_by = None;
            let (res, msg) = view.handle_event(
                &mut element,
                &takes,
                Event::MouseWheel {
                    delta_x: 0.0,
                    delta_y: -20.0,
                    is_touchpad: false,
                    phase: winit::event::TouchPhase::Moved,
                    hit_nodes,
                },
                &mut ctx,
            );
            let extra = ctx.drain_extra_messages::<&'static str>();
            assert!(extra.is_empty(), "only one listener answers: {extra:?}");
            (res, msg, ctx.wheel_claimed_by)
        };

        assert_eq!(
            wheel(true, vec![inner, outer]),
            (EventResult::Handled, Some("inner down"), Some(inner))
        );
        assert_eq!(
            wheel(false, vec![inner, outer]),
            (EventResult::Handled, Some("outer"), Some(outer))
        );
        assert_eq!(
            wheel(true, vec![outer]),
            (EventResult::Handled, Some("outer"), Some(outer))
        );
        assert_eq!(wheel(true, vec![]), (EventResult::Ignored, None, None));
    }

    #[test]
    fn test_scroll_handler() {
        use crate::ui::widgets::button;
        let mut ctx = Context::new();

        let inner = button("test");
        let handled = inner.on_scroll(|_state, ctx| Some(ctx.scroll_y));

        let mut element = View::<()>::build(&handled, &mut ctx);
        let node = View::<()>::get_node(&handled, &element);

        let scroll_ctx = ScrollContext {
            scroll_x: 0.0,
            scroll_y: 120.0,
            max_scroll_x: 0.0,
            max_scroll_y: 500.0,
            viewport_w: 200.0,
            viewport_h: 300.0,
            content_w: 200.0,
            content_h: 800.0,
            scroll_pct_x: 0.0,
            scroll_pct_y: 0.24,
            delta_x: 0.0,
            delta_y: 20.0,
            source: ScrollSource::Wheel,
        };

        // Matching node receives event
        let (res, msg) = View::<()>::handle_event(
            &handled,
            &mut element,
            &(),
            Event::Scroll {
                node,
                context: scroll_ctx,
            },
            &mut ctx,
        );
        assert_eq!(res, EventResult::Handled);
        assert_eq!(msg, Some(120.0));

        // Unrelated node does not trigger handler
        let other_node = ctx.create_node();
        let (other_res, other_msg) = View::<()>::handle_event(
            &handled,
            &mut element,
            &(),
            Event::Scroll {
                node: other_node,
                context: scroll_ctx,
            },
            &mut ctx,
        );
        assert_eq!(other_res, EventResult::Ignored);
        assert_eq!(other_msg, None);
    }

    #[test]
    fn test_scroll_context_helpers() {
        let top_start = ScrollContext {
            scroll_x: 0.0,
            scroll_y: 0.0,
            max_scroll_x: 300.0,
            max_scroll_y: 600.0,
            viewport_w: 100.0,
            viewport_h: 100.0,
            content_w: 400.0,
            content_h: 700.0,
            scroll_pct_x: 0.0,
            scroll_pct_y: 0.0,
            delta_x: 0.0,
            delta_y: 0.0,
            source: ScrollSource::Touchpad,
        };
        assert!(top_start.is_at_top());
        assert!(top_start.is_at_start());
        assert!(!top_start.is_at_bottom());
        assert!(!top_start.is_at_end());
        assert_eq!(top_start.scroll_pct(), 0.0);

        let bottom_end = ScrollContext {
            scroll_x: 300.0,
            scroll_y: 600.0,
            max_scroll_x: 300.0,
            max_scroll_y: 600.0,
            viewport_w: 100.0,
            viewport_h: 100.0,
            content_w: 400.0,
            content_h: 700.0,
            scroll_pct_x: 1.0,
            scroll_pct_y: 1.0,
            delta_x: 10.0,
            delta_y: 15.0,
            source: ScrollSource::Thumb,
        };
        assert!(!bottom_end.is_at_top());
        assert!(!bottom_end.is_at_start());
        assert!(bottom_end.is_at_bottom());
        assert!(bottom_end.is_at_end());
        assert_eq!(bottom_end.scroll_pct(), 1.0);
    }

    #[test]
    fn test_scroll_context_from_node() {
        let mut ctx = Context::new();
        let node = ctx.create_node();

        node.update_constraints(&mut ctx, |c| {
            c.width = crate::style::Size::px(200.0);
            c.height = crate::style::Size::px(100.0);
            c.scroll.y = 50.0;
            c.scroll.x = 25.0;
        });

        // Compute layout
        ctx.root_attach(node);
        ctx.compute_layout(800.0, 600.0);

        let scroll_ctx = ScrollContext::from_node(node, &ctx, 10.0, 30.0, ScrollSource::Kinetic)
            .expect("ScrollContext should be generated for laid out node");

        assert_eq!(scroll_ctx.scroll_x, 25.0);
        assert_eq!(scroll_ctx.scroll_y, 50.0);
        assert_eq!(scroll_ctx.delta_x, 15.0);
        assert_eq!(scroll_ctx.delta_y, 20.0);
        assert_eq!(scroll_ctx.source, ScrollSource::Kinetic);
        assert_eq!(scroll_ctx.viewport_w, 200.0);
        assert_eq!(scroll_ctx.viewport_h, 100.0);
    }

    #[test]
    fn test_mouse_button_discrimination_left_right_middle() {
        #[derive(Clone, Debug, PartialEq)]
        enum ClickMsg {
            Left,
            Right,
            Middle,
            Any,
        }

        let mut ctx = Context::new();
        let target = text::<_, ClickMsg>("Button")
            .on_event(EventKind::Click, |_| Some(ClickMsg::Left))
            .on_event(EventKind::RightClick, |_| Some(ClickMsg::Right))
            .on_event(EventKind::MiddleClick, |_| Some(ClickMsg::Middle));

        let mut element = View::<()>::build(&target, &mut ctx);
        let node = View::<()>::get_node(&target, &element);

        // 1. Right click: must fire RightClick, and MUST NOT fire Click
        let (down_res, down_msg) = View::<()>::handle_event(
            &target,
            &mut element,
            &(),
            Event::MouseInput {
                button: winit::event::MouseButton::Right,
                pressed: true,
                hit_nodes: vec![node],
                x: 10.0,
                y: 20.0,
            },
            &mut ctx,
        );
        // The right-click handler takes the press; nothing is sent yet.
        assert_eq!(down_res, EventResult::Handled);
        assert_eq!(down_msg, None);

        let (up_res, up_msg) = View::<()>::handle_event(
            &target,
            &mut element,
            &(),
            Event::MouseInput {
                button: winit::event::MouseButton::Right,
                pressed: false,
                hit_nodes: vec![node],
                x: 10.0,
                y: 20.0,
            },
            &mut ctx,
        );
        assert_eq!(up_res, EventResult::Handled);
        assert_eq!(up_msg, Some(ClickMsg::Right));

        // 2. Left click: must fire Left, and NOT Right
        let _ = View::<()>::handle_event(
            &target,
            &mut element,
            &(),
            Event::MouseInput {
                button: winit::event::MouseButton::Left,
                pressed: true,
                hit_nodes: vec![node],
                x: 10.0,
                y: 20.0,
            },
            &mut ctx,
        );
        let (l_res, l_msg) = View::<()>::handle_event(
            &target,
            &mut element,
            &(),
            Event::MouseInput {
                button: winit::event::MouseButton::Left,
                pressed: false,
                hit_nodes: vec![node],
                x: 10.0,
                y: 20.0,
            },
            &mut ctx,
        );
        assert_eq!(l_res, EventResult::Handled);
        assert_eq!(l_msg, Some(ClickMsg::Left));

        // 3. Middle click: must fire Middle
        let _ = View::<()>::handle_event(
            &target,
            &mut element,
            &(),
            Event::MouseInput {
                button: winit::event::MouseButton::Middle,
                pressed: true,
                hit_nodes: vec![node],
                x: 10.0,
                y: 20.0,
            },
            &mut ctx,
        );
        let (m_res, m_msg) = View::<()>::handle_event(
            &target,
            &mut element,
            &(),
            Event::MouseInput {
                button: winit::event::MouseButton::Middle,
                pressed: false,
                hit_nodes: vec![node],
                x: 10.0,
                y: 20.0,
            },
            &mut ctx,
        );
        assert_eq!(m_res, EventResult::Handled);
        assert_eq!(m_msg, Some(ClickMsg::Middle));

        // 4. ClickAny triggers on secondary button too
        let any_target =
            text::<_, ClickMsg>("AnyButton").on_event(EventKind::ClickAny, |_| Some(ClickMsg::Any));
        let mut any_element = View::<()>::build(&any_target, &mut ctx);
        let any_node = View::<()>::get_node(&any_target, &any_element);

        let _ = View::<()>::handle_event(
            &any_target,
            &mut any_element,
            &(),
            Event::MouseInput {
                button: winit::event::MouseButton::Right,
                pressed: true,
                hit_nodes: vec![any_node],
                x: 10.0,
                y: 20.0,
            },
            &mut ctx,
        );
        let (any_res, any_msg) = View::<()>::handle_event(
            &any_target,
            &mut any_element,
            &(),
            Event::MouseInput {
                button: winit::event::MouseButton::Right,
                pressed: false,
                hit_nodes: vec![any_node],
                x: 10.0,
                y: 20.0,
            },
            &mut ctx,
        );
        assert_eq!(any_res, EventResult::Handled);
        assert_eq!(any_msg, Some(ClickMsg::Any));
    }

    #[test]
    fn test_mouse_handler_contextual_methods_and_payload() {
        #[derive(Clone, Debug, PartialEq)]
        enum ActionMsg {
            LeftClick(f32, f32),
            RightClick(f32, f32),
            AnyClick(winit::event::MouseButton, f32, f32),
            Down(winit::event::MouseButton),
            Up(winit::event::MouseButton),
        }

        let mut ctx = Context::new();
        let target = text::<_, ActionMsg>("Action")
            .on_click(|_state, mouse| Some(ActionMsg::LeftClick(mouse.x, mouse.y)))
            .on_right_click(|_state, mouse| Some(ActionMsg::RightClick(mouse.x, mouse.y)))
            .on_click_any(|_state, mouse| {
                Some(ActionMsg::AnyClick(mouse.button, mouse.x, mouse.y))
            });

        let mut element = View::<()>::build(&target, &mut ctx);
        let node = View::<()>::get_node(&target, &element);

        // Right click down & up
        let (d_res, d_msg) = View::<()>::handle_event(
            &target,
            &mut element,
            &(),
            Event::MouseInput {
                button: winit::event::MouseButton::Right,
                pressed: true,
                hit_nodes: vec![node],
                x: 120.0,
                y: 45.0,
            },
            &mut ctx,
        );
        // The right-click handler takes the press; nothing is sent yet.
        assert_eq!(d_res, EventResult::Handled);
        assert_eq!(d_msg, None);

        let (u_res, u_msg) = View::<()>::handle_event(
            &target,
            &mut element,
            &(),
            Event::MouseInput {
                button: winit::event::MouseButton::Right,
                pressed: false,
                hit_nodes: vec![node],
                x: 120.0,
                y: 45.0,
            },
            &mut ctx,
        );
        assert_eq!(u_res, EventResult::Handled);
        // Inner on_right_click takes priority over outer on_click_any
        assert_eq!(u_msg, Some(ActionMsg::RightClick(120.0, 45.0)));

        // Left click down & up
        let _ = View::<()>::handle_event(
            &target,
            &mut element,
            &(),
            Event::MouseInput {
                button: winit::event::MouseButton::Left,
                pressed: true,
                hit_nodes: vec![node],
                x: 50.0,
                y: 25.0,
            },
            &mut ctx,
        );
        let (l_res, l_msg) = View::<()>::handle_event(
            &target,
            &mut element,
            &(),
            Event::MouseInput {
                button: winit::event::MouseButton::Left,
                pressed: false,
                hit_nodes: vec![node],
                x: 50.0,
                y: 25.0,
            },
            &mut ctx,
        );
        assert_eq!(l_res, EventResult::Handled);
        assert_eq!(l_msg, Some(ActionMsg::LeftClick(50.0, 25.0)));

        // Test on_mouse_down and on_mouse_up
        let down_up_target = text::<_, ActionMsg>("DownUp")
            .on_mouse_down(|_state, mouse| Some(ActionMsg::Down(mouse.button)))
            .on_mouse_up(|_state, mouse| Some(ActionMsg::Up(mouse.button)));
        let mut du_element = View::<()>::build(&down_up_target, &mut ctx);
        let du_node = View::<()>::get_node(&down_up_target, &du_element);

        let (du_d_res, du_d_msg) = View::<()>::handle_event(
            &down_up_target,
            &mut du_element,
            &(),
            Event::MouseInput {
                button: winit::event::MouseButton::Middle,
                pressed: true,
                hit_nodes: vec![du_node],
                x: 10.0,
                y: 10.0,
            },
            &mut ctx,
        );
        assert_eq!(du_d_res, EventResult::Handled);
        assert_eq!(
            du_d_msg,
            Some(ActionMsg::Down(winit::event::MouseButton::Middle))
        );

        let (du_u_res, du_u_msg) = View::<()>::handle_event(
            &down_up_target,
            &mut du_element,
            &(),
            Event::MouseInput {
                button: winit::event::MouseButton::Middle,
                pressed: false,
                hit_nodes: vec![du_node],
                x: 10.0,
                y: 10.0,
            },
            &mut ctx,
        );
        assert_eq!(du_u_res, EventResult::Handled);
        assert_eq!(
            du_u_msg,
            Some(ActionMsg::Up(winit::event::MouseButton::Middle))
        );
    }

    #[test]
    fn test_mouse_event_context_helpers() {
        let mouse = MouseEventContext {
            button: winit::event::MouseButton::Right,
            x: 100.0,
            y: 200.0,
            modifiers: winit::keyboard::ModifiersState::SHIFT,
            click_count: 1,
        };

        assert!(!mouse.is_left());
        assert!(mouse.is_right());
        assert!(!mouse.is_middle());
        assert_eq!(mouse.pos(), (100.0, 200.0));
        assert!(mouse.shift());
        assert!(!mouse.control());
        assert!(!mouse.alt());
        assert!(!mouse.super_key());
    }

    /// Presses of the same button, close in time and place, count up; any
    /// other press starts a new series.
    #[test]
    fn test_click_count() {
        use std::time::Duration;
        use winit::event::MouseButton::{Left, Right};
        let mut ctx = Context::new();
        let t0 = std::time::Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);

        assert_eq!(ctx.click_count(), 1);
        assert_eq!(ctx.register_press(Left, (10.0, 10.0), ms(0)), 1);
        assert_eq!(ctx.register_press(Left, (12.0, 11.0), ms(200)), 2);
        assert_eq!(ctx.register_press(Left, (12.0, 11.0), ms(400)), 3);
        assert_eq!(ctx.click_count(), 3);
        // Too late
        assert_eq!(ctx.register_press(Left, (12.0, 11.0), ms(1000)), 1);
        // Too far
        assert_eq!(ctx.register_press(Left, (30.0, 11.0), ms(1100)), 1);
        // Another button
        assert_eq!(ctx.register_press(Right, (30.0, 11.0), ms(1200)), 1);
        assert_eq!(ctx.register_press(Left, (30.0, 11.0), ms(1300)), 1);
    }

    /// `on_double_click` and `EventKind::DoubleClick` fire on the release of
    /// the second quick press, not on the first or the third.
    #[test]
    fn test_double_click() {
        use winit::event::MouseButton::Left;
        #[derive(Clone, Debug, PartialEq)]
        enum M {
            Double(u32),
            Kind,
        }
        fn run<V: View<(), Message = M>>(view: V) -> Vec<Option<M>> {
            let mut ctx = Context::new();
            let mut el = view.build(&mut ctx);
            let node = view.get_node(&el);
            let t0 = std::time::Instant::now();
            let mut out = Vec::new();
            for i in 0..3u64 {
                ctx.register_press(
                    Left,
                    (5.0, 5.0),
                    t0 + std::time::Duration::from_millis(i * 150),
                );
                for pressed in [true, false] {
                    let ev = Event::MouseInput {
                        button: Left,
                        pressed,
                        x: 5.0,
                        y: 5.0,
                        hit_nodes: vec![node],
                    };
                    let (_, msg) = view.handle_event(&mut el, &(), ev, &mut ctx);
                    if !pressed {
                        out.push(msg);
                    }
                }
            }
            view.teardown(&mut ctx, &mut el);
            out
        }

        assert_eq!(
            run(text::<_, M>("a").on_double_click(|_, m| Some(M::Double(m.click_count)))),
            vec![None, Some(M::Double(2)), None]
        );
        assert_eq!(
            run(text::<_, M>("b").on_event(EventKind::DoubleClick, |_| Some(M::Kind))),
            vec![None, Some(M::Kind), None]
        );
    }

    #[test]
    fn test_mouse_button_chording() {
        let mut ctx = Context::new();
        let target = text::<_, (winit::event::MouseButton, bool)>("Chord")
            .on_mouse_down(|_state, mouse| Some((mouse.button, true)))
            .on_mouse_up(|_state, mouse| Some((mouse.button, false)));

        let mut element = View::<()>::build(&target, &mut ctx);
        let node = View::<()>::get_node(&target, &element);

        // Press Left button down
        let (_, msg) = View::<()>::handle_event(
            &target,
            &mut element,
            &(),
            Event::MouseInput {
                button: winit::event::MouseButton::Left,
                pressed: true,
                hit_nodes: vec![node],
                x: 10.0,
                y: 10.0,
            },
            &mut ctx,
        );
        assert_eq!(msg, Some((winit::event::MouseButton::Left, true)));

        // Press Right button down while Left is still held
        let (_, msg) = View::<()>::handle_event(
            &target,
            &mut element,
            &(),
            Event::MouseInput {
                button: winit::event::MouseButton::Right,
                pressed: true,
                hit_nodes: vec![node],
                x: 10.0,
                y: 10.0,
            },
            &mut ctx,
        );
        assert_eq!(msg, Some((winit::event::MouseButton::Right, true)));

        // Release Left button - Right button should still be tracked as pressed
        let (_, msg) = View::<()>::handle_event(
            &target,
            &mut element,
            &(),
            Event::MouseInput {
                button: winit::event::MouseButton::Left,
                pressed: false,
                hit_nodes: vec![node],
                x: 10.0,
                y: 10.0,
            },
            &mut ctx,
        );
        assert_eq!(msg, Some((winit::event::MouseButton::Left, false)));

        // Release Right button
        let (_, msg) = View::<()>::handle_event(
            &target,
            &mut element,
            &(),
            Event::MouseInput {
                button: winit::event::MouseButton::Right,
                pressed: false,
                hit_nodes: vec![node],
                x: 10.0,
                y: 10.0,
            },
            &mut ctx,
        );
        assert_eq!(msg, Some((winit::event::MouseButton::Right, false)));
    }
}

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
mod resize_tests {
    use super::*;
    use crate::ui::widgets::text;

    #[derive(Clone, Debug, PartialEq)]
    enum TestResizeMsg {
        Resized(f32, f32),
    }

    #[test]
    fn test_on_resize_event_flow() {
        let mut ctx = Context::new();
        let view = text::<_, TestResizeMsg>("Resize Target")
            .on_resize(|_state, computed| Some(TestResizeMsg::Resized(computed.w, computed.h)));

        let mut element = view.build(&mut ctx);
        let node = view.get_node(&element);
        ctx.root_attach(node);

        ctx.compute_layout(300.0, 150.0);
        let comp = node.get_computed(&ctx).unwrap();

        view.on_layout(&mut element, comp, &mut ctx);

        let (res, msg) = view.handle_event(&mut element, &(), Event::Tick { dt: 0.016 }, &mut ctx);
        assert_eq!(res, EventResult::Handled);
        assert_eq!(msg, Some(TestResizeMsg::Resized(comp.w, comp.h)));

        // Second tick with no layout change does not re-emit
        let (res2, msg2) =
            view.handle_event(&mut element, &(), Event::Tick { dt: 0.016 }, &mut ctx);
        assert_eq!(res2, EventResult::Ignored);
        assert_eq!(msg2, None);
    }

    /// A 100 × 50 spacer that reports its width when resized.
    fn sized_target() -> impl View<(), Message = f32> {
        use crate::style::{Size, Style};
        use crate::ui::style::ViewStyleExt;
        crate::ui::widgets::spacer::<f32>()
            .style(Style::new().width(Size::px(100.)).height(Size::px(50.)))
            .on_resize(|_, c| Some(c.w))
    }

    /// Lays `view` out as the root, runs the layout callbacks and one tick,
    /// and returns the message the tick produced.
    fn resize_message<V: View<(), Message = f32>>(view: V) -> Option<f32> {
        let mut ctx = Context::new();
        let mut element = view.build(&mut ctx);
        let node = view.get_node(&element);
        ctx.root_attach(node);
        ctx.compute_layout(300.0, 300.0);
        let comp = node.get_computed(&ctx).unwrap();
        view.on_layout(&mut element, comp, &mut ctx);
        let (_, msg) = view.handle_event(&mut element, &(), Event::Tick { dt: 0.016 }, &mut ctx);
        view.teardown(&mut ctx, &mut element);
        msg
    }

    /// Every wrapper passes layout results on to its child, so an
    /// `on_resize` under it still fires.
    #[test]
    fn test_wrappers_forward_on_layout() {
        use crate::ui::morph::morph_scope;
        use crate::ui::widgets::{container, csd_frame, safe_area, scroll_view, tooltip};

        let wrap = |v| container((v,));
        let cases: Vec<(&str, Option<f32>)> = vec![
            ("bare", resize_message(wrap(sized_target()))),
            (
                "on_click",
                resize_message(wrap(sized_target()).on_click(|_, _| None)),
            ),
            (
                "on_event",
                resize_message(wrap(sized_target()).on_event(EventKind::Click, |_| None)),
            ),
            (
                "on_drag",
                resize_message(wrap(sized_target()).on_drag(|_, _| None)),
            ),
            (
                "on_key_down",
                resize_message(wrap(sized_target()).on_key_down(|_, _| None)),
            ),
            (
                "on_global_key_down",
                resize_message(wrap(sized_target()).on_global_key_down(|_, _| None)),
            ),
            (
                "on_tick",
                resize_message(wrap(sized_target()).on_tick(|_, _| None)),
            ),
            (
                "on_scroll",
                resize_message(wrap(sized_target()).on_scroll(|_, _| None)),
            ),
            (
                "on_wheel",
                resize_message(wrap(sized_target()).on_wheel(|_, _| None)),
            ),
            (
                "on_thumb_scroll",
                resize_message(wrap(sized_target()).on_thumb_scroll(|_, _| None)),
            ),
            (
                "on_theme_changed",
                resize_message(wrap(sized_target()).on_theme_changed(|_, _| None)),
            ),
            (
                "accessible_label",
                resize_message(
                    crate::accessibility::view_ext::AccessibleViewExt::accessible_label(
                        wrap(sized_target()),
                        "target",
                    ),
                ),
            ),
            (
                "tooltip",
                resize_message(tooltip(wrap(sized_target()), "tip")),
            ),
            (
                "morph_scope",
                resize_message(morph_scope(wrap(sized_target()))),
            ),
            (
                "scroll_view",
                resize_message(scroll_view(wrap(sized_target()))),
            ),
            ("safe_area", resize_message(safe_area(wrap(sized_target())))),
            ("csd_frame", resize_message(csd_frame(wrap(sized_target())))),
        ];
        for (name, msg) in cases {
            assert_eq!(msg, Some(100.0), "{name}");
        }
    }

    #[test]
    fn test_stacked_double_click_and_drag_emit_both_and_release_capture() {
        use crate::style::Style;
        use crate::ui::style::ViewStyleExt;
        use crate::ui::widgets::text;
        use mtk_layout::Size;

        fn dispatch<V: View<(), Message = &'static str>>(
            view: &V,
            el: &mut V::Element,
            ctx: &mut Context,
            event: Event,
        ) -> Vec<&'static str> {
            ctx.event_handled_node = None;
            let (_, primary) = view.handle_event(el, &(), event, ctx);
            let mut msgs = Vec::new();
            if let Some(m) = primary {
                msgs.push(m);
            }
            msgs.extend(ctx.drain_extra_messages::<&'static str>());
            msgs
        }

        fn run_case<V: View<(), Message = &'static str>>(view: V) -> Vec<&'static str> {
            let mut ctx = Context::new();
            let mut el = view.build(&mut ctx);
            let node = view.get_node(&el);
            let t0 = std::time::Instant::now();

            let press = |ctx: &mut Context, offset_ms: u64| {
                ctx.register_press(
                    winit::event::MouseButton::Left,
                    (20.0, 20.0),
                    t0 + std::time::Duration::from_millis(offset_ms),
                );
                Event::MouseInput {
                    button: winit::event::MouseButton::Left,
                    pressed: true,
                    x: 20.0,
                    y: 20.0,
                    hit_nodes: vec![node],
                }
            };
            let release = Event::MouseInput {
                button: winit::event::MouseButton::Left,
                pressed: false,
                x: 20.0,
                y: 20.0,
                hit_nodes: vec![node],
            };

            let ev1 = press(&mut ctx, 0);
            let _ = dispatch(&view, &mut el, &mut ctx, ev1);
            let _ = dispatch(&view, &mut el, &mut ctx, release.clone());
            assert!(!ctx.has_pointer_capture());

            let ev2 = press(&mut ctx, 150);
            let _ = dispatch(&view, &mut el, &mut ctx, ev2);
            let second_release_msgs = dispatch(&view, &mut el, &mut ctx, release);
            assert!(
                !ctx.has_pointer_capture(),
                "pointer capture must be released after second release"
            );

            view.teardown(&mut ctx, &mut el);
            second_release_msgs
        }

        let sized = || {
            text::<_, &'static str>("tile")
                .style(Style::new().width(Size::px(100.)).height(Size::px(100.)))
        };

        let msgs_a = run_case(
            sized()
                .on_double_click(|_, _| Some("double"))
                .on_drag(|_, d| (d.phase == DragPhase::End).then_some("end")),
        );
        assert!(msgs_a.contains(&"double"), "msgs_a={msgs_a:?}");
        assert!(msgs_a.contains(&"end"), "msgs_a={msgs_a:?}");

        let msgs_b = run_case(
            sized()
                .on_drag(|_, d| (d.phase == DragPhase::End).then_some("end"))
                .on_double_click(|_, _| Some("double")),
        );
        assert!(msgs_b.contains(&"double"), "msgs_b={msgs_b:?}");
        assert!(msgs_b.contains(&"end"), "msgs_b={msgs_b:?}");
    }

    #[test]
    fn test_sequences_deliver_every_child_on_resize_in_one_tick() {
        use crate::style::Style;
        use crate::ui::adapter::ViewAdaptExt;
        use crate::ui::keyed::{keyed, keyed_sequence};
        use crate::ui::layer::ViewLayerExt;
        use crate::ui::overlay::ViewOverlayExt;
        use crate::ui::style::ViewStyleExt;
        use crate::ui::widgets::{column, row, text, virtual_list_count};
        use mtk_layout::Size;

        fn one_tick_messages<V: View<(), Message = usize>>(view: V) -> Vec<usize> {
            let mut ctx = Context::new();
            let mut el = view.build(&mut ctx);
            let root = view.get_node(&el);
            ctx.root_attach(root);
            ctx.compute_layout(800.0, 2000.0);
            let comp = root.get_computed(&ctx).unwrap_or_default();
            view.on_layout(&mut el, comp, &mut ctx);

            let (_, primary) = view.handle_event(&mut el, &(), Event::Tick { dt: 0.016 }, &mut ctx);
            let mut msgs: Vec<usize> = primary.into_iter().collect();
            msgs.extend(ctx.drain_extra_messages::<usize>());
            assert_eq!(ctx.extra_messages_len(), 0);

            // A second tick without layout changes emits nothing.
            let (_, second) = view.handle_event(&mut el, &(), Event::Tick { dt: 0.016 }, &mut ctx);
            assert!(second.is_none());
            assert!(ctx.drain_extra_messages::<usize>().is_empty());

            view.teardown(&mut ctx, &mut el);
            msgs
        }

        let item = |i: usize| {
            text::<_, usize>(format!("line {i}"))
                .style(Style::new().width(Size::px(100.)).height(Size::px(20.)))
                .on_resize(move |_, c| (c.h > 0.0).then_some(i))
        };

        // 1. Keyed sequence of 50 items (the repro from BUGS.md).
        let keyed_msgs =
            one_tick_messages(column(keyed_sequence((0..50).map(|i| keyed(i, item(i))))));
        assert_eq!(keyed_msgs, (0..50).collect::<Vec<_>>());

        // 2. Vec sequence of 50 items.
        let vec_items: Vec<_> = (0..50).map(item).collect();
        assert_eq!(
            one_tick_messages(column(vec_items)),
            (0..50).collect::<Vec<_>>()
        );

        // 3. Nested tuple + adapted child sequence keeps strict pre-order and maps queued types.
        let adapted_sub = column(
            [10u32, 20u32]
                .into_iter()
                .map(|v| {
                    text::<_, u32>("sub")
                        .style(Style::new().width(Size::px(50.)).height(Size::px(20.)))
                        .on_resize(move |_, _| Some(v))
                })
                .collect::<Vec<_>>(),
        )
        .adapt((|s: &()| s) as fn(&()) -> &(), |m: u32| m as usize);

        let nested = row((item(1), adapted_sub, column((item(30), item(40)))));
        assert_eq!(one_tick_messages(nested), vec![1, 10, 20, 30, 40]);

        // 4. Virtual list visible items all report in one tick.
        let vl = virtual_list_count(5, 20.0, item)
            .style(Style::new().width(Size::px(200.)).height(Size::px(200.)));
        assert_eq!(one_tick_messages(vl), vec![0, 1, 2, 3, 4]);

        // 5. Open overlay delivers tick to both flyout and anchor.
        let ov = item(2).overlay(item(1)).is_open(true);
        assert_eq!(one_tick_messages(ov), vec![1, 2]);

        // 6. Active modal layer delivers tick to both modal and base view.
        let modal = item(2).modal(true, item(1));
        assert_eq!(one_tick_messages(modal), vec![1, 2]);

        // 7. Non-Tick events still stop at the first handler in a sequence.
        let mut ctx = Context::new();
        let key_seq = column((
            text::<_, usize>("first").on_global_key_down(|_, _| Some(1)),
            text::<_, usize>("second").on_global_key_down(|_, _| Some(2)),
        ));
        let mut el = key_seq.build(&mut ctx);
        let key_ev = Event::KeyboardInput {
            event: crate::ui::KeyEvent::new(
                winit::keyboard::Key::Named(winit::keyboard::NamedKey::Enter),
                winit::event::ElementState::Pressed,
            ),
            is_synthetic: true,
        };
        let (_, primary) = key_seq.handle_event(&mut el, &(), key_ev, &mut ctx);
        assert_eq!(primary, Some(1));
        assert!(ctx.drain_extra_messages::<usize>().is_empty());
        key_seq.teardown(&mut ctx, &mut el);
    }
}
