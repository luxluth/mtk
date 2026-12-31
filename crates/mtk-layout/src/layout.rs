//! Layout through taffy's low-level API, on the engine's own sparse-set tree:
//! taffy runs the flexbox and grid algorithms.
//!
//! Taffy only computes sizes and positions. The tree, dirty tracking, scrolling,
//! content bounds, the render list and picking stay in the engine. Everything
//! taffy needs is stored as components keyed by [`NodeId`]:
//!
//! - a `taffy::Style` converted from each node's [`Constraints`];
//! - taffy's per-node layout cache and unrounded layout output;
//! - the out-of-flow (absolute) children each node lays out;
//! - a flat child list (all children grouped by parent, plus a `(start, len)`
//!   range per node), because taffy reads children by index and the engine's
//!   children are a linked list.

use taffy::prelude::{TaffyAuto, auto, length, line, percent, span};
use taffy::{
    AvailableSpace, BoxSizing, Cache, CacheTree, Display, GridTemplateComponent, Layout,
    LayoutContainingBlock, LayoutFlexboxContainer, LayoutGridContainer, LayoutInput, LayoutOutput,
    LayoutPartialTree, MaxTrackSizingFunction, MinTrackSizingFunction, Point, Position, RunMode,
    TrackSizingFunction, TraversePartialTree, compute_cached_layout, compute_flexbox_layout,
    compute_grid_layout, compute_hidden_layout, compute_leaf_layout, compute_oof_layout,
    compute_root_layout,
};

use super::engine::LayoutEngine;
use super::length::{TAG_AUTO, TAG_FILL, TAG_FIT, TAG_PERCENT, TAG_PX};
use super::sparse_set::{NodeId, SparseSet};
use super::types::CalcProgram;
use super::types::SizeKind;
use super::types::{
    AlignItems, AlignSelf, Computed, Constraints, Edges, FlexDirection, FlexWrap, GridAutoFlow,
    GridPlacement, GridTrack, GridTrackMax, JustifyContent, LayoutMode, Length, LengthEdges,
    Overflow, PositionStrategy, Size, TextMetrics, UnitContext, Vector2,
};
use std::sync::Arc;

/// Per-node taffy data, stored next to the engine's other components.
#[derive(Default)]
pub(crate) struct TaffyState {
    styles: SparseSet<taffy::Style>,
    /// The calc programs each node's style points to (taffy holds them as
    /// raw pointers): they live as long as the style, whatever happens to
    /// the node's constraints in between.
    calcs: SparseSet<Vec<Arc<CalcProgram>>>,
    layouts: SparseSet<Layout>,
    caches: SparseSet<Cache>,
    hoisted: SparseSet<Vec<taffy::NodeId>>,
    /// Every node's children, grouped by parent.
    child_list: Vec<taffy::NodeId>,
    /// `(start, len)` of each node's children in `child_list`.
    child_ranges: SparseSet<(u32, u32)>,
    /// Nodes whose cache was cleared during the current layout.
    cleared: SparseSet<()>,
    /// Units of the last layout (viewport and root font size), which the
    /// root's style and every viewport or `rem` length depend on.
    units: Option<UnitContext>,
}

/// Clears the layout cache of `node` and its ancestors, stopping at the first
/// one already cleared during this layout.
fn clear_up(engine: &LayoutEngine, state: &mut TaffyState, node: NodeId) {
    let mut curr = Some(node);
    while let Some(n) = curr {
        if state.cleared.has(n) {
            break;
        }
        state.cleared.insert(n, ());
        if let Some(cache) = state.caches.get_mut(n) {
            cache.clear();
        }
        curr = engine.parent(n);
    }
}

#[inline]
fn is_row(dir: FlexDirection) -> bool {
    matches!(dir, FlexDirection::Row | FlexDirection::RowReverse)
}

#[inline]
fn to_taffy(id: NodeId) -> taffy::NodeId {
    taffy::NodeId::from(((id.generation as u64) << 32) | id.index as u64)
}

#[inline]
fn from_taffy(id: taffy::NodeId) -> NodeId {
    let raw = u64::from(id);
    NodeId::new(raw as u32, (raw >> 32) as u32)
}

/// The engine as taffy sees it during one layout.
struct TaffyView<'a, F> {
    engine: &'a mut LayoutEngine,
    measure_text: &'a mut F,
}

