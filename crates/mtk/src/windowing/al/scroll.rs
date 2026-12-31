//! Scrolls the scroll containers: by their scrollbars' thumbs, by dragging
//! their content, by the wheel and the touchpad, and the glides that follow.
//!
//! Points and lengths along both axes are `[x, y]`, so that one [`axis`]
//! index picks a direction.

use crate::{
    Context, Node, Overflow, ScrollbarAxis,
    style::{Computed, Rect},
    ui::{Event, KineticTracker, ScrollContext, ScrollSource, ThumbScrollContext},
};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
use winit::event::TouchPhase;

/// Content let go slower than this, in pixels per second, stays put.
const MIN_FLING_VELOCITY: f32 = 30.0;
/// The velocity a wheel adds per pixel of its delta.
const WHEEL_IMPULSE: f32 = 45.0;
const MAX_WHEEL_VELOCITY: f32 = 15_000.0;
/// How far the pointer goes before a press on content drags it.
const DRAG_THRESHOLD: f32 = 8.0;
/// A touchpad silent for this long has ended its gesture.
const SWIPE_TIMEOUT: Duration = Duration::from_millis(600);

/// Everything that is scrolling, or may start to.
#[derive(Default)]
pub(super) struct ScrollState {
    glides: HashMap<Node, Glide>,
    /// The containers the current touchpad gesture went over.
    swipes: HashMap<Node, Swipe>,
    /// The container the current touchpad gesture scrolls: the first one it
    /// moved. The gesture keeps to it until it ends, so running a list into
    /// its end does not start scrolling the page around it.
    swipe_latch: Option<(Node, Instant)>,
    thumb_drag: Option<ThumbDrag>,
    content_drag: Option<ContentDrag>,
}

/// A container that goes on scrolling by itself, slower and slower.
struct Glide {
    tracker: KineticTracker,
    source: ScrollSource,
}

/// A touchpad gesture over a container.
struct Swipe {
    tracker: KineticTracker,
    /// How far it went.
    travel: [f32; 2],
    last_move: Instant,
}

impl Swipe {
    fn new() -> Self {
        let mut tracker = KineticTracker::default();
        tracker.on_press(0.0, 0.0);
        Self {
            tracker,
            travel: [0.0; 2],
            last_move: Instant::now(),
        }
    }

    fn advance(&mut self, delta: [f32; 2]) {
        self.travel[0] -= delta[0];
        self.travel[1] -= delta[1];
        self.tracker.on_move(self.travel[0], self.travel[1]);
        self.last_move = Instant::now();
    }
}

/// A scrollbar's thumb held by the pointer.
struct ThumbDrag {
    node: Node,
    axis: ScrollbarAxis,
    /// Where the pointer took it, along the axis.
    pointer: f32,
    /// How far the container was scrolled then.
    offset: f32,
}

/// Content held by the pointer.
struct ContentDrag {
    node: Node,
    pointer: [f32; 2],
    offset: [f32; 2],
    /// It went over the threshold: the press is no click.
    moved: bool,
    tracker: KineticTracker,
}

/// What an input did, for the views to hear about.
#[derive(Default)]
pub(super) struct Scrolled {
    pub(super) scrolls: Vec<Event>,
    pub(super) thumb: Option<Event>,
    /// The press that ends here dragged content, so it clicks nothing.
    pub(super) dragged_content: bool,
}

/// The index of `axis` in an `[x, y]`.
fn axis_index(axis: ScrollbarAxis) -> usize {
    match axis {
        ScrollbarAxis::Horizontal => 0,
        ScrollbarAxis::Vertical => 1,
    }
}

/// A scroll container, as laid out.
struct Container {
    node: Node,
    computed: Computed,
    content: [f32; 2],
    /// How far it can scroll.
    max: [f32; 2],
    /// How far it is scrolled.
    offset: [f32; 2],
    /// A text input: it only scrolls sideways, along its line, and leaves
    /// what goes up or down to the page.
    is_input: bool,
}

