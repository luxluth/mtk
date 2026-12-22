//! Shared element morph animation primitives for smooth transitions across router pages.
//!
//! Provides [`morphable`], [`MorphId`], [`MorphTransition`], and [`MorphViewExt`].
//! These allow matching elements across different views or pages to smoothly animate
//! their position, size, and visual effects (such as corner radius and box shadows)
//! using spring physics and organic cross-fading.

use smol_str::SmolStr;
use std::collections::HashMap;
use std::marker::PhantomData;
use std::time::Instant;

use crate::animation::{Animatable, AnimatedValue, Curve, Spring};
use crate::colors::Color;
use crate::debugger::SourceLocation;
use crate::effects::{BoxShadow, Effects};
use crate::style::{AlignItems, JustifyContent, Overflow, PositionStrategy, Rect, Size};
use crate::ui::event::EventResult;
use crate::ui::{Event, View, ViewSequence, place_node};
use crate::{Context, Node};

/// A unique identifier for a morphable element shared across pages.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct MorphId(pub SmolStr);

impl MorphId {
    /// Creates a new [`MorphId`].
    pub fn new(id: impl Into<SmolStr>) -> Self {
        Self(id.into())
    }
}

impl From<&'static str> for MorphId {
    fn from(s: &'static str) -> Self {
        Self(SmolStr::new_static(s))
    }
}

impl From<String> for MorphId {
    fn from(s: String) -> Self {
        Self(SmolStr::new(s))
    }
}

impl From<SmolStr> for MorphId {
    fn from(s: SmolStr) -> Self {
        Self(s)
    }
}

impl std::fmt::Display for MorphId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Configuration settings for a shared element morph animation.
#[derive(Clone, Debug, PartialEq)]
pub struct MorphTransition {
    /// Trajectory curve (analytical spring or easing curve) guiding the
    /// flight. `None` follows the surrounding transition: a router's page
    /// transition curve, or a gentle spring in a [`MorphScope`]. The curve
    /// eases the flight once, over the flight's duration.
    pub curve: Option<Curve>,
    /// Duration of the morph transition in milliseconds.
    pub duration_ms: f32,
    /// Normalized progress `[0.0, 1.0]` where content cross-fading begins.
    pub cross_fade_start: f32,
    /// Normalized progress `[0.0, 1.0]` where content cross-fading completes.
    pub cross_fade_end: f32,
    /// Whether visual effects (corner radius, box shadows, borders, bg color) are interpolated.
    pub morph_effects: bool,
    /// Stacking order of the flight among the transition's other flights:
    /// a higher value paints above. Flights with the same value paint in
    /// the order their targets appear in the incoming view. Default 0.
    pub z: i32,
}

impl Default for MorphTransition {
    fn default() -> Self {
        Self {
            curve: None,
            duration_ms: 350.0,
            cross_fade_start: 0.35,
            cross_fade_end: 0.65,
            morph_effects: true,
            z: 0,
        }
    }
}

impl MorphTransition {
    /// Creates a new `MorphTransition` with default gentle spring physics and organic cross-fading.
    pub fn new() -> Self {
        Self::default()
    }

    /// Configures the trajectory with an analytical spring physics solver.
    pub fn spring(mut self, spring: Spring) -> Self {
        self.curve = Some(Curve::spring(spring));
        self
    }

    /// Configures the trajectory with an explicit [`Curve`].
    pub fn curve(mut self, curve: Curve) -> Self {
        self.curve = Some(curve);
        self
    }

    /// The curve a flight eases with: this transition's own, or `fallback`,
    /// the surrounding transition's.
    pub fn curve_or(&self, fallback: Curve) -> Curve {
        self.curve.unwrap_or(fallback)
    }

    /// Sets transition duration in milliseconds.
    pub fn duration_ms(mut self, duration_ms: f32) -> Self {
        self.duration_ms = duration_ms;
        self
    }

    /// Sets the normalized start and end progress window for the content cross-fade.
    pub fn cross_fade_window(mut self, start: f32, end: f32) -> Self {
        self.cross_fade_start = start.clamp(0.0, 1.0);
        self.cross_fade_end = end.clamp(self.cross_fade_start, 1.0);
        self
    }

    /// Controls whether visual effects (borders, corner radius, box shadows) morph during flight.
    pub fn morph_effects(mut self, morph: bool) -> Self {
        self.morph_effects = morph;
        self
    }

    /// Sets the flight's stacking order among the transition's flights: a
    /// higher value paints above. See [`MorphTransition::z`].
    pub fn z(mut self, z: i32) -> Self {
        self.z = z;
        self
    }

    /// The shuttle's z-index: above the pages (at 100 for a flight's default
    /// order), offset by `z`. Kept away from 0, which would inherit the
    /// container's z-index instead of setting one.
    pub(crate) fn shuttle_z_index(&self) -> i32 {
        100i32.saturating_add(self.z.max(-99))
    }
}

/// Metadata stored in [`Context`] for a registered morphable element.
#[derive(Clone, Debug)]
pub struct MorphInfo {
    pub node: Node,
    pub id: MorphId,
    pub transition: MorphTransition,
}

/// A matched pair of morphable elements identified between outgoing and incoming router views.
#[derive(Clone, Debug)]
pub struct MorphPair {
    pub id: MorphId,
    pub source: MorphInfo,
    pub target: MorphInfo,
}

/// A view wrapper that marks an element as eligible for shared element morphing.
pub struct Morphable<Id, V> {
    pub(crate) id: Id,
    pub(crate) view: V,
    pub(crate) transition: MorphTransition,
    pub(crate) source_loc: Option<SourceLocation>,
}

/// Wraps a view to mark it as a shared morphable element across page transitions.
///
/// Flights paint in the order their targets appear in the incoming view: a
/// background declared before the content flies under it. Use
/// [`Morphable::morph_z`] to lift a flight above (or below) the others.
///
/// Morphables do not nest: a flight carries the whole source and target
/// subtrees, so a morphable inside another one rides along with the outer
/// flight and its own flight is not seen. Keep morphables that fly together as
/// siblings (a background beside the content, not around it).
///
/// # Examples
/// ```no_run
/// # use mtk::*;
/// # use mtk::ui::*;
/// # use mtk::ui::widgets::*;
/// # use mtk::animation::Spring;
/// # fn _doc() -> impl View<(), Message = ()> {
/// morphable("avatar", async_image("profile.png"))
///     .spring(Spring::bouncy())
/// # }
/// ```
#[track_caller]
pub fn morphable<Id: Into<MorphId>, V>(id: Id, view: V) -> Morphable<MorphId, V> {
    Morphable {
        id: id.into(),
        view,
        transition: MorphTransition::default(),
        source_loc: Some(SourceLocation::here("Morphable")),
    }
}

impl<Id, V> Morphable<Id, V> {
    /// Configures the morph trajectory with an analytical spring, played over
    /// the flight's duration. Without one, the flight follows the router's
    /// page transition curve (a gentle spring in a [`MorphScope`]).
    pub fn spring(mut self, spring: Spring) -> Self {
        self.transition.curve = Some(Curve::spring(spring));
        self
    }

    /// Configures the morph trajectory with an explicit curve. Without one,
    /// the flight follows the router's page transition curve (a gentle spring
    /// in a [`MorphScope`]).
    pub fn curve(mut self, curve: Curve) -> Self {
        self.transition.curve = Some(curve);
        self
    }

    /// Sets transition duration in milliseconds.
    pub fn duration_ms(mut self, duration_ms: f32) -> Self {
        self.transition = self.transition.duration_ms(duration_ms);
        self
    }

    /// Configures the organic cross-fade window.
    pub fn cross_fade_window(mut self, start: f32, end: f32) -> Self {
        self.transition = self.transition.cross_fade_window(start, end);
        self
    }

    /// Sets the flight's stacking order among the transition's other
    /// flights: a higher value paints above, whatever the declaration
    /// order. Flights with the same value (0 by default) paint in the order
    /// their targets appear in the incoming view. The target side's value
    /// is the one used.
    pub fn morph_z(mut self, z: i32) -> Self {
        self.transition = self.transition.z(z);
        self
    }

