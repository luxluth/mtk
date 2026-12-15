use super::engine::LayoutEngine;
use super::flex::{effective_align, justify_offsets, place_absolute_child};
use super::sparse_set::NodeId;
use super::types::{
    AlignItems, Computed, Constraints, GridAutoFlow, GridTemplate, GridTrack, LayoutMode, Overflow,
    PositionStrategy, Size, TextMetrics,
};

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct GridItemPlacement {
    pub node: NodeId,
    pub col: usize,
    pub col_span: usize,
    pub row: usize,
    pub row_span: usize,
}

#[derive(Default)]
pub(crate) struct GridScratch {
    pub items: Vec<GridItemPlacement>,
    pub occupied: Vec<bool>,
    pub col_sizes: Vec<f32>,
    pub row_sizes: Vec<f32>,
    pub col_offsets: Vec<f32>,
    pub row_offsets: Vec<f32>,
}

/// Row-major occupancy map for grid auto-placement.
///
/// The stride (column count) grows on demand so that items placed beyond the
/// current column count create implicit columns instead of indexing out of bounds
/// or aliasing into the next row.
fn is_area_free(
    occupied: &[bool],
    cols: usize,
    col: usize,
    col_span: usize,
    row: usize,
    row_span: usize,
) -> bool {
    for r in row..(row + row_span) {
        for c in col..(col + col_span) {
            if c >= cols {
                // Columns beyond the current stride are implicit and therefore empty.
                break;
            }
            let idx = r * cols + c;
            if idx < occupied.len() && occupied[idx] {
                return false;
            }
        }
    }
    true
}

/// Widens the occupancy map to at least `needed_cols` columns, preserving existing cells.
fn ensure_occupied_cols(occupied: &mut Vec<bool>, cols: &mut usize, needed_cols: usize) {
    if needed_cols <= *cols {
        return;
    }
    let old_cols = *cols;
    if old_cols > 0 && !occupied.is_empty() {
        let rows = occupied.len().div_ceil(old_cols);
        let mut widened = vec![false; rows * needed_cols];
        for (r, chunk) in occupied.chunks(old_cols).enumerate() {
            widened[r * needed_cols..r * needed_cols + chunk.len()].copy_from_slice(chunk);
        }
        *occupied = widened;
    } else {
        occupied.clear();
    }
    *cols = needed_cols;
}

fn mark_area_occupied(
    occupied: &mut Vec<bool>,
    cols: &mut usize,
    col: usize,
    col_span: usize,
    row: usize,
    row_span: usize,
) {
    ensure_occupied_cols(occupied, cols, col + col_span);
    let needed_len = *cols * (row + row_span);
    if occupied.len() < needed_len {
        occupied.resize(needed_len, false);
    }
    for r in row..(row + row_span) {
        for c in col..(col + col_span) {
            occupied[r * *cols + c] = true;
        }
    }
}

