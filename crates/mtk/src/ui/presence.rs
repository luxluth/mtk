//! Conditional presence container with animated enter and exit motions.
//!
//! Provides [`presence`] and [`PresenceViewExt`], which mount and animate any widget
//! into or out of view when a boolean condition changes.
//!
//! Unlike a container widget, [`Presence`] is an abstract view wrapper: it does not create
//! an intermediate container layout node, does not force layout dimensions (such as `Size::Fit`),
//! and does not remain in the layout tree when hidden.

use std::marker::PhantomData;
use std::time::Instant;

use crate::animation::{AnimatedValue, Curve};
use crate::debugger::SourceLocation;
use crate::ui::event::EventResult;
use crate::ui::transition::Motion;
use crate::ui::{Event, View, ViewSequence};
use crate::{Context, Node};

/// An abstract view wrapper that animates a child view when it enters or exits the hierarchy.
///
/// Unlike a container widget, [`Presence`] does not introduce an intermediate layout node,
/// does not force its own dimensions onto the child, and leaves no layout node in the tree when hidden.
pub struct Presence<V, Msg> {
    pub(crate) is_visible: bool,
    pub(crate) view: V,
    pub(crate) enter_motion: Motion,
    pub(crate) exit_motion: Motion,
    pub(crate) duration_ms: f32,
    pub(crate) curve: Curve,
    pub(crate) source_loc: Option<SourceLocation>,
    _marker: PhantomData<Msg>,
}

/// Creates a new [`Presence`] wrapper displaying `view` when `is_visible` is `true`,
/// smoothly playing enter and exit animations when visibility changes.
///
/// # Examples
/// ```no_run
/// # use mtk::*;
/// # use mtk::ui::*;
/// # use mtk::ui::widgets::*;
/// # struct AppState { show_banner: bool }
/// # fn _doc(state: &AppState) -> impl View<(), Message = ()> {
/// # let banner_view = text("New version available");
/// presence(state.show_banner, banner_view)
///     .enter(Motion::slide_in_top().combined(Motion::fade_in()))
///     .exit(Motion::slide_out_top().combined(Motion::fade_out()))
/// # }
/// ```
#[track_caller]
pub fn presence<V, Msg>(is_visible: bool, view: V) -> Presence<V, Msg> {
    Presence {
        is_visible,
        view,
        enter_motion: Motion::fade_in(),
        exit_motion: Motion::fade_out(),
        duration_ms: 200.0,
        curve: Curve::ease_out(),
        source_loc: Some(SourceLocation::here("Presence")),
        _marker: PhantomData,
    }
}

impl<V, Msg> Presence<V, Msg> {
    /// Sets the motion played when the view appears into the hierarchy.
    pub fn enter(mut self, motion: Motion) -> Self {
        self.enter_motion = motion;
        self
    }

    /// Sets the motion played when the view exits the hierarchy.
    pub fn exit(mut self, motion: Motion) -> Self {
        self.exit_motion = motion;
        self
    }

    /// Sets transition duration in milliseconds.
    pub fn duration_ms(mut self, duration_ms: f32) -> Self {
        self.duration_ms = duration_ms;
        self
    }

    /// Sets transition easing curve.
    pub fn curve(mut self, curve: Curve) -> Self {
        self.curve = curve;
        self
    }
}

/// Extension trait for [`View`] that enables fluid `.presence(...)` method chaining.
pub trait PresenceViewExt: Sized {
    /// Wraps this view in a [`Presence`] element animated by enter and exit motions.
    fn presence(self, is_visible: bool) -> Presence<Self, ()>;
}

impl<V> PresenceViewExt for V {
    fn presence(self, is_visible: bool) -> Presence<Self, ()> {
        presence(is_visible, self)
    }
}

