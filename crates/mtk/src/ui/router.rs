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
mod tests {
    use super::*;
    use crate::ui::ViewStyleExt;
    use crate::ui::transition::{Motion, Transition};
    use crate::ui::widgets::{column, text};

    #[test]
    fn test_router_fade_transition_node_overlap_and_no_split() {
        let mut ctx = Context::new();

        let page1 = column((text::<_, ()>("Page 1"),))
            .style(Style::new().width(Size::Fill).height(Size::Fill));
        let page2 = column((text::<_, ()>("Page 2"),))
            .style(Style::new().width(Size::Fill).height(Size::Fill));

        let router1 = router(1, page1).transition(Transition::fade());
        let router2 = router(2, page2).transition(Transition::fade());

        let mut el = View::<()>::build(&router1, &mut ctx);
        let container = View::<()>::get_node(&router1, &el);
        ctx.root_attach(container);
        ctx.compute_layout(800.0, 600.0);

        let initial_comp = el.current_node.get_computed(&ctx).unwrap();
        assert_eq!(initial_comp.w, 800.0);
        assert_eq!(initial_comp.h, 600.0);
        assert_eq!(initial_comp.x, 0.0);
        assert_eq!(initial_comp.y, 0.0);

        // Switch route to page 2
        View::<()>::rebuild(&router2, &router1, &mut ctx, &mut el);
        assert!(el.outgoing.is_some());

        // Compute layout during transition
        ctx.compute_layout(800.0, 600.0);

        let (out_node, _) = el.outgoing.as_ref().unwrap();
        let out_comp = out_node.get_computed(&ctx).unwrap();
        let new_comp = el.current_node.get_computed(&ctx).unwrap();

        // Crucial test: both views must overlap at full dimensions, NOT split the screen (e.g. h=300)
        assert_eq!(out_comp.w, 800.0);
        assert_eq!(out_comp.h, 600.0);
        assert_eq!(out_comp.x, 0.0);
        assert_eq!(out_comp.y, 0.0);

        assert_eq!(new_comp.w, 800.0);
        assert_eq!(new_comp.h, 600.0);
        assert_eq!(new_comp.x, 0.0);
        assert_eq!(new_comp.y, 0.0);

        // Advance animation past completion
        std::thread::sleep(std::time::Duration::from_millis(250));
        View::<()>::handle_event(&router2, &mut el, &(), Event::Tick { dt: 0.25 }, &mut ctx);

        assert!(el.outgoing.is_none());
        assert_eq!(
            el.current_node.get_constraints(&ctx).unwrap().positioning,
            PositionStrategy::Inflow
        );
        let eff = el.current_node.get_effects(&ctx).unwrap();
        assert_eq!(eff.opacity, 1.0);
    }

    #[test]
    fn test_router_slide_right_offset_and_width_preservation() {
        let mut ctx = Context::new();

        let page1 = column((text::<_, ()>("Page 1"),))
            .style(Style::new().width(Size::Fill).height(Size::Fill));
        let page2 = column((text::<_, ()>("Page 2"),))
            .style(Style::new().width(Size::Fill).height(Size::Fill));

        let router1 = router("a", page1).transition(Transition::slide_right());
        let router2 = router("b", page2).transition(Transition::slide_right());

        let mut el = View::<()>::build(&router1, &mut ctx);
        let container = View::<()>::get_node(&router1, &el);
        ctx.root_attach(container);
        ctx.compute_layout(1000.0, 500.0);

        View::<()>::rebuild(&router2, &router1, &mut ctx, &mut el);
        assert!(el.outgoing.is_some());

        // At progress 0 the new page rests at the container's origin and is
        // moved off-screen right by translation.
        let new_cons = el.current_node.get_constraints(&ctx).unwrap();
        if let PositionStrategy::Absolute { left, right, .. } = new_cons.positioning {
            assert_eq!(left, crate::style::Length::Px(0.0));
            assert!(
                right.is_auto(),
                "right must be unset so width is not squeezed"
            );
        } else {
            panic!("Expected Absolute positioning");
        }
        let eff = el.current_node.get_effects(&ctx).unwrap();
        assert_eq!(
            eff.transform.translate,
            [
                crate::style::Length::Px(1000.0),
                crate::style::Length::Px(0.0)
            ]
        );

        ctx.compute_layout(1000.0, 500.0);
        let new_comp = el.current_node.get_computed(&ctx).unwrap();
        assert_eq!(
            new_comp.w, 1000.0,
            "Slide transition must preserve full width"
        );
        assert_eq!(new_comp.x, 0.0);
        ctx.build_render_list(crate::style::Rect::new(0.0, 0.0, 1000.0, 500.0));
        let drawn = ctx
            .layout
            .world_transform(el.current_node.0)
            .apply(0.0, 0.0);
        assert_eq!(drawn, (1000.0, 0.0), "drawn off-screen right");
    }

