//! The `on_*` methods that attach listeners to a view.

use super::{
    DragContext, DragHandler, EventHandler, EventKind, KeyActionKind, KeyEventContext, KeyHandler,
    KeyScope, MouseActionKind, MouseEventContext, MouseHandler, ResizeHandler, ScrollContext,
    ScrollHandler, ThemeHandler, ThumbScrollContext, ThumbScrollHandler, TickHandler, WheelContext,
    WheelHandler,
};
use crate::{CursorGrabPolicy, ui::View};

/// Extension trait for [`View`] providing event handling combinators.
pub trait ViewEventExt<State>: View<State> + Sized {
    /// Attaches an event listener closure that runs when `event` occurs on this view.
    ///
    /// # Parameters
    /// - `event`: The [`EventKind`] trigger (e.g. `EventKind::Click`, `EventKind::HoverIn`).
    /// - `handler`: A closure evaluating current application state and optionally returning a message.
    fn on_event<F>(self, event: EventKind, handler: F) -> EventHandler<State, Self, F>
    where
        F: Fn(&State) -> Option<Self::Message> + 'static,
    {
        EventHandler::new(self, event, handler)
    }

    /// Attaches a primary (left) mouse click listener receiving current state and mouse context.
    fn on_click<F>(self, handler: F) -> MouseHandler<State, Self, F>
    where
        F: Fn(&State, MouseEventContext) -> Option<Self::Message> + 'static,
    {
        MouseHandler::new(self, MouseActionKind::Click, handler)
    }

    /// Attaches a secondary (right) mouse click listener receiving current state and mouse context.
    fn on_right_click<F>(self, handler: F) -> MouseHandler<State, Self, F>
    where
        F: Fn(&State, MouseEventContext) -> Option<Self::Message> + 'static,
    {
        MouseHandler::new(self, MouseActionKind::RightClick, handler)
    }

    /// Attaches a tertiary (middle) mouse click listener receiving current state and mouse context.
    fn on_middle_click<F>(self, handler: F) -> MouseHandler<State, Self, F>
    where
        F: Fn(&State, MouseEventContext) -> Option<Self::Message> + 'static,
    {
        MouseHandler::new(self, MouseActionKind::MiddleClick, handler)
    }

    /// Attaches a click listener triggered by any mouse button receiving current state and mouse context.
    fn on_click_any<F>(self, handler: F) -> MouseHandler<State, Self, F>
    where
        F: Fn(&State, MouseEventContext) -> Option<Self::Message> + 'static,
    {
        MouseHandler::new(self, MouseActionKind::ClickAny, handler)
    }

    /// Attaches a double-click listener (primary button) receiving current
    /// state and mouse context. It fires on the release of the second of two
    /// presses less than [`MULTI_CLICK_INTERVAL`](crate::MULTI_CLICK_INTERVAL)
    /// apart at the same place. Both clicks still reach `on_click`
    /// listeners, as in CSS.
    fn on_double_click<F>(self, handler: F) -> MouseHandler<State, Self, F>
    where
        F: Fn(&State, MouseEventContext) -> Option<Self::Message> + 'static,
    {
        MouseHandler::new(self, MouseActionKind::DoubleClick, handler)
    }

    /// Attaches a mouse-down listener triggered on button press receiving current state and mouse context.
    fn on_mouse_down<F>(self, handler: F) -> MouseHandler<State, Self, F>
    where
        F: Fn(&State, MouseEventContext) -> Option<Self::Message> + 'static,
    {
        MouseHandler::new(self, MouseActionKind::Down, handler)
    }

    /// Attaches a mouse-up listener triggered on button release receiving current state and mouse context.
    fn on_mouse_up<F>(self, handler: F) -> MouseHandler<State, Self, F>
    where
        F: Fn(&State, MouseEventContext) -> Option<Self::Message> + 'static,
    {
        MouseHandler::new(self, MouseActionKind::Up, handler)
    }

    /// Attaches an automatic pointer-captured drag gesture to this view.
    fn on_drag<F>(self, handler: F) -> DragHandler<State, Self, F>
    where
        F: Fn(&State, DragContext) -> Option<Self::Message> + 'static,
    {
        DragHandler::new(self, CursorGrabPolicy::Normal, handler)
    }

    /// Attaches a relative-motion drag gesture (cursor locked & hidden) for continuous scrubbing.
    fn on_drag_relative<F>(self, handler: F) -> DragHandler<State, Self, F>
    where
        F: Fn(&State, DragContext) -> Option<Self::Message> + 'static,
    {
        DragHandler::new(self, CursorGrabPolicy::Locked, handler)
    }