fn place_grid_items(
    engine: &mut LayoutEngine,
    node: NodeId,
    cons: &Constraints,
    template: &GridTemplate,
) -> (usize, usize) {
    engine.scratch_children.clear();
    let mut curr = engine.first_child(node);
    while let Some(c) = curr {
        let is_skip = engine.constraints.get(c).is_some_and(|cc| {
            matches!(cc.positioning, PositionStrategy::Absolute { .. })
                || cc.layout_mode == LayoutMode::None
        });
        if !is_skip {
            engine.scratch_children.push(c);
        }
        curr = engine.next_sibling(c);
    }

    let child_count = engine.scratch_children.len();
    engine.scratch_grid.items.clear();
    engine.scratch_grid.occupied.clear();

    let mut num_cols = template.columns.len();
    let mut num_rows = template.rows.len();

    // Determine minimum grid dimensions from explicit tracks and explicit item placements
    for &c in &engine.scratch_children {
        if let Some(cc) = engine.constraints.get(c) {
            let cs = cc.grid_column.span.max(1) as usize;
            let rs = cc.grid_row.span.max(1) as usize;
            if let Some(col_start) = cc.grid_column.start {
                num_cols = num_cols.max(col_start as usize + cs);
            } else if cons.grid_auto_flow == GridAutoFlow::Row {
                num_cols = num_cols.max(cs);
            }
            if let Some(row_start) = cc.grid_row.start {
                num_rows = num_rows.max(row_start as usize + rs);
            } else if cons.grid_auto_flow == GridAutoFlow::Column {
                num_rows = num_rows.max(rs);
            }
        }
    }

    if cons.grid_auto_flow == GridAutoFlow::Row {
        num_cols = num_cols.max(1);
    } else {
        num_rows = num_rows.max(1);
    }

    // Occupancy stride; widened on demand by `mark_area_occupied` when items land in
    // implicit columns.
    let mut grid_stride = num_cols.max(1);

    engine
        .scratch_grid
        .items
        .resize(child_count, GridItemPlacement::default());

    // Pass A: Place items with both explicit column and explicit row
    for idx in 0..child_count {
        let c = engine.scratch_children[idx];
        let cc = engine.constraints.get(c).unwrap();
        if let (Some(cs_idx), Some(rs_idx)) = (cc.grid_column.start, cc.grid_row.start) {
            let col = cs_idx as usize;
            let row = rs_idx as usize;
            let col_span = cc.grid_column.span.max(1) as usize;
            let row_span = cc.grid_row.span.max(1) as usize;

            mark_area_occupied(
                &mut engine.scratch_grid.occupied,
                &mut grid_stride,
                col,
                col_span,
                row,
                row_span,
            );
            num_cols = num_cols.max(col + col_span);
            num_rows = num_rows.max(row + row_span);
            engine.scratch_grid.items[idx] = GridItemPlacement {
                node: c,
                col,
                col_span,
                row,
                row_span,
            };
        }
    }

    // Pass B: Auto-place remaining items
    let mut cur_col = 0usize;
    let mut cur_row = 0usize;

    for idx in 0..child_count {
        let c = engine.scratch_children[idx];
        let cc = engine.constraints.get(c).unwrap();
        if cc.grid_column.start.is_some() && cc.grid_row.start.is_some() {
            continue;
        }

        let col_span = cc.grid_column.span.max(1) as usize;
        let row_span = cc.grid_row.span.max(1) as usize;

        let (placed_col, placed_row) = if let Some(pinned_col) = cc.grid_column.start {
            let col = pinned_col as usize;
            let mut row = 0usize;
            while !is_area_free(
                &engine.scratch_grid.occupied,
                grid_stride,
                col,
                col_span,
                row,
                row_span,
            ) {
                row += 1;
            }
            (col, row)
        } else if let Some(pinned_row) = cc.grid_row.start {
            let row = pinned_row as usize;
            let mut col = 0usize;
            while !is_area_free(
                &engine.scratch_grid.occupied,
                grid_stride,
                col,
                col_span,
                row,
                row_span,
            ) {
                col += 1;
            }
            (col, row)
        } else if cons.grid_auto_flow == GridAutoFlow::Row {
            loop {
                if cur_col + col_span > num_cols {
                    cur_col = 0;
                    cur_row += 1;
                }
                if is_area_free(
                    &engine.scratch_grid.occupied,
                    grid_stride,
                    cur_col,
                    col_span,
                    cur_row,
                    row_span,
                ) {
                    break (cur_col, cur_row);
                }
                cur_col += 1;
            }
        } else {
            loop {
                if cur_row + row_span > num_rows {
                    cur_row = 0;
                    cur_col += 1;
                }
                if is_area_free(
                    &engine.scratch_grid.occupied,
                    grid_stride,
                    cur_col,
                    col_span,
                    cur_row,
                    row_span,
                ) {
                    break (cur_col, cur_row);
                }
                cur_row += 1;
            }
        };

        mark_area_occupied(
            &mut engine.scratch_grid.occupied,
            &mut grid_stride,
            placed_col,
            col_span,
            placed_row,
            row_span,
        );
        num_cols = num_cols.max(placed_col + col_span);
        num_rows = num_rows.max(placed_row + row_span);
        engine.scratch_grid.items[idx] = GridItemPlacement {
            node: c,
            col: placed_col,
            col_span,
            row: placed_row,
            row_span,
        };

        if cc.grid_column.start.is_none() && cc.grid_row.start.is_none() {
            if cons.grid_auto_flow == GridAutoFlow::Row {
                cur_col = placed_col + col_span;
                cur_row = placed_row;
            } else {
                cur_row = placed_row + row_span;
                cur_col = placed_col;
            }
        }
    }

    (num_cols, num_rows)
}

