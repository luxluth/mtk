use super::engine::LayoutEngine;
use super::sparse_set::NodeId;
use super::types::{
    AlignItems, AlignSelf, Computed, Constraints, FlexDirection, FlexWrap, JustifyContent,
    Overflow, PositionStrategy, Size, TextMetrics,
};

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct FlexItemScratch {
    pub node: NodeId,
    pub basis: f32,
    pub min_size: f32,
    pub max_size: f32,
    pub flex_grow: f32,
    pub flex_shrink: f32,
    pub target_size: f32,
    pub frozen: bool,
}

#[inline]
pub(crate) fn is_row(dir: FlexDirection) -> bool {
    matches!(dir, FlexDirection::Row | FlexDirection::RowReverse)
}

#[inline]
pub(crate) fn is_reverse(dir: FlexDirection) -> bool {
    matches!(
        dir,
        FlexDirection::RowReverse | FlexDirection::ColumnReverse
    )
}

#[inline]
fn main_and_cross_gap(cons: &Constraints, is_row_dir: bool) -> (f32, f32) {
    if is_row_dir {
        (cons.column_gap, cons.row_gap)
    } else {
        (cons.row_gap, cons.column_gap)
    }
}

#[inline]
pub(crate) fn effective_align(align_self: AlignSelf, align_items: AlignItems) -> AlignItems {
    match align_self {
        AlignSelf::Start => AlignItems::Start,
        AlignSelf::Center => AlignItems::Center,
        AlignSelf::End => AlignItems::End,
        AlignSelf::Stretch => AlignItems::Stretch,
        AlignSelf::Auto => align_items,
    }
}

#[inline]
pub(crate) fn justify_offsets(
    justify: JustifyContent,
    remaining_main: f32,
    item_count: usize,
    gap: f32,
) -> (f32, f32) {
    let mut start_offset = 0.0;
    let mut space_between = gap;

    match justify {
        JustifyContent::Center => start_offset = remaining_main / 2.0,
        JustifyContent::End => start_offset = remaining_main,
        JustifyContent::SpaceBetween => {
            if item_count > 1 {
                space_between = remaining_main / (item_count - 1) as f32 + gap;
            }
        }
        JustifyContent::SpaceAround => {
            if item_count > 0 {
                space_between = remaining_main / item_count as f32 + gap;
                start_offset = (space_between - gap) / 2.0;
            }
        }
        JustifyContent::SpaceEvenly => {
            if item_count > 0 {
                space_between = remaining_main / (item_count + 1) as f32 + gap;
                start_offset = space_between - gap;
            }
        }
        JustifyContent::Start => {}
    }

    (start_offset, space_between)
}

#[inline]
pub(crate) fn place_absolute_child(
    c_comp: &mut Computed,
    parent_comp: Computed,
    base_x: f32,
    base_y: f32,
    positioning: PositionStrategy,
) {
    let PositionStrategy::Absolute {
        top,
        left,
        bottom,
        right,
    } = positioning
    else {
        return;
    };
    let mut abs_x = base_x;
    let mut abs_y = base_y;
    if left.is_finite() {
        abs_x = base_x + left;
    } else if right.is_finite() {
        abs_x = base_x + parent_comp.w - c_comp.w - right;
    }
    if top.is_finite() {
        abs_y = base_y + top;
    } else if bottom.is_finite() {
        abs_y = base_y + parent_comp.h - c_comp.h - bottom;
    }
    c_comp.x = abs_x;
    c_comp.y = abs_y;
}

fn get_flex_basis(cons: &Constraints, comp: &Computed, is_row_dir: bool, inner_main: f32) -> f32 {
    if let Size::Percent(p) = cons.flex_basis {
        inner_main * p
    } else if let Size::Fixed(px) = cons.flex_basis {
        px as f32
    } else if is_row_dir && let Size::Percent(p) = cons.width {
        inner_main * p
    } else if !is_row_dir && let Size::Percent(p) = cons.height {
        inner_main * p
    } else if is_row_dir && let Size::Fixed(px) = cons.width {
        px as f32
    } else if !is_row_dir && let Size::Fixed(px) = cons.height {
        px as f32
    } else {
        let is_main_fill = if is_row_dir {
            cons.width == Size::Fill
        } else {
            cons.height == Size::Fill
        };
        if cons.flex_grow > 0.0 || is_main_fill {
            return 0.0;
        }
        if cons.aspect_ratio > 0.0 {
            if is_row_dir && comp.w == 0.0 && comp.h > 0.0 {
                return comp.h * cons.aspect_ratio;
            } else if !is_row_dir && comp.h == 0.0 && comp.w > 0.0 {
                return comp.w / cons.aspect_ratio;
            }
        }
        if is_row_dir { comp.w } else { comp.h }
    }
}

