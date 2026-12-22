//! High-performance page and view router with animated transitions.
//!
//! Provides [`router`], which mounts and animates between different views whenever its
//! route key changes.

use std::marker::PhantomData;
use std::time::Instant;

use crate::animation::{AnimatedValue, Curve};
use crate::debugger::SourceLocation;
use crate::style::{Overflow, PositionStrategy, Size, Style};
use crate::ui::event::EventResult;
use crate::ui::morph::{ActiveMorphFlight, apply_morph_step, settle_morphs};
use crate::ui::transition::{PageTransition, TransitionOrder};
use crate::ui::{Event, View};
use crate::{Context, Node};

/// A router widget that smoothly animates between pages/views when its route key changes.
pub struct Router<Key, V, Msg> {
    pub(crate) key: Key,
    pub(crate) view: V,
    pub(crate) transition: PageTransition,
    pub(crate) transition_spec: Option<Box<dyn Fn(&Key, &Key) -> PageTransition>>,
    pub(crate) source_loc: Option<SourceLocation>,
    _marker: PhantomData<Msg>,
}

/// Creates a new [`Router`] displaying `view` for the given route `key`.
///
/// Whenever `key` changes between rebuilds, the router automatically clears stale focus,
/// animates the outgoing view out, and animates the new view in.
///
/// # Examples
/// ```no_run
/// # use mtk::*;
/// # use mtk::ui::*;
/// # use mtk::ui::widgets::*;
/// # #[derive(Clone, Copy, PartialEq)] enum Page { Home }
/// # struct AppState { current_page: Page }
/// # fn render_page(_page: Page, _state: &AppState) -> Text<()> { text("Page") }
/// # fn _doc(state: &AppState) -> impl View<(), Message = ()> {
/// router(state.current_page, render_page(state.current_page, state))
///     .transition(PageTransition::push())
/// # }
/// ```
#[track_caller]
pub fn router<Key, V, Msg>(key: Key, view: V) -> Router<Key, V, Msg>
where
    Key: PartialEq + Clone + 'static,
{
    Router {
        key,
        view,
        transition: PageTransition::fade(),
        transition_spec: None,
        source_loc: Some(SourceLocation::here("Router")),
        _marker: PhantomData,
    }
}

impl<Key, V, Msg> Router<Key, V, Msg>
where
    Key: PartialEq + Clone + 'static,
{
    /// Sets the transition animation physics (fade, push, pop, slide, etc.) when switching views.
    ///
    /// Accepts any [`PageTransition`] or preset [`Transition`](crate::ui::transition::Transition).
    pub fn transition(mut self, transition: impl Into<PageTransition>) -> Self {
        self.transition = transition.into();
        self
    }

    /// Dynamically specifies transition physics, asymmetry, and layering based on `(from_route, to_route)`.
    pub fn transition_spec(
        mut self,
        spec: impl Fn(&Key, &Key) -> PageTransition + 'static,
    ) -> Self {
        self.transition_spec = Some(Box::new(spec));
        self
    }
}

pub struct RouterElement<Key, V: View<State>, State> {
    pub(crate) container_node: Node,
    pub(crate) active_key: Key,
    pub(crate) current_node: Node,
    pub(crate) current_el: V::Element,
    pub(crate) outgoing: Option<(Node, V::Element)>,
    pub(crate) current_transition: PageTransition,
    pub(crate) anim_progress: AnimatedValue<f32>,
    pub(crate) anim_start: Instant,
    pub(crate) current_orig_positioning: PositionStrategy,
    pub(crate) current_orig_z_index: i32,
    pub(crate) active_morphs: Vec<ActiveMorphFlight>,
    _marker: PhantomData<State>,
}

impl<Key, V: View<State>, State> RouterElement<Key, V, State> {
    /// Makes `node` the current page's node, if it replaced the one it had.
    fn follow_node(&mut self, ctx: &Context, node: Node) {
        if node != self.current_node {
            // A running transition moves the new node from its next tick on,
            // and gives it these back when it ends.
            let constraints = node.get_constraints(ctx).unwrap_or_default();
            self.current_node = node;
            self.current_orig_positioning = constraints.positioning;
            self.current_orig_z_index = constraints.z_index;
        }
    }
}

fn apply_transition_step(
    ctx: &mut Context,
    transition: &PageTransition,
    progress: f32,
    out_node: Node,
    current_node: Node,
    screen_w: f32,
    screen_h: f32,
) {
    let (out_z, cur_z) = match transition.order {
        TransitionOrder::IncomingOnTop => (0, 1),
        TransitionOrder::OutgoingOnTop => (1, 0),
        TransitionOrder::SameLevel => (0, 0),
    };

    // Both pages sit stacked at the container's origin for the whole
    // transition; frames move them by translation, without a layout pass.
    for (node, z) in [(out_node, out_z), (current_node, cur_z)] {
        node.update_constraints(ctx, |c| {
            c.positioning = PositionStrategy::Absolute {
                top: crate::style::Length::Px(0.0),
                left: crate::style::Length::Px(0.0),
                bottom: crate::style::Length::Auto,
                right: crate::style::Length::Auto,
            };
            c.z_index = z;
        });
    }
    transition
        .exit
        .apply(ctx, out_node, progress, screen_w, screen_h);
    transition
        .enter
        .apply(ctx, current_node, progress, screen_w, screen_h);
}