    /// Overwrites the full transition configuration.
    pub fn transition(mut self, transition: MorphTransition) -> Self {
        self.transition = transition;
        self
    }
}

/// Persistent element state for a [`Morphable`] widget.
pub struct MorphElement<V: View<State>, State> {
    pub(crate) node: Node,
    pub(crate) inner_el: V::Element,
    pub(crate) id: MorphId,
    _marker: PhantomData<State>,
}

impl<State, V: View<State>> View<State> for Morphable<MorphId, V> {
    type Element = MorphElement<V, State>;
    type Message = V::Message;

    fn build(&self, ctx: &mut Context) -> Self::Element {
        let inner_el = self.view.build(ctx);
        let node = self.view.get_node(&inner_el);
        if let Some(loc) = self.source_loc {
            ctx.set_node_source(node, loc);
        }

        ctx.register_morph_node(node, self.id.clone(), self.transition.clone());

        MorphElement {
            node,
            inner_el,
            id: self.id.clone(),
            _marker: PhantomData,
        }
    }

    fn rebuild(&self, prev: &Self, ctx: &mut Context, element: &mut Self::Element) {
        self.view.rebuild(&prev.view, ctx, &mut element.inner_el);
        let updated_node = self.view.get_node(&element.inner_el);

        if self.id != element.id || updated_node != element.node {
            ctx.unregister_morph_node(element.node);
            element.id = self.id.clone();
            element.node = updated_node;
            ctx.register_morph_node(element.node, self.id.clone(), self.transition.clone());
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
        self.view
            .rebuild_with_parent(&prev.view, ctx, &mut element.inner_el, parent, next_sibling);
        let updated_node = self.view.get_node(&element.inner_el);

        if self.id != element.id || updated_node != element.node {
            ctx.unregister_morph_node(element.node);
            element.id = self.id.clone();
            element.node = updated_node;
            ctx.register_morph_node(element.node, self.id.clone(), self.transition.clone());
        }
    }

    fn teardown(&self, ctx: &mut Context, element: &mut Self::Element) {
        ctx.unregister_morph_node(element.node);
        self.view.teardown(ctx, &mut element.inner_el);
    }

    fn get_node(&self, element: &Self::Element) -> Node {
        element.node
    }

    fn handle_event(
        &self,
        element: &mut Self::Element,
        state: &State,
        event: Event,
        ctx: &mut Context,
    ) -> (EventResult, Option<Self::Message>) {
        self.view
            .handle_event(&mut element.inner_el, state, event, ctx)
    }

    fn on_layout(
        &self,
        element: &mut Self::Element,
        computed: crate::layout::Computed,
        ctx: &mut Context,
    ) {
        self.view.on_layout(&mut element.inner_el, computed, ctx);
    }

    fn recompose(
        &self,
        element: &mut Self::Element,
        ctx: &mut Context,
        parent: Option<Node>,
        next_sibling: Option<Node>,
    ) {
        self.view
            .recompose(&mut element.inner_el, ctx, parent, next_sibling);
        let updated_node = self.view.get_node(&element.inner_el);
        if updated_node != element.node {
            ctx.unregister_morph_node(element.node);
            element.node = updated_node;
            if updated_node.is_valid() {
                ctx.register_morph_node(updated_node, self.id.clone(), self.transition.clone());
            }
        }
    }
}

/// Extension trait enabling `.morph(id)` method chaining on any view.
pub trait MorphViewExt: Sized {
    /// Marks this view as a shared morphable element across page transitions.
    fn morph<Id: Into<MorphId>>(self, id: Id) -> Morphable<MorphId, Self> {
        morphable(id, self)
    }
}

impl<V> MorphViewExt for V {}

/// Tracks active state for an ongoing shared element morph flight.
#[derive(Debug)]
pub struct ActiveMorphFlight {
    #[allow(dead_code)]
    pub id: MorphId,
    pub source_node: Node,
    pub target_node: Node,
    pub source_placeholder: Option<Node>,
    pub target_placeholder: Option<Node>,
    pub transition: MorphTransition,
    /// The one curve easing the flight: `anim_progress` (or the router's
    /// progress) is linear in time.
    pub curve: Curve,
    pub source_rect: Option<Rect>,
    pub target_rect: Option<Rect>,
    pub source_effects: Option<Effects>,
    pub target_effects: Option<Effects>,
    pub shuttle_node: Option<Node>,
    pub shuttle_source_box: Option<Node>,
    pub shuttle_target_box: Option<Node>,
    pub anim_progress: AnimatedValue<f32>,
    pub anim_start: Instant,
}

impl ActiveMorphFlight {
    /// A flight from `source_node` to `target_node`, not yet taken off,
    /// known to the context until [`settle_morphs`] lands it.
    pub(crate) fn new(
        ctx: &mut Context,
        id: MorphId,
        source_node: Node,
        target_node: Node,
        transition: MorphTransition,
        curve: Curve,
        anim_progress: AnimatedValue<f32>,
    ) -> Self {
        ctx.morph_flight_nodes.insert(source_node);
        ctx.morph_flight_nodes.insert(target_node);
        Self {
            id,
            source_node,
            target_node,
            source_placeholder: None,
            target_placeholder: None,
            transition,
            curve,
            source_rect: None,
            target_rect: None,
            source_effects: None,
            target_effects: None,
            shuttle_node: None,
            shuttle_source_box: None,
            shuttle_target_box: None,
            anim_progress,
            anim_start: Instant::now(),
        }
    }
}

/// Puts an empty node where `node` sits, holding its place while `node`
/// flies in a shuttle: same size, and everything that decides how it sits
/// in its parent (positioning, margins, self-alignment, grid placement).
/// An absolutely positioned node gets an absolute placeholder, which takes
/// no room, as the node did.
fn hold_place(ctx: &mut Context, node: Node, w: f32, h: f32) -> Node {
    let own = node.get_constraints(ctx).unwrap_or_default();
    let ph = ctx.create_node();
    ph.update_constraints(ctx, |c| {
        c.width = Size::px(w.round().max(1.0));
        c.height = Size::px(h.round().max(1.0));
        c.flex_grow = 0.0;
        c.flex_shrink = 0.0;
        c.positioning = own.positioning;
        c.margin = own.margin;
        c.align_self = own.align_self;
        c.justify_self = own.justify_self;
        c.grid_column = own.grid_column;
        c.grid_row = own.grid_row;
    });
    if !ph.put_before(ctx, node)
        && let Some(parent) = node.parent(ctx)
    {
        parent.append(ctx, ph);
    }
    ctx.morph_flight_nodes.insert(ph);
    ph
}

pub fn apply_morph_step(
    ctx: &mut Context,
    container: Node,
    morphs: &mut [ActiveMorphFlight],
    external_progress: Option<f32>,
) {
    if morphs.is_empty() {
        return;
    }

    let container_bounds = container.get_computed(ctx).unwrap_or_default();

    for flight in morphs.iter_mut() {
        if flight.shuttle_node.is_none() {
            let s_comp = flight.source_node.get_computed(ctx);
            let t_comp = flight.target_node.get_computed(ctx);

            if let (Some(s), Some(t)) = (s_comp, t_comp)
                && s.w > 0.0
                && s.h > 0.0
                && t.w > 0.0
                && t.h > 0.0
            {
                let s_rel_x = s.x - container_bounds.x;
                let s_rel_y = s.y - container_bounds.y;
                let t_rel_x = t.x - container_bounds.x;
                let t_rel_y = t.y - container_bounds.y;

                let s_rect = Rect::new(s_rel_x, s_rel_y, s.w, s.h);
                let t_rect = Rect::new(t_rel_x, t_rel_y, t.w, t.h);
                flight.source_rect = Some(s_rect);
                flight.target_rect = Some(t_rect);

                let s_eff = flight.source_node.get_effects(ctx).unwrap_or_default();
                let t_eff = flight.target_node.get_effects(ctx).unwrap_or_default();
                flight.source_effects = Some(s_eff.clone());
                flight.target_effects = Some(t_eff.clone());

                flight.source_placeholder = Some(hold_place(ctx, flight.source_node, s.w, s.h));
                flight.target_placeholder = Some(hold_place(ctx, flight.target_node, t.w, t.h));

                if flight.transition.morph_effects {
                    clear_paint(ctx, flight.source_node);
                    clear_paint(ctx, flight.target_node);
                }

                let shuttle = ctx.create_node();
                shuttle.update_constraints(ctx, |c| {
                    c.positioning = PositionStrategy::Absolute {
                        left: crate::style::Length::Px(s_rect.x),
                        top: crate::style::Length::Px(s_rect.y),
                        right: crate::style::Length::Auto,
                        bottom: crate::style::Length::Auto,
                    };
                    c.width = Size::px(s_rect.w.round().max(1.0));
                    c.height = Size::px(s_rect.h.round().max(1.0));
                    c.overflow = Overflow::Visible;
                    c.z_index = flight.transition.shuttle_z_index();
                });
                shuttle.set_effects(ctx, s_eff);
                container.append(ctx, shuttle);

                let source_box = ctx.create_node();
                source_box.update_constraints(ctx, |c| {
                    c.positioning = PositionStrategy::Absolute {
                        left: crate::style::Length::Px(0.0),
                        top: crate::style::Length::Px(0.0),
                        right: crate::style::Length::Px(0.0),
                        bottom: crate::style::Length::Px(0.0),
                    };
                    c.width = Size::percent(1.0);
                    c.height = Size::percent(1.0);
                    c.justify_content = JustifyContent::Center;
                    c.align_items = AlignItems::Center;
                });
                source_box.update_effects(ctx, |e| e.opacity = 1.0);

                let target_box = ctx.create_node();
                target_box.update_constraints(ctx, |c| {
                    c.positioning = PositionStrategy::Absolute {
                        left: crate::style::Length::Px(0.0),
                        top: crate::style::Length::Px(0.0),
                        right: crate::style::Length::Px(0.0),
                        bottom: crate::style::Length::Px(0.0),
                    };
                    c.width = Size::percent(1.0);
                    c.height = Size::percent(1.0);
                    c.justify_content = JustifyContent::Center;
                    c.align_items = AlignItems::Center;
                });
                target_box.update_effects(ctx, |e| e.opacity = 0.0);

                shuttle.append(ctx, source_box);
                shuttle.append(ctx, target_box);

                flight.source_node.remove(ctx);
                source_box.append(ctx, flight.source_node);

                flight.target_node.remove(ctx);
                target_box.append(ctx, flight.target_node);

                flight.shuttle_node = Some(shuttle);
                flight.shuttle_source_box = Some(source_box);
                flight.shuttle_target_box = Some(target_box);
            }
        }

        if let (Some(shuttle), Some(s_rect), Some(t_rect)) =
            (flight.shuttle_node, flight.source_rect, flight.target_rect)
        {
            let progress = external_progress.unwrap_or_else(|| {
                let elapsed = flight.anim_start.elapsed().as_secs_f64() * 1000.0;
                flight.anim_progress.tick(elapsed);
                flight.anim_progress.get()
            });

            let p = flight.curve.eval(progress as f64) as f32;

            let curr_x = if progress >= 0.999 {
                t_rect.x
            } else {
                s_rect.x + (t_rect.x - s_rect.x) * p
            };
            let curr_y = if progress >= 0.999 {
                t_rect.y
            } else {
                s_rect.y + (t_rect.y - s_rect.y) * p
            };
            let curr_w = if progress >= 0.999 {
                t_rect.w
            } else {
                (s_rect.w + (t_rect.w - s_rect.w) * p).max(1.0)
            };
            let curr_h = if progress >= 0.999 {
                t_rect.h
            } else {
                (s_rect.h + (t_rect.h - s_rect.h) * p).max(1.0)
            };

            shuttle.update_constraints(ctx, |c| {
                c.positioning = PositionStrategy::Absolute {
                    left: crate::style::Length::Px(curr_x),
                    top: crate::style::Length::Px(curr_y),
                    right: crate::style::Length::Auto,
                    bottom: crate::style::Length::Auto,
                };
                c.width = Size::px(curr_w.round().max(1.0));
                c.height = Size::px(curr_h.round().max(1.0));
            });

            if flight.transition.morph_effects
                && let (Some(s_eff), Some(t_eff)) = (&flight.source_effects, &flight.target_effects)
            {
                let mut interpolated = Effects::interpolate(s_eff, t_eff, p as f64);
                interpolated.opacity = 1.0;
                shuttle.set_effects(ctx, interpolated);
            }

            let fade_start = flight.transition.cross_fade_start;
            let fade_end = flight.transition.cross_fade_end;
            let (source_op, target_op) = if p <= fade_start {
                (1.0, 0.0)
            } else if p >= fade_end {
                (0.0, 1.0)
            } else {
                let t = (p - fade_start) / (fade_end - fade_start);
                let smooth_t = t * t * (3.0 - 2.0 * t);
                (1.0 - smooth_t, smooth_t)
            };

            if let Some(source_box) = flight.shuttle_source_box {
                source_box.update_effects(ctx, |e| e.opacity = source_op.clamp(0.0, 1.0));
            }
            if let Some(target_box) = flight.shuttle_target_box {
                target_box.update_effects(ctx, |e| e.opacity = target_op.clamp(0.0, 1.0));
            }
        }
    }
}

/// Whether `node` exists: not yet destroyed by the view that owns it.
fn alive(ctx: &Context, node: Node) -> bool {
    ctx.layout.is_valid(node.0)
}

/// Whether `node` is flying, in its box of a shuttle.
fn in_box(ctx: &Context, node: Node, shuttle_box: Option<Node>) -> bool {
    shuttle_box.is_some() && alive(ctx, node) && node.parent(ctx) == shuttle_box
}

/// Takes off a flying node's background, shadows and border color: the
/// shuttle draws them, eased between both ends.
fn clear_paint(ctx: &mut Context, node: Node) {
    ctx.morph_suppressed_nodes.insert(node);
    node.update_effects(ctx, |e| {
        e.background = Color::transparent.into();
        e.box_shadow = BoxShadow::default();
        e.additional_shadows.clear();
        e.border.color = Color::transparent;
    });
}

/// Gives a node back the paint [`clear_paint`] took, keeping what its view
/// has set since (an opacity its presence eases, for one).
fn restore_paint(ctx: &mut Context, node: Node, captured: &Effects) {
    ctx.morph_suppressed_nodes.remove(&node);
    node.update_effects(ctx, |e| {
        e.background = captured.background.clone();
        e.box_shadow = captured.box_shadow.clone();
        e.additional_shadows = captured.additional_shadows.clone();
        e.border.color = captured.border.color;
    });
}

/// Puts `node` back where `placeholder` holds its place, if it is flying,
/// then drops the placeholder.
fn return_to_place(ctx: &mut Context, node: Node, placeholder: Option<Node>) {
    let Some(ph) = placeholder else {
        return;
    };
    if alive(ctx, node) && ph.parent(ctx).is_some() {
        node.put_before(ctx, ph);
    }
    if alive(ctx, ph) {
        ph.remove(ctx);
        ctx.destroy_node(ph);
    }
}

/// Puts the nodes of every flight back in their places, leaving their
/// shuttles and progress as they are, so the views around them rebuild
/// them where they built them. [`land_morphs`] flies them on after.
pub(crate) fn lift_morphs(ctx: &mut Context, morphs: &mut [ActiveMorphFlight]) {
    for flight in morphs.iter_mut() {
        let ends = [
            (
                flight.source_node,
                flight.source_placeholder,
                flight.shuttle_source_box,
                &flight.source_effects,
            ),
            (
                flight.target_node,
                flight.target_placeholder,
                flight.shuttle_target_box,
                &flight.target_effects,
            ),
        ];
        for (node, ph, shuttle_box, captured) in ends {
            let Some(ph) = ph else { continue };
            if !in_box(ctx, node, shuttle_box) || ph.parent(ctx).is_none() {
                continue;
            }
            node.put_before(ctx, ph);
            ph.remove(ctx);
            if flight.transition.morph_effects
                && let Some(captured) = captured
            {
                restore_paint(ctx, node, captured);
            }
        }
    }
}

/// Puts the nodes [`lift_morphs`] took out back in their shuttles, their
/// placeholders where they are now. A flight one of whose nodes its view
/// destroyed or took out of the tree meanwhile is settled.
pub(crate) fn land_morphs(ctx: &mut Context, morphs: &mut Vec<ActiveMorphFlight>) {
    let mut grounded = Vec::new();
    let mut i = 0;
    while i < morphs.len() {
        let flight = &mut morphs[i];
        if flight.shuttle_node.is_none() {
            i += 1;
            continue;
        }
        let placed = |ctx: &Context, node: Node, shuttle_box: Option<Node>| {
            in_box(ctx, node, shuttle_box) || (alive(ctx, node) && node.parent(ctx).is_some())
        };
        if !placed(ctx, flight.source_node, flight.shuttle_source_box)
            || !placed(ctx, flight.target_node, flight.shuttle_target_box)
        {
            grounded.push(morphs.remove(i));
            continue;
        }
        let morph_effects = flight.transition.morph_effects;
        let ends = [
            (
                flight.source_node,
                flight.source_placeholder,
                flight.shuttle_source_box,
                &mut flight.source_effects,
            ),
            (
                flight.target_node,
                flight.target_placeholder,
                flight.shuttle_target_box,
                &mut flight.target_effects,
            ),
        ];
        for (node, ph, shuttle_box, captured) in ends {
            let (Some(ph), Some(shuttle_box)) = (ph, shuttle_box) else {
                continue;
            };
            if in_box(ctx, node, Some(shuttle_box)) {
                continue;
            }
            ph.put_before(ctx, node);
            shuttle_box.append(ctx, node);
            if morph_effects {
                // The view may have repainted it: ease to what it shows now.
                *captured = Some(node.get_effects(ctx).unwrap_or_default());
                clear_paint(ctx, node);
            }
        }
        i += 1;
    }
    settle_morphs(ctx, &mut grounded);
}

pub fn settle_morphs(ctx: &mut Context, morphs: &mut Vec<ActiveMorphFlight>) {
    let had_morphs = !morphs.is_empty();
    for flight in morphs.drain(..) {
        let source_flying = in_box(ctx, flight.source_node, flight.shuttle_source_box);
        let target_flying = in_box(ctx, flight.target_node, flight.shuttle_target_box);

        // Both nodes go back to their views before the shuttle is destroyed,
        // which would take them with it.
        return_to_place(ctx, flight.source_node, flight.source_placeholder);
        return_to_place(ctx, flight.target_node, flight.target_placeholder);
        if let Some(shuttle) = flight.shuttle_node
            && alive(ctx, shuttle)
        {
            shuttle.remove(ctx);
            ctx.destroy_node(shuttle);
        }

        ctx.morph_suppressed_nodes.remove(&flight.source_node);
        ctx.morph_suppressed_nodes.remove(&flight.target_node);
        for node in [
            Some(flight.source_node),
            Some(flight.target_node),
            flight.source_placeholder,
            flight.target_placeholder,
        ]
        .into_iter()
        .flatten()
        {
            ctx.morph_flight_nodes.remove(&node);
        }
        if flight.transition.morph_effects {
            if source_flying && let Some(eff) = &flight.source_effects {
                restore_paint(ctx, flight.source_node, eff);
            }
            if target_flying && let Some(eff) = &flight.target_effects {
                restore_paint(ctx, flight.target_node, eff);
            }
        }
    }
    if had_morphs {
        ctx.request_frame();
    }
}

pub fn settle_finished_morphs(ctx: &mut Context, morphs: &mut Vec<ActiveMorphFlight>) -> bool {
    let mut any_animating = false;
    let mut i = 0;
    while i < morphs.len() {
        let flight = &mut morphs[i];
        let elapsed = flight.anim_start.elapsed().as_secs_f64() * 1000.0;
        flight.anim_progress.tick(elapsed);
        let finished = !flight.anim_progress.is_animating() || flight.anim_progress.get() >= 0.999;
        // A flight that never took off (a node with no size, or gone) ends
        // with its time, or as soon as one of its nodes is destroyed.
        let is_done = finished
            || (flight.shuttle_node.is_none()
                && !(alive(ctx, flight.source_node) && alive(ctx, flight.target_node)));

        if is_done {
            let mut finished = vec![morphs.remove(i)];
            settle_morphs(ctx, &mut finished);
        } else {
            any_animating = true;
            i += 1;
        }
    }
    any_animating
}

/// A container scope coordinating shared element morph transitions across child views.
pub struct MorphScope<V> {
    pub(crate) view: V,
    pub(crate) source_loc: Option<SourceLocation>,
}

/// Creates a new [`MorphScope`] wrapping `view` to coordinate shared element morph flights.
#[track_caller]
pub fn morph_scope<V>(view: V) -> MorphScope<V> {
    MorphScope {
        view,
        source_loc: Some(SourceLocation::here("MorphScope")),
    }
}

/// Extension trait enabling `.morph_scope()` method chaining on any view.
pub trait MorphScopeExt: Sized {
    /// Wraps this view in a [`MorphScope`] to coordinate shared element transitions.
    fn morph_scope(self) -> MorphScope<Self> {
        morph_scope(self)
    }
}

impl<V> MorphScopeExt for V {}

/// Persistent element state for [`MorphScope`].
pub struct MorphScopeElement<V: View<State>, State> {
    pub(crate) container_node: Node,
    pub(crate) inner_el: V::Element,
    /// The node of each id that a flight to a new node starts from: the
    /// last one paired.
    pub(crate) known_nodes: HashMap<MorphId, Node>,
    /// Every node of each id in the scope at the last (re)build: a node not
    /// among them is new, and the only kind a flight may go to.
    pub(crate) seen_nodes: HashMap<MorphId, Vec<Node>>,
    pub(crate) active_morphs: Vec<ActiveMorphFlight>,
    _marker: PhantomData<State>,
}

impl<V> MorphScope<V> {
    fn rebuild_internal<State, Msg>(
        &self,
        prev: &Self,
        ctx: &mut Context,
        element: &mut MorphScopeElement<V, State>,
        parent_info: Option<(Node, Option<Node>)>,
    ) where
        V: View<State, Message = Msg>,
    {
        if let Some((parent, next_sibling)) = parent_info {
            place_node(ctx, element.container_node, parent, next_sibling);
        }

        // Flights run on through rebuilds: their nodes go back in place for
        // the views to rebuild them there, and fly on after.
        lift_morphs(ctx, &mut element.active_morphs);

        let prev_inner = prev.view.get_node(&element.inner_el);
        self.view.rebuild_with_parent(
            &prev.view,
            ctx,
            &mut element.inner_el,
            element.container_node,
            None,
        );
        let new_inner = self.view.get_node(&element.inner_el);
        if new_inner.is_valid()
            && (new_inner != prev_inner
                || !element.container_node.children(ctx).contains(&new_inner))
            && !element.container_node.children(ctx).contains(&new_inner)
        {
            element.container_node.append(ctx, new_inner);
        }

        self.pair_and_land(ctx, element);
    }