impl<F> TaffyView<'_, F> {
    #[inline]
    fn style(&self, node: taffy::NodeId) -> &taffy::Style {
        self.engine
            .taffy
            .styles
            .get(from_taffy(node))
            .expect("every laid out node has a taffy style")
    }
}

/// Children of one node, read from the flat child list.
pub(crate) struct ChildIter<'a>(std::slice::Iter<'a, taffy::NodeId>);

impl Iterator for ChildIter<'_> {
    type Item = taffy::NodeId;
    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        self.0.next().copied()
    }
}

impl<F> TaffyView<'_, F> {
    #[inline]
    fn children(&self, node: taffy::NodeId) -> &[taffy::NodeId] {
        let state = &self.engine.taffy;
        match state.child_ranges.get(from_taffy(node)) {
            Some(&(start, len)) => &state.child_list[start as usize..(start + len) as usize],
            None => &[],
        }
    }
}

impl<F> TraversePartialTree for TaffyView<'_, F> {
    type ChildIter<'a>
        = ChildIter<'a>
    where
        Self: 'a;

    fn child_ids(&self, node: taffy::NodeId) -> Self::ChildIter<'_> {
        ChildIter(self.children(node).iter())
    }

    fn child_count(&self, node: taffy::NodeId) -> usize {
        self.children(node).len()
    }

    fn get_child_id(&self, node: taffy::NodeId, index: usize) -> taffy::NodeId {
        self.children(node)[index]
    }
}

impl<F> CacheTree for TaffyView<'_, F> {
    fn cache_get(&self, node: taffy::NodeId, input: &LayoutInput) -> Option<LayoutOutput> {
        self.engine.taffy.caches.get(from_taffy(node))?.get(input)
    }

    fn cache_store(&mut self, node: taffy::NodeId, input: &LayoutInput, output: LayoutOutput) {
        if let Some(cache) = self.engine.taffy.caches.get_mut(from_taffy(node)) {
            cache.store(input, output);
        }
    }

    fn cache_clear(&mut self, node: taffy::NodeId) {
        if let Some(cache) = self.engine.taffy.caches.get_mut(from_taffy(node)) {
            cache.clear();
        }
    }
}

impl<F> LayoutPartialTree for TaffyView<'_, F>
where
    F: FnMut(NodeId, &str, Option<&dyn std::any::Any>, f32, f32) -> TextMetrics,
{
    type CoreContainerStyle<'a>
        = &'a taffy::Style
    where
        Self: 'a;

    type CustomIdent = String;

    fn get_core_container_style(&self, node: taffy::NodeId) -> Self::CoreContainerStyle<'_> {
        self.style(node)
    }

    #[inline(always)]
    fn resolve_calc_value(&self, val: taffy::CalcHandle, basis: f32) -> f32 {
        eval_calc(val, basis, self.engine.taffy.units.as_ref())
    }

    fn set_unrounded_layout(&mut self, node: taffy::NodeId, layout: &Layout) {
        self.engine.taffy.layouts.insert(from_taffy(node), *layout);
    }

    fn compute_child_layout(&mut self, node: taffy::NodeId, inputs: LayoutInput) -> LayoutOutput {
        if inputs.run_mode == RunMode::PerformHiddenLayout {
            self.set_unrounded_layout(node, &Layout::with_order(0));
            return compute_hidden_layout(self, node);
        }

        compute_cached_layout(self, node, inputs, |tree, node, inputs| {
            let display = tree.style(node).display;
            let has_children = tree.child_count(node) > 0;
            let has_text = tree.engine.texts.has(from_taffy(node));
            let mut output = match (display, has_children) {
                (Display::None, _) => compute_hidden_layout(tree, node),
                (_, true) if has_text => tree.compute_text_with_children(node, inputs),
                (Display::Flex, true) => compute_flexbox_layout(tree, node, inputs),
                (Display::Grid, true) => compute_grid_layout(tree, node, inputs),
                _ => tree.compute_leaf(node, inputs),
            };
            // Lay out the absolute children this node is the containing block of.
            if inputs.run_mode == RunMode::PerformLayout {
                compute_oof_layout(tree, node, &mut output);
            }
            output
        })
    }
}