/// Persistent element state for an abstract [`Presence`] widget.
pub struct PresenceElement<V: View<State>, State> {
    pub(crate) is_visible: bool,
    pub(crate) child: Option<(Node, V::Element)>,
    pub(crate) outgoing: Option<(Node, V::Element)>,
    pub(crate) anim_progress: AnimatedValue<f32>,
    pub(crate) anim_start: Instant,
    pub(crate) is_entering: bool,
    pub(crate) parent_node: Option<Node>,
    _marker: PhantomData<State>,
}

fn resolve_node_bounds(ctx: &Context, node: Node) -> (f32, f32) {
    if let Some(comp) = node.get_computed(ctx)
        && (comp.w > 0.0 || comp.h > 0.0)
    {
        return (comp.w.max(1.0), comp.h.max(1.0));
    }
    if let Some(parent) = node.parent(ctx)
        && let Some(p_comp) = parent.get_computed(ctx)
        && (p_comp.w > 0.0 || p_comp.h > 0.0)
    {
        return (p_comp.w.max(1.0), p_comp.h.max(1.0));
    }
    (100.0, 100.0)
}

fn rebuild_presence_internal<V, State, Msg>(
    view: &Presence<V, Msg>,
    prev: &Presence<V, Msg>,
    ctx: &mut Context,
    element: &mut PresenceElement<V, State>,
    parent_info: Option<(Node, Option<Node>)>,
) where
    V: View<State, Message = Msg>,
{
    if let Some((p, _)) = parent_info {
        element.parent_node = Some(p);
    } else if element.parent_node.is_none() {
        element.parent_node = element
            .child
            .as_ref()
            .and_then(|(n, _)| n.parent(ctx))
            .or_else(|| element.outgoing.as_ref().and_then(|(n, _)| n.parent(ctx)));
    }

    match (view.is_visible, element.is_visible) {
        (true, true) => {
            if let Some((ref mut node, ref mut el)) = element.child {
                if let Some((parent, next_sibling)) = parent_info {
                    view.view
                        .rebuild_with_parent(&prev.view, ctx, el, parent, next_sibling);
                } else {
                    view.view.rebuild(&prev.view, ctx, el);
                }
                *node = view.view.get_node(el);
            }
        }
        (false, false) => {}
        (true, false) => {
            // Enter transition: clean up any pending outgoing node first
            if let Some((out_node, mut out_el)) = element.outgoing.take() {
                view.view.teardown(ctx, &mut out_el);
                if out_node.is_valid() {
                    out_node.remove(ctx);
                    ctx.destroy_node(out_node);
                }
            }

            let el = view.view.build(ctx);
            let node = view.view.get_node(&el);
            if let Some(loc) = view.source_loc
                && node.is_valid()
            {
                ctx.set_node_source(node, loc);
            }
            if node.is_valid() {
                if let Some((parent, next_sibling)) = parent_info {
                    if let Some(sibling) = next_sibling {
                        node.put_before(ctx, sibling);
                    } else {
                        parent.append(ctx, node);
                    }
                } else if let Some(parent) = element.parent_node {
                    parent.append(ctx, node);
                } else if ctx.layout.root.is_none() {
                    ctx.root_attach(node);
                }
            }

            element.child = Some((node, el));
            element.is_visible = true;
            element.is_entering = true;

            if view.duration_ms > 0.0 && node.is_valid() {
                element.anim_progress = AnimatedValue::new(0.0);
                element.anim_start = Instant::now();
                element
                    .anim_progress
                    .set_target(1.0, 0.0, view.duration_ms as f64, view.curve);

                let (w, h) = resolve_node_bounds(ctx, node);
                view.enter_motion.apply(ctx, node, 0.0, w, h);
                ctx.request_frame();
            } else if node.is_valid() {
                let (w, h) = resolve_node_bounds(ctx, node);
                view.enter_motion.apply(ctx, node, 1.0, w, h);
            }
        }
        (false, true) => {
            // Exit transition: move current child to outgoing
            if let Some((node, mut el)) = element.child.take() {
                if node.is_valid()
                    && let Some(parent) = node.parent(ctx)
                {
                    element.parent_node = Some(parent);
                }

                if view.duration_ms > 0.0 && node.is_valid() {
                    element.outgoing = Some((node, el));
                    element.is_visible = false;
                    element.is_entering = false;

                    element.anim_progress = AnimatedValue::new(0.0);
                    element.anim_start = Instant::now();
                    element
                        .anim_progress
                        .set_target(1.0, 0.0, view.duration_ms as f64, view.curve);

                    let (w, h) = resolve_node_bounds(ctx, node);
                    view.exit_motion.apply(ctx, node, 0.0, w, h);
                    ctx.request_frame();
                } else {
                    element.is_visible = false;
                    element.is_entering = false;
                    element.outgoing = None;
                    view.view.teardown(ctx, &mut el);
                    if node.is_valid() {
                        node.remove(ctx);
                        ctx.destroy_node(node);
                    }
                }
            }
        }
    }
}