    #[test]
    fn test_router_transition_frames_skip_layout() {
        let mut ctx = Context::new();
        let page1 = column((text::<_, ()>("Page 1"),))
            .style(Style::new().width(Size::Fill).height(Size::Fill));
        let page2 = column((text::<_, ()>("Page 2"),))
            .style(Style::new().width(Size::Fill).height(Size::Fill));
        let router1 = router("a", page1).transition(Transition::slide_right());
        let router2 = router("b", page2).transition(Transition::slide_right());

        let mut el = View::<()>::build(&router1, &mut ctx);
        let container = View::<()>::get_node(&router1, &el);
        ctx.root_attach(container);
        ctx.compute_layout(1000.0, 500.0);
        View::<()>::rebuild(&router2, &router1, &mut ctx, &mut el);
        ctx.compute_layout(1000.0, 500.0);

        // A frame half-way through moves both pages without touching layout.
        let out_node = el.outgoing.as_ref().unwrap().0;
        apply_transition_step(
            &mut ctx,
            &el.current_transition,
            0.5,
            out_node,
            el.current_node,
            1000.0,
            500.0,
        );
        assert!(!ctx.layout.is_dirty(el.current_node.0));
        assert!(!ctx.layout.is_dirty(out_node.0));
        let eff = el.current_node.get_effects(&ctx).unwrap();
        assert_eq!(
            eff.transform.translate,
            [
                crate::style::Length::Px(500.0),
                crate::style::Length::Px(0.0)
            ]
        );
    }

    #[test]
    fn test_router_asymmetric_page_transition() {
        let mut ctx = Context::new();

        let page1 = column((text::<_, ()>("Page 1"),))
            .style(Style::new().width(Size::Fill).height(Size::Fill));
        let page2 = column((text::<_, ()>("Page 2"),))
            .style(Style::new().width(Size::Fill).height(Size::Fill));

        let trans = PageTransition::asymmetric(Motion::slide_in_right(), Motion::fade_out())
            .duration_ms(300.0);

        let router1 = router("a", page1).transition(trans.clone());
        let router2 = router("b", page2).transition(trans);

        let mut el = View::<()>::build(&router1, &mut ctx);
        let container = View::<()>::get_node(&router1, &el);
        ctx.root_attach(container);
        ctx.compute_layout(1000.0, 500.0);

        View::<()>::rebuild(&router2, &router1, &mut ctx, &mut el);
        assert!(el.outgoing.is_some());

        // At progress 0 the incoming page slides in from the right: it is
        // translated a full width.
        let new_eff = el.current_node.get_effects(&ctx).unwrap();
        assert_eq!(
            new_eff.transform.translate,
            [
                crate::style::Length::Px(1000.0),
                crate::style::Length::Px(0.0)
            ]
        );

        // Outgoing view is fading out, remaining stationary at top=0, left=0
        let (out_node, _) = el.outgoing.as_ref().unwrap();
        let out_cons = out_node.get_constraints(&ctx).unwrap();
        if let PositionStrategy::Absolute { left, top, .. } = out_cons.positioning {
            assert_eq!(left, crate::style::Length::Px(0.0));
            assert_eq!(top, crate::style::Length::Px(0.0));
        } else {
            panic!("Expected Absolute positioning for outgoing fade");
        }
        let out_eff = out_node.get_effects(&ctx).unwrap();
        assert_eq!(
            out_eff.transform.translate,
            [crate::style::Length::Px(0.0), crate::style::Length::Px(0.0)]
        );
    }