impl<F> TaffyView<'_, F>
where
    F: FnMut(NodeId, &str, Option<&dyn std::any::Any>, f32, f32) -> TextMetrics,
{
    /// Lays out a node that has both text and children, such as a button whose
    /// label is its own text and which holds a tooltip bubble: the node is sized
    /// by its text, then its children are laid out inside that size.
    fn compute_text_with_children(
        &mut self,
        node: taffy::NodeId,
        inputs: LayoutInput,
    ) -> LayoutOutput {
        let text = self.compute_leaf(node, inputs);
        if inputs.run_mode != RunMode::PerformLayout {
            return text;
        }
        let sized = LayoutInput {
            known_dimensions: taffy::Size {
                width: Some(text.size.width),
                height: Some(text.size.height),
            },
            known_dimensions_are_definite: taffy::Size {
                width: true,
                height: true,
            },
            ..inputs
        };
        let mut output = match self.style(node).display {
            Display::Grid => compute_grid_layout(self, node, sized),
            _ => compute_flexbox_layout(self, node, sized),
        };
        output.size = text.size;
        output
    }

    /// Lays out a node without children: text is measured, anything else has no content.
    fn compute_leaf(&mut self, node: taffy::NodeId, inputs: LayoutInput) -> LayoutOutput {
        let id = from_taffy(node);
        let engine = &mut *self.engine;
        let measure_text = &mut *self.measure_text;
        let style = engine.taffy.styles.get(id).expect("leaf has a taffy style");
        let texts = &mut engine.texts;
        // It stands for the text until something else sets the width.
        let sized = inputs.known_dimensions.width.is_some() || !style.size.width.is_auto();
        let text_width = engine.text_widths.get(id).copied().filter(|_| !sized);
        // Taffy also passes heights it derived from an earlier measurement of the
        // same text: only a height the node's style sets is a real constraint.
        let style_sets_height = engine
            .constraints
            .get(id)
            .is_some_and(|c| c.height.is_definite());

        compute_leaf_layout(
            inputs,
            style,
            |_, _| 0.0,
            |known, available| {
                if !texts.has(id) {
                    return taffy::Size::ZERO;
                }
                // The width and height taffy knows include the padding and the
                // border; what is available is then the room inside them.
                let inside = |space, otherwise| match space {
                    AvailableSpace::Definite(v) => v,
                    AvailableSpace::MinContent => 0.0,
                    AvailableSpace::MaxContent => otherwise,
                };
                let avail_w = text_width.unwrap_or(inside(available.width, f32::INFINITY));
                let avail_h = match known.height {
                    Some(h) if style_sets_height => inside(available.height, h),
                    _ => f32::INFINITY,
                };
                let metrics =
                    LayoutEngine::measure_text_cached(texts, id, avail_w, avail_h, measure_text);
                taffy::Size {
                    width: known.width.or(text_width).unwrap_or(metrics.width),
                    height: known.height.unwrap_or(metrics.height),
                }
            },
        )
    }
}

impl<F> LayoutFlexboxContainer for TaffyView<'_, F>
where
    F: FnMut(NodeId, &str, Option<&dyn std::any::Any>, f32, f32) -> TextMetrics,
{
    type FlexboxContainerStyle<'a>
        = &'a taffy::Style
    where
        Self: 'a;

    type FlexboxItemStyle<'a>
        = &'a taffy::Style
    where
        Self: 'a;

    fn get_flexbox_container_style(&self, node: taffy::NodeId) -> Self::FlexboxContainerStyle<'_> {
        self.style(node)
    }

    fn get_flexbox_child_style(&self, child: taffy::NodeId) -> Self::FlexboxItemStyle<'_> {
        self.style(child)
    }
}

impl<F> LayoutGridContainer for TaffyView<'_, F>
where
    F: FnMut(NodeId, &str, Option<&dyn std::any::Any>, f32, f32) -> TextMetrics,
{
    type GridContainerStyle<'a>
        = &'a taffy::Style
    where
        Self: 'a;

    type GridItemStyle<'a>
        = &'a taffy::Style
    where
        Self: 'a;

    fn get_grid_container_style(&self, node: taffy::NodeId) -> Self::GridContainerStyle<'_> {
        self.style(node)
    }

    fn get_grid_child_style(&self, child: taffy::NodeId) -> Self::GridItemStyle<'_> {
        self.style(child)
    }
}

