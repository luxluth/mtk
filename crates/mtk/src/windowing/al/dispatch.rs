//! Takes events through the view, applies the messages it answers, and
//! rebuilds it when the state changed.

use super::{Window, scroll::Scrolled};
use crate::{
    Context,
    debugger::RebuildCause,
    ui::{Event, View, event::EventResult, reactive::Trace},
};
use std::time::Instant;

/// What applying messages calls for.
#[derive(Default)]
struct Changes {
    any_message: bool,
    /// How many messages' commands did not skip the rebuild.
    rebuilding_messages: usize,
}

impl<S: 'static, V: 'static> Window<S, V>
where
    V: View<S>,
    V::Message: 'static + Send,
{
    pub(super) fn dispatch_and_rebuild(&mut self, mtk_event: Event) {
        let is_tick = matches!(mtk_event, Event::Tick { .. });
        let event_name = mtk_event.name();
        let mut changes = Changes::default();

        // Focus blur on mouse press:
        // "We always blur except you click on the same focused element"
        let mut focus_lost_event: Option<Event> = None;
        if let Event::MouseInput {
            pressed: true,
            ref hit_nodes,
            ..
        } = mtk_event
            && let Some(prev_focused) = self.context.check_click_focus_blur(hit_nodes)
        {
            focus_lost_event = Some(Event::FocusLost { node: prev_focused });
        }

        let Scrolled {
            mut scrolls,
            thumb,
            dragged_content,
        } = self.scroll.before_views(&mtk_event, &mut self.context);

        if let Some(ref focus_ev) = focus_lost_event {
            let (_focus_res, focus_msgs) = self.run_pass(focus_ev.clone());
            self.apply_messages(focus_msgs, &mut changes);
        }

        // Pass 1 - READONLY state down
        let (result, mut pending_msgs) = self.run_pass(mtk_event.clone());
        // An `on_wheel` listener that took the wheel keeps it from the
        // scroll views (read now: later passes reset the claim).
        let wheel_claimed = self.context.wheel_claimed_by.is_some();
        if self.context.drag_claimed {
            self.scroll.leave_content();
        }
        if dragged_content {
            pending_msgs.clear();
        }

        if let Some(thumb_ev) = thumb {
            let (_thumb_res, thumb_msgs) = self.run_pass(thumb_ev);
            pending_msgs.extend(thumb_msgs);
        }

        if result == EventResult::Ignored {
            if let Event::KeyboardInput {
                event: ref k_event, ..
            } = mtk_event
                && k_event.state.is_pressed()
                && k_event.logical_key
                    == winit::keyboard::Key::Named(winit::keyboard::NamedKey::Tab)
            {
                let prev_focus = self.context.focused_node();
                if self.context.modifiers.shift_key() {
                    self.context.focus_prev();
                } else {
                    self.context.focus_next();
                }
                if let Some(prev) = prev_focus
                    && self.context.focused_node() != Some(prev)
                {
                    let (_tab_res, tab_msgs) = self.run_pass(Event::FocusLost { node: prev });
                    self.apply_messages(tab_msgs, &mut changes);
                }
                if let Some(window) = &self.window {
                    window.request_redraw();
                }
            }

            if let Event::MouseWheel {
                delta_x,
                delta_y,
                is_touchpad,
                phase,
                ref hit_nodes,
            } = mtk_event
            {
                self.scroll.wheel(
                    [delta_x, delta_y],
                    is_touchpad,
                    phase,
                    hit_nodes,
                    wheel_claimed,
                    &mut self.context,
                    &mut scrolls,
                );
            }
        }

        for scroll_ev in scrolls {
            let (_scroll_res, scroll_msgs) = self.run_pass(scroll_ev);
            self.apply_messages(scroll_msgs, &mut changes);
        }

        // Pass 2 - apply the messages that bubbled up to the root
        self.apply_messages(pending_msgs, &mut changes);

        // Drain any pending or follow-up messages
        self.apply_queued_messages(&mut changes);

        // Pass 3 - rebuild from root when state changed, or recompose dirty reactive scopes
        let refreshed = self.refresh(&changes, Some(event_name));

        if let Some(window) = &self.window
            && (changes.any_message
                || refreshed
                || (!is_tick && result == EventResult::Handled)
                || focus_lost_event.is_some())
        {
            window.request_redraw();
        }

        let scrollbar_drag = self.scroll.is_dragging_thumb();
        self.context
            .apply_cursor(&self.pointer_hits, self.cursor_pos, scrollbar_drag);
    }

    /// Applies the messages other threads and commands sent.
    pub(super) fn process_pending_messages(&mut self) {
        while let Ok(event) = self.system_rx.try_recv() {
            self.apply_system_event(event);
        }
        let mut changes = Changes::default();
        self.apply_queued_messages(&mut changes);
        if self.refresh(&changes, None)
            && let Some(window) = &self.window
        {
            window.request_redraw();
        }
    }

    /// Runs `event` through the view (see [`dispatch_pass`]).
    fn run_pass(&mut self, event: Event) -> (EventResult, Vec<V::Message>) {
        dispatch_pass(
            &*self.view,
            &mut self.element,
            &self.state,
            event,
            &mut self.context,
        )
    }

    /// Updates the state with `messages`, and runs the commands this returns.
    fn apply_messages(
        &mut self,
        messages: impl IntoIterator<Item = V::Message>,
        changes: &mut Changes,
    ) {
        for msg in messages {
            let cmd = (self.update_fn)(&mut self.state, msg);
            changes.any_message = true;
            changes.rebuilding_messages += usize::from(!cmd.skip_rebuild);
            self.execute_command(cmd);
        }
    }

    /// [`apply_messages`](Self::apply_messages) for those waiting in the
    /// channel, and those their commands add to it.
    fn apply_queued_messages(&mut self, changes: &mut Changes) {
        while let Ok(msg) = self.msg_rx.try_recv() {
            self.apply_messages([msg], changes);
        }
    }

    /// Brings the elements up to date: all of them if `changes` ask for it,
    /// then the scopes whose signals changed. Returns whether there was
    /// anything to do. `event` is what the views answered with messages.
    fn refresh(&mut self, changes: &Changes, event: Option<&'static str>) -> bool {
        let count = changes.rebuilding_messages;
        if count > 0 {
            self.rebuild_from_root(RebuildCause::Messages { event, count });
        }
        let recompose = self.context.reactive.take_has_dirty();
        if recompose {
            let start = Instant::now();
            self.view
                .recompose(&mut self.element, &mut self.context, None, None);
            let Trace { writes, scopes } = self.context.reactive.take_trace();
            self.frame_stats
                .add_rebuild(start, RebuildCause::Signals { writes, scopes });
        }
        count > 0 || recompose
    }

    /// Makes a new view of the state, and updates the elements to it.
    pub(super) fn rebuild_from_root(&mut self, cause: RebuildCause) {
        let start = Instant::now();
        let new_view = (self.app_view_fn)(&self.state);
        crate::ui::rebuild_root(&new_view, &*self.view, &mut self.context, &mut self.element);
        *self.view = new_view;
        self.frame_stats.add_rebuild(start, cause);
    }

    #[cfg(feature = "accessibility")]
    pub(super) fn process_a11y_events(&mut self) {
        while let Ok(event) = self.a11y_rx.try_recv() {
            match event {
                crate::accessibility::adapter::A11yEvent::InitialTreeRequested => {
                    if let Some(adapter) = &mut self.a11y_adapter {
                        adapter
                            .update_if_active(|_| self.context.build_accesskit_tree_update(true));
                    }
                }
                crate::accessibility::adapter::A11yEvent::ActionRequested(req) => {
                    let node = crate::Node::from_accesskit_id(req.target_node);
                    let mtk_event = crate::ui::Event::Action {
                        node,
                        action: req.action,
                        data: req.data,
                    };
                    self.dispatch_and_rebuild(mtk_event);
                    self.update_accessibility();
                    if let Some(window) = &self.window {
                        window.request_redraw();
                    }
                }
                crate::accessibility::adapter::A11yEvent::AccessibilityDeactivated => {
                    if let Some(adapter) = &mut self.a11y_adapter {
                        adapter.deactivate();
                    }
                }
            }
        }
    }
}