    #[test]
    fn test_router_transition_order_z_index() {
        let mut ctx = Context::new();

        let page1 = column((text::<_, ()>("Page 1"),))
            .style(Style::new().width(Size::Fill).height(Size::Fill));
        let page2 = column((text::<_, ()>("Page 2"),))
            .style(Style::new().width(Size::Fill).height(Size::Fill));

        // Test OutgoingOnTop (e.g. pop)
        let pop_trans = PageTransition::pop().duration_ms(200.0);
        let router1 = router("a", page1).transition(pop_trans.clone());
        let router2 = router("b", page2).transition(pop_trans);

        let mut el = View::<()>::build(&router1, &mut ctx);
        let container = View::<()>::get_node(&router1, &el);
        ctx.root_attach(container);
        ctx.compute_layout(800.0, 600.0);

        View::<()>::rebuild(&router2, &router1, &mut ctx, &mut el);
        assert!(el.outgoing.is_some());

        let (out_node, _) = el.outgoing.as_ref().unwrap();
        // OutgoingOnTop => out_node has z_index = 1, current_node has z_index = 0
        assert_eq!(out_node.get_constraints(&ctx).unwrap().z_index, 1);
        assert_eq!(el.current_node.get_constraints(&ctx).unwrap().z_index, 0);

        // Advance to completion
        std::thread::sleep(std::time::Duration::from_millis(250));
        View::<()>::handle_event(&router2, &mut el, &(), Event::Tick { dt: 0.25 }, &mut ctx);
        assert!(el.outgoing.is_none());
        // Upon completion, current_node z_index resets to 0
        assert_eq!(el.current_node.get_constraints(&ctx).unwrap().z_index, 0);
    }

    #[test]
    fn test_router_transition_spec() {
        let mut ctx = Context::new();

        let page1 = column((text::<_, ()>("Page 1"),))
            .style(Style::new().width(Size::Fill).height(Size::Fill));
        let page2 = column((text::<_, ()>("Page 2"),))
            .style(Style::new().width(Size::Fill).height(Size::Fill));
        let page3 = column((text::<_, ()>("Page 3"),))
            .style(Style::new().width(Size::Fill).height(Size::Fill));

        let make_router = |idx: usize, page| {
            router(idx, page).transition_spec(|from, to| {
                if to > from {
                    PageTransition::push().duration_ms(200.0)
                } else {
                    PageTransition::pop().duration_ms(200.0)
                }
            })
        };

        let r1 = make_router(1, page1);
        let r2 = make_router(2, page2);
        let r3 = make_router(1, page3);

        let mut el = View::<()>::build(&r1, &mut ctx);
        let container = View::<()>::get_node(&r1, &el);
        ctx.root_attach(container);
        ctx.compute_layout(1000.0, 500.0);

        // 1 -> 2 is forward: should select push() (IncomingOnTop, incoming starts at left=1000)
        View::<()>::rebuild(&r2, &r1, &mut ctx, &mut el);
        assert!(el.outgoing.is_some());
        let (out_node, _) = el.outgoing.as_ref().unwrap();
        assert_eq!(el.current_node.get_constraints(&ctx).unwrap().z_index, 1);
        assert_eq!(out_node.get_constraints(&ctx).unwrap().z_index, 0);

        // Complete the forward transition
        std::thread::sleep(std::time::Duration::from_millis(250));
        View::<()>::handle_event(&r2, &mut el, &(), Event::Tick { dt: 0.25 }, &mut ctx);
        assert!(el.outgoing.is_none());

        // 2 -> 1 is backward: should select pop() (OutgoingOnTop, out_node has z_index=1)
        View::<()>::rebuild(&r3, &r2, &mut ctx, &mut el);
        assert!(el.outgoing.is_some());
        let (out_node2, _) = el.outgoing.as_ref().unwrap();
        assert_eq!(out_node2.get_constraints(&ctx).unwrap().z_index, 1);
        assert_eq!(el.current_node.get_constraints(&ctx).unwrap().z_index, 0);
    }