fn resolve_tracks(
    engine: &LayoutEngine,
    explicit: &[GridTrack],
    auto_track: GridTrack,
    count: usize,
    avail: f32,
    gap: f32,
    is_col: bool,
    items: &[GridItemPlacement],
    out_sizes: &mut Vec<f32>,
) -> f32 {
    out_sizes.clear();
    out_sizes.resize(count, 0.0);

    if count == 0 {
        return 0.0;
    }

    let get_def = |i: usize| explicit.get(i).copied().unwrap_or(auto_track);
    let mut total_fr = 0.0f32;

    for (i, size) in out_sizes.iter_mut().enumerate() {
        match get_def(i) {
            GridTrack::Fixed(px) => *size = px.max(0.0),
            GridTrack::Percent(p) => {
                *size = if avail.is_finite() {
                    (avail * p).max(0.0)
                } else {
                    0.0
                }
            }
            GridTrack::Auto => {}
            GridTrack::Fr(w) => total_fr += w.max(0.0),
        }
    }

    // Size Auto tracks (and Fr tracks when avail is unbounded) from single-span items first
    let treat_fr_as_auto = !avail.is_finite();
    for item in items {
        let (start, span) = if is_col {
            (item.col, item.col_span)
        } else {
            (item.row, item.row_span)
        };
        if span != 1 {
            continue;
        }
        let def = get_def(start);
        let is_intrinsic =
            matches!(def, GridTrack::Auto) || (treat_fr_as_auto && matches!(def, GridTrack::Fr(_)));
        if is_intrinsic && let Some(c_comp) = engine.computed.get(item.node) {
            let item_size = if is_col { c_comp.w } else { c_comp.h };
            out_sizes[start] = out_sizes[start].max(item_size);
        }
    }

    // Distribute multi-span item deficits across Auto tracks in their span
    for item in items {
        let (start, span) = if is_col {
            (item.col, item.col_span)
        } else {
            (item.row, item.row_span)
        };
        if span <= 1 {
            continue;
        }
        let Some(c_comp) = engine.computed.get(item.node) else {
            continue;
        };
        let item_size = if is_col { c_comp.w } else { c_comp.h };
        let end = (start + span).min(count);

        let mut current_span_size = gap * (end.saturating_sub(start).saturating_sub(1)) as f32;
        let mut auto_count = 0usize;
        for (i, &s) in out_sizes.iter().enumerate().take(end).skip(start) {
            current_span_size += s;
            let def = get_def(i);
            if matches!(def, GridTrack::Auto)
                || (treat_fr_as_auto && matches!(def, GridTrack::Fr(_)))
            {
                auto_count += 1;
            }
        }

        if item_size > current_span_size && auto_count > 0 {
            let extra = (item_size - current_span_size) / auto_count as f32;
            for (i, s) in out_sizes.iter_mut().enumerate().take(end).skip(start) {
                let def = get_def(i);
                if matches!(def, GridTrack::Auto)
                    || (treat_fr_as_auto && matches!(def, GridTrack::Fr(_)))
                {
                    *s += extra;
                }
            }
        }
    }

    let total_gaps = if count > 1 {
        gap * (count - 1) as f32
    } else {
        0.0
    };

    if avail.is_finite() && total_fr > 0.0 {
        let non_fr_sum: f32 = out_sizes.iter().sum();
        let remaining = (avail - non_fr_sum - total_gaps).max(0.0);
        for (i, s) in out_sizes.iter_mut().enumerate() {
            if let GridTrack::Fr(w) = get_def(i) {
                *s = remaining * (w.max(0.0) / total_fr);
            }
        }
    }

    out_sizes.iter().sum::<f32>() + total_gaps
}

fn span_size(sizes: &[f32], start: usize, span: usize, gap: f32) -> f32 {
    let end = (start + span).min(sizes.len());
    if start >= end {
        return 0.0;
    }
    let sum: f32 = sizes[start..end].iter().sum();
    let gaps = gap * (end - start - 1) as f32;
    sum + gaps
}