impl Container {
    /// `None` when `node` does not scroll, or has no layout yet.
    fn new(node: Node, ctx: &Context) -> Option<Self> {
        let constraints = node.get_constraints(ctx)?;
        // Its `overflow` hides what does not fit, but it does scroll.
        let scrolls = matches!(constraints.overflow, Overflow::Scroll | Overflow::Auto);
        let is_input = !scrolls && ctx.layout.text_width(node.0).is_some();
        if !scrolls && !is_input {
            return None;
        }
        let computed = node.get_computed(ctx)?;
        let content = [
            computed.content_w.max(computed.w),
            node.compute_content_height(ctx),
        ];
        let max = [
            (content[0] - computed.w).max(0.0),
            if is_input {
                0.0
            } else {
                (content[1] - computed.h).max(0.0)
            },
        ];
        let offset = [
            constraints.resolved_scroll_x(max[0]),
            constraints.resolved_scroll_y(max[1]),
        ];
        Some(Self {
            node,
            computed,
            content,
            max,
            offset,
            is_input,
        })
    }

    /// Whether the axis has anything to scroll, or is past its end.
    fn can_scroll(&self, axis: usize) -> bool {
        self.max[axis] > 0.0 || self.offset[axis] > self.max[axis]
    }

    /// Scrolls to `offset`, or as close as it can. Returns whether it moved.
    fn scroll_to(
        &self,
        offset: [f32; 2],
        source: ScrollSource,
        ctx: &mut Context,
        scrolls: &mut Vec<Event>,
    ) -> bool {
        let x = offset[0].clamp(0.0, self.max[0]);
        let y = offset[1].clamp(0.0, self.max[1]);
        if (x - self.offset[0]).abs() <= 0.001 && (y - self.offset[1]).abs() <= 0.001 {
            return false;
        }
        self.node.update_constraints(ctx, |c| {
            c.scroll.x = x;
            c.scroll.y = y;
        });
        self.tell(source, ctx, scrolls);
        true
    }

    /// Tells the views that it scrolled from `offset` to where it is now.
    fn tell(&self, source: ScrollSource, ctx: &Context, scrolls: &mut Vec<Event>) {
        let [prev_x, prev_y] = self.offset;
        if let Some(context) = ScrollContext::from_node(self.node, ctx, prev_x, prev_y, source) {
            scrolls.push(Event::Scroll {
                node: self.node,
                context,
            });
        }
    }

    /// The lengths, along `axis`, of the track and of the thumb in it.
    fn thumb_len(&self, axis: ScrollbarAxis, ctx: &Context) -> (f32, f32) {
        let c = &self.computed;
        let i = axis_index(axis);
        let (view, start, end) = match axis {
            ScrollbarAxis::Vertical => (
                c.h,
                c.padding.top + c.border.top,
                c.padding.bottom + c.border.bottom,
            ),
            ScrollbarAxis::Horizontal => (
                c.w,
                c.padding.left + c.border.left,
                c.padding.right + c.border.right,
            ),
        };
        let style = self.node.get_scrollbar_style(ctx).unwrap_or_default();
        let track = (view - start - end).max(0.0);
        let ratio = (view / self.content[i]).clamp(0.0, 1.0);
        let thumb = (track * ratio).clamp(style.min_thumb_len.min(track), track);
        (track, thumb)
    }

    /// Tells where the thumb of `axis` is with the container at `offset`.
    fn thumb_event(
        &self,
        axis: ScrollbarAxis,
        offset: f32,
        is_dragging: bool,
        ctx: &Context,
    ) -> Event {
        let c = &self.computed;
        let max = self.max[axis_index(axis)];
        let scroll_pct = if max > 0.0 {
            (offset / max).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let style = self.node.get_scrollbar_style(ctx).unwrap_or_default();
        let (track, len) = self.thumb_len(axis, ctx);
        let along = scroll_pct * (track - len);
        let thumb = match axis {
            ScrollbarAxis::Vertical => Rect {
                x: c.x + c.w - c.border.right - style.width - style.margin,
                y: c.y + (c.padding.top + c.border.top) + along,
                w: style.width,
                h: len,
            },
            ScrollbarAxis::Horizontal => Rect {
                x: c.x + (c.padding.left + c.border.left) + along,
                y: c.y + c.h - c.border.bottom - style.width - style.margin,
                w: len,
                h: style.width,
            },
        };
        Event::ThumbScroll {
            node: self.node,
            context: ThumbScrollContext {
                thumb,
                scroll_pct,
                is_dragging,
            },
        }
    }
}

impl ScrollState {
    pub(super) fn is_dragging_thumb(&self) -> bool {
        self.thumb_drag.is_some()
    }

    #[cfg(test)]
    pub(super) fn is_gliding(&self, node: Node) -> bool {
        self.glides.contains_key(&node)
    }