impl<F> LayoutContainingBlock for TaffyView<'_, F>
where
    F: FnMut(NodeId, &str, Option<&dyn std::any::Any>, f32, f32) -> TextMetrics,
{
    type OofItemStyle<'a>
        = &'a taffy::Style
    where
        Self: 'a;

    fn get_oof_item_style(&self, node: taffy::NodeId) -> Self::OofItemStyle<'_> {
        self.style(node)
    }

    fn clear_hoisted_children(&mut self, node: taffy::NodeId) {
        if let Some(list) = self.engine.taffy.hoisted.get_mut(from_taffy(node)) {
            list.clear();
        }
    }

    fn add_hoisted_children(&mut self, node: taffy::NodeId, hoisted: &[taffy::NodeId]) {
        let id = from_taffy(node);
        match self.engine.taffy.hoisted.get_mut(id) {
            Some(list) => list.extend_from_slice(hoisted),
            None => self.engine.taffy.hoisted.insert(id, hoisted.to_vec()),
        }
    }
}

impl LayoutEngine {
    /// The units of the last layout (viewport and root font size): what
    /// lengths resolved after layout, such as transforms, refer to.
    pub(crate) fn layout_units(&self) -> UnitContext {
        self.taffy.units.unwrap_or_default()
    }
}

/// Evaluates a calc handle from a taffy style. Out of line and cold: taffy
/// inlines its length resolution everywhere, and each site should carry a
/// call, not the evaluator, since most layouts have no calc at all.
#[cold]
#[inline(never)]
fn eval_calc(val: taffy::CalcHandle, basis: f32, units: Option<&UnitContext>) -> f32 {
    // SAFETY: every calc handle in a style is the pointer of a program that
    // `TaffyState::calcs` holds for as long as that style exists.
    let program = unsafe { &*val.ptr().cast::<CalcProgram>() };
    program.eval(basis, &units.copied().unwrap_or_default())
}

/// Builds taffy lengths for one node's style, against the layout's units.
/// A calc goes to taffy as a pointer to its program, which `calcs` keeps
/// alive for as long as the style lives (see `TaffyState::calcs`).
struct StyleBuilder<'a> {
    units: &'a UnitContext,
    calcs: &'a mut Vec<Arc<CalcProgram>>,
}

/// A rare length as taffy takes it: viewport and `rem` units are pixels by now.
enum TaffyLength {
    Px(f32),
    Calc(taffy::CalcHandle),
}

impl StyleBuilder<'_> {
    /// The rare lengths: a calc, or a viewport or `rem` length. Out of line,
    /// so that the per-length fast paths below stay small.
    #[cold]
    #[inline(never)]
    fn slow_length(&mut self, l: &Length) -> TaffyLength {
        // Only a calc that holds a percentage needs its basis: taffy resolves
        // a calc handle to `auto` while the basis is unknown, so anything else
        // is resolved now, like the plain viewport and `rem` lengths. Unit
        // changes rebuild every style (`units_changed`), which keeps it fresh.
        match l.calc().filter(|calc| calc.program().is_relative()) {
            Some(calc) => {
                let program = calc.program();
                self.calcs.push(program.clone());
                TaffyLength::Calc(taffy::CalcHandle::from_ptr(Arc::as_ptr(program).cast()))
            }
            None => TaffyLength::Px(l.resolve(f32::NAN, self.units)),
        }
    }

    // Each converter below dispatches once, on the tag: they run for every
    // length of every node.

    /// A length where `auto` has a meaning (margins, offsets, max sizes).
    #[inline(always)]
    fn length_auto(&mut self, l: &Length) -> taffy::LengthPercentageAuto {
        match l.tag() {
            TAG_PX => length(l.value()),
            TAG_PERCENT => percent(l.value()),
            TAG_AUTO => auto(),
            _ => match self.slow_length(l) {
                TaffyLength::Px(px) => length(px),
                TaffyLength::Calc(h) => taffy::LengthPercentageAuto::calc(h),
            },
        }
    }

    /// A length where `auto` counts as zero (padding, border, gaps).
    #[inline(always)]
    fn length_zero(&mut self, l: &Length) -> taffy::LengthPercentage {
        match l.tag() {
            TAG_PX => length(l.value()),
            TAG_PERCENT => percent(l.value()),
            TAG_AUTO => length(0.0),
            _ => match self.slow_length(l) {
                TaffyLength::Px(px) => length(px),
                TaffyLength::Calc(h) => taffy::LengthPercentage::calc(h),
            },
        }
    }

    /// A width, height or flex basis.
    #[inline(always)]
    fn dimension(&mut self, l: &Length) -> taffy::Dimension {
        match l.tag() {
            TAG_PX => length(l.value()),
            TAG_PERCENT => percent(l.value()),
            TAG_AUTO => auto(),
            _ => match self.slow_length(l) {
                TaffyLength::Px(px) => length(px),
                TaffyLength::Calc(h) => taffy::Dimension::calc(h),
            },
        }
    }

    /// A width or height. The root's percentages refer to the viewport.
    #[inline(always)]
    fn size(
        &mut self,
        size: &Size,
        viewport: f32,
        is_root: bool,
        is_abs: bool,
    ) -> taffy::Dimension {
        let l = size.raw();
        match l.tag() {
            TAG_FIT | TAG_AUTO => auto(),
            TAG_FILL if is_root => length(viewport),
            TAG_FILL if is_abs => percent(1.0),
            TAG_FILL => auto(),
            _ if is_root => length(l.resolve(viewport, self.units)),
            _ => self.dimension(l),
        }
    }

    /// A minimum size: `auto` counts as zero. An explicit minimum also turns
    /// off CSS's automatic minimum size, which the engine does not have.
    #[inline(always)]
    fn min_length(&mut self, l: &Length) -> taffy::LengthPercentageAuto {
        match l.tag() {
            TAG_AUTO => length(0.0),
            _ => self.length_auto(l),
        }
    }

    #[inline(always)]
    fn edges(&mut self, e: &LengthEdges) -> taffy::Rect<taffy::LengthPercentage> {
        taffy::Rect {
            left: self.length_zero(&e.left),
            right: self.length_zero(&e.right),
            top: self.length_zero(&e.top),
            bottom: self.length_zero(&e.bottom),
        }
    }

    #[inline(always)]
    fn edges_auto(&mut self, e: &LengthEdges) -> taffy::Rect<taffy::LengthPercentageAuto> {
        taffy::Rect {
            left: self.length_auto(&e.left),
            right: self.length_auto(&e.right),
            top: self.length_auto(&e.top),
            bottom: self.length_auto(&e.bottom),
        }
    }
}