/// Runs one event pass through the view and returns every message it
/// produced, in order: the one `handle_event` returned (the innermost
/// handler's), then those that stacked handlers queued on the context.
/// Each pass starts afresh: no handled node, no queued messages.
fn dispatch_pass<S, V>(
    view: &V,
    element: &mut V::Element,
    state: &S,
    event: Event,
    ctx: &mut Context,
) -> (EventResult, Vec<V::Message>)
where
    V: View<S>,
    V::Message: 'static,
{
    ctx.event_handled_node = None;
    ctx.press_claimed_by = None;
    ctx.wheel_claimed_by = None;
    ctx.drag_claimed = false;
    ctx.clear_extra_messages();
    let (result, msg) = view.handle_event(element, state, event, ctx);
    let mut msgs: Vec<V::Message> = msg.into_iter().collect();
    msgs.extend(ctx.drain_extra_messages::<V::Message>());
    // Anything left is of another message type, which no `update` can take:
    // a view that maps its child's messages did not map the queued ones
    // (see `Adapt::handle_event` and `Context::map_extra_messages_from`).
    debug_assert_eq!(
        ctx.extra_messages_len(),
        0,
        "queued event messages of a foreign type: a message-mapping view must map them too"
    );
    ctx.clear_extra_messages();
    (result, msgs)
}