    /// Scrolls by what does not wait for the views: a frame's time, and the
    /// pointer that holds a thumb or content.
    pub(super) fn before_views(&mut self, event: &Event, ctx: &mut Context) -> Scrolled {
        let mut out = Scrolled::default();
        match *event {
            Event::Tick { dt } => self.glide(dt, ctx, &mut out),
            Event::MouseInput {
                pressed: true,
                x,
                y,
                ref hit_nodes,
                ..
            } => self.press([x, y], hit_nodes, ctx, &mut out),
            Event::MouseInput { pressed: false, .. } => self.release(ctx, &mut out),
            Event::CursorMoved { x, y, .. } => {
                self.drag_thumb([x, y], ctx, &mut out);
                self.drag_content([x, y], ctx, &mut out);
            }
            _ => {}
        }
        out
    }

    /// Moves what glides by a frame of `dt` seconds.
    fn glide(&mut self, dt: f32, ctx: &mut Context, out: &mut Scrolled) {
        let held = self.thumb_drag.as_ref().map(|drag| drag.node);
        self.glides.retain(|&node, glide| {
            if held == Some(node) {
                return true;
            }
            let Some(container) = Container::new(node, ctx) else {
                return false;
            };
            let Some((dx, dy)) = glide.tracker.update(dt) else {
                return false;
            };
            let to = [container.offset[0] + dx, container.offset[1] + dy];
            container.scroll_to(to, glide.source, ctx, &mut out.scrolls);

            // An axis that reaches an end stops there.
            let (vx, vy) = glide.tracker.velocity();
            let go_on = |axis: usize, v: f32| {
                if to[axis] > 0.0 && to[axis] < container.max[axis] {
                    v
                } else {
                    0.0
                }
            };
            glide.tracker.set_velocity(go_on(0, vx), go_on(1, vy));
            let active = glide.tracker.is_active();
            if active {
                request_redraw(ctx);
            }
            active
        });
    }

    /// Takes the thumb under the pointer, or else the content.
    fn press(&mut self, pointer: [f32; 2], hits: &[Node], ctx: &Context, out: &mut Scrolled) {
        for &node in hits {
            // The same zone the pointer shows the arrow over.
            if let Some(axis) = ctx.scrollbar_at(node, pointer[0], pointer[1])
                && let Some(container) = Container::new(node, ctx)
            {
                let i = axis_index(axis);
                let offset = container.offset[i];
                self.thumb_drag = Some(ThumbDrag {
                    node,
                    axis,
                    pointer: pointer[i],
                    offset,
                });
                out.thumb = Some(container.thumb_event(axis, offset, true, ctx));
                break;
            }
        }
        if self.thumb_drag.is_some() {
            return;
        }
        let container = hits
            .iter()
            .filter_map(|&node| Container::new(node, ctx))
            .find(|c| c.max[0] > 0.0 || c.max[1] > 0.0);
        if let Some(container) = container {
            let mut tracker = KineticTracker::default();
            tracker.on_press(pointer[0], pointer[1]);
            self.content_drag = Some(ContentDrag {
                node: container.node,
                pointer,
                offset: container.offset,
                moved: false,
                tracker,
            });
        }
    }

    /// The press that was just taken is a view's to drag with.
    pub(super) fn leave_content(&mut self) {
        if let Some(drag) = self.content_drag.take() {
            self.glides.remove(&drag.node);
        }
    }

    fn release(&mut self, ctx: &Context, out: &mut Scrolled) {
        if let Some(mut drag) = self.content_drag.take()
            && drag.moved
        {
            out.dragged_content = true;
            // The content follows the pointer: it scrolls the other way.
            let (vx, vy) = drag.tracker.on_release();
            if self.fling(drag.node, (-vx, -vy)) {
                request_redraw(ctx);
            }
        }
        if let Some(drag) = self.thumb_drag.take()
            && let Some(container) = Container::new(drag.node, ctx)
        {
            let offset = container.offset[axis_index(drag.axis)];
            out.thumb = Some(container.thumb_event(drag.axis, offset, false, ctx));
        }
    }