impl<V, State, Msg> View<State> for Presence<V, Msg>
where
    V: View<State, Message = Msg>,
{
    type Element = PresenceElement<V, State>;
    type Message = Msg;

    fn build(&self, ctx: &mut Context) -> Self::Element {
        let child = if self.is_visible {
            let el = self.view.build(ctx);
            let node = self.view.get_node(&el);
            if let Some(loc) = self.source_loc
                && node.is_valid()
            {
                ctx.set_node_source(node, loc);
            }
            Some((node, el))
        } else {
            None
        };

        PresenceElement {
            is_visible: self.is_visible,
            child,
            outgoing: None,
            anim_progress: AnimatedValue::new(1.0),
            anim_start: Instant::now(),
            is_entering: false,
            parent_node: None,
            _marker: PhantomData,
        }
    }

    fn rebuild_with_parent(
        &self,
        prev: &Self,
        ctx: &mut Context,
        element: &mut Self::Element,
        parent: Node,
        next_sibling: Option<Node>,
    ) {
        rebuild_presence_internal(self, prev, ctx, element, Some((parent, next_sibling)));
    }

    fn rebuild(&self, prev: &Self, ctx: &mut Context, element: &mut Self::Element) {
        rebuild_presence_internal(self, prev, ctx, element, None);
    }

    fn teardown(&self, ctx: &mut Context, element: &mut Self::Element) {
        if let Some((out_node, mut out_el)) = element.outgoing.take() {
            self.view.teardown(ctx, &mut out_el);
            if out_node.is_valid() {
                out_node.remove(ctx);
                ctx.destroy_node(out_node);
            }
        }
        if let Some((node, mut el)) = element.child.take() {
            self.view.teardown(ctx, &mut el);
            if node.is_valid() {
                node.remove(ctx);
                ctx.destroy_node(node);
            }
        }
    }

    fn get_node(&self, element: &Self::Element) -> Node {
        if let Some((node, _)) = &element.child {
            *node
        } else if let Some((node, _)) = &element.outgoing {
            *node
        } else {
            Node::get_invalid()
        }
    }

    fn handle_event(
        &self,
        element: &mut Self::Element,
        state: &State,
        event: Event,
        ctx: &mut Context,
    ) -> (EventResult, Option<Self::Message>) {
        if let Event::Tick { .. } = event {
            let now = element.anim_start.elapsed().as_secs_f64() * 1000.0;
            if element.anim_progress.is_animating() {
                element.anim_progress.tick(now);
                let progress = element.anim_progress.get();
                let animating = element.anim_progress.is_animating();

                if element.is_entering {
                    if let Some((node, _)) = &element.child {
                        let node = *node;
                        let done = !animating || progress >= 0.999;
                        // A node that flies itself is eased by its shuttle:
                        // its motion waits for it to land. What it holds
                        // that does not fly plays the motion meanwhile.
                        if done || !ctx.is_morph_flying(node) {
                            let (w, h) = resolve_node_bounds(ctx, node);
                            self.enter_motion.apply(
                                ctx,
                                node,
                                if done { 1.0 } else { progress },
                                w,
                                h,
                            );
                        }
                        if done {
                            element.is_entering = false;
                        } else {
                            ctx.request_frame();
                        }
                    }
                } else if let Some((out_node, _)) = &element.outgoing {
                    let out_node = *out_node;
                    let done = !animating || progress >= 0.999;
                    // What does not fly plays the exit motion as the flights
                    // leave: they are in their shuttles, out of its reach.
                    if !ctx.is_morph_flying(out_node) {
                        let (w, h) = resolve_node_bounds(ctx, out_node);
                        self.exit_motion.apply(ctx, out_node, progress, w, h);
                    }
                    // The view stays until every flight from it has landed,
                    // for each flying node to come back to its place.
                    if done && !ctx.is_morph_active_for(out_node) {
                        if let Some((node, mut el)) = element.outgoing.take() {
                            self.view.teardown(ctx, &mut el);
                            if node.is_valid() {
                                node.remove(ctx);
                                ctx.destroy_node(node);
                            }
                        }
                    } else {
                        ctx.request_frame();
                    }
                }
            } else if let Some((out_node, _)) = &element.outgoing {
                let out_node = *out_node;
                if ctx.is_morph_active_for(out_node) {
                    ctx.request_frame();
                } else if let Some((node, mut el)) = element.outgoing.take() {
                    self.view.teardown(ctx, &mut el);
                    if node.is_valid() {
                        node.remove(ctx);
                        ctx.destroy_node(node);
                    }
                }
            }
        }

        if let Some((_, ref mut el)) = element.child {
            self.view.handle_event(el, state, event, ctx)
        } else {
            (EventResult::Ignored, None)
        }
    }

    fn on_layout(
        &self,
        element: &mut Self::Element,
        computed: crate::layout::Computed,
        ctx: &mut Context,
    ) {
        if let Some((_, ref mut el)) = element.child {
            self.view.on_layout(el, computed, ctx);
        }
    }

    fn recompose(
        &self,
        element: &mut Self::Element,
        ctx: &mut Context,
        parent: Option<Node>,
        next_sibling: Option<Node>,
    ) {
        if let Some((ref mut node, ref mut el)) = element.child {
            self.view.recompose(el, ctx, parent, next_sibling);
            *node = self.view.get_node(el);
        }
    }
}