/// Computes the intrinsic `(width, height)` of a grid container excluding its padding/border.
pub(crate) fn compute_fit_size(
    engine: &mut LayoutEngine,
    node: NodeId,
    cons: &Constraints,
    comp_w: f32,
    comp_h: f32,
) -> (f32, f32) {
    let template = engine.grids.get(node).cloned().unwrap_or_default();
    let (num_cols, num_rows) = place_grid_items(engine, node, cons, &template);

    let off_w = cons.padding.left + cons.border.left + cons.padding.right + cons.border.right;
    let off_h = cons.padding.top + cons.border.top + cons.padding.bottom + cons.border.bottom;

    let avail_w = if cons.width == Size::Fit {
        f32::INFINITY
    } else {
        (comp_w - off_w).max(0.0)
    };
    let avail_h = if cons.height == Size::Fit {
        f32::INFINITY
    } else {
        (comp_h - off_h).max(0.0)
    };

    let items = std::mem::take(&mut engine.scratch_grid.items);
    let mut col_sizes = std::mem::take(&mut engine.scratch_grid.col_sizes);
    let mut row_sizes = std::mem::take(&mut engine.scratch_grid.row_sizes);

    let total_w = resolve_tracks(
        engine,
        &template.columns,
        template.auto_columns,
        num_cols,
        avail_w,
        cons.column_gap,
        true,
        &items,
        &mut col_sizes,
    );
    let total_h = resolve_tracks(
        engine,
        &template.rows,
        template.auto_rows,
        num_rows,
        avail_h,
        cons.row_gap,
        false,
        &items,
        &mut row_sizes,
    );

    engine.scratch_grid.items = items;
    engine.scratch_grid.col_sizes = col_sizes;
    engine.scratch_grid.row_sizes = row_sizes;

    (total_w, total_h)
}

/// Pass 4: Resolves grid track widths, stretches/sizes children, re-measures text, and resolves row tracks.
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
    let inner_w = (comp.w - off_w).max(0.0);
    let inner_h = (comp.h - off_h).max(0.0);

    let template = engine.grids.get(node).cloned().unwrap_or_default();
    let (num_cols, num_rows) = place_grid_items(engine, node, cons, &template);

    let items = std::mem::take(&mut engine.scratch_grid.items);
    let mut col_sizes = std::mem::take(&mut engine.scratch_grid.col_sizes);
    let mut row_sizes = std::mem::take(&mut engine.scratch_grid.row_sizes);

    let col_avail = if cons.width == Size::Fit
        && template
            .columns
            .iter()
            .all(|t| !matches!(t, GridTrack::Fr(_) | GridTrack::Percent(_)))
    {
        f32::INFINITY
    } else {
        inner_w
    };
    resolve_tracks(
        engine,
        &template.columns,
        template.auto_columns,
        num_cols,
        col_avail,
        cons.column_gap,
        true,
        &items,
        &mut col_sizes,
    );

    // Resolve horizontal item dimensions and re-measure wrapped text
    for item in &items {
        let Some(c_cons) = engine.constraints.get(item.node).cloned() else {
            continue;
        };
        let area_w = span_size(&col_sizes, item.col, item.col_span, cons.column_gap);
        let eff_justify = effective_align(c_cons.justify_self, cons.justify_items);

        if let Some(c_comp) = engine.computed.get_mut(item.node) {
            let mut modified = false;
            if c_cons.width == Size::Fill || eff_justify == AlignItems::Stretch {
                if !matches!(c_cons.width, Size::Fixed(_)) {
                    c_comp.w = area_w;
                    modified = true;
                }
            } else if let Size::Percent(p) = c_cons.width {
                c_comp.w = area_w * p;
                modified = true;
            }

            if modified || c_cons.aspect_ratio > 0.0 {
                LayoutEngine::clamp_min_max(c_comp, &c_cons);
                LayoutEngine::apply_aspect_ratio(c_comp, &c_cons);
            }
        }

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
                item.node,
                c_avail_w,
                c_avail_h,
                measure_text,
            );

            let needed_w = text_metrics.width + c_off_w;
            let needed_h = text_metrics.height + c_off_h;
            if let Some(c_comp) = engine.computed.get_mut(item.node) {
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

    // Resolve row tracks using updated child heights
    let row_avail = if cons.height == Size::Fit
        && template
            .rows
            .iter()
            .all(|t| !matches!(t, GridTrack::Fr(_) | GridTrack::Percent(_)))
    {
        f32::INFINITY
    } else {
        inner_h
    };
    let total_row_h = resolve_tracks(
        engine,
        &template.rows,
        template.auto_rows,
        num_rows,
        row_avail,
        cons.row_gap,
        false,
        &items,
        &mut row_sizes,
    );

    if cons.height == Size::Fit && !matches!(cons.overflow, Overflow::Scroll | Overflow::Hidden) {
        let needed_h = total_row_h + off_h;
        if (needed_h - comp.h).abs() > 1e-3 {
            if let Some(comp_mut) = engine.computed.get_mut(node) {
                comp_mut.h = needed_h;
                LayoutEngine::clamp_min_max(comp_mut, cons);
            }
            engine.bubble_up_fit_size(node);
        }
    }

    // Resolve vertical item dimensions
    for item in &items {
        let Some(c_cons) = engine.constraints.get(item.node).cloned() else {
            continue;
        };
        let area_h = span_size(&row_sizes, item.row, item.row_span, cons.row_gap);
        let eff_align = effective_align(c_cons.align_self, cons.align_items);

        if let Some(c_comp) = engine.computed.get_mut(item.node) {
            let mut modified = false;
            if c_cons.height == Size::Fill || eff_align == AlignItems::Stretch {
                if !matches!(c_cons.height, Size::Fixed(_)) {
                    c_comp.h = area_h;
                    modified = true;
                }
            } else if let Size::Percent(p) = c_cons.height {
                c_comp.h = area_h * p;
                modified = true;
            }

            if modified || c_cons.aspect_ratio > 0.0 {
                LayoutEngine::clamp_min_max(c_comp, &c_cons);
                LayoutEngine::apply_aspect_ratio(c_comp, &c_cons);
            }
        }
    }

    // Absolute children percent and fill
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

    engine.scratch_grid.items = items;
    engine.scratch_grid.col_sizes = col_sizes;
    engine.scratch_grid.row_sizes = row_sizes;
}