fn pixel_edges(r: taffy::Rect<f32>) -> Edges {
    Edges {
        top: r.top,
        bottom: r.bottom,
        left: r.left,
        right: r.right,
    }
}

fn align_items(a: AlignItems, flex: bool) -> taffy::AlignItems {
    match a {
        AlignItems::Start if flex => taffy::AlignItems::FLEX_START,
        AlignItems::Start => taffy::AlignItems::START,
        AlignItems::End if flex => taffy::AlignItems::FLEX_END,
        AlignItems::End => taffy::AlignItems::END,
        AlignItems::Center => taffy::AlignItems::CENTER,
        AlignItems::Stretch => taffy::AlignItems::STRETCH,
    }
}

fn align_self(a: AlignSelf, flex: bool) -> Option<taffy::AlignSelf> {
    let items = match a {
        AlignSelf::Auto => return None,
        AlignSelf::Start => AlignItems::Start,
        AlignSelf::Center => AlignItems::Center,
        AlignSelf::End => AlignItems::End,
        AlignSelf::Stretch => AlignItems::Stretch,
    };
    Some(align_items(items, flex))
}

fn justify_content(j: JustifyContent, flex: bool) -> taffy::JustifyContent {
    match j {
        JustifyContent::Start if flex => taffy::JustifyContent::FLEX_START,
        JustifyContent::Start => taffy::JustifyContent::START,
        JustifyContent::End if flex => taffy::JustifyContent::FLEX_END,
        JustifyContent::End => taffy::JustifyContent::END,
        JustifyContent::Center => taffy::JustifyContent::CENTER,
        JustifyContent::SpaceBetween => taffy::JustifyContent::SPACE_BETWEEN,
        JustifyContent::SpaceAround => taffy::JustifyContent::SPACE_AROUND,
        JustifyContent::SpaceEvenly => taffy::JustifyContent::SPACE_EVENLY,
    }
}

fn track(t: GridTrack) -> TrackSizingFunction {
    match t {
        GridTrack::Fixed(px) => length(px.max(0.0)),
        GridTrack::Percent(p) => percent(p),
        GridTrack::Fr(w) => taffy::prelude::fr(w.max(0.0)),
        GridTrack::Auto => TrackSizingFunction::AUTO,
        GridTrack::MinMax(min, max) => TrackSizingFunction {
            min: MinTrackSizingFunction::length(min.max(0.0)),
            max: match max {
                GridTrackMax::Fixed(px) => MaxTrackSizingFunction::length(px.max(min)),
                GridTrackMax::Fr(w) => MaxTrackSizingFunction::fr(w.max(0.0)),
                GridTrackMax::Auto => MaxTrackSizingFunction::AUTO,
            },
        },
    }
}