    #[test]
    fn test_router_morph_flight_and_settle() {
        use crate::ui::morph::{MorphId, MorphViewExt};

        let mut ctx = Context::new();

        let page1 = column((
            text::<_, ()>("Page 1"),
            text::<_, ()>("Hero Title").morph("hero"),
        ))
        .style(Style::new().width(Size::px(400.0)).height(Size::px(300.0)));

        let page2 = column((
            text::<_, ()>("Page 2"),
            text::<_, ()>("Hero Title Expanded").morph("hero"),
        ))
        .style(Style::new().width(Size::px(400.0)).height(Size::px(300.0)));

        let r1 = router(1, page1).transition(PageTransition::fade().duration_ms(200.0));
        let r2 = router(2, page2).transition(PageTransition::fade().duration_ms(200.0));

        let mut el = View::<()>::build(&r1, &mut ctx);
        let container = View::<()>::get_node(&r1, &el);
        ctx.root_attach(container);
        ctx.compute_layout(800.0, 600.0);

        // Rebuild with page 2
        View::<()>::rebuild(&r2, &r1, &mut ctx, &mut el);
        assert!(el.outgoing.is_some());
        assert_eq!(el.active_morphs.len(), 1);
        assert_eq!(el.active_morphs[0].id, MorphId::new("hero"));

        // Compute layout so bounds are known
        ctx.compute_layout(800.0, 600.0);

        // Step 1: Tick halfway through
        View::<()>::handle_event(&r2, &mut el, &(), Event::Tick { dt: 0.1 }, &mut ctx);
        assert!(el.active_morphs[0].shuttle_node.is_some());
        let shuttle = el.active_morphs[0].shuttle_node.unwrap();
        let shuttle_c = shuttle.get_constraints(&ctx).unwrap();
        assert_eq!(shuttle_c.z_index, 100);

        // Step 2: Complete the transition
        std::thread::sleep(std::time::Duration::from_millis(250));
        View::<()>::handle_event(&r2, &mut el, &(), Event::Tick { dt: 0.25 }, &mut ctx);
        assert!(el.outgoing.is_none());
        assert!(el.active_morphs.is_empty());
    }

    /// The shuttle's x, `at_ms` into a 1000 ms transition with `curve`, of a
    /// 100 px morphable flying from x = 0 to x = 600 (`flight_curve`: the
    /// morphable's own curve, if any).
    fn shuttle_x_at(curve: Curve, flight_curve: Option<Curve>, at_ms: u64) -> f32 {
        use crate::style::PositionStrategy;
        use crate::ui::morph::MorphViewExt;

        let hero = |left: f32| {
            let v = text::<_, ()>("Hero")
                .style(
                    Style::new()
                        .position(PositionStrategy::absolute().top(0.).left(left))
                        .width(Size::px(100.0))
                        .height(Size::px(50.0)),
                )
                .morph("hero");
            match flight_curve {
                Some(c) => v.curve(c),
                None => v,
            }
        };
        let page = |left: f32| {
            column((hero(left),)).style(Style::new().width(Size::px(800.0)).height(Size::px(600.0)))
        };
        let spec = PageTransition::fade().duration_ms(1000.0).curve(curve);
        let r1 = router(1, page(0.0)).transition(spec.clone());
        let r2 = router(2, page(600.0)).transition(spec);

        let mut ctx = Context::new();
        let mut el = View::<()>::build(&r1, &mut ctx);
        ctx.root_attach(View::<()>::get_node(&r1, &el));
        ctx.compute_layout(800.0, 600.0);
        View::<()>::rebuild(&r2, &r1, &mut ctx, &mut el);
        ctx.compute_layout(800.0, 600.0);

        el.anim_start = Instant::now() - std::time::Duration::from_millis(at_ms);
        View::<()>::handle_event(&r2, &mut el, &(), Event::Tick { dt: 0.0 }, &mut ctx);
        let shuttle = el.active_morphs[0].shuttle_node.expect("shuttle");
        match shuttle.get_constraints(&ctx).unwrap().positioning {
            PositionStrategy::Absolute { left, .. } if left.as_px().is_some() => {
                left.as_px().unwrap()
            }
            other => panic!("shuttle not placed: {other:?}"),
        }
    }

    /// A flight is eased once: by the page transition's curve unless the
    /// morphable sets its own.
    #[test]
    fn test_router_morph_flight_is_eased_once() {
        use crate::animation::Spring;
        // Timing jitter: a few ms of a 1000 ms flight across 600 px.
        let close = |x: f32, expected: f32| (x - expected).abs() < 15.0;

        // Linear transition, default morphable: halfway at 500 ms.
        let x = shuttle_x_at(Curve::linear(), None, 500);
        assert!(close(x, 300.0), "linear: {x}");

        // Spring transition, default morphable: the spring, once.
        let gentle = Curve::spring(Spring::gentle());
        let x = shuttle_x_at(gentle, None, 200);
        let once = 600.0 * gentle.eval(0.2) as f32;
        assert!(close(x, once), "spring: {x}, expected {once}");

        // The morphable's own curve replaces the transition's.
        let x = shuttle_x_at(gentle, Some(Curve::linear()), 500);
        assert!(close(x, 300.0), "own curve: {x}");
    }