/// Pass 5: Computes track offsets and aligns/places in-flow and absolute children.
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

    // Place absolute children
    let mut curr = engine.first_child(node);
    while let Some(c) = curr {
        if let Some(c_cons) = engine.constraints.get(c).cloned()
            && matches!(c_cons.positioning, PositionStrategy::Absolute { .. })
            && let Some(c_comp) = engine.computed.get_mut(c)
        {
            place_absolute_child(c_comp, comp, base_x, base_y, c_cons.positioning);
        }
        curr = engine.next_sibling(c);
    }

    let template = engine.grids.get(node).cloned().unwrap_or_default();
    let (num_cols, num_rows) = place_grid_items(engine, node, cons, &template);

    let items = std::mem::take(&mut engine.scratch_grid.items);
    let mut col_sizes = std::mem::take(&mut engine.scratch_grid.col_sizes);
    let mut row_sizes = std::mem::take(&mut engine.scratch_grid.row_sizes);
    let mut col_offsets = std::mem::take(&mut engine.scratch_grid.col_offsets);
    let mut row_offsets = std::mem::take(&mut engine.scratch_grid.row_offsets);

    let total_col_w = resolve_tracks(
        engine,
        &template.columns,
        template.auto_columns,
        num_cols,
        inner_w,
        cons.column_gap,
        true,
        &items,
        &mut col_sizes,
    );
    resolve_tracks(
        engine,
        &template.rows,
        template.auto_rows,
        num_rows,
        inner_h,
        cons.row_gap,
        false,
        &items,
        &mut row_sizes,
    );

    // Compute column X offsets using justify_content
    col_offsets.clear();
    col_offsets.resize(num_cols, 0.0);
    let remaining_w = (inner_w - total_col_w).max(0.0);
    let (start_x_off, col_step_gap) =
        justify_offsets(cons.justify_content, remaining_w, num_cols, cons.column_gap);
    let mut cursor_x = base_x + off_l + start_x_off;
    for i in 0..num_cols {
        col_offsets[i] = cursor_x;
        cursor_x += col_sizes[i] + col_step_gap;
    }

    // Compute row Y offsets
    row_offsets.clear();
    row_offsets.resize(num_rows, 0.0);
    let mut cursor_y = base_y + off_t;
    for j in 0..num_rows {
        row_offsets[j] = cursor_y;
        cursor_y += row_sizes[j] + cons.row_gap;
    }

    // Place each in-flow item within its grid cell
    for item in &items {
        let Some(c_cons) = engine.constraints.get(item.node).cloned() else {
            continue;
        };
        let area_x = col_offsets[item.col];
        let area_y = row_offsets[item.row];
        let area_w = span_size(&col_sizes, item.col, item.col_span, cons.column_gap);
        let area_h = span_size(&row_sizes, item.row, item.row_span, cons.row_gap);

        let eff_justify = effective_align(c_cons.justify_self, cons.justify_items);
        let eff_align = effective_align(c_cons.align_self, cons.align_items);

        if let Some(c_comp) = engine.computed.get_mut(item.node) {
            let x_off = match eff_justify {
                AlignItems::Center => (area_w - c_comp.w) / 2.0,
                AlignItems::End => area_w - c_comp.w,
                AlignItems::Stretch => {
                    if !matches!(c_cons.width, Size::Fixed(_)) {
                        c_comp.w = area_w;
                    }
                    0.0
                }
                AlignItems::Start => 0.0,
            };

            let y_off = match eff_align {
                AlignItems::Center => (area_h - c_comp.h) / 2.0,
                AlignItems::End => area_h - c_comp.h,
                AlignItems::Stretch => {
                    if !matches!(c_cons.height, Size::Fixed(_)) {
                        c_comp.h = area_h;
                    }
                    0.0
                }
                AlignItems::Start => 0.0,
            };

            c_comp.x = area_x + x_off;
            c_comp.y = area_y + y_off;
        }
    }

    engine.scratch_grid.items = items;
    engine.scratch_grid.col_sizes = col_sizes;
    engine.scratch_grid.row_sizes = row_sizes;
    engine.scratch_grid.col_offsets = col_offsets;
    engine.scratch_grid.row_offsets = row_offsets;
}