fn placement(p: GridPlacement) -> taffy::Line<taffy::GridPlacement> {
    let span_count = p.span.max(1);
    match p.start {
        Some(start) => taffy::Line {
            start: line(start as i16 + 1),
            end: span(span_count),
        },
        None => taffy::Line {
            start: taffy::GridPlacement::Auto,
            end: span(span_count),
        },
    }
}

/// Converts a node's constraints to a taffy style.
///
/// `Fill` depends on the parent: along a flex container's main axis it grows
/// from a zero basis, across it (and in a grid area) it stretches, and on the
/// root it takes the viewport size.
/// The calc programs the style points to are pushed to `calcs`, which must
/// keep them alive for as long as the style lives.
fn build_style(
    engine: &LayoutEngine,
    node: NodeId,
    units: &UnitContext,
    calcs: &mut Vec<Arc<CalcProgram>>,
) -> taffy::Style {
    // Built only for a node without constraints: dropping one is not free.
    let default_cons;
    let cons = match engine.constraints.get(node) {
        Some(c) => c,
        None => {
            default_cons = Constraints::default();
            &default_cons
        }
    };
    let parent_cons = engine.parent(node).and_then(|p| engine.constraints.get(p));
    let is_root = engine.root == Some(node);
    let is_abs = matches!(cons.positioning, PositionStrategy::Absolute { .. });
    let flex = cons.layout_mode == LayoutMode::Flex;

    let mut b = StyleBuilder { units, calcs };
    let size = taffy::Size {
        width: b.size(&cons.width, units.viewport_width, is_root, is_abs),
        height: b.size(&cons.height, units.viewport_height, is_root, is_abs),
    };

    let overflow = match cons.overflow {
        Overflow::Visible => taffy::Overflow::Visible,
        Overflow::Hidden => taffy::Overflow::Hidden,
        Overflow::Scroll | Overflow::Auto => taffy::Overflow::Scroll,
    };

    let mut style = taffy::Style {
        display: match cons.layout_mode {
            LayoutMode::Flex => Display::Flex,
            LayoutMode::Grid => Display::Grid,
            LayoutMode::None => Display::None,
        },
        box_sizing: BoxSizing::BorderBox,
        overflow: Point {
            x: overflow,
            y: overflow,
        },
        scrollbar_width: 0.0,
        // Absolute children are placed against their parent, so every node is a
        // containing block.
        position: if is_abs {
            Position::Absolute
        } else {
            Position::Relative
        },
        size,
        // An explicit minimum (0 by default) turns off CSS's automatic minimum
        // size, which the built-in engine does not have.
        min_size: taffy::Size {
            width: b.min_length(&cons.min_width),
            height: b.min_length(&cons.min_height),
        },
        max_size: taffy::Size {
            width: b.length_auto(&cons.max_width),
            height: b.length_auto(&cons.max_height),
        },
        aspect_ratio: (cons.aspect_ratio > 0.0).then_some(cons.aspect_ratio),
        padding: b.edges(&cons.padding),
        border: b.edges(&cons.border),
        margin: b.edges_auto(&cons.margin),
        gap: taffy::Size {
            width: b.length_zero(&cons.column_gap),
            height: b.length_zero(&cons.row_gap),
        },
        flex_direction: match cons.flex_direction {
            FlexDirection::Row => taffy::FlexDirection::Row,
            FlexDirection::Column => taffy::FlexDirection::Column,
            FlexDirection::RowReverse => taffy::FlexDirection::RowReverse,
            FlexDirection::ColumnReverse => taffy::FlexDirection::ColumnReverse,
        },
        flex_wrap: match cons.flex_wrap {
            FlexWrap::NoWrap => taffy::FlexWrap::NoWrap,
            FlexWrap::Wrap => taffy::FlexWrap::Wrap,
            FlexWrap::WrapReverse => taffy::FlexWrap::WrapReverse,
        },
        justify_content: justify_content(cons.justify_content, flex),
        align_items: align_items(cons.align_items, flex),
        justify_items: align_items(cons.justify_items, false),
        // Wrapped flex lines are packed at the start, as in the built-in engine.
        align_content: if flex {
            taffy::AlignContent::FLEX_START
        } else {
            taffy::AlignContent::NORMAL
        },
        flex_grow: cons.flex_grow,
        flex_shrink: cons.flex_shrink,
        flex_basis: match cons.flex_basis.length() {
            Some(l) => b.dimension(l),
            None => auto(),
        },
        ..Default::default()
    };

    if let PositionStrategy::Absolute {
        top,
        left,
        bottom,
        right,
    } = &cons.positioning
    {
        style.inset = taffy::Rect {
            left: b.length_auto(left),
            right: b.length_auto(right),
            top: b.length_auto(top),
            bottom: b.length_auto(bottom),
        };
    }

    // Alignment of this node inside its parent, read in the parent's mode.
    let parent_flex = parent_cons.is_none_or(|p| p.layout_mode == LayoutMode::Flex);
    style.align_self = align_self(cons.align_self, parent_flex);
    style.justify_self = align_self(cons.justify_self, false);

    if !is_root
        && !is_abs
        && let Some(parent) = parent_cons
    {
        match parent.layout_mode {
            LayoutMode::Flex => {
                let parent_row = is_row(parent.flex_direction);
                let (main, cross) = if parent_row {
                    (&cons.width, &cons.height)
                } else {
                    (&cons.height, &cons.width)
                };
                if *main == Size::Fill {
                    if cons.flex_grow <= 0.0 {
                        style.flex_grow = 1.0;
                    }
                    if cons.flex_basis == Size::Fit {
                        style.flex_basis = length(0.0);
                    }
                }
                if *cross == Size::Fill {
                    style.align_self = Some(taffy::AlignSelf::STRETCH);
                }
            }
            LayoutMode::Grid => {
                if cons.width == Size::Fill {
                    style.justify_self = Some(taffy::AlignSelf::STRETCH);
                }
                if cons.height == Size::Fill {
                    style.align_self = Some(taffy::AlignSelf::STRETCH);
                }
            }
            LayoutMode::None => {}
        }
    }

    if cons.layout_mode == LayoutMode::Grid
        && let Some(template) = engine.grids.get(node)
    {
        style.grid_template_columns = template
            .columns
            .iter()
            .map(|&t| GridTemplateComponent::Single(track(t)))
            .collect();
        style.grid_template_rows = template
            .rows
            .iter()
            .map(|&t| GridTemplateComponent::Single(track(t)))
            .collect();
        style.grid_auto_columns = vec![track(template.auto_columns)];
        style.grid_auto_rows = vec![track(template.auto_rows)];
    }
    style.grid_auto_flow = match cons.grid_auto_flow {
        GridAutoFlow::Row => taffy::GridAutoFlow::Row,
        GridAutoFlow::Column => taffy::GridAutoFlow::Column,
    };
    style.grid_column = placement(cons.grid_column);
    style.grid_row = placement(cons.grid_row);

    style
}