    /// Starts a flight for each id that has a new node in the scope, once the
    /// view below is up to date, and hands the flying nodes back to their
    /// shuttles.
    fn pair_and_land<State>(&self, ctx: &mut Context, element: &mut MorphScopeElement<V, State>)
    where
        V: View<State>,
    {
        let candidate_pairs: Vec<(MorphId, Vec<Node>)> = ctx
            .morph_nodes_by_id
            .iter()
            .map(|(id, nodes)| (id.clone(), nodes.clone()))
            .collect();

        // Pair each id from its known node to a node new in the scope. A node
        // seen before is never a target: an outgoing node still alive while
        // its presence exits would otherwise turn a flight back toward it.
        let mut seen_nodes: HashMap<MorphId, Vec<Node>> = HashMap::new();
        for (id, nodes) in candidate_pairs {
            let in_scope: Vec<Node> = nodes
                .into_iter()
                .filter(|n| {
                    n.is_descendant_of(ctx, element.container_node) || *n == element.container_node
                })
                .collect();
            let before = element.seen_nodes.remove(&id).unwrap_or_default();

            if in_scope.is_empty() {
                element.known_nodes.remove(&id);
                continue;
            }

            let fresh = in_scope.iter().copied().find(|n| !before.contains(n));
            let known = element
                .known_nodes
                .get(&id)
                .copied()
                .filter(|n| in_scope.contains(n));

            match (known, fresh) {
                (Some(old_node), Some(new_node)) if old_node != new_node => {
                    // A flight already going for this id lands where it is.
                    let (mut to_settle, keep): (Vec<_>, Vec<_>) =
                        std::mem::take(&mut element.active_morphs)
                            .into_iter()
                            .partition(|flight| flight.id == id);
                    element.active_morphs = keep;
                    settle_morphs(ctx, &mut to_settle);

                    let info = ctx
                        .morph_registry
                        .get(&new_node)
                        .cloned()
                        .unwrap_or_else(|| MorphInfo {
                            node: new_node,
                            id: id.clone(),
                            transition: MorphTransition::default(),
                        });

                    // Linear in time: the flight's curve eases it once, in
                    // apply_morph_step.
                    let mut anim_progress = AnimatedValue::new(0.0);
                    anim_progress.set_target(
                        1.0,
                        0.0,
                        info.transition.duration_ms as f64,
                        Curve::linear(),
                    );
                    let curve = info.transition.curve_or(Curve::spring(Spring::gentle()));

                    let flight = ActiveMorphFlight::new(
                        ctx,
                        id.clone(),
                        old_node,
                        new_node,
                        info.transition,
                        curve,
                        anim_progress,
                    );
                    element.active_morphs.push(flight);

                    element.known_nodes.insert(id.clone(), new_node);
                    ctx.request_frame();
                }
                (Some(_), _) => {}
                // The known node is gone: nothing to fly from.
                (None, _) => {
                    element
                        .known_nodes
                        .insert(id.clone(), fresh.unwrap_or(in_scope[0]));
                }
            }
            seen_nodes.insert(id, in_scope);
        }
        element
            .known_nodes
            .retain(|id, _| seen_nodes.contains_key(id));
        element.seen_nodes = seen_nodes;

        land_morphs(ctx, &mut element.active_morphs);

        // Flights share one z-index and paint in the order their shuttles are
        // created: follow the tree order of their targets, as the view does.
        if element.active_morphs.len() > 1 {
            let order: HashMap<Node, usize> = ctx
                .morph_nodes_in_tree_order(element.container_node)
                .into_iter()
                .enumerate()
                .map(|(i, n)| (n, i))
                .collect();
            element
                .active_morphs
                .sort_by_key(|f| order.get(&f.target_node).copied().unwrap_or(usize::MAX));
        }
    }
}

impl<State, V: View<State>> View<State> for MorphScope<V> {
    type Element = MorphScopeElement<V, State>;
    type Message = V::Message;