#[cfg(test)]
mod tests {
    use crate::{
        AlignItems, AlignSelf, Constraints, GridAutoFlow, GridPlacement, GridTemplate, GridTrack,
        LayoutEngine, LayoutMode, Size, TextMetrics,
    };

    fn dummy_measure(
        _node: crate::NodeId,
        _text: &str,
        _userdata: Option<&dyn std::any::Any>,
        _avail_w: f32,
        _avail_h: f32,
    ) -> TextMetrics {
        TextMetrics::default()
    }

    #[test]
    fn test_grid_fixed_and_fr_tracks_with_gaps() {
        let mut engine = LayoutEngine::new();
        let root = engine.create_node();
        engine.set_constraints(
            root,
            Constraints {
                width: Size::Fixed(420),
                height: Size::Fixed(210),
                layout_mode: LayoutMode::Grid,
                column_gap: 10.0,
                row_gap: 10.0,
                justify_items: AlignItems::Stretch,
                align_items: AlignItems::Stretch,
                ..Default::default()
            },
        );
        engine.set_grid(
            root,
            GridTemplate {
                columns: vec![
                    GridTrack::Fixed(100.0),
                    GridTrack::Fr(1.0),
                    GridTrack::Fr(2.0),
                ],
                rows: vec![GridTrack::Fixed(50.0), GridTrack::Fr(1.0)],
                ..Default::default()
            },
        );

        let mut items = Vec::new();
        for _ in 0..6 {
            let n = engine.create_node();
            engine.append(root, n);
            items.push(n);
        }
        engine.root_attach(root);
        engine.compute_layout(420.0, 210.0, dummy_measure);

        // Width: 420 - 2*10 (gaps) - 100 (fixed) = 300 -> 1fr = 100, 2fr = 200
        // Height: 210 - 10 (gap) - 50 (fixed) = 150 -> 1fr = 150
        let c0 = engine.get_computed(items[0]).unwrap();
        let c1 = engine.get_computed(items[1]).unwrap();
        let c2 = engine.get_computed(items[2]).unwrap();
        let c3 = engine.get_computed(items[3]).unwrap();

        assert_eq!((c0.x, c0.y, c0.w, c0.h), (0.0, 0.0, 100.0, 50.0));
        assert_eq!((c1.x, c1.y, c1.w, c1.h), (110.0, 0.0, 100.0, 50.0));
        assert_eq!((c2.x, c2.y, c2.w, c2.h), (220.0, 0.0, 200.0, 50.0));
        assert_eq!((c3.x, c3.y, c3.w, c3.h), (0.0, 60.0, 100.0, 150.0));
    }

    #[test]
    fn test_grid_span_and_explicit_placement_auto_flow() {
        let mut engine = LayoutEngine::new();
        let root = engine.create_node();
        engine.set_constraints(
            root,
            Constraints {
                width: Size::Fixed(300),
                height: Size::Fit,
                layout_mode: LayoutMode::Grid,
                justify_items: AlignItems::Stretch,
                align_items: AlignItems::Stretch,
                ..Default::default()
            },
        );
        engine.set_grid(
            root,
            GridTemplate {
                columns: vec![GridTrack::Fr(1.0), GridTrack::Fr(1.0), GridTrack::Fr(1.0)],
                auto_rows: GridTrack::Fixed(40.0),
                ..Default::default()
            },
        );

        // Item A: explicit at col 1, row 0, spanning 2 cols
        let a = engine.create_node();
        engine.set_constraints(
            a,
            Constraints {
                grid_column: GridPlacement::at_span(1, 2),
                grid_row: GridPlacement::at(0),
                ..Default::default()
            },
        );

        // Item B: auto-placed -> should land at (0, 0)
        let b = engine.create_node();
        // Item C: auto-placed -> (1, 0) and (2, 0) occupied, should wrap to (0, 1)
        let c = engine.create_node();

        engine.append(root, a);
        engine.append(root, b);
        engine.append(root, c);
        engine.root_attach(root);
        engine.compute_layout(300.0, 300.0, dummy_measure);

        let ca = engine.get_computed(a).unwrap();
        let cb = engine.get_computed(b).unwrap();
        let cc = engine.get_computed(c).unwrap();
        let croot = engine.get_computed(root).unwrap();

        assert_eq!((ca.x, ca.y, ca.w, ca.h), (100.0, 0.0, 200.0, 40.0));
        assert_eq!((cb.x, cb.y, cb.w, cb.h), (0.0, 0.0, 100.0, 40.0));
        assert_eq!((cc.x, cc.y, cc.w, cc.h), (0.0, 40.0, 100.0, 40.0));
        assert_eq!(croot.h, 80.0);
    }