/// Computes the intrinsic `(width, height)` of a flex container excluding its padding/border.
pub(crate) fn compute_fit_size(
    engine: &LayoutEngine,
    node: NodeId,
    cons: &Constraints,
    comp_w: f32,
    comp_h: f32,
) -> (f32, f32) {
    let is_row_dir = is_row(cons.flex_direction);
    let (main_gap, cross_gap) = main_and_cross_gap(cons, is_row_dir);
    let is_wrapping = matches!(cons.flex_wrap, FlexWrap::Wrap | FlexWrap::WrapReverse);

    if !is_wrapping {
        let mut sum_main = 0.0;
        let mut max_cross = 0.0f32;
        let mut child_count = 0;

        let mut curr = engine.first_child(node);
        while let Some(child) = curr {
            let is_abs = engine
                .constraints
                .get(child)
                .is_some_and(|c| matches!(c.positioning, PositionStrategy::Absolute { .. }));
            if !is_abs && let Some(c_comp) = engine.computed.get(child) {
                child_count += 1;
                if is_row_dir {
                    sum_main += c_comp.w;
                    max_cross = max_cross.max(c_comp.h);
                } else {
                    sum_main += c_comp.h;
                    max_cross = max_cross.max(c_comp.w);
                }
            }
            curr = engine.next_sibling(child);
        }

        if child_count > 1 {
            sum_main += main_gap * (child_count - 1) as f32;
        }

        if is_row_dir {
            (sum_main, max_cross)
        } else {
            (max_cross, sum_main)
        }
    } else {
        let off_w = cons.padding.left + cons.border.left + cons.padding.right + cons.border.right;
        let off_h = cons.padding.top + cons.border.top + cons.padding.bottom + cons.border.bottom;
        let mut max_line_main = if is_row_dir {
            comp_w - off_w
        } else {
            comp_h - off_h
        };
        if max_line_main <= 0.0 {
            max_line_main = f32::INFINITY;
        }

        let mut cur_line_main = 0.0;
        let mut cur_line_cross = 0.0f32;
        let mut cur_line_count = 0;
        let mut total_cross = 0.0;
        let mut max_main_used = 0.0f32;
        let mut line_count = 0;

        let mut curr = engine.first_child(node);
        while let Some(child) = curr {
            let is_abs = engine
                .constraints
                .get(child)
                .is_some_and(|c| matches!(c.positioning, PositionStrategy::Absolute { .. }));
            if !is_abs && let Some(c_comp) = engine.computed.get(child) {
                let child_main = if is_row_dir { c_comp.w } else { c_comp.h };
                let child_cross = if is_row_dir { c_comp.h } else { c_comp.w };
                let needed = child_main + if cur_line_count > 0 { main_gap } else { 0.0 };

                if cur_line_count > 0 && cur_line_main + needed > max_line_main {
                    total_cross += cur_line_cross;
                    line_count += 1;
                    max_main_used = max_main_used.max(cur_line_main);
                    cur_line_main = child_main;
                    cur_line_cross = child_cross;
                    cur_line_count = 1;
                } else {
                    cur_line_main += needed;
                    cur_line_cross = cur_line_cross.max(child_cross);
                    cur_line_count += 1;
                }
            }
            curr = engine.next_sibling(child);
        }

        if cur_line_count > 0 {
            total_cross += cur_line_cross;
            line_count += 1;
            max_main_used = max_main_used.max(cur_line_main);
        }

        if line_count > 1 {
            total_cross += cross_gap * (line_count - 1) as f32;
        }

        if is_row_dir {
            (max_main_used, total_cross)
        } else {
            (total_cross, max_main_used)
        }
    }
}