impl<V, State, Msg> ViewSequence<State> for Presence<V, Msg>
where
    V: View<State, Message = Msg>,
{
    type Elements = PresenceElement<V, State>;
    type Message = Msg;

    fn build(&self, ctx: &mut Context, parent: Node) -> Self::Elements {
        let mut el = View::<State>::build(self, ctx);
        el.parent_node = Some(parent);
        if let Some((node, _)) = &el.child
            && node.is_valid()
        {
            parent.append(ctx, *node);
        }
        el
    }

    fn rebuild(&self, prev: &Self, ctx: &mut Context, elements: &mut Self::Elements, parent: Node) {
        self.rebuild_with_parent(prev, ctx, elements, parent, None);
    }

    fn teardown(&self, ctx: &mut Context, elements: &mut Self::Elements) {
        View::<State>::teardown(self, ctx, elements);
    }

    fn handle_event(
        &self,
        elements: &mut Self::Elements,
        state: &State,
        event: Event,
        ctx: &mut Context,
    ) -> (EventResult, Option<Self::Message>) {
        View::<State>::handle_event(self, elements, state, event, ctx)
    }

    fn on_layout(&self, elements: &mut Self::Elements, ctx: &mut Context) {
        View::<State>::on_layout(
            self,
            elements,
            elements
                .child
                .as_ref()
                .map(|(n, _)| *n)
                .and_then(|n| n.get_computed(ctx))
                .unwrap_or_default(),
            ctx,
        );
    }

    fn recompose(&self, elements: &mut Self::Elements, ctx: &mut Context, parent: Node) {
        View::<State>::recompose(self, elements, ctx, Some(parent), None);
    }
}

#[cfg(test)]
mod tests;