    #[test]
    fn test_grid_wrapped_text_expands_auto_row_and_fit_container() {
        let mut engine = LayoutEngine::new();
        let root = engine.create_node();
        engine.set_constraints(
            root,
            Constraints {
                width: Size::Fixed(200),
                height: Size::Fit,
                layout_mode: LayoutMode::Grid,
                ..Default::default()
            },
        );
        engine.set_grid(
            root,
            GridTemplate {
                columns: vec![GridTrack::Fixed(100.0), GridTrack::Fixed(100.0)],
                auto_rows: GridTrack::Auto,
                ..Default::default()
            },
        );

        let txt = engine.create_node();
        engine.set_constraints(
            txt,
            Constraints {
                width: Size::Fill,
                height: Size::Fit,
                ..Default::default()
            },
        );
        engine.set_text(txt, "Wrapping text".to_string(), None);

        let side = engine.create_node();
        engine.set_constraints(
            side,
            Constraints {
                width: Size::Fixed(50),
                height: Size::Fixed(20),
                align_self: AlignSelf::Center,
                justify_self: AlignSelf::End,
                ..Default::default()
            },
        );

        engine.append(root, txt);
        engine.append(root, side);
        engine.root_attach(root);

        let wrapping_measure = |_node: crate::NodeId,
                                _text: &str,
                                _userdata: Option<&dyn std::any::Any>,
                                avail_w: f32,
                                _avail_h: f32| {
            if avail_w <= 105.0 && avail_w > 0.0 {
                TextMetrics {
                    width: 90.0,
                    height: 60.0,
                    baseline_offset: 12.0,
                }
            } else {
                TextMetrics {
                    width: 180.0,
                    height: 20.0,
                    baseline_offset: 12.0,
                }
            }
        };

        engine.compute_layout(200.0, 400.0, wrapping_measure);

        let c_txt = engine.get_computed(txt).unwrap();
        let c_side = engine.get_computed(side).unwrap();
        let c_root = engine.get_computed(root).unwrap();

        assert_eq!((c_txt.w, c_txt.h), (100.0, 60.0));
        assert_eq!(c_root.h, 60.0);
        // side (50x20) in cell (100, 0, 100, 60) with End X and Center Y -> (150, 20)
        assert_eq!((c_side.x, c_side.y), (150.0, 20.0));
    }

    #[test]
    fn test_grid_column_auto_flow() {
        let mut engine = LayoutEngine::new();
        let root = engine.create_node();
        engine.set_constraints(
            root,
            Constraints {
                width: Size::Fit,
                height: Size::Fixed(100),
                layout_mode: LayoutMode::Grid,
                grid_auto_flow: GridAutoFlow::Column,
                ..Default::default()
            },
        );
        engine.set_grid(
            root,
            GridTemplate {
                rows: vec![GridTrack::Fixed(50.0), GridTrack::Fixed(50.0)],
                auto_columns: GridTrack::Fixed(60.0),
                ..Default::default()
            },
        );

        let mut items = Vec::new();
        for _ in 0..3 {
            let n = engine.create_node();
            engine.append(root, n);
            items.push(n);
        }
        engine.root_attach(root);
        engine.compute_layout(400.0, 100.0, dummy_measure);

        let c0 = engine.get_computed(items[0]).unwrap();
        let c1 = engine.get_computed(items[1]).unwrap();
        let c2 = engine.get_computed(items[2]).unwrap();
        let c_root = engine.get_computed(root).unwrap();

        assert_eq!((c0.x, c0.y), (0.0, 0.0));
        assert_eq!((c1.x, c1.y), (0.0, 50.0));
        assert_eq!((c2.x, c2.y), (60.0, 0.0));
        assert_eq!(c_root.w, 120.0);
    }