/// Pass 4: Resolves cross-axis sizes, flex grow/shrink distribution, and post-flex text remeasurement.
pub(crate) fn distribute_space<F>(
    engine: &mut LayoutEngine,
    node: NodeId,
    cons: &Constraints,
    comp: Computed,
    measure_text: &mut F,
) where
    F: FnMut(NodeId, &str, Option<&dyn std::any::Any>, f32, f32) -> TextMetrics,
{
    let off_w = cons.padding.left + cons.border.left + cons.padding.right + cons.border.right;
    let off_h = cons.padding.top + cons.border.top + cons.padding.bottom + cons.border.bottom;
    let mut inner_w = (comp.w - off_w).max(0.0);
    let mut inner_h = (comp.h - off_h).max(0.0);

    let is_row_dir = is_row(cons.flex_direction);
    let (main_gap, cross_gap) = main_and_cross_gap(cons, is_row_dir);
    let mut available_main = if is_row_dir { inner_w } else { inner_h };

    // A) Pre-resolve cross-axis dimensions & main percentages
    let mut curr = engine.first_child(node);
    while let Some(child) = curr {
        let c_cons_opt = engine.constraints.get(child).cloned();
        if let Some(c_cons) = c_cons_opt {
            let is_abs = matches!(c_cons.positioning, PositionStrategy::Absolute { .. });
            if !is_abs {
                let eff_align = effective_align(c_cons.align_self, cons.align_items);

                let mut modified = false;
                if let Some(c_comp) = engine.computed.get_mut(child) {
                    if !is_row_dir {
                        if c_cons.width == Size::Fill || eff_align == AlignItems::Stretch {
                            if !matches!(c_cons.width, Size::Fixed(_)) {
                                c_comp.w = inner_w;
                                modified = true;
                            }
                        } else if let Size::Percent(p) = c_cons.width {
                            c_comp.w = inner_w * p;
                            modified = true;
                        }

                        if let Size::Percent(p) = c_cons.height {
                            c_comp.h = inner_h * p;
                            modified = true;
                        }
                    } else {
                        if c_cons.height == Size::Fill || eff_align == AlignItems::Stretch {
                            if !matches!(c_cons.height, Size::Fixed(_)) {
                                c_comp.h = inner_h;
                                modified = true;
                            }
                        } else if let Size::Percent(p) = c_cons.height {
                            c_comp.h = inner_h * p;
                            modified = true;
                        }

                        if let Size::Percent(p) = c_cons.width {
                            c_comp.w = inner_w * p;
                            modified = true;
                        }
                    }

                    if modified || c_cons.aspect_ratio > 0.0 {
                        LayoutEngine::clamp_min_max(c_comp, &c_cons);
                        LayoutEngine::apply_aspect_ratio(c_comp, &c_cons);
                    }
                }

                // Re-measure wrapped text with resolved available width
                if engine.texts.has(child) {
                    let c_comp_copied = engine.computed.get(child).copied().unwrap_or_default();
                    let c_off_w = c_cons.padding.left
                        + c_cons.border.left
                        + c_cons.padding.right
                        + c_cons.border.right;
                    let c_off_h = c_cons.padding.top
                        + c_cons.border.top
                        + c_cons.padding.bottom
                        + c_cons.border.bottom;
                    let c_avail_w = if c_cons.width == Size::Fit {
                        f32::INFINITY
                    } else if c_comp_copied.w > c_off_w {
                        c_comp_copied.w - c_off_w
                    } else {
                        f32::INFINITY
                    };
                    let c_avail_h = if c_comp_copied.h > c_off_h {
                        c_comp_copied.h - c_off_h
                    } else {
                        f32::INFINITY
                    };

                    let text_metrics = LayoutEngine::measure_text_cached(
                        &mut engine.texts,
                        child,
                        c_avail_w,
                        c_avail_h,
                        measure_text,
                    );

                    let needed_w = text_metrics.width + c_off_w;
                    let needed_h = text_metrics.height + c_off_h;

                    if let Some(c_comp) = engine.computed.get_mut(child) {
                        if c_cons.width == Size::Fit {
                            c_comp.w = needed_w;
                        }
                        if c_cons.height == Size::Fit || needed_h > c_comp.h {
                            c_comp.h = needed_h;
                        }
                        LayoutEngine::clamp_min_max(c_comp, &c_cons);
                    }
                }
            }
        }
        curr = engine.next_sibling(child);
    }

    // Update Size::Fit dimensions if any child expanded during remeasurement
    if cons.height == Size::Fit && !matches!(cons.overflow, Overflow::Scroll | Overflow::Hidden) {
        let mut fit_h = 0.0;
        let mut in_flow_items = 0;
        let mut max_cross_h = 0.0f32;

        let mut curr_ch = engine.first_child(node);
        while let Some(ch) = curr_ch {
            let is_ch_abs = engine
                .constraints
                .get(ch)
                .is_some_and(|c| matches!(c.positioning, PositionStrategy::Absolute { .. }));
            if !is_ch_abs && let Some(ch_comp) = engine.computed.get(ch) {
                in_flow_items += 1;
                if is_row_dir {
                    max_cross_h = max_cross_h.max(ch_comp.h);
                } else {
                    fit_h += ch_comp.h;
                }
            }
            curr_ch = engine.next_sibling(ch);
        }

        if !is_row_dir && in_flow_items > 1 {
            fit_h += main_gap * (in_flow_items - 1) as f32;
        }
        let needed_parent_h = if is_row_dir { max_cross_h } else { fit_h } + off_h;

        if needed_parent_h > comp.h {
            if let Some(comp_mut) = engine.computed.get_mut(node) {
                comp_mut.h = needed_parent_h;
                LayoutEngine::clamp_min_max(comp_mut, cons);
                inner_h = (comp_mut.h - off_h).max(0.0);
                if !is_row_dir {
                    available_main = inner_h;
                }
            }
            engine.bubble_up_fit_size(node);
        }
    }

    if cons.width == Size::Fit && !matches!(cons.overflow, Overflow::Scroll | Overflow::Hidden) {
        let mut fit_w = 0.0;
        let mut in_flow_items = 0;
        let mut max_cross_w = 0.0f32;

        let mut curr_ch = engine.first_child(node);
        while let Some(ch) = curr_ch {
            let is_ch_abs = engine
                .constraints
                .get(ch)
                .is_some_and(|c| matches!(c.positioning, PositionStrategy::Absolute { .. }));
            if !is_ch_abs && let Some(ch_comp) = engine.computed.get(ch) {
                in_flow_items += 1;
                if is_row_dir {
                    fit_w += ch_comp.w;
                } else {
                    max_cross_w = max_cross_w.max(ch_comp.w);
                }
            }
            curr_ch = engine.next_sibling(ch);
        }

        if is_row_dir && in_flow_items > 1 {
            fit_w += main_gap * (in_flow_items - 1) as f32;
        }
        let needed_parent_w = if is_row_dir { fit_w } else { max_cross_w } + off_w;

        if needed_parent_w > comp.w {
            if let Some(comp_mut) = engine.computed.get_mut(node) {
                comp_mut.w = needed_parent_w;
                LayoutEngine::clamp_min_max(comp_mut, cons);
                inner_w = (comp_mut.w - off_w).max(0.0);
                if is_row_dir {
                    available_main = inner_w;
                }
            }
            engine.bubble_up_fit_size(node);
        }
    }

    // B) Collect in-flow flex items into scratch_flex_items
    engine.scratch_flex_items.clear();
    let mut total_basis = 0.0;
    let mut in_flow_count = 0;

    let mut curr = engine.first_child(node);
    while let Some(child) = curr {
        if let (Some(c_cons), Some(c_comp)) =
            (engine.constraints.get(child), engine.computed.get(child))
            && !matches!(c_cons.positioning, PositionStrategy::Absolute { .. })
        {
            in_flow_count += 1;
            let basis = get_flex_basis(c_cons, c_comp, is_row_dir, available_main);
            total_basis += basis;

            let is_main_fill = if is_row_dir {
                c_cons.width == Size::Fill
            } else {
                c_cons.height == Size::Fill
            };
            let grow = if c_cons.flex_grow > 0.0 {
                c_cons.flex_grow
            } else if is_main_fill {
                1.0
            } else {
                0.0
            };
            let shrink = c_cons.flex_shrink;
            let (min_size, max_size) = if is_row_dir {
                (c_cons.min_width, c_cons.max_width)
            } else {
                (c_cons.min_height, c_cons.max_height)
            };

            engine.scratch_flex_items.push(FlexItemScratch {
                node: child,
                basis,
                min_size,
                max_size,
                flex_grow: grow,
                flex_shrink: shrink,
                target_size: basis,
                frozen: false,
            });
        }
        curr = engine.next_sibling(child);
    }

    if in_flow_count > 1 {
        total_basis += main_gap * (in_flow_count - 1) as f32;
    }

    let initial_free_space = available_main - total_basis;

    if initial_free_space > 0.0 {
        // C1) W3C Multi-Iteration Flex Grow (Freeze-and-Loop)
        for item in &mut engine.scratch_flex_items {
            if item.flex_grow <= 0.0 {
                item.frozen = true;
            }
        }

        loop {
            let mut used_space = if in_flow_count > 1 {
                main_gap * (in_flow_count - 1) as f32
            } else {
                0.0
            };
            let mut unfrozen_grow_sum = 0.0;
            let mut has_unfrozen = false;

            for item in &engine.scratch_flex_items {
                if item.frozen {
                    used_space += item.target_size;
                } else {
                    used_space += item.basis;
                    unfrozen_grow_sum += item.flex_grow;
                    has_unfrozen = true;
                }
            }

            let remaining_free_space = available_main - used_space;

            if !has_unfrozen || unfrozen_grow_sum <= 0.0 || remaining_free_space <= 0.0 {
                break;
            }

            let mut violation_occurred = false;

            for item in &mut engine.scratch_flex_items {
                if item.frozen {
                    continue;
                }

                let share = (item.flex_grow / unfrozen_grow_sum) * remaining_free_space;
                let tentative_size = item.basis + share;

                if tentative_size > item.max_size {
                    item.target_size = item.max_size;
                    item.frozen = true;
                    violation_occurred = true;
                } else if tentative_size < item.min_size {
                    item.target_size = item.min_size;
                    item.frozen = true;
                    violation_occurred = true;
                } else {
                    item.target_size = tentative_size;
                }
            }

            if !violation_occurred {
                for item in &mut engine.scratch_flex_items {
                    item.frozen = true;
                }
                break;
            }
        }

        for item in &engine.scratch_flex_items {
            if item.flex_grow > 0.0
                && let Some(c_comp) = engine.computed.get_mut(item.node)
            {
                if is_row_dir {
                    c_comp.w = item.target_size;
                } else {
                    c_comp.h = item.target_size;
                }
                if let Some(c_cons) = engine.constraints.get(item.node) {
                    LayoutEngine::clamp_min_max(c_comp, c_cons);
                    LayoutEngine::apply_aspect_ratio(c_comp, c_cons);
                }
            }
        }
    } else if initial_free_space < 0.0
        && available_main > 0.0
        && !matches!(cons.overflow, Overflow::Scroll | Overflow::Auto)
    {
        // C2) W3C Multi-Iteration Flex Shrink (Freeze-and-Loop)
        for item in &mut engine.scratch_flex_items {
            if item.flex_shrink <= 0.0 || item.basis <= 0.0 {
                item.frozen = true;
            }
        }

        loop {
            let mut used_space = if in_flow_count > 1 {
                main_gap * (in_flow_count - 1) as f32
            } else {
                0.0
            };
            let mut unfrozen_scaled_shrink_sum = 0.0;
            let mut has_unfrozen = false;

            for item in &engine.scratch_flex_items {
                if item.frozen {
                    used_space += item.target_size;
                } else {
                    used_space += item.basis;
                    unfrozen_scaled_shrink_sum += item.flex_shrink * item.basis;
                    has_unfrozen = true;
                }
            }

            let remaining_overflow = used_space - available_main;

            if !has_unfrozen || unfrozen_scaled_shrink_sum <= 0.0 || remaining_overflow <= 0.0 {
                break;
            }

            let mut violation_occurred = false;

            for item in &mut engine.scratch_flex_items {
                if item.frozen {
                    continue;
                }

                let shrink_ratio = (item.flex_shrink * item.basis) / unfrozen_scaled_shrink_sum;
                let shrink_amount = shrink_ratio * remaining_overflow;
                let tentative_size = (item.basis - shrink_amount).max(0.0);

                if tentative_size < item.min_size {
                    item.target_size = item.min_size;
                    item.frozen = true;
                    violation_occurred = true;
                } else if tentative_size > item.max_size {
                    item.target_size = item.max_size;
                    item.frozen = true;
                    violation_occurred = true;
                } else {
                    item.target_size = tentative_size;
                }
            }

            if !violation_occurred {
                for item in &mut engine.scratch_flex_items {
                    item.frozen = true;
                }
                break;
            }
        }

        for item in &engine.scratch_flex_items {
            if item.flex_shrink > 0.0
                && item.basis > 0.0
                && let Some(c_comp) = engine.computed.get_mut(item.node)
            {
                if is_row_dir {
                    c_comp.w = item.target_size;
                } else {
                    c_comp.h = item.target_size;
                }
                if let Some(c_cons) = engine.constraints.get(item.node) {
                    LayoutEngine::clamp_min_max(c_comp, c_cons);
                    LayoutEngine::apply_aspect_ratio(c_comp, c_cons);
                }
            }
        }
    }

    // C3) Post-Flex Cross-Axis Re-measurement (W3C Flexbox Step 9.4)
    let mut any_cross_changed = false;
    if is_row_dir {
        for item in &engine.scratch_flex_items {
            let Some(c_cons) = engine.constraints.get(item.node).cloned() else {
                continue;
            };
            if engine.texts.has(item.node) {
                let c_comp_copied = engine.computed.get(item.node).copied().unwrap_or_default();
                let c_off_w = c_cons.padding.left
                    + c_cons.border.left
                    + c_cons.padding.right
                    + c_cons.border.right;
                let c_off_h = c_cons.padding.top
                    + c_cons.border.top
                    + c_cons.padding.bottom
                    + c_cons.border.bottom;
                let c_avail_w = if c_comp_copied.w > c_off_w {
                    c_comp_copied.w - c_off_w
                } else {
                    f32::INFINITY
                };
                let c_avail_h = if c_comp_copied.h > c_off_h {
                    c_comp_copied.h - c_off_h
                } else {
                    f32::INFINITY
                };

                let text_metrics = LayoutEngine::measure_text_cached(
                    &mut engine.texts,
                    item.node,
                    c_avail_w,
                    c_avail_h,
                    measure_text,
                );

                let needed_h = text_metrics.height + c_off_h;
                if let Some(c_comp) = engine.computed.get_mut(item.node)
                    && (c_cons.height == Size::Fit || needed_h > c_comp.h)
                    && (needed_h - c_comp.h).abs() > 1e-3
                {
                    c_comp.h = needed_h;
                    LayoutEngine::clamp_min_max(c_comp, &c_cons);
                    any_cross_changed = true;
                }
            } else if c_cons.aspect_ratio > 0.0
                && !matches!(c_cons.height, Size::Fixed(_) | Size::Percent(_))
                && let Some(c_comp) = engine.computed.get_mut(item.node)
            {
                let needed_h = c_comp.w / c_cons.aspect_ratio;
                if (needed_h - c_comp.h).abs() > 1e-3 {
                    c_comp.h = needed_h;
                    LayoutEngine::clamp_min_max(c_comp, &c_cons);
                    any_cross_changed = true;
                }
            }
        }

        if any_cross_changed
            && cons.height == Size::Fit
            && !matches!(cons.overflow, Overflow::Scroll | Overflow::Hidden)
        {
            let mut max_cross_h = 0.0f32;
            let mut curr_ch = engine.first_child(node);
            while let Some(ch) = curr_ch {
                let is_ch_abs = engine
                    .constraints
                    .get(ch)
                    .is_some_and(|c| matches!(c.positioning, PositionStrategy::Absolute { .. }));
                if !is_ch_abs && let Some(ch_comp) = engine.computed.get(ch) {
                    max_cross_h = max_cross_h.max(ch_comp.h);
                }
                curr_ch = engine.next_sibling(ch);
            }
            let needed_parent_h = max_cross_h + off_h;
            if (needed_parent_h - comp.h).abs() > 1e-3 {
                if let Some(comp_mut) = engine.computed.get_mut(node) {
                    comp_mut.h = needed_parent_h;
                    LayoutEngine::clamp_min_max(comp_mut, cons);
                }
                engine.bubble_up_fit_size(node);
            }
        }
    } else {
        for item in &engine.scratch_flex_items {
            let Some(c_cons) = engine.constraints.get(item.node).cloned() else {
                continue;
            };
            if c_cons.aspect_ratio > 0.0
                && !matches!(c_cons.width, Size::Fixed(_) | Size::Percent(_))
                && let Some(c_comp) = engine.computed.get_mut(item.node)
            {
                let needed_w = c_comp.h * c_cons.aspect_ratio;
                if (needed_w - c_comp.w).abs() > 1e-3 {
                    c_comp.w = needed_w;
                    LayoutEngine::clamp_min_max(c_comp, &c_cons);
                    any_cross_changed = true;
                }
            }
        }

        if any_cross_changed
            && cons.width == Size::Fit
            && !matches!(cons.overflow, Overflow::Scroll | Overflow::Hidden)
        {
            let mut max_cross_w = 0.0f32;
            let mut curr_ch = engine.first_child(node);
            while let Some(ch) = curr_ch {
                let is_ch_abs = engine
                    .constraints
                    .get(ch)
                    .is_some_and(|c| matches!(c.positioning, PositionStrategy::Absolute { .. }));
                if !is_ch_abs && let Some(ch_comp) = engine.computed.get(ch) {
                    max_cross_w = max_cross_w.max(ch_comp.w);
                }
                curr_ch = engine.next_sibling(ch);
            }
            let needed_parent_w = max_cross_w + off_w;
            if (needed_parent_w - comp.w).abs() > 1e-3 {
                if let Some(comp_mut) = engine.computed.get_mut(node) {
                    comp_mut.w = needed_parent_w;
                    LayoutEngine::clamp_min_max(comp_mut, cons);
                }
                engine.bubble_up_fit_size(node);
            }
        }
    }

    // D) Absolute children percent and fill
    let mut curr = engine.first_child(node);
    while let Some(child) = curr {
        let c_cons_opt = engine.constraints.get(child).cloned();
        if let Some(c_cons) = c_cons_opt
            && matches!(c_cons.positioning, PositionStrategy::Absolute { .. })
            && let Some(c_comp) = engine.computed.get_mut(child)
        {
            match c_cons.width {
                Size::Percent(p) => c_comp.w = inner_w * p,
                Size::Fill => c_comp.w = inner_w,
                _ => {}
            }
            match c_cons.height {
                Size::Percent(p) => c_comp.h = inner_h * p,
                Size::Fill => c_comp.h = inner_h,
                _ => {}
            }
            LayoutEngine::clamp_min_max(c_comp, &c_cons);
            LayoutEngine::apply_aspect_ratio(c_comp, &c_cons);
        }
        curr = engine.next_sibling(child);
    }

    // E) Recompute wrapping container cross dimension
    if matches!(cons.flex_wrap, FlexWrap::Wrap | FlexWrap::WrapReverse)
        && is_row_dir
        && cons.height == Size::Fit
        && inner_w > 0.0
    {
        let mut line_w = 0.0;
        let mut line_max_h = 0.0f32;
        let mut total_wrap_h = 0.0;
        let mut line_items = 0;
        let mut lines = 0;

        let mut curr = engine.first_child(node);
        while let Some(c) = curr {
            let is_abs = engine
                .constraints
                .get(c)
                .is_some_and(|c| matches!(c.positioning, PositionStrategy::Absolute { .. }));
            if !is_abs && let Some(c_comp) = engine.computed.get(c) {
                let needed = c_comp.w + if line_items > 0 { main_gap } else { 0.0 };
                if line_items > 0 && line_w + needed > inner_w {
                    total_wrap_h += line_max_h;
                    lines += 1;
                    line_w = c_comp.w;
                    line_max_h = c_comp.h;
                    line_items = 1;
                } else {
                    line_w += needed;
                    line_max_h = line_max_h.max(c_comp.h);
                    line_items += 1;
                }
            }
            curr = engine.next_sibling(c);
        }

        if line_items > 0 {
            total_wrap_h += line_max_h;
            lines += 1;
        }
        if lines > 1 {
            total_wrap_h += cross_gap * (lines - 1) as f32;
        }

        if let Some(comp_mut) = engine.computed.get_mut(node) {
            let new_h = total_wrap_h + off_h;
            if (new_h - comp_mut.h).abs() > 1e-3 {
                comp_mut.h = new_h;
                LayoutEngine::clamp_min_max(comp_mut, cons);
                engine.bubble_up_fit_size(node);
            }
        }
    }
}