    fn drag_thumb(&mut self, pointer: [f32; 2], ctx: &mut Context, out: &mut Scrolled) {
        let Some(drag) = &self.thumb_drag else { return };
        let Some(container) = Container::new(drag.node, ctx) else {
            return;
        };
        let i = axis_index(drag.axis);
        let max = container.max[i];
        if max <= 0.0 {
            return;
        }
        let (track, thumb) = container.thumb_len(drag.axis, ctx);
        let travel = (track - thumb).max(1.0);
        let moved = (pointer[i] - drag.pointer) / travel * max;
        let to = (drag.offset + moved).clamp(0.0, max);
        // Only this axis: the other may still be at a percentage of its
        // content (see `ScrollOffset::Percent`), which it keeps.
        drag.node.update_constraints(ctx, |c| match drag.axis {
            ScrollbarAxis::Horizontal => c.scroll.x = to,
            ScrollbarAxis::Vertical => c.scroll.y = to,
        });
        if (to - container.offset[i]).abs() > 0.001 {
            container.tell(ScrollSource::Thumb, ctx, &mut out.scrolls);
        }
        out.thumb = Some(container.thumb_event(drag.axis, to, true, ctx));
        self.glides.remove(&drag.node);
        request_redraw(ctx);
    }

    fn drag_content(&mut self, pointer: [f32; 2], ctx: &mut Context, out: &mut Scrolled) {
        let Some(drag) = &mut self.content_drag else {
            return;
        };
        let dx = pointer[0] - drag.pointer[0];
        let dy = pointer[1] - drag.pointer[1];
        drag.moved |= dx * dx + dy * dy > DRAG_THRESHOLD * DRAG_THRESHOLD;
        if drag.moved
            && let Some(container) = Container::new(drag.node, ctx)
            && container.scroll_to(
                [drag.offset[0] - dx, drag.offset[1] - dy],
                ScrollSource::Touchpad,
                ctx,
                &mut out.scrolls,
            )
        {
            drag.tracker.on_move(pointer[0], pointer[1]);
            request_redraw(ctx);
        }
    }

    /// Has `node` glide on at `velocity`, if it is fast enough.
    fn fling(&mut self, node: Node, velocity: (f32, f32)) -> bool {
        let (vx, vy) = velocity;
        if vx.abs() <= MIN_FLING_VELOCITY && vy.abs() <= MIN_FLING_VELOCITY {
            return false;
        }
        let mut tracker = KineticTracker::default();
        tracker.set_velocity(vx, vy);
        let source = ScrollSource::Kinetic;
        self.glides.insert(node, Glide { tracker, source });
        true
    }

    /// Scrolls the innermost of `hits` that a wheel's or touchpad's `delta`
    /// can move. `claimed`: a view took the event, so nothing scrolls.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn wheel(
        &mut self,
        delta: [f32; 2],
        is_touchpad: bool,
        phase: TouchPhase,
        hits: &[Node],
        claimed: bool,
        ctx: &mut Context,
        scrolls: &mut Vec<Event>,
    ) {
        // With Shift, a wheel scrolls sideways. Some systems turn it already.
        let turned = !is_touchpad && delta[0] == 0.0 && ctx.modifiers().shift_key();
        let delta = if turned { [delta[1], 0.0] } else { delta };
        self.swipes
            .retain(|_, swipe| swipe.last_move.elapsed() < SWIPE_TIMEOUT);
        if !is_touchpad
            || phase == TouchPhase::Started
            || self
                .swipe_latch
                .is_some_and(|(_, at)| at.elapsed() >= SWIPE_TIMEOUT)
        {
            self.swipe_latch = None;
        }

        let latched = self.swipe_latch.map(|(node, _)| [node]);
        let targets = match &latched {
            _ if claimed => &[],
            Some(node) => &node[..],
            None => hits,
        };
        for &node in targets {
            let Some(container) = Container::new(node, ctx) else {
                continue;
            };
            let upright = delta[1] != 0.0 && delta[0].abs() <= delta[1].abs();
            if container.is_input && upright && latched.is_none() {
                continue;
            }
            let scrolled = if is_touchpad {
                self.swipe(&container, delta, phase, ctx, scrolls)
            } else {
                self.push(&container, delta)
            };
            if scrolled {
                if is_touchpad && matches!(phase, TouchPhase::Started | TouchPhase::Moved) {
                    self.swipe_latch = Some((node, Instant::now()));
                }
                request_redraw(ctx);
                break;
            }
        }

        if is_touchpad {
            if matches!(phase, TouchPhase::Ended | TouchPhase::Cancelled) {
                self.swipe_latch = None;
            } else if let Some((_, at)) = &mut self.swipe_latch {
                *at = Instant::now();
            }
        }
        // The gesture ends for the containers it no longer is over, too.
        if phase == TouchPhase::Ended {
            for (node, mut swipe) in std::mem::take(&mut self.swipes) {
                if self.fling(node, swipe.tracker.on_release()) {
                    request_redraw(ctx);
                }
            }
        }
    }

