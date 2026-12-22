//! Event listeners: the wrappers that [`ViewEventExt`]'s `on_*` methods put
//! around a view.
//!
//! Each wrapper offers an event to its inner view first, and then looks at it
//! itself, unless a view inside already answered it with a message.
//! There is one module per kind of event.

mod drag;
mod ext;
mod forward;
mod key;
mod mouse;
mod on_event;
mod resize;
mod scroll;
mod theme;
mod tick;
mod wheel;

#[cfg(test)]
mod resize_tests;
#[cfg(test)]
mod tests;

pub use drag::{DragContext, DragElement, DragHandler, DragPhase};
pub use ext::ViewEventExt;
pub use key::{KeyActionKind, KeyEventContext, KeyHandler, KeyScope};
pub use mouse::{MouseActionKind, MouseElement, MouseEventContext, MouseHandler};
pub use on_event::{EventElement, EventHandler, EventKind};
pub use resize::{ResizeElement, ResizeHandler};
pub use scroll::{
    ScrollContext, ScrollHandler, ScrollSource, ThumbScrollContext, ThumbScrollHandler,
};
pub use theme::ThemeHandler;
pub use tick::TickHandler;
pub use wheel::{WheelContext, WheelHandler};

use crate::{Context, Node};
use forward::forward_to_inner;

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

/// Whether a view inside the one at `node` answered the event with a message.
/// Another listener on the same node does not count: they all answer.
fn answered_inside<Msg>(inner_msg: &Option<Msg>, node: Node, ctx: &Context) -> bool {
    inner_msg.is_some() && ctx.event_handled_node != Some(node)
}

/// What a listener on `node` returns: the answer of its `inner` view, and its
/// `own`. If both have a message, its own is queued after the inner one.
fn answer<Msg: 'static>(
    node: Node,
    inner: (EventResult, Option<Msg>),
    own: (EventResult, Option<Msg>),
    ctx: &mut Context,
) -> (EventResult, Option<Msg>) {
    let msg = match (inner.1, own.1) {
        (Some(inner), own) => {
            if let Some(own) = own {
                ctx.push_extra_message(own);
            }
            Some(inner)
        }
        (None, Some(own)) => {
            ctx.event_handled_node = Some(node);
            Some(own)
        }
        (None, None) => None,
    };
    (own.0.or(inner.0), msg)
}