    /// Attaches a key-down listener fired when this view has keyboard focus.
    fn on_key_down<F>(self, handler: F) -> KeyHandler<State, Self, F>
    where
        F: Fn(&State, KeyEventContext) -> Option<Self::Message> + 'static,
    {
        KeyHandler::new(self, KeyActionKind::Down, KeyScope::Focused, handler)
    }

    /// Attaches a key-up listener fired when this view has keyboard focus.
    fn on_key_up<F>(self, handler: F) -> KeyHandler<State, Self, F>
    where
        F: Fn(&State, KeyEventContext) -> Option<Self::Message> + 'static,
    {
        KeyHandler::new(self, KeyActionKind::Up, KeyScope::Focused, handler)
    }

    /// Attaches a continuous key-press listener (initial press and auto-repeats) when focused.
    fn on_key_press<F>(self, handler: F) -> KeyHandler<State, Self, F>
    where
        F: Fn(&State, KeyEventContext) -> Option<Self::Message> + 'static,
    {
        KeyHandler::new(self, KeyActionKind::Press, KeyScope::Focused, handler)
    }

    /// Attaches a global window-level shortcut listener regardless of focus.
    fn on_global_key_down<F>(self, handler: F) -> KeyHandler<State, Self, F>
    where
        F: Fn(&State, KeyEventContext) -> Option<Self::Message> + 'static,
    {
        KeyHandler::new(self, KeyActionKind::Down, KeyScope::Global, handler)
    }

    /// Attaches a frame tick listener that runs on every render frame tick with elapsed delta time `dt` (seconds).
    fn on_tick<F>(self, handler: F) -> TickHandler<State, Self, F>
    where
        F: Fn(&State, f32) -> Option<Self::Message> + 'static,
    {
        TickHandler::new(self, handler)
    }

    /// Attaches a scrollbar thumb scroll listener fired when the scroll thumb moves or is scrubbed.
    fn on_thumb_scroll<F>(self, handler: F) -> ThumbScrollHandler<State, Self, F>
    where
        F: Fn(&State, ThumbScrollContext) -> Option<Self::Message> + 'static,
    {
        ThumbScrollHandler::new(self, handler)
    }

    /// Attaches a scroll listener fired when this view is scrolled via mouse wheel, touchpad, thumb drag, or kinetic momentum.
    fn on_scroll<F>(self, handler: F) -> ScrollHandler<State, Self, F>
    where
        F: Fn(&State, ScrollContext) -> Option<Self::Message> + 'static,
    {
        ScrollHandler::new(self, handler)
    }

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
        F: Fn(&State, WheelContext) -> Option<Self::Message> + 'static,
    {
        WheelHandler::new(self, handler)
    }

    /// Attaches a focus blur listener fired when this view loses keyboard focus.
    fn on_focus_lost<F>(self, handler: F) -> EventHandler<State, Self, F>
    where
        F: Fn(&State) -> Option<Self::Message> + 'static,
    {
        self.on_event(EventKind::FocusLost, handler)
    }

    /// Attaches a focus blur listener fired when this view loses keyboard focus (alias for [`on_focus_lost`](Self::on_focus_lost)).
    fn on_blur<F>(self, handler: F) -> EventHandler<State, Self, F>
    where
        F: Fn(&State) -> Option<Self::Message> + 'static,
    {
        self.on_focus_lost(handler)
    }

    /// Attaches an OS theme change listener fired when the window opens, if the theme is known then,
    /// and when the system switches between Light and Dark mode.
    ///
    /// It is given `None` when the user has no preference. On Linux, only the settings of the
    /// `mtk-platform` crate tell the theme: see [`SystemHandle`](crate::windowing::SystemHandle).
    fn on_theme_changed<F>(self, handler: F) -> ThemeHandler<State, Self, F>
    where
        F: Fn(&State, Option<::winit::window::Theme>) -> Option<Self::Message> + 'static,
    {
        ThemeHandler::new(self, handler)
    }

    /// Fires a closure whenever this view's resolved layout dimensions change after a layout pass.
    ///
    /// The closure receives the current application state and the new [`Computed`](crate::layout::Computed)
    /// geometry, and optionally emits a message to drive application state updates.
    fn on_resize<F>(self, handler: F) -> ResizeHandler<State, Self, F>
    where
        F: Fn(&State, crate::layout::Computed) -> Option<Self::Message> + 'static,
    {
        ResizeHandler::new(self, handler)
    }
}

impl<State, V: View<State>> ViewEventExt<State> for V {}