    fn implicit_grid_root(
        engine: &mut LayoutEngine,
        flow: GridAutoFlow,
        columns: usize,
    ) -> crate::NodeId {
        let root = engine.create_node();
        engine.set_constraints(
            root,
            Constraints {
                width: Size::Fixed(400),
                height: Size::Fixed(200),
                layout_mode: LayoutMode::Grid,
                grid_auto_flow: flow,
                justify_items: AlignItems::Stretch,
                align_items: AlignItems::Stretch,
                ..Default::default()
            },
        );
        engine.set_grid(
            root,
            GridTemplate {
                columns: vec![GridTrack::Fixed(50.0); columns],
                auto_columns: GridTrack::Fixed(50.0),
                auto_rows: GridTrack::Fixed(40.0),
                ..Default::default()
            },
        );
        root
    }

    fn add_child(
        engine: &mut LayoutEngine,
        root: crate::NodeId,
        cons: Constraints,
    ) -> crate::NodeId {
        let n = engine.create_node();
        engine.set_constraints(n, cons);
        engine.append(root, n);
        n
    }

    #[test]
    fn test_grid_column_flow_span_creates_implicit_columns() {
        let mut engine = LayoutEngine::new();
        let root = implicit_grid_root(&mut engine, GridAutoFlow::Column, 0);
        let a = add_child(
            &mut engine,
            root,
            Constraints {
                grid_column: GridPlacement::span(3),
                ..Default::default()
            },
        );
        engine.root_attach(root);
        engine.compute_layout(400.0, 200.0, dummy_measure);

        let ca = engine.get_computed(a).unwrap();
        assert_eq!((ca.x, ca.y, ca.w, ca.h), (0.0, 0.0, 150.0, 40.0));
    }

    #[test]
    fn test_grid_row_pinned_items_overflow_into_implicit_columns() {
        let mut engine = LayoutEngine::new();
        let root = implicit_grid_root(&mut engine, GridAutoFlow::Row, 2);
        let pinned: Vec<_> = (0..3)
            .map(|_| {
                add_child(
                    &mut engine,
                    root,
                    Constraints {
                        grid_row: GridPlacement::at(0),
                        ..Default::default()
                    },
                )
            })
            .collect();
        // Fully auto-placed item: row 0 is full, so it must wrap to row 1, col 0.
        let auto = add_child(&mut engine, root, Constraints::default());
        engine.root_attach(root);
        engine.compute_layout(400.0, 200.0, dummy_measure);

        for (i, &n) in pinned.iter().enumerate() {
            let c = engine.get_computed(n).unwrap();
            assert_eq!((c.x, c.y, c.w), (50.0 * i as f32, 0.0, 50.0));
        }
        let c = engine.get_computed(auto).unwrap();
        assert_eq!((c.x, c.y), (0.0, 40.0));
    }

    #[test]
    fn test_grid_column_flow_row_pinned_spans_do_not_overlap() {
        let mut engine = LayoutEngine::new();
        let root = implicit_grid_root(&mut engine, GridAutoFlow::Column, 0);
        let items: Vec<_> = (0..3)
            .map(|_| {
                add_child(
                    &mut engine,
                    root,
                    Constraints {
                        grid_row: GridPlacement::at(0),
                        grid_column: GridPlacement::span(2),
                        ..Default::default()
                    },
                )
            })
            .collect();
        engine.root_attach(root);
        engine.compute_layout(400.0, 200.0, dummy_measure);

        for (i, &n) in items.iter().enumerate() {
            let c = engine.get_computed(n).unwrap();
            assert_eq!((c.x, c.y, c.w), (100.0 * i as f32, 0.0, 100.0));
        }
    }

    #[test]
    fn test_grid_explicit_span_past_template_is_not_clamped() {
        let mut engine = LayoutEngine::new();
        let root = implicit_grid_root(&mut engine, GridAutoFlow::Row, 2);
        let a = add_child(
            &mut engine,
            root,
            Constraints {
                grid_column: GridPlacement::at_span(1, 3),
                grid_row: GridPlacement::at(0),
                ..Default::default()
            },
        );
        engine.root_attach(root);
        engine.compute_layout(400.0, 200.0, dummy_measure);

        let ca = engine.get_computed(a).unwrap();
        assert_eq!((ca.x, ca.w), (50.0, 150.0));
    }
}
