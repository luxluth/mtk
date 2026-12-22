//! Takes events through the view: scrolling, messages, and the rebuild that
//! follows a change of state.

use super::{TouchContentDrag, TouchScrollState, Window};
use crate::{
    Context, Node, ScrollbarAxis,
    style::Rect,
    ui::{Event, ScrollContext, ScrollSource, ThumbScrollContext, View, event::EventResult},
};
use std::time::Instant;

impl<S: 'static, V: 'static> Window<S, V>
where
    V: View<S>,
    V::Message: 'static + Send,
{
    pub(super) fn dispatch_and_rebuild(&mut self, mtk_event: Event) {
        if let (Some(view), Some(element), Some(app_view_fn), Some(update_fn)) = (
            self.view.as_deref(),
            self.element.as_deref_mut(),
            &mut self.app_view_fn,
            &mut self.update_fn,
        ) {
            let is_tick = matches!(mtk_event, Event::Tick { .. });
            let mut state_changed = false;
            let mut needs_root_rebuild = false;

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

            let mut scroll_events: Vec<Event> = Vec::new();

            // A) Tick kinetic velocity simulation for physical momentum scrolling
            if let Event::Tick { dt } = mtk_event {
                let mut is_animating = false;
                let nodes: Vec<Node> = self.scroll_trackers.keys().copied().collect();
                for node in nodes {
                    if self.drag_scroll_node.map(|(n, ..)| n) == Some(node)
                        || self.drag_scroll_x_node.map(|(n, ..)| n) == Some(node)
                    {
                        continue;
                    }
                    if let Some(tracker) = self.scroll_trackers.get_mut(&node) {
                        let constraints = node.get_constraints(&self.context).unwrap_or_default();
                        let (computed_w, computed_h, content_w, content_h) =
                            if let Some(computed) = node.get_computed(&self.context) {
                                (
                                    computed.w,
                                    computed.h,
                                    computed.content_w.max(computed.w),
                                    node.compute_content_height(&self.context),
                                )
                            } else {
                                (0.0, 0.0, 0.0, 0.0)
                            };
                        let max_scroll_y = (content_h - computed_h).max(0.0);
                        let max_scroll_x = (content_w - computed_w).max(0.0);

                        if let Some((dx, dy)) = tracker.update(dt) {
                            let cur_y = constraints.resolved_scroll_y(max_scroll_y);
                            let cur_x = constraints.resolved_scroll_x(max_scroll_x);
                            let next_scroll_y = (cur_y + dy).clamp(0.0, max_scroll_y);
                            let next_scroll_x = (cur_x + dx).clamp(0.0, max_scroll_x);

                            if next_scroll_y == 0.0 || next_scroll_y == max_scroll_y {
                                tracker.set_velocity(tracker.velocity().0, 0.0);
                            }
                            if next_scroll_x == 0.0 || next_scroll_x == max_scroll_x {
                                tracker.set_velocity(0.0, tracker.velocity().1);
                            }

                            if (next_scroll_y - cur_y).abs() > 0.001
                                || (next_scroll_x - cur_x).abs() > 0.001
                            {
                                let prev_x = cur_x;
                                let prev_y = cur_y;
                                node.update_constraints(&mut self.context, |c| {
                                    c.scroll.y = next_scroll_y;
                                    c.scroll.x = next_scroll_x;
                                });
                                let source = self
                                    .scroll_tracker_sources
                                    .get(&node)
                                    .copied()
                                    .unwrap_or(ScrollSource::Kinetic);
                                if let Some(context) = ScrollContext::from_node(
                                    node,
                                    &self.context,
                                    prev_x,
                                    prev_y,
                                    source,
                                ) {
                                    scroll_events.push(Event::Scroll { node, context });
                                }
                            }

                            if tracker.is_active() {
                                is_animating = true;
                            } else {
                                self.scroll_trackers.remove(&node);
                                self.scroll_tracker_sources.remove(&node);
                            }
                        } else {
                            self.scroll_trackers.remove(&node);
                            self.scroll_tracker_sources.remove(&node);
                        }
                    }
                }

                if is_animating && let Some(window) = &self.window {
                    window.request_redraw();
                }
            }

            let mut thumb_scroll_event: Option<Event> = None;
            let mut was_content_drag = false;

            // B) Scrollbar thumb drag start
            if let Event::MouseInput {
                pressed,
                x,
                y,
                ref hit_nodes,
                ..
            } = mtk_event
            {
                if pressed {
                    for node in hit_nodes.iter() {
                        // The same zone the pointer shows the arrow over.
                        let axis = self.context.scrollbar_at(*node, x, y);
                        if let Some(axis) = axis
                            && let Some(computed) = node.get_computed(&self.context)
                        {
                            let constraints =
                                node.get_constraints(&self.context).unwrap_or_default();
                            let sb_style =
                                node.get_scrollbar_style(&self.context).unwrap_or_default();
                            if axis == ScrollbarAxis::Vertical {
                                let content_h = node.compute_content_height(&self.context);
                                let max_scroll_y = (content_h - computed.h).max(0.0);
                                let cur_y = constraints.resolved_scroll_y(max_scroll_y);
                                self.drag_scroll_node = Some((*node, y, cur_y));
                                let padding_top = computed.padding.top + computed.border.top;
                                let padding_bottom =
                                    computed.padding.bottom + computed.border.bottom;
                                let track_h = (computed.h - padding_top - padding_bottom).max(0.0);
                                let ratio = (computed.h / content_h).clamp(0.0, 1.0);
                                let thumb_h = (track_h * ratio)
                                    .clamp(sb_style.min_thumb_len.min(track_h), track_h);
                                let scroll_pct = (cur_y / max_scroll_y).clamp(0.0, 1.0);
                                let thumb_x = computed.x + computed.w
                                    - computed.border.right
                                    - sb_style.width
                                    - sb_style.margin;
                                let thumb_y =
                                    computed.y + padding_top + scroll_pct * (track_h - thumb_h);
                                let thumb = Rect {
                                    x: thumb_x,
                                    y: thumb_y,
                                    w: sb_style.width,
                                    h: thumb_h,
                                };
                                thumb_scroll_event = Some(Event::ThumbScroll {
                                    node: *node,
                                    context: ThumbScrollContext {
                                        thumb,
                                        scroll_pct,
                                        is_dragging: true,
                                    },
                                });
                                break;
                            }

                            {
                                let content_w = computed.content_w.max(computed.w);
                                let max_scroll_x = (content_w - computed.w).max(0.0);
                                let cur_x = constraints.resolved_scroll_x(max_scroll_x);
                                self.drag_scroll_x_node = Some((*node, x, cur_x));
                                let padding_left = computed.padding.left + computed.border.left;
                                let padding_right = computed.padding.right + computed.border.right;
                                let track_w = (computed.w - padding_left - padding_right).max(0.0);
                                let ratio = (computed.w / content_w).clamp(0.0, 1.0);
                                let thumb_w = (track_w * ratio)
                                    .clamp(sb_style.min_thumb_len.min(track_w), track_w);
                                let scroll_pct = (cur_x / max_scroll_x).clamp(0.0, 1.0);
                                let thumb_x =
                                    computed.x + padding_left + scroll_pct * (track_w - thumb_w);
                                let thumb_y = computed.y + computed.h
                                    - computed.border.bottom
                                    - sb_style.width
                                    - sb_style.margin;
                                let thumb = Rect {
                                    x: thumb_x,
                                    y: thumb_y,
                                    w: thumb_w,
                                    h: sb_style.width,
                                };
                                thumb_scroll_event = Some(Event::ThumbScroll {
                                    node: *node,
                                    context: ThumbScrollContext {
                                        thumb,
                                        scroll_pct,
                                        is_dragging: true,
                                    },
                                });
                                break;
                            }
                        }
                    }

                    if self.drag_scroll_node.is_none() && self.drag_scroll_x_node.is_none() {
                        for node in hit_nodes.iter() {
                            let constraints =
                                node.get_constraints(&self.context).unwrap_or_default();
                            if (constraints.overflow == crate::Overflow::Scroll
                                || constraints.overflow == crate::Overflow::Auto)
                                && let Some(computed) = node.get_computed(&self.context)
                            {
                                let content_h = node.compute_content_height(&self.context);
                                let max_scroll_y = (content_h - computed.h).max(0.0);
                                let content_w = computed.content_w.max(computed.w);
                                let max_scroll_x = (content_w - computed.w).max(0.0);
                                if max_scroll_y > 0.0 || max_scroll_x > 0.0 {
                                    let cur_y = constraints.resolved_scroll_y(max_scroll_y);
                                    let cur_x = constraints.resolved_scroll_x(max_scroll_x);
                                    let mut tracker = crate::ui::KineticTracker::new(4.8);
                                    tracker.on_press(x, y);
                                    self.touch_content_drag = Some(TouchContentDrag {
                                        node: *node,
                                        start_pos: (x, y),
                                        start_scroll: (cur_x, cur_y),
                                        has_dragged: false,
                                        tracker,
                                    });
                                    break;
                                }
                            }
                        }
                    }
                } else {
                    if let Some(mut drag) = self.touch_content_drag.take()
                        && drag.has_dragged
                    {
                        was_content_drag = true;
                        let (vx, vy) = drag.tracker.on_release();
                        if vx.abs() > 30.0 || vy.abs() > 30.0 {
                            let mut tracker = crate::ui::KineticTracker::new(4.8);
                            tracker.set_velocity(-vx, -vy);
                            self.scroll_trackers.insert(drag.node, tracker);
                            self.scroll_tracker_sources
                                .insert(drag.node, ScrollSource::Kinetic);
                            if let Some(window) = &self.window {
                                window.request_redraw();
                            }
                        }
                    }
                    if let Some((node, _, _)) = self.drag_scroll_node.take()
                        && let Some(computed) = node.get_computed(&self.context)
                    {
                        let constraints = node.get_constraints(&self.context).unwrap_or_default();
                        let content_h = node.compute_content_height(&self.context);
                        let max_scroll_y = (content_h - computed.h).max(0.0);
                        let sb_style = node.get_scrollbar_style(&self.context).unwrap_or_default();
                        let padding_top = computed.padding.top + computed.border.top;
                        let padding_bottom = computed.padding.bottom + computed.border.bottom;
                        let track_h = (computed.h - padding_top - padding_bottom).max(0.0);
                        let ratio = (computed.h / content_h).clamp(0.0, 1.0);
                        let thumb_h =
                            (track_h * ratio).clamp(sb_style.min_thumb_len.min(track_h), track_h);
                        let cur_y = constraints.resolved_scroll_y(max_scroll_y);
                        let scroll_pct = if max_scroll_y > 0.0 {
                            (cur_y / max_scroll_y).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        let thumb_x = computed.x + computed.w
                            - computed.border.right
                            - sb_style.width
                            - sb_style.margin;
                        let thumb_y = computed.y + padding_top + scroll_pct * (track_h - thumb_h);
                        let thumb = Rect {
                            x: thumb_x,
                            y: thumb_y,
                            w: sb_style.width,
                            h: thumb_h,
                        };
                        thumb_scroll_event = Some(Event::ThumbScroll {
                            node,
                            context: ThumbScrollContext {
                                thumb,
                                scroll_pct,
                                is_dragging: false,
                            },
                        });
                    }
                    if let Some((node, _, _)) = self.drag_scroll_x_node.take()
                        && let Some(computed) = node.get_computed(&self.context)
                    {
                        let constraints = node.get_constraints(&self.context).unwrap_or_default();
                        let content_w = computed.content_w.max(computed.w);
                        let max_scroll_x = (content_w - computed.w).max(0.0);
                        let sb_style = node.get_scrollbar_style(&self.context).unwrap_or_default();
                        let padding_left = computed.padding.left + computed.border.left;
                        let padding_right = computed.padding.right + computed.border.right;
                        let track_w = (computed.w - padding_left - padding_right).max(0.0);
                        let ratio = (computed.w / content_w).clamp(0.0, 1.0);
                        let thumb_w =
                            (track_w * ratio).clamp(sb_style.min_thumb_len.min(track_w), track_w);
                        let cur_x = constraints.resolved_scroll_x(max_scroll_x);
                        let scroll_pct = if max_scroll_x > 0.0 {
                            (cur_x / max_scroll_x).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        let thumb_x = computed.x + padding_left + scroll_pct * (track_w - thumb_w);
                        let thumb_y = computed.y + computed.h
                            - computed.border.bottom
                            - sb_style.width
                            - sb_style.margin;
                        let thumb = Rect {
                            x: thumb_x,
                            y: thumb_y,
                            w: thumb_w,
                            h: sb_style.width,
                        };
                        thumb_scroll_event = Some(Event::ThumbScroll {
                            node,
                            context: ThumbScrollContext {
                                thumb,
                                scroll_pct,
                                is_dragging: false,
                            },
                        });
                    }
                }
            }

            // C) Scrollbar thumb drag motion
            if let Event::CursorMoved { x, y, .. } = mtk_event {
                if let Some((node, drag_start_y, drag_start_scroll_y)) = self.drag_scroll_node
                    && let Some(computed) = node.get_computed(&self.context)
                {
                    let constraints = node.get_constraints(&self.context).unwrap_or_default();
                    let content_h = node.compute_content_height(&self.context);
                    let max_scroll_y = (content_h - computed.h).max(0.0);
                    if max_scroll_y > 0.0 {
                        let sb_style = node.get_scrollbar_style(&self.context).unwrap_or_default();
                        let padding_top = computed.padding.top + computed.border.top;
                        let padding_bottom = computed.padding.bottom + computed.border.bottom;
                        let track_h = (computed.h - padding_top - padding_bottom).max(0.0);
                        let ratio = (computed.h / content_h).clamp(0.0, 1.0);
                        let thumb_h =
                            (track_h * ratio).clamp(sb_style.min_thumb_len.min(track_h), track_h);
                        let track_travel = (track_h - thumb_h).max(1.0);
                        let delta_y = y - drag_start_y;
                        let scroll_delta = (delta_y / track_travel) * max_scroll_y;
                        let new_scroll_y =
                            (drag_start_scroll_y + scroll_delta).clamp(0.0, max_scroll_y);
                        let content_w = computed.content_w.max(computed.w);
                        let max_scroll_x = (content_w - computed.w).max(0.0);
                        let prev_x = constraints.resolved_scroll_x(max_scroll_x);
                        let prev_y = constraints.resolved_scroll_y(max_scroll_y);
                        node.update_constraints(&mut self.context, |c| {
                            c.scroll.y = new_scroll_y;
                        });
                        self.scroll_trackers.remove(&node);
                        self.scroll_tracker_sources.remove(&node);
                        if let Some(window) = &self.window {
                            window.request_redraw();
                        }
                        let scroll_pct = (new_scroll_y / max_scroll_y).clamp(0.0, 1.0);
                        let thumb_x = computed.x + computed.w
                            - computed.border.right
                            - sb_style.width
                            - sb_style.margin;
                        let thumb_y = computed.y + padding_top + scroll_pct * (track_h - thumb_h);
                        let thumb = Rect {
                            x: thumb_x,
                            y: thumb_y,
                            w: sb_style.width,
                            h: thumb_h,
                        };
                        thumb_scroll_event = Some(Event::ThumbScroll {
                            node,
                            context: ThumbScrollContext {
                                thumb,
                                scroll_pct,
                                is_dragging: true,
                            },
                        });
                        if (new_scroll_y - prev_y).abs() > 0.001
                            && let Some(context) = ScrollContext::from_node(
                                node,
                                &self.context,
                                prev_x,
                                prev_y,
                                ScrollSource::Thumb,
                            )
                        {
                            scroll_events.push(Event::Scroll { node, context });
                        }
                    }
                }
                if let Some((node, drag_start_x, drag_start_scroll_x)) = self.drag_scroll_x_node
                    && let Some(computed) = node.get_computed(&self.context)
                {
                    let constraints = node.get_constraints(&self.context).unwrap_or_default();
                    let content_w = computed.content_w.max(computed.w);
                    let max_scroll_x = (content_w - computed.w).max(0.0);
                    if max_scroll_x > 0.0 {
                        let sb_style = node.get_scrollbar_style(&self.context).unwrap_or_default();
                        let padding_left = computed.padding.left + computed.border.left;
                        let padding_right = computed.padding.right + computed.border.right;
                        let track_w = (computed.w - padding_left - padding_right).max(0.0);
                        let ratio = (computed.w / content_w).clamp(0.0, 1.0);
                        let thumb_w =
                            (track_w * ratio).clamp(sb_style.min_thumb_len.min(track_w), track_w);
                        let track_travel = (track_w - thumb_w).max(1.0);
                        let delta_x = x - drag_start_x;
                        let scroll_delta = (delta_x / track_travel) * max_scroll_x;
                        let new_scroll_x =
                            (drag_start_scroll_x + scroll_delta).clamp(0.0, max_scroll_x);
                        let content_h = node.compute_content_height(&self.context);
                        let max_scroll_y = (content_h - computed.h).max(0.0);
                        let prev_x = constraints.resolved_scroll_x(max_scroll_x);
                        let prev_y = constraints.resolved_scroll_y(max_scroll_y);
                        node.update_constraints(&mut self.context, |c| {
                            c.scroll.x = new_scroll_x;
                        });
                        self.scroll_trackers.remove(&node);
                        self.scroll_tracker_sources.remove(&node);
                        if let Some(window) = &self.window {
                            window.request_redraw();
                        }
                        let scroll_pct = (new_scroll_x / max_scroll_x).clamp(0.0, 1.0);
                        let thumb_x = computed.x + padding_left + scroll_pct * (track_w - thumb_w);
                        let thumb_y = computed.y + computed.h
                            - computed.border.bottom
                            - sb_style.width
                            - sb_style.margin;
                        let thumb = Rect {
                            x: thumb_x,
                            y: thumb_y,
                            w: thumb_w,
                            h: sb_style.width,
                        };
                        thumb_scroll_event = Some(Event::ThumbScroll {
                            node,
                            context: ThumbScrollContext {
                                thumb,
                                scroll_pct,
                                is_dragging: true,
                            },
                        });
                        if (new_scroll_x - prev_x).abs() > 0.001
                            && let Some(context) = ScrollContext::from_node(
                                node,
                                &self.context,
                                prev_x,
                                prev_y,
                                ScrollSource::Thumb,
                            )
                        {
                            scroll_events.push(Event::Scroll { node, context });
                        }
                    }
                }
                if let Some(drag) = &mut self.touch_content_drag {
                    let delta_x = x - drag.start_pos.0;
                    let delta_y = y - drag.start_pos.1;
                    if !drag.has_dragged && (delta_x * delta_x + delta_y * delta_y) > 64.0 {
                        drag.has_dragged = true;
                    }
                    if drag.has_dragged
                        && let Some(computed) = drag.node.get_computed(&self.context)
                    {
                        let constraints =
                            drag.node.get_constraints(&self.context).unwrap_or_default();
                        let content_h = drag.node.compute_content_height(&self.context);
                        let max_scroll_y = (content_h - computed.h).max(0.0);
                        let content_w = computed.content_w.max(computed.w);
                        let max_scroll_x = (content_w - computed.w).max(0.0);

                        let cur_y = constraints.resolved_scroll_y(max_scroll_y);
                        let cur_x = constraints.resolved_scroll_x(max_scroll_x);

                        let new_scroll_y = if max_scroll_y > 0.0 {
                            (drag.start_scroll.1 - delta_y).clamp(0.0, max_scroll_y)
                        } else {
                            0.0
                        };
                        let new_scroll_x = if max_scroll_x > 0.0 {
                            (drag.start_scroll.0 - delta_x).clamp(0.0, max_scroll_x)
                        } else {
                            0.0
                        };

                        if (new_scroll_y - cur_y).abs() > 0.001
                            || (new_scroll_x - cur_x).abs() > 0.001
                        {
                            drag.node.update_constraints(&mut self.context, |c| {
                                c.scroll.y = new_scroll_y;
                                c.scroll.x = new_scroll_x;
                            });
                            drag.tracker.on_move(x, y);
                            if let Some(window) = &self.window {
                                window.request_redraw();
                            }
                            if let Some(context) = ScrollContext::from_node(
                                drag.node,
                                &self.context,
                                cur_x,
                                cur_y,
                                ScrollSource::Touchpad,
                            ) {
                                scroll_events.push(Event::Scroll {
                                    node: drag.node,
                                    context,
                                });
                            }
                        }
                    }
                }
            }

            if let Some(ref focus_ev) = focus_lost_event {
                let (_focus_res, focus_msgs) = dispatch_pass(
                    view,
                    element,
                    &self.state,
                    focus_ev.clone(),
                    &mut self.context,
                );
                for msg in focus_msgs {
                    let cmd = update_fn(&mut self.state, msg);
                    if !cmd.skip_rebuild {
                        needs_root_rebuild = true;
                    }
                    Self::execute_command_inner(
                        &mut self.context,
                        &self.msg_tx,
                        &self.event_proxy,
                        cmd,
                    );
                    state_changed = true;
                }
            }

            // Pass 1 - READONLY state down
            let (result, mut pending_msgs) = dispatch_pass(
                view,
                element,
                &self.state,
                mtk_event.clone(),
                &mut self.context,
            );
            // An `on_wheel` listener that took the wheel keeps it from the
            // scroll views (read now: later passes reset the claim).
            let wheel_claimed = self.context.wheel_claimed_by.is_some();
            if was_content_drag {
                pending_msgs.clear();
            }

            if let Some(thumb_ev) = thumb_scroll_event {
                let (_thumb_res, thumb_msgs) =
                    dispatch_pass(view, element, &self.state, thumb_ev, &mut self.context);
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
                        let (_tab_res, tab_msgs) = dispatch_pass(
                            view,
                            element,
                            &self.state,
                            Event::FocusLost { node: prev },
                            &mut self.context,
                        );
                        for msg in tab_msgs {
                            let cmd = update_fn(&mut self.state, msg);
                            if !cmd.skip_rebuild {
                                needs_root_rebuild = true;
                            }
                            Self::execute_command_inner(
                                &mut self.context,
                                &self.msg_tx,
                                &self.event_proxy,
                                cmd,
                            );
                            state_changed = true;
                        }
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
                    self.touch_scroll_states
                        .retain(|_, s| s.last_move_time.elapsed().as_millis() < 600);

                    use winit::event::TouchPhase;
                    if !is_touchpad
                        || phase == TouchPhase::Started
                        || self
                            .touch_scroll_latch
                            .is_some_and(|(_, at)| at.elapsed().as_millis() >= 600)
                    {
                        self.touch_scroll_latch = None;
                    }
                    let latched = self.touch_scroll_latch.map(|(n, _)| n);
                    let latched_only;
                    let targets: &[Node] = match latched {
                        _ if wheel_claimed => &[],
                        Some(n) => {
                            latched_only = [n];
                            &latched_only
                        }
                        None => hit_nodes,
                    };

                    for node in targets.iter() {
                        let constraints = node.get_constraints(&self.context).unwrap_or_default();
                        let is_scrollable_y = constraints.overflow == crate::Overflow::Scroll
                            || constraints.overflow == crate::Overflow::Auto;
                        let is_scrollable_x = constraints.overflow == crate::Overflow::Scroll
                            || constraints.overflow == crate::Overflow::Auto;

                        if !is_scrollable_y && !is_scrollable_x {
                            continue;
                        }

                        if let Some(computed) = node.get_computed(&self.context) {
                            let content_h = node.compute_content_height(&self.context);
                            let max_scroll_y = (content_h - computed.h).max(0.0);

                            let content_w = computed.content_w.max(computed.w);
                            let max_scroll_x = (content_w - computed.w).max(0.0);

                            let mut scrolled = false;

                            if is_touchpad {
                                use winit::event::TouchPhase;
                                match phase {
                                    TouchPhase::Started => {
                                        if self.scroll_trackers.remove(node).is_some() {
                                            self.scroll_tracker_sources.remove(node);
                                            scrolled = true;
                                        }
                                        if max_scroll_y > 0.0 || max_scroll_x > 0.0 {
                                            let mut tracker = crate::ui::KineticTracker::new(4.8);
                                            tracker.on_press(0.0, 0.0);
                                            self.touch_scroll_states.insert(
                                                *node,
                                                TouchScrollState {
                                                    tracker,
                                                    accum_x: 0.0,
                                                    accum_y: 0.0,
                                                    last_move_time: Instant::now(),
                                                },
                                            );
                                            if delta_x.abs() > 0.001 || delta_y.abs() > 0.001 {
                                                let event_dist =
                                                    (delta_x * delta_x + delta_y * delta_y).sqrt();
                                                let accel =
                                                    (1.0 + (event_dist / 12.0)).clamp(1.0, 3.5);
                                                let mut eff_delta_x = delta_x * accel;
                                                let mut eff_delta_y = delta_y * accel;
                                                if is_scrollable_x
                                                    && !is_scrollable_y
                                                    && delta_x.abs() == 0.0
                                                {
                                                    eff_delta_x = eff_delta_y;
                                                    eff_delta_y = 0.0;
                                                }
                                                let cur_y =
                                                    constraints.resolved_scroll_y(max_scroll_y);
                                                let cur_x =
                                                    constraints.resolved_scroll_x(max_scroll_x);
                                                let new_scroll_y = if is_scrollable_y {
                                                    (cur_y - eff_delta_y).clamp(0.0, max_scroll_y)
                                                } else {
                                                    cur_y
                                                };
                                                let new_scroll_x = if is_scrollable_x {
                                                    (cur_x - eff_delta_x).clamp(0.0, max_scroll_x)
                                                } else {
                                                    cur_x
                                                };
                                                if (new_scroll_y - cur_y).abs() > 0.001
                                                    || (new_scroll_x - cur_x).abs() > 0.001
                                                {
                                                    let prev_x = cur_x;
                                                    let prev_y = cur_y;
                                                    node.update_constraints(
                                                        &mut self.context,
                                                        |c| {
                                                            c.scroll.y = new_scroll_y;
                                                            c.scroll.x = new_scroll_x;
                                                        },
                                                    );
                                                    scrolled = true;
                                                    if let Some(context) = ScrollContext::from_node(
                                                        *node,
                                                        &self.context,
                                                        prev_x,
                                                        prev_y,
                                                        ScrollSource::Touchpad,
                                                    ) {
                                                        scroll_events.push(Event::Scroll {
                                                            node: *node,
                                                            context,
                                                        });
                                                    }
                                                }
                                                if let Some(state) =
                                                    self.touch_scroll_states.get_mut(node)
                                                {
                                                    state.accum_x -= eff_delta_x;
                                                    state.accum_y -= eff_delta_y;
                                                    state
                                                        .tracker
                                                        .on_move(state.accum_x, state.accum_y);
                                                    state.last_move_time = Instant::now();
                                                }
                                            }
                                        }
                                    }
                                    TouchPhase::Moved => {
                                        if delta_x.abs() < 0.001 && delta_y.abs() < 0.001 {
                                            if let Some(mut state) =
                                                self.touch_scroll_states.remove(node)
                                            {
                                                let (vx, vy) = state.tracker.on_release();
                                                if vx.abs() > 30.0 || vy.abs() > 30.0 {
                                                    let mut tracker =
                                                        crate::ui::KineticTracker::new(4.8);
                                                    tracker.set_velocity(vx, vy);
                                                    self.scroll_trackers.insert(*node, tracker);
                                                    self.scroll_tracker_sources
                                                        .insert(*node, ScrollSource::Kinetic);
                                                    scrolled = true;
                                                }
                                            }
                                        } else {
                                            let cur_y = constraints.resolved_scroll_y(max_scroll_y);
                                            let cur_x = constraints.resolved_scroll_x(max_scroll_x);
                                            let can_scroll_y = is_scrollable_y
                                                && (max_scroll_y > 0.0 || cur_y > max_scroll_y);
                                            let can_scroll_x = is_scrollable_x
                                                && (max_scroll_x > 0.0 || cur_x > max_scroll_x);

                                            if !can_scroll_y && !can_scroll_x {
                                                continue;
                                            }

                                            let event_dist =
                                                (delta_x * delta_x + delta_y * delta_y).sqrt();
                                            let accel = (1.0 + (event_dist / 12.0)).clamp(1.0, 3.5);
                                            let mut eff_delta_x = delta_x * accel;
                                            let mut eff_delta_y = delta_y * accel;

                                            if is_scrollable_x
                                                && !is_scrollable_y
                                                && delta_x.abs() == 0.0
                                            {
                                                eff_delta_x = eff_delta_y;
                                                eff_delta_y = 0.0;
                                            }

                                            let mut new_scroll_y = cur_y;
                                            let mut new_scroll_x = cur_x;

                                            if can_scroll_y {
                                                new_scroll_y =
                                                    (cur_y - eff_delta_y).clamp(0.0, max_scroll_y);
                                            }
                                            if can_scroll_x {
                                                new_scroll_x =
                                                    (cur_x - eff_delta_x).clamp(0.0, max_scroll_x);
                                            }

                                            let scroll_changed = (new_scroll_y - cur_y).abs()
                                                > 0.001
                                                || (new_scroll_x - cur_x).abs() > 0.001;

                                            if scroll_changed {
                                                let prev_x = cur_x;
                                                let prev_y = cur_y;
                                                node.update_constraints(&mut self.context, |c| {
                                                    c.scroll.y = new_scroll_y;
                                                    c.scroll.x = new_scroll_x;
                                                });
                                                scrolled = true;
                                                if let Some(context) = ScrollContext::from_node(
                                                    *node,
                                                    &self.context,
                                                    prev_x,
                                                    prev_y,
                                                    ScrollSource::Touchpad,
                                                ) {
                                                    scroll_events.push(Event::Scroll {
                                                        node: *node,
                                                        context,
                                                    });
                                                }
                                            }

                                            if scrolled
                                                || self.touch_scroll_states.contains_key(node)
                                            {
                                                let state = self
                                                    .touch_scroll_states
                                                    .entry(*node)
                                                    .or_insert_with(|| {
                                                        self.scroll_trackers.remove(node);
                                                        self.scroll_tracker_sources.remove(node);
                                                        let mut tracker =
                                                            crate::ui::KineticTracker::new(4.8);
                                                        tracker.on_press(0.0, 0.0);
                                                        TouchScrollState {
                                                            tracker,
                                                            accum_x: 0.0,
                                                            accum_y: 0.0,
                                                            last_move_time: Instant::now(),
                                                        }
                                                    });

                                                state.accum_x -= eff_delta_x;
                                                state.accum_y -= eff_delta_y;
                                                state.tracker.on_move(state.accum_x, state.accum_y);
                                                state.last_move_time = Instant::now();
                                            }
                                        }
                                    }
                                    TouchPhase::Ended => {
                                        if let Some(mut state) =
                                            self.touch_scroll_states.remove(node)
                                        {
                                            let (vx, vy) = state.tracker.on_release();
                                            if vx.abs() > 30.0 || vy.abs() > 30.0 {
                                                let mut tracker =
                                                    crate::ui::KineticTracker::new(4.8);
                                                tracker.set_velocity(vx, vy);
                                                self.scroll_trackers.insert(*node, tracker);
                                                self.scroll_tracker_sources
                                                    .insert(*node, ScrollSource::Kinetic);
                                                scrolled = true;
                                            }
                                        }
                                    }
                                    TouchPhase::Cancelled => {
                                        self.touch_scroll_states.remove(node);
                                        self.scroll_tracker_sources.remove(node);
                                        if self.scroll_trackers.remove(node).is_some() {
                                            scrolled = true;
                                        }
                                    }
                                }
                            } else {
                                let (cur_vx, cur_vy) = self
                                    .scroll_trackers
                                    .get(node)
                                    .map(|t| t.velocity())
                                    .unwrap_or((0.0, 0.0));

                                let mut new_vy = cur_vy;
                                let mut new_vx = cur_vx;

                                let cur_y = constraints.resolved_scroll_y(max_scroll_y);
                                let cur_x = constraints.resolved_scroll_x(max_scroll_x);

                                if is_scrollable_y
                                    && (max_scroll_y > 0.0 || cur_y > max_scroll_y)
                                    && delta_y.abs() > 0.0
                                {
                                    let impulse_y = -delta_y * 45.0;
                                    new_vy = if (cur_vy > 0.0 && impulse_y > 0.0)
                                        || (cur_vy < 0.0 && impulse_y < 0.0)
                                    {
                                        (cur_vy * 0.7 + impulse_y).clamp(-15000.0, 15000.0)
                                    } else {
                                        impulse_y
                                    };
                                    scrolled = true;
                                }

                                let scroll_delta_x = if delta_x.abs() > 0.0 {
                                    delta_x
                                } else if max_scroll_y == 0.0 || !is_scrollable_y {
                                    delta_y
                                } else {
                                    0.0
                                };

                                if is_scrollable_x
                                    && (max_scroll_x > 0.0 || cur_x > max_scroll_x)
                                    && scroll_delta_x.abs() > 0.0
                                {
                                    let impulse_x = -scroll_delta_x * 45.0;
                                    new_vx = if (cur_vx > 0.0 && impulse_x > 0.0)
                                        || (cur_vx < 0.0 && impulse_x < 0.0)
                                    {
                                        (cur_vx * 0.7 + impulse_x).clamp(-15000.0, 15000.0)
                                    } else {
                                        impulse_x
                                    };
                                    scrolled = true;
                                }

                                if scrolled {
                                    let mut tracker = self
                                        .scroll_trackers
                                        .remove(node)
                                        .unwrap_or_else(|| crate::ui::KineticTracker::new(4.8));
                                    tracker.set_velocity(new_vx, new_vy);
                                    self.scroll_trackers.insert(*node, tracker);
                                    self.scroll_tracker_sources
                                        .insert(*node, ScrollSource::Wheel);
                                }
                            }

                            if scrolled {
                                if is_touchpad
                                    && matches!(phase, TouchPhase::Started | TouchPhase::Moved)
                                {
                                    self.touch_scroll_latch = Some((*node, Instant::now()));
                                }
                                if let Some(window) = &self.window {
                                    window.request_redraw();
                                }
                                break;
                            }
                        }
                    }

                    if is_touchpad {
                        if matches!(phase, TouchPhase::Ended | TouchPhase::Cancelled) {
                            self.touch_scroll_latch = None;
                        } else if let Some((_, at)) = &mut self.touch_scroll_latch {
                            *at = Instant::now();
                        }
                    }

                    if !self.touch_scroll_states.is_empty()
                        && let Event::MouseWheel {
                            phase: winit::event::TouchPhase::Ended,
                            ..
                        } = mtk_event
                    {
                        let remaining: Vec<Node> =
                            self.touch_scroll_states.keys().copied().collect();
                        for node in remaining {
                            if let Some(mut state) = self.touch_scroll_states.remove(&node) {
                                let (vx, vy) = state.tracker.on_release();
                                if vx.abs() > 30.0 || vy.abs() > 30.0 {
                                    let mut tracker = crate::ui::KineticTracker::new(4.8);
                                    tracker.set_velocity(vx, vy);
                                    self.scroll_trackers.insert(node, tracker);
                                    self.scroll_tracker_sources
                                        .insert(node, ScrollSource::Kinetic);
                                    if let Some(window) = &self.window {
                                        window.request_redraw();
                                    }
                                }
                            }
                        }
                    }
                }
            }

            for scroll_ev in scroll_events {
                let (_scroll_res, scroll_msgs) =
                    dispatch_pass(view, element, &self.state, scroll_ev, &mut self.context);
                for msg in scroll_msgs {
                    let cmd = update_fn(&mut self.state, msg);
                    if !cmd.skip_rebuild {
                        needs_root_rebuild = true;
                    }
                    Self::execute_command_inner(
                        &mut self.context,
                        &self.msg_tx,
                        &self.event_proxy,
                        cmd,
                    );
                    state_changed = true;
                }
            }

            // Pass 2 - apply the messages that bubbled up to the root
            for msg in pending_msgs {
                let cmd = update_fn(&mut self.state, msg);
                if !cmd.skip_rebuild {
                    needs_root_rebuild = true;
                }
                Self::execute_command_inner(
                    &mut self.context,
                    &self.msg_tx,
                    &self.event_proxy,
                    cmd,
                );
                state_changed = true;
            }

            // Drain any pending or follow-up messages
            while let Ok(msg) = self.msg_rx.try_recv() {
                let cmd = update_fn(&mut self.state, msg);
                if !cmd.skip_rebuild {
                    needs_root_rebuild = true;
                }
                Self::execute_command_inner(
                    &mut self.context,
                    &self.msg_tx,
                    &self.event_proxy,
                    cmd,
                );
                state_changed = true;
            }

            // Pass 3 - rebuild from root when state changed, or recompose dirty reactive scopes
            if needs_root_rebuild {
                let new_view = app_view_fn(&self.state);
                crate::ui::rebuild_root(&new_view, view, &mut self.context, element);
                if let Some(v) = &mut self.view {
                    **v = new_view;
                }
                if self.context.reactive.take_has_dirty()
                    && let (Some(view), Some(element)) =
                        (self.view.as_deref(), self.element.as_deref_mut())
                {
                    view.recompose(element, &mut self.context, None, None);
                }
            } else if self.context.reactive.take_has_dirty() {
                view.recompose(element, &mut self.context, None, None);
                state_changed = true;
            }

            if let Some(window) = &self.window
                && (state_changed
                    || (!is_tick && result == EventResult::Handled)
                    || focus_lost_event.is_some())
            {
                window.request_redraw();
            }
        }
        let scrollbar_drag = self.drag_scroll_node.is_some() || self.drag_scroll_x_node.is_some();
        self.context
            .apply_cursor(&self.pointer_hits, self.cursor_pos, scrollbar_drag);
    }

    pub(super) fn process_pending_messages(&mut self) {
        if let (Some(view), Some(element), Some(app_view_fn), Some(update_fn)) = (
            self.view.as_deref(),
            self.element.as_deref_mut(),
            &mut self.app_view_fn,
            &mut self.update_fn,
        ) {
            let mut needs_root_rebuild = false;
            let mut recomposed = false;
            while let Ok(msg) = self.msg_rx.try_recv() {
                let cmd = update_fn(&mut self.state, msg);
                if !cmd.skip_rebuild {
                    needs_root_rebuild = true;
                }
                Self::execute_command_inner(
                    &mut self.context,
                    &self.msg_tx,
                    &self.event_proxy,
                    cmd,
                );
            }

            if needs_root_rebuild {
                let new_view = app_view_fn(&self.state);
                crate::ui::rebuild_root(&new_view, view, &mut self.context, element);
                if let Some(v) = &mut self.view {
                    **v = new_view;
                }
                if self.context.reactive.take_has_dirty()
                    && let (Some(view), Some(element)) =
                        (self.view.as_deref(), self.element.as_deref_mut())
                {
                    view.recompose(element, &mut self.context, None, None);
                }
                recomposed = true;
            } else if self.context.reactive.take_has_dirty() {
                view.recompose(element, &mut self.context, None, None);
                recomposed = true;
            }

            if recomposed && let Some(window) = &self.window {
                window.request_redraw();
            }
        }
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
                    if let Some(adapter) = &mut self.a11y_adapter {
                        adapter.update_if_active(|is_full| {
                            self.context.build_accesskit_tree_update(is_full)
                        });
                    }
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