    fn build(&self, ctx: &mut Context) -> Self::Element {
        let container_node = ctx.create_node();
        if let Some(loc) = self.source_loc {
            ctx.set_node_source(container_node, loc);
        }
        container_node.update_constraints(ctx, |c| {
            c.overflow = Overflow::Visible;
        });

        let inner_el = self.view.build(ctx);
        let inner_node = self.view.get_node(&inner_el);
        if inner_node.is_valid() {
            container_node.append(ctx, inner_node);
        }

        let mut known_nodes = HashMap::new();
        let mut seen_nodes: HashMap<MorphId, Vec<Node>> = HashMap::new();
        for (id, nodes) in &ctx.morph_nodes_by_id {
            for &node in nodes {
                if node.is_descendant_of(ctx, container_node) || node == container_node {
                    known_nodes.insert(id.clone(), node);
                    seen_nodes.entry(id.clone()).or_default().push(node);
                }
            }
        }

        MorphScopeElement {
            container_node,
            inner_el,
            known_nodes,
            seen_nodes,
            active_morphs: Vec::new(),
            _marker: PhantomData,
        }
    }

    fn rebuild(&self, prev: &Self, ctx: &mut Context, element: &mut Self::Element) {
        self.rebuild_internal(prev, ctx, element, None);
    }