impl<Key, V, State, Msg> View<State> for Router<Key, V, Msg>
where
    Key: PartialEq + Clone + 'static,
    V: View<State, Message = Msg>,
{
    type Element = RouterElement<Key, V, State>;
    type Message = Msg;

    fn build(&self, ctx: &mut Context) -> Self::Element {
        let container_node = ctx.create_node();
        if let Some(loc) = self.source_loc {
            ctx.set_node_source(container_node, loc);
        }

        Style::new()
            .width(Size::percent(1.0))
            .height(Size::percent(1.0))
            .overflow(Overflow::Hidden)
            .apply_to_node(ctx, container_node);

        let current_el = self.view.build(ctx);
        let current_node = self.view.get_node(&current_el);
        let current_orig_constraints = current_node.get_constraints(ctx);
        let current_orig_positioning = current_orig_constraints
            .as_ref()
            .map(|c| c.positioning.clone())
            .unwrap_or(PositionStrategy::Inflow);
        let current_orig_z_index = current_orig_constraints.map(|c| c.z_index).unwrap_or(0);
        container_node.append(ctx, current_node);

        RouterElement {
            container_node,
            active_key: self.key.clone(),
            current_node,
            current_el,
            outgoing: None,
            current_transition: self.transition.clone(),
            anim_progress: AnimatedValue::new(1.0),
            anim_start: Instant::now(),
            current_orig_positioning,
            current_orig_z_index,
            active_morphs: Vec::new(),
            _marker: PhantomData,
        }
    }

    fn rebuild(&self, prev: &Self, ctx: &mut Context, element: &mut Self::Element) {
        if self.key == element.active_key {
            self.view.rebuild_with_parent(
                &prev.view,
                ctx,
                &mut element.current_el,
                element.container_node,
                None,
            );
            element.follow_node(ctx, self.view.get_node(&element.current_el));
        } else {
            // Settle any active morphs from a previous rapid transition
            settle_morphs(ctx, &mut element.active_morphs);

            // Clear any active focus ring from the previous page
            ctx.blur();

            // Clean up any pending outgoing view before starting a new transition
            if let Some((out_node, _)) = element.outgoing.take() {
                out_node.remove(ctx);
                ctx.destroy_node(out_node);
            }

            // Capture from_key and to_key to determine transition physics
            let from_key = element.active_key.clone();
            let to_key = self.key.clone();
            let transition = if let Some(spec) = &self.transition_spec {
                spec(&from_key, &to_key)
            } else {
                self.transition.clone()
            };
            element.current_transition = transition.clone();

            // Move current view to outgoing slot
            let old_node = element.current_node;
            let old_el = std::mem::replace(&mut element.current_el, self.view.build(ctx));
            element.outgoing = Some((old_node, old_el));

            // Setup new current view
            let new_node = self.view.get_node(&element.current_el);
            let new_orig_constraints = new_node.get_constraints(ctx);
            let new_orig_positioning = new_orig_constraints
                .as_ref()
                .map(|c| c.positioning.clone())
                .unwrap_or(PositionStrategy::Inflow);
            let new_orig_z_index = new_orig_constraints.map(|c| c.z_index).unwrap_or(0);
            element.current_node = new_node;
            element.current_orig_positioning = new_orig_positioning;
            element.current_orig_z_index = new_orig_z_index;
            element.active_key = to_key;
            element.container_node.append(ctx, new_node);

            let duration = transition.duration_ms;
            let curve = transition.curve;

            // Discover matching morph pairs between old_node and new_node
            let pairs = ctx.find_morph_pairs(old_node, new_node);
            element.active_morphs = pairs
                .into_iter()
                .map(|p| {
                    // Linear in time: each flight eases once, with its
                    // morphable's curve or the page transition's.
                    let mut anim_progress = AnimatedValue::new(0.0);
                    anim_progress.set_target(1.0, 0.0, duration as f64, Curve::linear());
                    let flight_curve = p.target.transition.curve_or(curve);
                    ActiveMorphFlight::new(
                        ctx,
                        p.id,
                        p.source.node,
                        p.target.node,
                        p.target.transition,
                        flight_curve,
                        anim_progress,
                    )
                })
                .collect();

            if duration > 0.0 {
                element.anim_progress = AnimatedValue::new(0.0);
                element.anim_start = Instant::now();
                // Linear time; the page transition and each flight apply
                // their own curve to it.
                element
                    .anim_progress
                    .set_target(1.0, 0.0, duration as f64, Curve::linear());

                // Immediately set initial overlapping positions and opacities so layout
                // recomputations do not split space or squash children before the first tick.
                let container_bounds = element.container_node.get_computed(ctx);
                let (screen_w, screen_h) = container_bounds
                    .map(|c| (c.w, c.h))
                    .unwrap_or((800.0, 600.0));
                let screen_w = screen_w.max(1.0);
                let screen_h = screen_h.max(1.0);

                apply_transition_step(
                    ctx,
                    &transition,
                    0.0,
                    old_node,
                    new_node,
                    screen_w,
                    screen_h,
                );

                ctx.request_frame();
            } else {
                settle_morphs(ctx, &mut element.active_morphs);
                if let Some((out_node, _)) = element.outgoing.take() {
                    out_node.remove(ctx);
                    ctx.destroy_node(out_node);
                }
                element.current_node.update_effects(ctx, |eff| {
                    eff.opacity = 1.0;
                    eff.transform.scale = [1.0; 2];
                    eff.transform.translate =
                        [crate::style::Length::ZERO, crate::style::Length::ZERO];
                });
            }
        }
    }

    fn teardown(&self, ctx: &mut Context, element: &mut Self::Element) {
        settle_morphs(ctx, &mut element.active_morphs);
        if let Some((out_node, _)) = element.outgoing.take() {
            out_node.remove(ctx);
            ctx.destroy_node(out_node);
        }
        element.current_node.remove(ctx);
        ctx.destroy_node(element.current_node);
        element.container_node.remove(ctx);
        ctx.destroy_node(element.container_node);
    }

    fn get_node(&self, element: &Self::Element) -> Node {
        element.container_node
    }

    fn handle_event(
        &self,
        element: &mut Self::Element,
        state: &State,
        event: Event,
        ctx: &mut Context,
    ) -> (EventResult, Option<Self::Message>) {
        if let Event::Tick { .. } = event
            && element.outgoing.is_some()
        {
            let now = element.anim_start.elapsed().as_secs_f64() * 1000.0;
            element.anim_progress.tick(now);
            // Linear in time: an overshooting curve does not end the
            // transition early.
            let time = element.anim_progress.get();
            let animating = element.anim_progress.is_animating();
            let progress = element.current_transition.curve.eval(time as f64) as f32;

            let container_bounds = element.container_node.get_computed(ctx);
            let (screen_w, screen_h) = container_bounds
                .map(|c| (c.w, c.h))
                .unwrap_or((800.0, 600.0));
            let screen_w = screen_w.max(1.0);
            let screen_h = screen_h.max(1.0);

            if let Some((out_node, _)) = element.outgoing.as_ref() {
                apply_transition_step(
                    ctx,
                    &element.current_transition,
                    progress,
                    *out_node,
                    element.current_node,
                    screen_w,
                    screen_h,
                );
            }

            // Animate active morph flights
            apply_morph_step(
                ctx,
                element.container_node,
                &mut element.active_morphs,
                Some(time),
            );

            // If transition finished, clean up outgoing view and restore normal flow positioning
            if !animating || time >= 0.999 {
                settle_morphs(ctx, &mut element.active_morphs);
                if let Some((out_node, _)) = element.outgoing.take() {
                    out_node.remove(ctx);
                    ctx.destroy_node(out_node);
                }
                let positioning = element.current_orig_positioning.clone();
                let z_index = element.current_orig_z_index;
                element.current_node.update_constraints(ctx, |c| {
                    c.positioning = positioning;
                    c.z_index = z_index;
                });
                element.current_node.update_effects(ctx, |eff| {
                    eff.opacity = 1.0;
                    eff.transform.scale = [1.0; 2];
                    eff.transform.translate =
                        [crate::style::Length::ZERO, crate::style::Length::ZERO];
                });
            } else {
                ctx.request_frame();
            }
        }

        // Deliver user events to the active incoming view
        self.view
            .handle_event(&mut element.current_el, state, event, ctx)
    }

    fn on_layout(
        &self,
        element: &mut Self::Element,
        _computed: crate::layout::Computed,
        ctx: &mut Context,
    ) {
        let comp = element.current_node.get_computed(ctx).unwrap_or_default();
        self.view.on_layout(&mut element.current_el, comp, ctx);
    }

    fn recompose(
        &self,
        element: &mut Self::Element,
        ctx: &mut Context,
        _parent: Option<Node>,
        _next_sibling: Option<Node>,
    ) {
        self.view.recompose(
            &mut element.current_el,
            ctx,
            Some(element.container_node),
            None,
        );
        element.follow_node(ctx, self.view.get_node(&element.current_el));
    }
}

#[cfg(test)]
mod tests;