    /// An overshooting curve does not end the transition at its first pass
    /// over the target.
    #[test]
    fn test_router_overshoot_does_not_end_transition() {
        use crate::animation::Spring;
        let bouncy = Curve::spring(Spring::bouncy());
        let t = (1..100)
            .map(|i| i as f64 / 100.0)
            .find(|t| bouncy.eval(*t) >= 0.999)
            .expect("overshoots");
        assert!(t < 0.9);
        // Still flying there, past the target.
        let x = shuttle_x_at(bouncy, None, (t * 1000.0) as u64 + 30);
        assert!(x > 600.0, "{x}");
    }

    /// The order flights paint in, by morph id, with `lifted` given
    /// `.morph_z(z)` on the target side.
    fn flight_paint_order(lifted: Option<(&'static str, i32)>) -> Vec<String> {
        use crate::ui::morph::MorphViewExt;

        let ids = ["bg", "cover", "title"];
        let page = |top: f32, target: bool| {
            let parts: Vec<_> = ids
                .iter()
                .map(|&id| {
                    let v = text::<_, ()>(id)
                        .style(
                            Style::new()
                                .position(PositionStrategy::absolute().top(top).left(0.))
                                .width(Size::px(100.0))
                                .height(Size::px(50.0))
                                .bg_color(crate::rgb!(200, 0, 0)),
                        )
                        .morph(id);
                    match lifted {
                        Some((lid, z)) if target && lid == id => v.morph_z(z),
                        _ => v,
                    }
                })
                .collect();
            column(parts).style(Style::new().width(Size::px(800.0)).height(Size::px(600.0)))
        };
        let spec = PageTransition::fade().duration_ms(1000.0);
        let r1 = router(1, page(0.0, false)).transition(spec.clone());
        let r2 = router(2, page(300.0, true)).transition(spec);

        let mut ctx = Context::new();
        let mut el = View::<()>::build(&r1, &mut ctx);
        ctx.root_attach(View::<()>::get_node(&r1, &el));
        ctx.compute_layout(800.0, 600.0);
        View::<()>::rebuild(&r2, &r1, &mut ctx, &mut el);
        ctx.compute_layout(800.0, 600.0);
        View::<()>::handle_event(&r2, &mut el, &(), Event::Tick { dt: 0.0 }, &mut ctx);
        ctx.compute_layout(800.0, 600.0);
        ctx.build_render_list(crate::style::Rect::new(0.0, 0.0, 800.0, 600.0));

        let shuttles: Vec<(Node, String)> = el
            .active_morphs
            .iter()
            .map(|f| (f.shuttle_node.expect("shuttle"), f.id.to_string()))
            .collect();
        let mut order = Vec::new();
        for cmd in ctx.render_list() {
            let node = cmd.node();
            if let Some((_, id)) = shuttles
                .iter()
                .find(|(s, _)| node == *s || node.is_descendant_of(&ctx, *s))
                && order.last() != Some(id)
            {
                order.push(id.clone());
            }
        }
        order
    }

    /// Flights paint in declaration order, unless `.morph_z()` lifts one.
    #[test]
    fn test_morph_z_orders_flights() {
        assert_eq!(flight_paint_order(None), ["bg", "cover", "title"]);
        assert_eq!(
            flight_paint_order(Some(("bg", 1))),
            ["cover", "title", "bg"]
        );
        assert_eq!(
            flight_paint_order(Some(("title", -1))),
            ["title", "bg", "cover"]
        );
        // Far below: still a flight above the pages, under the others.
        assert_eq!(
            flight_paint_order(Some(("cover", -500))),
            ["cover", "bg", "title"]
        );
    }

    /// A placeholder holds the morphable's place, not just its size: an
    /// absolute morphable took no room in its card, so neither does its
    /// placeholder, and the card's in-flow content stays put during the
    /// flight, on both sides.
    #[test]
    fn test_morph_placeholder_keeps_absolute_positioning() {
        use crate::ui::morph::MorphViewExt;

        let card = |label: &'static str| {
            column((
                text::<_, ()>("")
                    .style(
                        Style::new()
                            .position(PositionStrategy::absolute().top(0.).left(0.))
                            .width(Size::percent(1.))
                            .height(Size::percent(1.)),
                    )
                    .morph("bg"),
                text::<_, ()>(label),
            ))
            .style(Style::new().width(Size::px(320.0)).height(Size::px(64.0)))
        };
        let spec = PageTransition::fade().duration_ms(1000.0);
        let r1 = router(1, card("source row")).transition(spec.clone());
        let r2 = router(2, card("target row")).transition(spec);

        let mut ctx = Context::new();
        let mut el = View::<()>::build(&r1, &mut ctx);
        ctx.root_attach(View::<()>::get_node(&r1, &el));
        ctx.compute_layout(800.0, 600.0);
        View::<()>::rebuild(&r2, &r1, &mut ctx, &mut el);
        ctx.compute_layout(800.0, 600.0);
        View::<()>::handle_event(&r2, &mut el, &(), Event::Tick { dt: 0.0 }, &mut ctx);
        ctx.compute_layout(800.0, 600.0);

        let flight = &el.active_morphs[0];
        for (ph, label) in [
            (flight.source_placeholder, "source row"),
            (flight.target_placeholder, "target row"),
        ] {
            let card = ph.expect("placeholder").parent(&ctx).expect("in the card");
            let row = card
                .children(&ctx)
                .into_iter()
                .find(|n| n.get_text(&ctx) == Some(label))
                .expect("row");
            let card_y = card.get_computed(&ctx).unwrap().y;
            assert_eq!(row.get_computed(&ctx).unwrap().y, card_y, "{label}");
        }
    }