    fn rebuild_with_parent(
        &self,
        prev: &Self,
        ctx: &mut Context,
        element: &mut Self::Element,
        parent: Node,
        next_sibling: Option<Node>,
    ) {
        self.rebuild_internal(prev, ctx, element, Some((parent, next_sibling)));
    }

    fn teardown(&self, ctx: &mut Context, element: &mut Self::Element) {
        settle_morphs(ctx, &mut element.active_morphs);
        self.view.teardown(ctx, &mut element.inner_el);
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
        let is_tick = matches!(event, Event::Tick { .. });
        let (result, msg) = self
            .view
            .handle_event(&mut element.inner_el, state, event, ctx);

        if is_tick && !element.active_morphs.is_empty() {
            apply_morph_step(
                ctx,
                element.container_node,
                &mut element.active_morphs,
                None,
            );
            let still_animating = settle_finished_morphs(ctx, &mut element.active_morphs);
            if still_animating || !element.active_morphs.is_empty() {
                ctx.request_frame();
            }
        }

        (result, msg)
    }

    fn on_layout(
        &self,
        element: &mut Self::Element,
        _computed: crate::layout::Computed,
        ctx: &mut Context,
    ) {
        // The child has a node of its own: hand it its own box.
        let child = self
            .view
            .get_node(&element.inner_el)
            .get_computed(ctx)
            .unwrap_or_default();
        self.view.on_layout(&mut element.inner_el, child, ctx);
    }