    /// A step of a touchpad gesture. Returns whether it is for `container`.
    fn swipe(
        &mut self,
        container: &Container,
        delta: [f32; 2],
        phase: TouchPhase,
        ctx: &mut Context,
        scrolls: &mut Vec<Event>,
    ) -> bool {
        let node = container.node;
        let is_still = delta[0].abs() < 0.001 && delta[1].abs() < 0.001;
        match phase {
            TouchPhase::Started => {
                // Fingers on the touchpad stop a glide.
                let mut scrolled = self.glides.remove(&node).is_some();
                if container.max[0] > 0.0 || container.max[1] > 0.0 {
                    let mut swipe = Swipe::new();
                    if delta[0].abs() > 0.001 || delta[1].abs() > 0.001 {
                        let delta = accelerate(delta);
                        scrolled |= swipe_to(container, delta, ctx, scrolls);
                        swipe.advance(delta);
                    }
                    self.swipes.insert(node, swipe);
                }
                scrolled
            }
            TouchPhase::Moved if !is_still => {
                if !container.can_scroll(0) && !container.can_scroll(1) {
                    return false;
                }
                let delta = accelerate(delta);
                let scrolled = swipe_to(container, delta, ctx, scrolls);
                if scrolled || self.swipes.contains_key(&node) {
                    let glides = &mut self.glides;
                    let swipe = self.swipes.entry(node).or_insert_with(|| {
                        glides.remove(&node);
                        Swipe::new()
                    });
                    swipe.advance(delta);
                }
                scrolled
            }
            // Some touchpads end a gesture with a move to nowhere.
            TouchPhase::Moved | TouchPhase::Ended => self
                .swipes
                .remove(&node)
                .is_some_and(|mut swipe| self.fling(node, swipe.tracker.on_release())),
            TouchPhase::Cancelled => {
                self.swipes.remove(&node);
                self.glides.remove(&node).is_some()
            }
        }
    }

    /// A notch of a wheel: pushes `container` into a glide. Returns whether
    /// it can go anywhere.
    fn push(&mut self, container: &Container, delta: [f32; 2]) -> bool {
        // A wheel that only turns one way scrolls what only scrolls sideways.
        let sideways = delta[0] == 0.0 && container.max[1] == 0.0;
        let delta = [if sideways { delta[1] } else { delta[0] }, delta[1]];
        let glide = self.glides.get(&container.node);
        let (vx, vy) = glide.map_or((0.0, 0.0), |glide| glide.tracker.velocity());
        let mut velocity = [vx, vy];
        let mut pushed = false;
        for axis in [0, 1] {
            if container.can_scroll(axis) && delta[axis].abs() > 0.0 {
                let impulse = -delta[axis] * WHEEL_IMPULSE;
                let v = &mut velocity[axis];
                *v = if *v * impulse > 0.0 {
                    (*v * 0.7 + impulse).clamp(-MAX_WHEEL_VELOCITY, MAX_WHEEL_VELOCITY)
                } else {
                    impulse
                };
                pushed = true;
            }
        }
        if pushed {
            let mut tracker = KineticTracker::default();
            tracker.set_velocity(velocity[0], velocity[1]);
            let source = ScrollSource::Wheel;
            self.glides
                .insert(container.node, Glide { tracker, source });
        }
        pushed
    }
}

/// Fast fingers go further.
fn accelerate(delta: [f32; 2]) -> [f32; 2] {
    let distance = (delta[0] * delta[0] + delta[1] * delta[1]).sqrt();
    delta.map(|d| d * (1.0 + distance / 12.0).clamp(1.0, 3.5))
}

fn swipe_to(
    container: &Container,
    delta: [f32; 2],
    ctx: &mut Context,
    scrolls: &mut Vec<Event>,
) -> bool {
    let to = [
        container.offset[0] - delta[0],
        container.offset[1] - delta[1],
    ];
    container.scroll_to(to, ScrollSource::Touchpad, ctx, scrolls)
}

fn request_redraw(ctx: &Context) {
    if let Some(window) = &ctx.window {
        window.request_redraw();
    }
}