impl TaffyState {
    /// Whether the last layout used other units: every style must be rebuilt.
    pub(crate) fn units_changed(&self, units: &UnitContext) -> bool {
        self.units.as_ref() != Some(units)
    }
}

impl LayoutEngine {
    /// Replaces the built-in sizing and positioning passes: lays the tree out
    /// with taffy and writes each node's `Computed` position and size.
    ///
    /// Leaves every node marked dirty, so the content-bounds pass covers the
    /// whole tree.
    ///
    /// `changed` is the number of nodes at the start of `dirties` that were
    /// marked dirty themselves (the rest were marked by dirty propagation), and
    /// `tree_changed` says whether nodes were added, moved or removed.
    pub(crate) fn taffy_layout<F>(
        &mut self,
        units: UnitContext,
        changed: usize,
        tree_changed: bool,
        measure_text: &mut F,
    ) where
        F: FnMut(NodeId, &str, Option<&dyn std::any::Any>, f32, f32) -> TextMetrics,
    {
        let Some(root) = self.root else {
            return;
        };
        let (viewport_width, viewport_height) = (units.viewport_width, units.viewport_height);
        let mut state = std::mem::take(&mut self.taffy);

        // The flat child list only changes with the tree.
        if tree_changed {
            state.child_list.clear();
            for i in 0..self.layout_order.len() {
                let node = self.layout_order[i];
                let start = state.child_list.len() as u32;
                let mut child = self.first_child(node);
                while let Some(c) = child {
                    state.child_list.push(to_taffy(c));
                    child = self.next_sibling(c);
                }
                let len = state.child_list.len() as u32 - start;
                state.child_ranges.insert(node, (start, len));
            }
        }

        // Styles: a node's style depends on its own constraints and its parent's
        // (for `Fill`), and on the units (viewport and root font size). A node whose style
        // changes needs its cache cleared, along with its ancestors'.
        state.cleared.clear();
        // One buffer for every node's calc programs: most nodes have none.
        let mut calcs = Vec::new();
        let mut restyle = |engine: &LayoutEngine, state: &mut TaffyState, node: NodeId| {
            calcs.clear();
            let style = build_style(engine, node, &units, &mut calcs);
            if state.styles.get(node) != Some(&style) {
                state.styles.insert(node, style);
                // Keep the entry absent for a node without calcs.
                if !calcs.is_empty() {
                    state.calcs.insert(node, calcs.clone());
                } else if state.calcs.has(node) {
                    state.calcs.remove(node);
                }
                clear_up(engine, state, node);
            }
        };
        // A text's size can depend on the units too (a font size in `rem` or
        // `vw`), which its style does not show: measure every text again,
        // past both its own cache and taffy's.
        if state.units.is_some_and(|u| u != units) {
            for text in self.texts.values_mut() {
                text.cache = None;
            }
            for i in 0..self.texts.len() {
                clear_up(self, &mut state, self.texts.dense()[i]);
            }
        }
        if tree_changed || state.units != Some(units) {
            // Every node gets a style and a cache: room for all of them at
            // once, rather than regrowing (and copying) along the way.
            let count = self.layout_order.len();
            state.styles.reserve_total(count);
            state.caches.reserve_total(count);
            for i in 0..count {
                let node = self.layout_order[i];
                if !state.caches.has(node) {
                    state.caches.insert(node, Cache::new());
                }
                restyle(self, &mut state, node);
            }
        } else {
            for i in 0..changed {
                let node = self.dirties.dense()[i];
                restyle(self, &mut state, node);
                let mut child = self.first_child(node);
                while let Some(c) = child {
                    restyle(self, &mut state, c);
                    child = self.next_sibling(c);
                }
            }
        }
        state.units = Some(units);

        // A node marked dirty may have changed in ways its style does not show
        // (its text, for one): clear it and its ancestors too. Its descendants
        // keep their caches: their results depend only on their own inputs.
        for i in 0..changed {
            clear_up(self, &mut state, self.dirties.dense()[i]);
        }
        self.taffy = state;

        // A `Fit` root is sized to its content, so it gets no width or height to fill.
        let root_cons = self.constraints.get(root);
        let available = |size: Option<&Size>, viewport: f32| match size.map(Size::kind) {
            Some(SizeKind::Fit) | None => AvailableSpace::MaxContent,
            _ => AvailableSpace::Definite(viewport),
        };
        let available = taffy::Size {
            width: available(root_cons.map(|c| &c.width), viewport_width),
            height: available(root_cons.map(|c| &c.height), viewport_height),
        };
        let mut view = TaffyView {
            engine: self,
            measure_text,
        };
        compute_root_layout(&mut view, to_taffy(root), available);

        // Taffy places each node relative to its parent: make the positions
        // absolute, accounting for the parent's scroll offset.
        for i in 0..self.layout_order.len() {
            let node = self.layout_order[i];
            let layout = self.taffy.layouts.get(node).copied().unwrap_or_default();
            let (base_x, base_y) = match self.parent(node) {
                Some(parent) => {
                    let p = self.computed.get(parent).copied().unwrap_or_default();
                    let scroll = self
                        .constraints
                        .get(parent)
                        .map_or(Vector2 { x: 0.0, y: 0.0 }, |c| c.scroll);
                    (
                        p.x - self.applied_scroll(scroll.x.max(0.0)),
                        p.y - self.applied_scroll(scroll.y.max(0.0)),
                    )
                }
                None => (0.0, 0.0),
            };
            let comp = Computed {
                x: base_x + layout.location.x,
                y: base_y + layout.location.y,
                w: layout.size.width,
                h: layout.size.height,
                content_w: layout.size.width,
                content_h: layout.size.height,
                padding: pixel_edges(layout.padding),
                border: pixel_edges(layout.border),
                margin: pixel_edges(layout.margin),
            };
            self.computed.insert(node, comp);
            self.dirties.insert(node, ());
        }
    }
}