    #[test]
    fn test_router_morph_rapid_transition_settles() {
        use crate::ui::morph::MorphViewExt;

        let mut ctx = Context::new();

        let page1 = column((text::<_, ()>("Item").morph("item"),));
        let page2 = column((text::<_, ()>("Item 2").morph("item"),));
        let page3 = column((text::<_, ()>("Item 3").morph("item"),));

        let r1 = router(1, page1).transition(PageTransition::fade().duration_ms(300.0));
        let r2 = router(2, page2).transition(PageTransition::fade().duration_ms(300.0));
        let r3 = router(3, page3).transition(PageTransition::fade().duration_ms(300.0));

        let mut el = View::<()>::build(&r1, &mut ctx);
        let container = View::<()>::get_node(&r1, &el);
        ctx.root_attach(container);
        ctx.compute_layout(800.0, 600.0);

        // Transition 1 -> 2
        View::<()>::rebuild(&r2, &r1, &mut ctx, &mut el);
        ctx.compute_layout(800.0, 600.0);
        View::<()>::handle_event(&r2, &mut el, &(), Event::Tick { dt: 0.05 }, &mut ctx);
        assert_eq!(el.active_morphs.len(), 1);

        // Immediately transition 2 -> 3 before 1 -> 2 finishes
        View::<()>::rebuild(&r3, &r2, &mut ctx, &mut el);
        assert_eq!(el.active_morphs.len(), 1);

        // Settle completely
        std::thread::sleep(std::time::Duration::from_millis(350));
        View::<()>::handle_event(&r3, &mut el, &(), Event::Tick { dt: 0.35 }, &mut ctx);
        assert!(el.outgoing.is_none());
        assert!(el.active_morphs.is_empty());
    }