    fn recompose(
        &self,
        element: &mut Self::Element,
        ctx: &mut Context,
        _parent: Option<Node>,
        _next_sibling: Option<Node>,
    ) {
        // As in a rebuild: the scopes inside run with the flying nodes in place.
        lift_morphs(ctx, &mut element.active_morphs);
        let evaluations = ctx.reactive.evaluations();
        self.view.recompose(
            &mut element.inner_el,
            ctx,
            Some(element.container_node),
            None,
        );
        if ctx.reactive.evaluations() == evaluations {
            land_morphs(ctx, &mut element.active_morphs);
        } else {
            self.pair_and_land(ctx, element);
        }
    }
}

impl<V, State, Msg> ViewSequence<State> for MorphScope<V>
where
    V: View<State, Message = Msg>,
{
    type Elements = MorphScopeElement<V, State>;
    type Message = Msg;

    fn build(&self, ctx: &mut Context, parent: Node) -> Self::Elements {
        let el = View::<State>::build(self, ctx);
        parent.append(ctx, el.container_node);
        el
    }

    fn rebuild(&self, prev: &Self, ctx: &mut Context, elements: &mut Self::Elements, parent: Node) {
        View::<State>::rebuild_with_parent(self, prev, ctx, elements, parent, None);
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
        let computed = elements
            .container_node
            .get_computed(ctx)
            .unwrap_or_default();
        View::<State>::on_layout(self, elements, computed, ctx);
    }

    fn recompose(&self, elements: &mut Self::Elements, ctx: &mut Context, parent: Node) {
        View::<State>::recompose(self, elements, ctx, Some(parent), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::animation::Spring;
    use crate::ui::widgets::text;

    #[test]
    fn test_morph_id_and_transition_builder() {
        let id1: MorphId = "hero-image".into();
        let id2: MorphId = String::from("hero-image").into();
        let id3: MorphId = SmolStr::new("hero-image").into();
        assert_eq!(id1, id2);
        assert_eq!(id2, id3);

        let trans = MorphTransition::default()
            .spring(Spring::bouncy())
            .cross_fade_window(0.2, 0.8)
            .morph_effects(false);

        assert_eq!(trans.cross_fade_start, 0.2);
        assert_eq!(trans.cross_fade_end, 0.8);
        assert!(!trans.morph_effects);
    }

    #[test]
    fn test_morphable_registration_and_pair_discovery() {
        let mut ctx = Context::new();

        let v1 = text::<_, ()>("Card").morph("shared-card");
        let v2 = text::<_, ()>("Other").morph("unique-1");
        let v3 = text::<_, ()>("Card Expanded").morph("shared-card");
        let v4 = text::<_, ()>("Another").morph("unique-2");

        let mut el1 = View::<()>::build(&v1, &mut ctx);
        let mut el2 = View::<()>::build(&v2, &mut ctx);
        let mut el3 = View::<()>::build(&v3, &mut ctx);
        let mut el4 = View::<()>::build(&v4, &mut ctx);

        let root_a = ctx.create_node();
        root_a.append(&mut ctx, el1.node);
        root_a.append(&mut ctx, el2.node);

        let root_b = ctx.create_node();
        root_b.append(&mut ctx, el3.node);
        root_b.append(&mut ctx, el4.node);

        let pairs = ctx.find_morph_pairs(root_a, root_b);
        assert_eq!(pairs.len(), 1);
        assert_eq!(pairs[0].id, MorphId::new("shared-card"));
        assert_eq!(pairs[0].source.node, el1.node);
        assert_eq!(pairs[0].target.node, el3.node);

        View::<()>::teardown(&v1, &mut ctx, &mut el1);
        View::<()>::teardown(&v2, &mut ctx, &mut el2);
        View::<()>::teardown(&v3, &mut ctx, &mut el3);
        View::<()>::teardown(&v4, &mut ctx, &mut el4);

        let pairs_after = ctx.find_morph_pairs(root_a, root_b);
        assert_eq!(pairs_after.len(), 0);
    }

    /// Pairs come out in tree order, so flights (all at the same z-index)
    /// paint in the order the views declare them.
    #[test]
    fn test_morph_pairs_follow_tree_order() {
        let mut ctx = Context::new();
        let ids: Vec<String> = (0..8).map(|i| format!("m{i}")).collect();

        let root_a = ctx.create_node();
        let root_b = ctx.create_node();
        let mut built = Vec::new();
        for id in &ids {
            for root in [root_a, root_b] {
                let v = text::<_, ()>(id.clone()).morph(id.clone());
                let el = View::<()>::build(&v, &mut ctx);
                root.append(&mut ctx, el.node);
                built.push((v, el));
            }
        }

        let pairs = ctx.find_morph_pairs(root_a, root_b);
        let order: Vec<MorphId> = pairs.iter().map(|p| p.id.clone()).collect();
        let expected: Vec<MorphId> = ids.iter().map(|id| MorphId::new(id.as_str())).collect();
        assert_eq!(order, expected);

        for (v, mut el) in built {
            View::<()>::teardown(&v, &mut ctx, &mut el);
        }
    }

    /// A morph scope starts its flights in the tree order of their targets.
    #[test]
    fn test_morph_scope_flights_follow_tree_order() {
        use crate::ui::presence::presence;
        use crate::ui::widgets::column;

        let side = || {
            column((
                text::<_, ()>("bg").morph("bg"),
                text::<_, ()>("cover").morph("cover"),
                text::<_, ()>("title").morph("title"),
                text::<_, ()>("artist").morph("artist"),
                text::<_, ()>("time").morph("time"),
            ))
        };
        let scope = |show_b: bool| {
            morph_scope(column((
                presence(!show_b, side()).duration_ms(200.0),
                presence(show_b, side()).duration_ms(200.0),
            )))
        };

        let mut ctx = Context::new();
        let v1 = scope(false);
        let mut el = View::<()>::build(&v1, &mut ctx);
        let v2 = scope(true);
        View::<()>::rebuild(&v2, &v1, &mut ctx, &mut el);

        let order: Vec<String> = el.active_morphs.iter().map(|f| f.id.to_string()).collect();
        assert_eq!(order, ["bg", "cover", "title", "artist", "time"]);
        View::<()>::teardown(&v2, &mut ctx, &mut el);
    }

    #[test]
    fn test_morphable_zero_overhead_and_constraint_preservation() {
        use crate::ui::style::ViewStyleExt;
        use crate::{Size, Style};

        let mut ctx = Context::new();

        let styled_box = text::<_, ()>("Album Cover")
            .style(
                Style::new()
                    .width(Size::Fill)
                    .aspect_ratio(1.0)
                    .bg_color(crate::rgb!(255, 0, 0)),
            )
            .morph("album-cover");

        let el = View::<()>::build(&styled_box, &mut ctx);
        let node = View::<()>::get_node(&styled_box, &el);

        // Morphable must return the inner node directly with its constraints and effects preserved.
        let cons = node.get_constraints(&ctx).unwrap();
        assert_eq!(cons.width, Size::Fill);
        assert_eq!(cons.aspect_ratio, 1.0);

        let eff = ctx.effects.get(&node).unwrap();
        assert_eq!(eff.background, crate::rgb!(255, 0, 0).into());
    }

    #[test]
    fn test_morph_scope_pairs_dual_presences() {
        use crate::ui::presence::presence;
        use crate::ui::style::ViewStyleExt;
        use crate::ui::widgets::column;
        use crate::{Size, Style};

        let mut ctx = Context::new();

        let v1 = morph_scope(column((
            presence(
                true,
                text::<_, ()>("Compact")
                    .style(Style::new().width(Size::px(100.0)).height(Size::px(50.0)))
                    .morph("card"),
            )
            .duration_ms(200.0),
            presence(
                false,
                text::<_, ()>("Expanded")
                    .style(Style::new().width(Size::px(300.0)).height(Size::px(150.0)))
                    .morph("card"),
            )
            .duration_ms(200.0),
        )));

        let mut el = View::<()>::build(&v1, &mut ctx);
        let root = View::<()>::get_node(&v1, &el);
        ctx.root_attach(root);
        ctx.compute_layout(800.0, 600.0);

        // Initially: presence 1 is visible, presence 2 is hidden.
        assert_eq!(el.active_morphs.len(), 0);

        // Toggle: presence 1 false, presence 2 true
        let v2 = morph_scope(column((
            presence(
                false,
                text::<_, ()>("Compact")
                    .style(Style::new().width(Size::px(100.0)).height(Size::px(50.0)))
                    .morph("card"),
            )
            .duration_ms(200.0),
            presence(
                true,
                text::<_, ()>("Expanded")
                    .style(Style::new().width(Size::px(300.0)).height(Size::px(150.0)))
                    .morph("card"),
            )
            .duration_ms(200.0),
        )));

        View::<()>::rebuild(&v2, &v1, &mut ctx, &mut el);
        assert_eq!(el.active_morphs.len(), 1);
        assert_eq!(el.active_morphs[0].id, MorphId::new("card"));

        // Compute layout so target node bounds are resolved
        ctx.compute_layout(800.0, 600.0);

        // Step animation with a tick
        View::<()>::handle_event(&v2, &mut el, &(), Event::Tick { dt: 0.1 }, &mut ctx);
        assert!(el.active_morphs[0].shuttle_node.is_some());
        let shuttle = el.active_morphs[0].shuttle_node.unwrap();
        let shuttle_c = shuttle.get_constraints(&ctx).unwrap();
        assert_eq!(shuttle_c.z_index, 100);

        // Advance time past duration and tick to settle
        std::thread::sleep(std::time::Duration::from_millis(400));
        View::<()>::handle_event(&v2, &mut el, &(), Event::Tick { dt: 0.4 }, &mut ctx);

        assert!(el.active_morphs.is_empty());
        View::<()>::teardown(&v2, &mut ctx, &mut el);
    }

    /// A scope that swaps the shared elements by itself, with no rebuild from
    /// above, starts the flight, and later runs of scopes do not disturb it.
    #[test]
    fn test_morph_scope_flies_when_a_scope_inside_swaps_the_elements() {
        use crate::ui::presence::presence;
        use crate::ui::widgets::column;
        use crate::{scope, signal};

        let (expanded, other) = (signal(false), signal(0));
        let (e, o) = (expanded.clone(), other.clone());
        let view = morph_scope(column((
            scope(move || {
                let on = e.get();
                column((
                    presence(!on, text::<_, ()>("Compact").morph("card")).duration_ms(300.0),
                    presence(on, text::<_, ()>("Expanded").morph("card")).duration_ms(300.0),
                ))
            }),
            scope(move || text::<_, ()>(o.get().to_string())),
        )));

        let mut ctx = Context::new();
        let mut el = View::<()>::build(&view, &mut ctx);
        ctx.root_attach(View::<()>::get_node(&view, &el));
        ctx.compute_layout(800.0, 600.0);
        let compact = el.known_nodes[&MorphId::new("card")];

        expanded.set(true);
        View::<()>::recompose(&view, &mut el, &mut ctx, None, None);
        assert_eq!(el.active_morphs.len(), 1);
        let target = el.active_morphs[0].target_node;
        assert_eq!(el.active_morphs[0].source_node, compact);
        assert_ne!(target, compact);
        ctx.compute_layout(800.0, 600.0);
        View::<()>::handle_event(&view, &mut el, &(), Event::Tick { dt: 0.016 }, &mut ctx);
        let shuttle = el.active_morphs[0].shuttle_node.unwrap();

        other.set(1);
        View::<()>::recompose(&view, &mut el, &mut ctx, None, None);
        ctx.compute_layout(800.0, 600.0);
        assert_eq!(el.active_morphs.len(), 1);
        assert_eq!(el.active_morphs[0].target_node, target);
        assert_eq!(el.active_morphs[0].shuttle_node, Some(shuttle));
        assert_eq!(target.parent(&ctx), el.active_morphs[0].shuttle_target_box);

        std::thread::sleep(std::time::Duration::from_millis(400));
        View::<()>::handle_event(&view, &mut el, &(), Event::Tick { dt: 0.4 }, &mut ctx);
        assert!(el.active_morphs.is_empty());
        assert!(ctx.layout.is_valid(target.0));
        View::<()>::teardown(&view, &mut ctx, &mut el);
    }

    /// An app rebuilds for unrelated reasons during a flight: the flight runs
    /// on, from the compact node to the expanded one, and never turns back.
    #[test]
    fn test_morph_scope_flight_survives_rebuilds() {
        use crate::ui::presence::presence;
        use crate::ui::style::ViewStyleExt;
        use crate::ui::widgets::column;
        use crate::{Size, Style};

        let scope = |expanded: bool| {
            morph_scope(column((
                presence(
                    !expanded,
                    text::<_, ()>("Compact")
                        .style(Style::new().width(Size::px(100.0)).height(Size::px(50.0)))
                        .morph("card"),
                )
                .duration_ms(300.0),
                presence(
                    expanded,
                    text::<_, ()>("Expanded")
                        .style(Style::new().width(Size::px(300.0)).height(Size::px(150.0)))
                        .morph("card"),
                )
                .duration_ms(300.0),
            )))
        };

        let mut ctx = Context::new();
        let v1 = scope(false);
        let mut el = View::<()>::build(&v1, &mut ctx);
        ctx.root_attach(View::<()>::get_node(&v1, &el));
        ctx.compute_layout(800.0, 600.0);
        let compact = el.known_nodes[&MorphId::new("card")];

        let v2 = scope(true);
        View::<()>::rebuild(&v2, &v1, &mut ctx, &mut el);
        let expanded = el.known_nodes[&MorphId::new("card")];
        assert_ne!(compact, expanded);
        ctx.compute_layout(800.0, 600.0);
        View::<()>::handle_event(&v2, &mut el, &(), Event::Tick { dt: 0.016 }, &mut ctx);
        let shuttle = el.active_morphs[0].shuttle_node.unwrap();

        // Unrelated updates, mid-flight.
        for _ in 0..3 {
            let same = scope(true);
            View::<()>::rebuild(&same, &v2, &mut ctx, &mut el);
            ctx.compute_layout(800.0, 600.0);
            View::<()>::handle_event(&same, &mut el, &(), Event::Tick { dt: 0.016 }, &mut ctx);

            assert_eq!(el.active_morphs.len(), 1);
            let flight = &el.active_morphs[0];
            assert_eq!(flight.id, MorphId::new("card"));
            assert_eq!(flight.source_node, compact);
            assert_eq!(flight.target_node, expanded);
            assert_eq!(flight.shuttle_node, Some(shuttle));
            assert_eq!(compact.parent(&ctx), flight.shuttle_source_box);
            assert_eq!(expanded.parent(&ctx), flight.shuttle_target_box);
        }

        // Landing gives both nodes back to their views, alive.
        std::thread::sleep(std::time::Duration::from_millis(400));
        View::<()>::handle_event(&v2, &mut el, &(), Event::Tick { dt: 0.4 }, &mut ctx);
        assert!(el.active_morphs.is_empty());
        assert!(ctx.layout.is_valid(expanded.0));
        assert!(!ctx.layout.is_valid(shuttle.0));
        View::<()>::teardown(&v2, &mut ctx, &mut el);
    }

    /// Settling a flight puts its source back where it was, instead of
    /// destroying it with the shuttle under the view that owns it.
    #[test]
    fn test_settled_flight_returns_its_source() {
        use crate::ui::presence::presence;
        use crate::ui::widgets::column;

        let scope = |b: bool| {
            morph_scope(column((
                presence(!b, text::<_, ()>("A").morph("card")).duration_ms(300.0),
                presence(b, text::<_, ()>("B").morph("card")).duration_ms(300.0),
            )))
        };
        let mut ctx = Context::new();
        let v1 = scope(false);
        let mut el = View::<()>::build(&v1, &mut ctx);
        ctx.root_attach(View::<()>::get_node(&v1, &el));
        ctx.compute_layout(800.0, 600.0);
        let a = el.known_nodes[&MorphId::new("card")];
        let a_parent = a.parent(&ctx);

        let v2 = scope(true);
        View::<()>::rebuild(&v2, &v1, &mut ctx, &mut el);
        ctx.compute_layout(800.0, 600.0);
        View::<()>::handle_event(&v2, &mut el, &(), Event::Tick { dt: 0.016 }, &mut ctx);
        assert!(el.active_morphs[0].shuttle_node.is_some());

        settle_morphs(&mut ctx, &mut el.active_morphs);
        assert!(ctx.layout.is_valid(a.0));
        assert_eq!(a.parent(&ctx), a_parent);
        View::<()>::teardown(&v2, &mut ctx, &mut el);
    }

    #[test]
    fn test_morph_scope_rapid_toggle_settles() {
        use crate::ui::presence::presence;
        use crate::ui::widgets::column;

        let mut ctx = Context::new();

        let v1 = morph_scope(column((
            presence(true, text::<_, ()>("Card A").morph("card")).duration_ms(300.0),
            presence(false, text::<_, ()>("Card B").morph("card")).duration_ms(300.0),
        )));

        let mut el = View::<()>::build(&v1, &mut ctx);
        let root = View::<()>::get_node(&v1, &el);
        ctx.root_attach(root);
        ctx.compute_layout(800.0, 600.0);

        // Toggle 1 -> 2
        let v2 = morph_scope(column((
            presence(false, text::<_, ()>("Card A").morph("card")).duration_ms(300.0),
            presence(true, text::<_, ()>("Card B").morph("card")).duration_ms(300.0),
        )));
        View::<()>::rebuild(&v2, &v1, &mut ctx, &mut el);
        assert_eq!(el.active_morphs.len(), 1);
        let card_b = el.active_morphs[0].target_node;

        ctx.compute_layout(800.0, 600.0);
        View::<()>::handle_event(&v2, &mut el, &(), Event::Tick { dt: 0.05 }, &mut ctx);

        // Toggle rapidly back before flight finishes (2 -> 1)
        let v3 = morph_scope(column((
            presence(true, text::<_, ()>("Card A").morph("card")).duration_ms(300.0),
            presence(false, text::<_, ()>("Card B").morph("card")).duration_ms(300.0),
        )));
        View::<()>::rebuild(&v3, &v2, &mut ctx, &mut el);
        assert_eq!(el.active_morphs.len(), 1);
        // The new flight goes from B to the A built again.
        assert_eq!(el.active_morphs[0].source_node, card_b);
        assert_eq!(
            el.active_morphs[0].target_node,
            el.known_nodes[&MorphId::new("card")]
        );
        assert_ne!(el.active_morphs[0].target_node, card_b);

        ctx.compute_layout(800.0, 600.0);
        View::<()>::handle_event(&v3, &mut el, &(), Event::Tick { dt: 0.05 }, &mut ctx);

        // Settle completely
        std::thread::sleep(std::time::Duration::from_millis(400));
        View::<()>::handle_event(&v3, &mut el, &(), Event::Tick { dt: 0.4 }, &mut ctx);
        assert!(el.active_morphs.is_empty());

        View::<()>::teardown(&v3, &mut ctx, &mut el);
    }

    #[test]
    fn test_morph_scope_view_sequence_compatibility() {
        use crate::ui::presence::presence;
        use crate::ui::widgets::column;

        let mut ctx = Context::new();

        let v = column((
            text::<_, ()>("Header"),
            column((
                presence(true, text::<_, ()>("Item 1").morph("item")),
                presence(false, text::<_, ()>("Item 2").morph("item")),
            ))
            .morph_scope(),
            text::<_, ()>("Footer"),
        ));

        let mut el = View::<()>::build(&v, &mut ctx);
        let parent = View::<()>::get_node(&v, &el);
        assert_eq!(parent.children(&ctx).len(), 3);

        View::<()>::teardown(&v, &mut ctx, &mut el);
    }

    /// What does not fly in an outgoing presence plays its exit motion while
    /// the flight leaves it, and the presence is torn down only once the
    /// flight lands.
    #[test]
    fn test_outgoing_presence_exits_during_its_flight() {
        use crate::ui::presence::presence;
        use crate::ui::style::ViewStyleExt;
        use crate::ui::transition::Motion;
        use crate::ui::widgets::column;
        use crate::{Size, Style};

        let scope = |expanded: bool| {
            morph_scope(column((
                presence(
                    !expanded,
                    column((
                        text::<_, ()>("Compact")
                            .style(Style::new().width(Size::px(100.0)).height(Size::px(50.0)))
                            .morph("card"),
                        text::<_, ()>("Header"),
                    )),
                )
                .exit(Motion::fade_out())
                .duration_ms(200.0)
                .curve(Curve::linear()),
                presence(
                    expanded,
                    text::<_, ()>("Expanded")
                        .style(Style::new().width(Size::px(300.0)).height(Size::px(150.0)))
                        .morph("card")
                        .transition(MorphTransition::new().duration_ms(600.0)),
                )
                .duration_ms(200.0),
            )))
        };

        let mut ctx = Context::new();
        let v1 = scope(false);
        let mut el = View::<()>::build(&v1, &mut ctx);
        ctx.root_attach(View::<()>::get_node(&v1, &el));
        ctx.compute_layout(800.0, 600.0);
        let compact = el.known_nodes[&MorphId::new("card")];
        let outgoing = compact.parent(&ctx).unwrap();
        assert!(!ctx.is_morph_active_for(outgoing));

        let v2 = scope(true);
        View::<()>::rebuild(&v2, &v1, &mut ctx, &mut el);
        ctx.compute_layout(800.0, 600.0);
        View::<()>::handle_event(&v2, &mut el, &(), Event::Tick { dt: 0.016 }, &mut ctx);
        assert!(el.active_morphs[0].shuttle_node.is_some());
        assert!(
            !compact.is_descendant_of(&ctx, outgoing) && ctx.is_morph_active_for(outgoing),
            "the flight is known to leave the outgoing view from its shuttle"
        );

        std::thread::sleep(std::time::Duration::from_millis(100));
        View::<()>::handle_event(&v2, &mut el, &(), Event::Tick { dt: 0.1 }, &mut ctx);
        assert_eq!(el.active_morphs.len(), 1, "the flight is still going");
        let opacity = outgoing.get_effects(&ctx).unwrap_or_default().opacity;
        assert!(
            opacity < 0.9,
            "the outgoing view fades during the flight: {opacity}"
        );

        // The fade ends before the flight: the outgoing view stays (faded
        // out) until the flight lands, for the source to return to it.
        std::thread::sleep(std::time::Duration::from_millis(150));
        View::<()>::handle_event(&v2, &mut el, &(), Event::Tick { dt: 0.15 }, &mut ctx);
        assert_eq!(el.active_morphs.len(), 1, "the flight is still going");
        assert!(
            ctx.layout.is_valid(outgoing.0),
            "held until the flight lands"
        );
        assert_eq!(outgoing.get_effects(&ctx).unwrap_or_default().opacity, 0.0);

        while !el.active_morphs.is_empty() {
            std::thread::sleep(std::time::Duration::from_millis(50));
            View::<()>::handle_event(&v2, &mut el, &(), Event::Tick { dt: 0.05 }, &mut ctx);
        }
        View::<()>::handle_event(&v2, &mut el, &(), Event::Tick { dt: 0.016 }, &mut ctx);
        assert!(!ctx.layout.is_valid(outgoing.0), "torn down once landed");
        assert!(ctx.morph_flight_nodes.is_empty());
        View::<()>::teardown(&v2, &mut ctx, &mut el);
    }

    /// A presence whose node flies itself leaves its motion to the shuttle
    /// while it flies, and the entering node ends fully shown.
    #[test]
    fn test_presence_of_a_flying_node_leaves_it_to_the_shuttle() {
        use crate::ui::presence::presence;
        use crate::ui::style::ViewStyleExt;
        use crate::ui::transition::Motion;
        use crate::ui::widgets::column;
        use crate::{Size, Style};

        let scope = |expanded: bool| {
            morph_scope(column((
                presence(
                    !expanded,
                    text::<_, ()>("Compact")
                        .style(Style::new().width(Size::px(100.0)).height(Size::px(50.0)))
                        .morph("card"),
                )
                .exit(Motion::fade_out())
                .duration_ms(100.0),
                presence(
                    expanded,
                    text::<_, ()>("Expanded")
                        .style(Style::new().width(Size::px(300.0)).height(Size::px(150.0)))
                        .morph("card")
                        .transition(MorphTransition::new().duration_ms(300.0)),
                )
                .enter(Motion::fade_in())
                .duration_ms(100.0),
            )))
        };

        let mut ctx = Context::new();
        let v1 = scope(false);
        let mut el = View::<()>::build(&v1, &mut ctx);
        ctx.root_attach(View::<()>::get_node(&v1, &el));
        ctx.compute_layout(800.0, 600.0);
        let compact = el.known_nodes[&MorphId::new("card")];

        let v2 = scope(true);
        View::<()>::rebuild(&v2, &v1, &mut ctx, &mut el);
        let expanded = el.known_nodes[&MorphId::new("card")];
        ctx.compute_layout(800.0, 600.0);
        View::<()>::handle_event(&v2, &mut el, &(), Event::Tick { dt: 0.016 }, &mut ctx);
        assert!(ctx.is_morph_flying(compact) && ctx.is_morph_flying(expanded));

        std::thread::sleep(std::time::Duration::from_millis(60));
        View::<()>::handle_event(&v2, &mut el, &(), Event::Tick { dt: 0.06 }, &mut ctx);
        assert_eq!(el.active_morphs.len(), 1);
        // The shuttle's boxes cross-fade them: no fade of their own on top.
        assert_eq!(compact.get_effects(&ctx).unwrap_or_default().opacity, 1.0);

        while !el.active_morphs.is_empty() {
            std::thread::sleep(std::time::Duration::from_millis(50));
            View::<()>::handle_event(&v2, &mut el, &(), Event::Tick { dt: 0.05 }, &mut ctx);
        }
        View::<()>::handle_event(&v2, &mut el, &(), Event::Tick { dt: 0.016 }, &mut ctx);
        assert!(!ctx.layout.is_valid(compact.0), "the outgoing node is gone");
        assert_eq!(expanded.get_effects(&ctx).unwrap_or_default().opacity, 1.0);
        View::<()>::teardown(&v2, &mut ctx, &mut el);
    }
}