/// Pass 5: Positions in-flow and absolute children within a flex container.
pub(crate) fn align_and_place(
    engine: &mut LayoutEngine,
    node: NodeId,
    cons: &Constraints,
    comp: Computed,
) {
    let off_l = cons.padding.left + cons.border.left;
    let off_t = cons.padding.top + cons.border.top;
    let off_r = cons.padding.right + cons.border.right;
    let off_b = cons.padding.bottom + cons.border.bottom;

    let inner_w = (comp.w - (off_l + off_r)).max(0.0);
    let inner_h = (comp.h - (off_t + off_b)).max(0.0);

    let is_row_dir = is_row(cons.flex_direction);
    let is_rev = is_reverse(cons.flex_direction);
    let (main_gap, cross_gap) = main_and_cross_gap(cons, is_row_dir);

    let inner_main = if is_row_dir { inner_w } else { inner_h };
    let inner_cross = if is_row_dir { inner_h } else { inner_w };

    let base_x = comp.x
        - if cons.scroll.x < 0.0 {
            0.0
        } else {
            cons.scroll.x
        };
    let base_y = comp.y
        - if cons.scroll.y < 0.0 {
            0.0
        } else {
            cons.scroll.y
        };
    let cross_start = if is_row_dir {
        base_y + off_t
    } else {
        base_x + off_l
    };

    // Collect in-flow children into scratch_children and place absolute children immediately
    engine.scratch_children.clear();
    let mut curr = engine.first_child(node);
    while let Some(c) = curr {
        let c_cons_opt = engine.constraints.get(c).cloned();
        if let Some(c_cons) = c_cons_opt
            && matches!(c_cons.positioning, PositionStrategy::Absolute { .. })
        {
            if let Some(c_comp) = engine.computed.get_mut(c) {
                place_absolute_child(c_comp, comp, base_x, base_y, c_cons.positioning);
            }
            curr = engine.next_sibling(c);
            continue;
        }
        engine.scratch_children.push(c);
        curr = engine.next_sibling(c);
    }

    let child_cnt = engine.scratch_children.len();

    if matches!(cons.flex_wrap, FlexWrap::Wrap | FlexWrap::WrapReverse) {
        let mut line_start = 0;
        let mut cur_cross_start = cross_start;

        while line_start < child_cnt {
            let mut line_main_used = 0.0;
            let mut line_cross_max = 0.0f32;
            let mut line_child_count = 0;
            let mut line_end = line_start;

            while line_end < child_cnt {
                let c = engine.scratch_children[line_end];
                if let Some(c_comp) = engine.computed.get(c) {
                    let child_main = if is_row_dir { c_comp.w } else { c_comp.h };
                    let child_cross = if is_row_dir { c_comp.h } else { c_comp.w };
                    let needed = child_main + if line_child_count > 0 { main_gap } else { 0.0 };

                    if line_child_count > 0 && line_main_used + needed > inner_main {
                        break;
                    }

                    line_main_used += needed;
                    line_cross_max = line_cross_max.max(child_cross);
                    line_child_count += 1;
                }
                line_end += 1;
            }

            let remaining_main = (inner_main - line_main_used).max(0.0);
            let (start_main_offset, space_between) = justify_offsets(
                cons.justify_content,
                remaining_main,
                line_child_count,
                main_gap,
            );

            let mut cursor_main = if is_row_dir {
                if is_rev {
                    base_x + comp.w - off_r - start_main_offset
                } else {
                    base_x + off_l + start_main_offset
                }
            } else if is_rev {
                base_y + comp.h - off_b - start_main_offset
            } else {
                base_y + off_t + start_main_offset
            };

            for idx in line_start..line_end {
                let c = engine.scratch_children[idx];
                let c_cons = engine.constraints.get(c).cloned().unwrap();
                if let Some(c_comp) = engine.computed.get_mut(c) {
                    let child_cross = if is_row_dir { c_comp.h } else { c_comp.w };
                    let mut cross_offset = 0.0;

                    match effective_align(c_cons.align_self, cons.align_items) {
                        AlignItems::Center => cross_offset = (line_cross_max - child_cross) / 2.0,
                        AlignItems::End => cross_offset = line_cross_max - child_cross,
                        AlignItems::Stretch => {
                            if is_row_dir && !matches!(c_cons.height, Size::Fixed(_)) {
                                c_comp.h = line_cross_max;
                            } else if !is_row_dir && !matches!(c_cons.width, Size::Fixed(_)) {
                                c_comp.w = line_cross_max;
                            }
                        }
                        AlignItems::Start => {}
                    }

                    if is_row_dir {
                        c_comp.x = if is_rev {
                            cursor_main - c_comp.w
                        } else {
                            cursor_main
                        };
                        c_comp.y = cur_cross_start + cross_offset;
                        if is_rev {
                            cursor_main -= c_comp.w + space_between;
                        } else {
                            cursor_main += c_comp.w + space_between;
                        }
                    } else {
                        c_comp.x = cur_cross_start + cross_offset;
                        c_comp.y = if is_rev {
                            cursor_main - c_comp.h
                        } else {
                            cursor_main
                        };
                        if is_rev {
                            cursor_main -= c_comp.h + space_between;
                        } else {
                            cursor_main += c_comp.h + space_between;
                        }
                    }
                }
            }

            cur_cross_start += line_cross_max + cross_gap;
            line_start = line_end;
        }
        return;
    }

    // Standard Flex Layout (No-Wrap)
    let mut total_main = 0.0;
    for &c in &engine.scratch_children {
        if let Some(c_comp) = engine.computed.get(c) {
            total_main += if is_row_dir { c_comp.w } else { c_comp.h };
        }
    }
    if child_cnt > 1 {
        total_main += main_gap * (child_cnt - 1) as f32;
    }

    let remaining_main = (inner_main - total_main).max(0.0);
    let (start_main_offset, space_between) =
        justify_offsets(cons.justify_content, remaining_main, child_cnt, main_gap);

    let mut cursor_main = if is_row_dir {
        if is_rev {
            base_x + comp.w - off_r - start_main_offset
        } else {
            base_x + off_l + start_main_offset
        }
    } else if is_rev {
        base_y + comp.h - off_b - start_main_offset
    } else {
        base_y + off_t + start_main_offset
    };

    if is_rev {
        engine.scratch_children.reverse();
    }

    for i in 0..child_cnt {
        let child = engine.scratch_children[i];
        let c_cons = engine.constraints.get(child).cloned().unwrap();
        if let Some(c_comp) = engine.computed.get_mut(child) {
            let child_cross = if is_row_dir { c_comp.h } else { c_comp.w };
            let mut cross_offset = 0.0;

            match effective_align(c_cons.align_self, cons.align_items) {
                AlignItems::Center => cross_offset = (inner_cross - child_cross) / 2.0,
                AlignItems::End => cross_offset = inner_cross - child_cross,
                AlignItems::Stretch => {
                    if is_row_dir && !matches!(c_cons.height, Size::Fixed(_)) {
                        c_comp.h = inner_cross;
                    } else if !is_row_dir && !matches!(c_cons.width, Size::Fixed(_)) {
                        c_comp.w = inner_cross;
                    }
                }
                AlignItems::Start => {}
            }

            if is_row_dir {
                c_comp.x = if is_rev {
                    cursor_main - c_comp.w
                } else {
                    cursor_main
                };
                c_comp.y = cross_start + cross_offset;
                if is_rev {
                    cursor_main -= c_comp.w + space_between;
                } else {
                    cursor_main += c_comp.w + space_between;
                }
            } else {
                c_comp.x = cross_start + cross_offset;
                c_comp.y = if is_rev {
                    cursor_main - c_comp.h
                } else {
                    cursor_main
                };
                if is_rev {
                    cursor_main -= c_comp.h + space_between;
                } else {
                    cursor_main += c_comp.h + space_between;
                }
            }
        }
    }
}