    #[test]
    fn test_morph_flight_suppresses_inner_shadows_and_restores_on_settle() {
        use crate::BoxShadow;
        use crate::ui::morph::MorphViewExt;

        let mut ctx = Context::new();

        let card = column((text::<_, ()>("Card Title"),))
            .style(
                Style::new()
                    .width(Size::px(240.0))
                    .height(Size::px(160.0))
                    .bg_color(crate::rgb!(79, 70, 229))
                    .corner_radius(14.0)
                    .box_shadow(
                        BoxShadow::drop(crate::rgba!(0, 0, 0, 45))
                            .offset(0.0, 4.0)
                            .blur(10.0),
                    ),
            )
            .morph("card");

        let hero = column((text::<_, ()>("Hero Title"),))
            .style(
                Style::new()
                    .width(Size::px(760.0))
                    .height(Size::px(320.0))
                    .bg_color(crate::rgb!(67, 56, 202))
                    .corner_radius(26.0)
                    .box_shadow(
                        BoxShadow::drop(crate::rgba!(0, 0, 0, 65))
                            .offset(0.0, 12.0)
                            .blur(28.0),
                    ),
            )
            .morph("card");

        let p1 = column((card,)).style(
            Style::new()
                .width(Size::percent(1.0))
                .height(Size::percent(1.0))
                .bg_color(crate::rgb!(248, 250, 252)),
        );

        let p2 = column((hero,)).style(
            Style::new()
                .width(Size::percent(1.0))
                .height(Size::percent(1.0))
                .bg_color(crate::rgb!(248, 250, 252)),
        );

        let r1 = router(1, p1).transition(PageTransition::fade().duration_ms(1000.0));
        let r2 = router(2, p2).transition(PageTransition::fade().duration_ms(1000.0));

        let mut el = View::<()>::build(&r1, &mut ctx);
        let container = View::<()>::get_node(&r1, &el);
        ctx.root_attach(container);
        ctx.compute_layout(1000.0, 650.0);

        View::<()>::rebuild(&r2, &r1, &mut ctx, &mut el);
        ctx.compute_layout(1000.0, 650.0);

        // Mid-flight: elapsed 500ms
        el.anim_start = std::time::Instant::now() - std::time::Duration::from_millis(500);
        View::<()>::handle_event(&r2, &mut el, &(), Event::Tick { dt: 0.016 }, &mut ctx);
        ctx.compute_layout(1000.0, 650.0);

        assert_eq!(el.active_morphs.len(), 1);
        let flight = &el.active_morphs[0];
        let target_node = flight.target_node;
        let source_node = flight.source_node;
        let shuttle_node = flight.shuttle_node.unwrap();

        assert!(ctx.morph_suppressed_nodes.contains(&source_node));
        assert!(ctx.morph_suppressed_nodes.contains(&target_node));

        let shuttle_cons = shuttle_node.get_constraints(&ctx).unwrap();
        assert_eq!(shuttle_cons.overflow, Overflow::Visible);

        let s_inner_eff = ctx.effects.get(&source_node).cloned().unwrap_or_default();
        let t_inner_eff = ctx.effects.get(&target_node).cloned().unwrap_or_default();
        let shuttle_eff = ctx.effects.get(&shuttle_node).cloned().unwrap_or_default();

        // Inner elements have their background and box shadow suppressed to prevent clipped corner triangles
        assert_eq!(s_inner_eff.background_color().a, 0.0);
        assert_eq!(
            s_inner_eff.box_shadow.blur_radius,
            crate::style::Length::Px(0.0)
        );
        assert_eq!(t_inner_eff.background_color().a, 0.0);
        assert_eq!(
            t_inner_eff.box_shadow.blur_radius,
            crate::style::Length::Px(0.0)
        );

        // Shuttle is the active shell rendering the interpolated effects
        assert!(shuttle_eff.box_shadow.blur_radius.as_px().unwrap() > 0.0);
        assert!(shuttle_eff.background_color().a > 0.0);

        // Simulate an intermediate rebuild (e.g. mouse movement or state change) mid-flight
        View::<()>::rebuild(&r2, &r2, &mut ctx, &mut el);
        let t_eff_after_rebuild = ctx.effects.get(&target_node).cloned().unwrap_or_default();
        assert_eq!(t_eff_after_rebuild.background_color().a, 0.0);
        assert_eq!(
            t_eff_after_rebuild.box_shadow.blur_radius,
            crate::style::Length::Px(0.0)
        );

        // End of transition: elapsed 1000ms
        el.anim_start = std::time::Instant::now() - std::time::Duration::from_millis(1000);
        View::<()>::handle_event(&r2, &mut el, &(), Event::Tick { dt: 0.016 }, &mut ctx);
        ctx.compute_layout(1000.0, 650.0);

        assert!(el.active_morphs.is_empty());
        assert!(el.outgoing.is_none());
        assert!(!ctx.morph_suppressed_nodes.contains(&target_node));
        assert!(!ctx.morph_suppressed_nodes.contains(&source_node));

        let settled_eff = ctx.effects.get(&target_node).cloned().unwrap_or_default();
        assert_eq!(settled_eff.background_color(), crate::rgb!(67, 56, 202));
        assert_eq!(
            settled_eff.box_shadow.blur_radius,
            crate::style::Length::Px(28.0)
        );
        assert_eq!(settled_eff.border.radius.tl, crate::style::Length::Px(26.0));

        // Target node must be restored back inside its parent in the active view
        assert_eq!(target_node.parent(&ctx), Some(el.current_node));
    }
}
