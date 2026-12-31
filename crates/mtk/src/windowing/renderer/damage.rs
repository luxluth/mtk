//! Screen-space damage tracking and rect coalescing for Tier 3 partial rendering.

use crate::Node;
use crate::effects::BoxShadow;
use crate::render::{RenderCommand, RenderCommandKind};
use crate::style::Rect;
use std::collections::{HashMap, HashSet};

/// Physical-pixel damage rectangle (`x, y, w, h`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DamageRect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl DamageRect {
    #[inline]
    pub fn area(self) -> u64 {
        self.w as u64 * self.h as u64
    }

    #[inline]
    pub fn intersects_f32(self, bounds: [f32; 4]) -> bool {
        let x0 = self.x as f32;
        let y0 = self.y as f32;
        let x1 = (self.x + self.w) as f32;
        let y1 = (self.y + self.h) as f32;
        bounds[2] > x0 && bounds[0] < x1 && bounds[3] > y0 && bounds[1] < y1
    }
}

/// Something that looks different than in the last frame.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Change {
    /// Where, in physical pixels (x0, y0, x1, y1).
    pub rect: [f32; 4],
    /// The lowest layer (see [`super::glass`]) it is in.
    pub layer: usize,
}

/// How the renderer updates the surface this frame.
#[derive(Debug)]
pub(crate) enum DamageDecision {
    /// Render directly into the swapchain surface (`LoadOp::Clear`).
    FullDirect,
    /// Warm `SceneTarget` with one full-screen pass (`LoadOp::Clear`), then blit.
    WarmScene,
    /// Update only damaged regions in `SceneTarget` (`LoadOp::Load`), then blit.
    Partial(Vec<DamageRect>),
    /// `SceneTarget` already matches this frame; blit only.
    Unchanged,
}

#[derive(Clone, Copy, PartialEq)]
struct ScrollbarSnapshot {
    rect: [f32; 4],
    scroll: f32,
    content_len: f32,
}

/// Tracks previous-frame physical screen ink per node to compute minimal damage rects.
#[derive(Default)]
pub(crate) struct DamageTracker {
    prev_ink: HashMap<Node, [f32; 4]>,
    prev_scrollbars: HashMap<(Node, u8), ScrollbarSnapshot>,
    prev_order: Vec<(Node, u8)>,
    prev_cmd_set: HashSet<(Node, u8)>,
    prev_group_rects: HashMap<Node, [f32; 4]>,
    /// The layer of each node, on a page with frosted glass.
    prev_layers: HashMap<Node, usize>,
    pub scene_valid: bool,
    width: u32,
    height: u32,
    scale_factor: f32,
    atlas_gen: u64,
    prev_focused: Option<Node>,
    /// Where the debugger's highlight was.
    prev_highlight: Option<[f32; 4]>,
}

impl DamageTracker {
    #[allow(clippy::too_many_arguments)]
    pub fn compute_damage(
        &mut self,
        context: &crate::Context,
        cmds: &[RenderCommand<'_>],
        // The layer of each command; empty when there is one layer.
        cmd_layers: &[usize],
        dirty_nodes: &HashSet<Node>,
        group_rects: &[(Node, [f32; 4], bool /* dirty */)],
        width: u32,
        height: u32,
        scale_factor: f32,
        atlas_gen: u64,
        no_cache: bool,
        // Adds what the changes make change.
        spread: impl FnOnce(&mut Vec<Change>),
    ) -> DamageDecision {
        let mut curr_ink: HashMap<Node, [f32; 4]> = HashMap::with_capacity(cmds.len());
        let mut curr_scrollbars: HashMap<(Node, u8), ScrollbarSnapshot> = HashMap::new();
        let mut curr_order: Vec<(Node, u8)> = Vec::with_capacity(cmds.len());
        let mut curr_cmd_set: HashSet<(Node, u8)> = HashSet::with_capacity(cmds.len());
        let units = context.units();
        let sw = width as f32;
        let sh = height as f32;
        let canvases = context.canvases.borrow();
        let images = context.images.borrow();
        let svgs = context.svgs.borrow();

        for cmd in cmds {
            let node = cmd.node();
            if matches!(
                cmd.kind(),
                RenderCommandKind::ScrollbarV | RenderCommandKind::ScrollbarH
            ) {
                if let Some(snap) = scrollbar_snapshot(context, cmd, scale_factor, sw, sh) {
                    let key = (node, cmd.kind() as u8);
                    curr_order.push(key);
                    curr_cmd_set.insert(key);
                    curr_scrollbars.insert(key, snap);
                }
            } else if let Some(rect) = command_screen_ink(
                context,
                cmd,
                scale_factor,
                sw,
                sh,
                &units,
                &canvases,
                &images,
                &svgs,
            ) {
                let key = (node, cmd.kind() as u8);
                curr_order.push(key);
                curr_cmd_set.insert(key);
                curr_ink
                    .entry(node)
                    .and_modify(|e| {
                        e[0] = e[0].min(rect[0]);
                        e[1] = e[1].min(rect[1]);
                        e[2] = e[2].max(rect[2]);
                        e[3] = e[3].max(rect[3]);
                    })
                    .or_insert(rect);
            }
        }
        drop(canvases);
        drop(images);
        drop(svgs);

        let mut curr_group_rects: HashMap<Node, [f32; 4]> =
            HashMap::with_capacity(group_rects.len());
        for &(root, rect, _) in group_rects {
            curr_group_rects.insert(root, rect);
        }

        let mut curr_layers: HashMap<Node, usize> = HashMap::new();
        for (cmd, &layer) in cmds.iter().zip(cmd_layers) {
            let lowest = curr_layers.entry(cmd.node()).or_insert(layer);
            *lowest = layer.min(*lowest);
        }

        let hard_reset = no_cache
            || self.width != width
            || self.height != height
            || (self.scale_factor - scale_factor).abs() > 1e-6
            || self.atlas_gen != atlas_gen
            || (self.prev_ink.is_empty() && self.prev_scrollbars.is_empty());

        let focus_changed = self.prev_focused != context.focused_node();
        let highlight = super::commands::highlight_bounds(context);
        let reordered = if curr_order == self.prev_order {
            false
        } else {
            let prev_common = self
                .prev_order
                .iter()
                .copied()
                .filter(|k| curr_cmd_set.contains(k));
            let curr_common = curr_order
                .iter()
                .copied()
                .filter(|k| self.prev_cmd_set.contains(k));
            !prev_common.eq(curr_common)
        };
        let mut changes: Vec<Change> = Vec::new();
        // Where a node is or was: what it leaves shows as well.
        let layer_of = |node: Node| {
            let (now, before) = (curr_layers.get(&node), self.prev_layers.get(&node));
            now.into_iter().chain(before).min().copied().unwrap_or(0)
        };

        let mut change = |rect: [f32; 4], node: Node| {
            changes.push(Change {
                rect,
                layer: layer_of(node),
            })
        };

        if !hard_reset && !reordered {
            for (&node, &curr) in &curr_ink {
                match self.prev_ink.get(&node) {
                    Some(&prev) => {
                        let moved = (prev[0] - curr[0]).abs() > 0.01
                            || (prev[1] - curr[1]).abs() > 0.01
                            || (prev[2] - curr[2]).abs() > 0.01
                            || (prev[3] - curr[3]).abs() > 0.01;
                        let focus_touched = focus_changed
                            && (self.prev_focused == Some(node)
                                || context.focused_node() == Some(node));
                        if moved || dirty_nodes.contains(&node) || focus_touched {
                            change(prev, node);
                            change(curr, node);
                        }
                    }
                    None => change(curr, node),
                }
            }
            for (&node, &prev) in &self.prev_ink {
                if !curr_ink.contains_key(&node) {
                    change(prev, node);
                }
            }
            let sb_v = RenderCommandKind::ScrollbarV as u8;
            let sb_h = RenderCommandKind::ScrollbarH as u8;
            for &key @ (node, kind) in &curr_cmd_set {
                if kind != sb_v
                    && kind != sb_h
                    && !self.prev_cmd_set.contains(&key)
                    && let Some(&rect) = curr_ink.get(&node)
                {
                    change(rect, node);
                }
            }
            for &key @ (node, kind) in &self.prev_cmd_set {
                if kind != sb_v
                    && kind != sb_h
                    && !curr_cmd_set.contains(&key)
                    && let Some(&rect) = self.prev_ink.get(&node)
                {
                    change(rect, node);
                }
            }
            for (&key @ (node, _), &curr) in &curr_scrollbars {
                match self.prev_scrollbars.get(&key) {
                    Some(&prev) => {
                        let moved = (prev.rect[0] - curr.rect[0]).abs() > 0.01
                            || (prev.rect[1] - curr.rect[1]).abs() > 0.01
                            || (prev.rect[2] - curr.rect[2]).abs() > 0.01
                            || (prev.rect[3] - curr.rect[3]).abs() > 0.01;
                        let scroll_changed = (prev.scroll - curr.scroll).abs() > 1e-4
                            || (prev.content_len - curr.content_len).abs() > 0.01;
                        if moved || scroll_changed || dirty_nodes.contains(&node) {
                            change(prev.rect, node);
                            change(curr.rect, node);
                        }
                    }
                    None => change(curr.rect, node),
                }
            }
            for (&key @ (node, _), &prev) in &self.prev_scrollbars {
                if !curr_scrollbars.contains_key(&key) {
                    change(prev.rect, node);
                }
            }
            for &(root, curr, dirty) in group_rects {
                if dirty {
                    change(curr, root);
                    if let Some(&prev) = self.prev_group_rects.get(&root) {
                        change(prev, root);
                    }
                } else if let Some(&prev) = self.prev_group_rects.get(&root) {
                    if (prev[0] - curr[0]).abs() > 0.01
                        || (prev[1] - curr[1]).abs() > 0.01
                        || (prev[2] - curr[2]).abs() > 0.01
                        || (prev[3] - curr[3]).abs() > 0.01
                    {
                        change(prev, root);
                        change(curr, root);
                    }
                } else {
                    change(curr, root);
                }
            }
            for (&root, &prev) in &self.prev_group_rects {
                if !curr_group_rects.contains_key(&root) {
                    change(prev, root);
                }
            }
            // Not tied to the node's ink: a node that draws nothing has none.
            if self.prev_highlight != highlight {
                let shown = self.prev_highlight.into_iter().chain(highlight);
                // Over everything else.
                changes.extend(shown.map(|rect| Change {
                    rect,
                    layer: usize::MAX,
                }));
            }
            spread(&mut changes);
        }

        self.prev_ink = curr_ink;
        self.prev_scrollbars = curr_scrollbars;
        self.prev_order = curr_order;
        self.prev_cmd_set = curr_cmd_set;
        self.prev_group_rects = curr_group_rects;
        self.prev_layers = curr_layers;
        self.width = width;
        self.height = height;
        self.scale_factor = scale_factor;
        self.atlas_gen = atlas_gen;
        self.prev_focused = context.focused_node();
        self.prev_highlight = highlight;

        if no_cache {
            self.scene_valid = false;
            return DamageDecision::FullDirect;
        }

        if hard_reset || reordered {
            // Warm SceneTarget so the very next localized update can take the partial path.
            self.scene_valid = true;
            return DamageDecision::WarmScene;
        }

        let coalesced = coalesce_rects(&changes, width, height);
        let screen_area = (width.max(1) as u64) * (height.max(1) as u64);
        let damaged_area: u64 = coalesced.iter().map(|r| r.area()).sum();
        if damaged_area * 2 > screen_area {
            self.scene_valid = false;
            return DamageDecision::FullDirect;
        }

        if !self.scene_valid {
            self.scene_valid = true;
            return DamageDecision::WarmScene;
        }

        if coalesced.is_empty() {
            return DamageDecision::Unchanged;
        }

        DamageDecision::Partial(coalesced)
    }
}

fn coalesce_rects(changes: &[Change], width: u32, height: u32) -> Vec<DamageRect> {
    let mut rects: Vec<DamageRect> = Vec::with_capacity(changes.len());
    for Change { rect: r, .. } in changes {
        let x0 = (r[0] - 2.0).floor().clamp(0.0, width as f32) as u32;
        let y0 = (r[1] - 2.0).floor().clamp(0.0, height as f32) as u32;
        let x1 = (r[2] + 2.0).ceil().clamp(0.0, width as f32) as u32;
        let y1 = (r[3] + 2.0).ceil().clamp(0.0, height as f32) as u32;
        let w = x1.saturating_sub(x0);
        let h = y1.saturating_sub(y0);
        if w > 0 && h > 0 {
            rects.push(DamageRect { x: x0, y: y0, w, h });
        }
    }

    // Merge overlapping or nearby (<= 16px) rects.
    let mut merged = true;
    while merged {
        merged = false;
        'outer: for i in 0..rects.len() {
            for j in (i + 1)..rects.len() {
                if near_or_overlap(rects[i], rects[j], 16) {
                    rects[i] = union_damage(rects[i], rects[j]);
                    rects.swap_remove(j);
                    merged = true;
                    break 'outer;
                }
            }
        }
    }

    // Cap at 4 rects by greedily merging the pair with minimum area growth.
    while rects.len() > 4 {
        let mut best_pair = (0, 1);
        let mut best_cost = u64::MAX;
        for i in 0..rects.len() {
            for j in (i + 1)..rects.len() {
                let u = union_damage(rects[i], rects[j]);
                let cost = u.area().saturating_sub(rects[i].area() + rects[j].area());
                if cost < best_cost {
                    best_cost = cost;
                    best_pair = (i, j);
                }
            }
        }
        let (i, j) = best_pair;
        rects[i] = union_damage(rects[i], rects[j]);
        rects.swap_remove(j);
    }

    rects
}

#[inline]
fn near_or_overlap(a: DamageRect, b: DamageRect, margin: u32) -> bool {
    let ax1 = a.x + a.w + margin;
    let ay1 = a.y + a.h + margin;
    let bx1 = b.x + b.w + margin;
    let by1 = b.y + b.h + margin;
    a.x <= bx1 && b.x <= ax1 && a.y <= by1 && b.y <= ay1
}

#[inline]
fn union_damage(a: DamageRect, b: DamageRect) -> DamageRect {
    let x0 = a.x.min(b.x);
    let y0 = a.y.min(b.y);
    let x1 = (a.x + a.w).max(b.x + b.w);
    let y1 = (a.y + a.h).max(b.y + b.h);
    DamageRect {
        x: x0,
        y: y0,
        w: x1 - x0,
        h: y1 - y0,
    }
}

#[allow(clippy::too_many_arguments)]
fn command_screen_ink(
    context: &crate::Context,
    cmd: &RenderCommand<'_>,
    scale: f32,
    screen_w: f32,
    screen_h: f32,
    units: &crate::style::UnitContext,
    canvases: &HashMap<Node, crate::CanvasData>,
    images: &HashMap<Node, (crate::image::ImageData, crate::image::ObjectFit)>,
    svgs: &HashMap<Node, (crate::image::SvgData, crate::image::ObjectFit)>,
) -> Option<[f32; 4]> {
    if super::visibility::is_node_invisible(context, cmd.node()) {
        return None;
    }
    let c = cmd.computed();
    let mut local = Rect {
        x: c.x,
        y: c.y,
        w: c.w,
        h: c.h,
    };

    if cmd.kind() == RenderCommandKind::DrawQuad {
        let node = cmd.node();
        let has_resource = canvases.contains_key(&node)
            || images.contains_key(&node)
            || svgs.contains_key(&node)
            || context.focused_node() == Some(node);
        if let Some(eff) = context.effects.get(&node) {
            if !has_resource && !quad_draws_anything(eff, c) {
                return None;
            }
            let ring = if context.focused_node() == Some(node) {
                eff.focus_ring.width.max(0.0)
            } else {
                0.0
            };
            let [mut l, mut t, mut r, mut b] = [ring; 4];
            let add_shadow = |s: &BoxShadow, l: &mut f32, t: &mut f32, r: &mut f32, b: &mut f32| {
                if !s.inset && s.color.a > 0.0 {
                    let g = s.resolve(c.w, c.h, units);
                    let ext = g.blur_radius * 1.5 + 1.0 + g.spread_radius.max(0.0);
                    *l = (*l).max((-g.offset[0]).max(0.0) + ext);
                    *r = (*r).max(g.offset[0].max(0.0) + ext);
                    *t = (*t).max((-g.offset[1]).max(0.0) + ext);
                    *b = (*b).max(g.offset[1].max(0.0) + ext);
                }
            };
            add_shadow(&eff.box_shadow, &mut l, &mut t, &mut r, &mut b);
            for s in &eff.additional_shadows {
                add_shadow(s, &mut l, &mut t, &mut r, &mut b);
            }
            local.x -= l;
            local.y -= t;
            local.w += l + r;
            local.h += t + b;
        } else if !has_resource {
            return None;
        }
    }

    let world = cmd.transform().bounds(local);
    let mut x0 = world.x * scale - 2.0;
    let mut y0 = world.y * scale - 2.0;
    let mut x1 = (world.x + world.w) * scale + 2.0;
    let mut y1 = (world.y + world.h) * scale + 2.0;

    if cmd.has_clip() {
        let cl = cmd.clip();
        x0 = x0.max(cl.x * scale);
        y0 = y0.max(cl.y * scale);
        x1 = x1.min((cl.x + cl.w) * scale);
        y1 = y1.min((cl.y + cl.h) * scale);
    }

    x0 = x0.clamp(0.0, screen_w);
    y0 = y0.clamp(0.0, screen_h);
    x1 = x1.clamp(0.0, screen_w);
    y1 = y1.clamp(0.0, screen_h);

    (x1 > x0 && y1 > y0).then_some([x0, y0, x1, y1])
}

fn scrollbar_snapshot(
    context: &crate::Context,
    cmd: &RenderCommand<'_>,
    scale: f32,
    screen_w: f32,
    screen_h: f32,
) -> Option<ScrollbarSnapshot> {
    use crate::style::ScrollbarVisibility;

    let node = cmd.node();
    if super::visibility::is_node_invisible(context, node) {
        return None;
    }
    let style = node.get_scrollbar_style(context).unwrap_or_default();
    if style.visibility == ScrollbarVisibility::Never {
        return None;
    }

    let c = cmd.computed();
    let constraints = node.get_constraints(context).unwrap_or_default();
    let (local, scroll, content_len) = match cmd.kind() {
        RenderCommandKind::ScrollbarV => {
            let content_h = node.compute_content_height(context).max(c.h);
            let visible = match style.visibility {
                ScrollbarVisibility::Always => true,
                ScrollbarVisibility::Auto => content_h * scale > c.h * scale + 0.5,
                ScrollbarVisibility::Never => false,
            };
            if !visible {
                return None;
            }
            let pad_top = c.padding.top + c.border.top;
            let pad_bot = c.padding.bottom + c.border.bottom;
            let track_h = (c.h - pad_top - pad_bot).max(0.0);
            if track_h <= 0.0 {
                return None;
            }
            let x = c.x + c.w - c.border.right - style.width - style.margin;
            let y = c.y + pad_top;
            (
                Rect {
                    x,
                    y,
                    w: style.width.max(0.0),
                    h: track_h,
                },
                constraints.scroll.y,
                content_h,
            )
        }
        RenderCommandKind::ScrollbarH => {
            let content_w = c.content_w.max(c.w);
            let visible = match style.visibility {
                ScrollbarVisibility::Always => true,
                ScrollbarVisibility::Auto => content_w * scale > c.w * scale + 0.5,
                ScrollbarVisibility::Never => false,
            };
            if !visible {
                return None;
            }
            let pad_left = c.padding.left + c.border.left;
            let pad_right = c.padding.right + c.border.right;
            let track_w = (c.w - pad_left - pad_right).max(0.0);
            if track_w <= 0.0 {
                return None;
            }
            let x = c.x + pad_left;
            let y = c.y + c.h - c.border.bottom - style.width - style.margin;
            (
                Rect {
                    x,
                    y,
                    w: track_w,
                    h: style.width.max(0.0),
                },
                constraints.scroll.x,
                content_w,
            )
        }
        _ => return None,
    };

    let world = cmd.transform().bounds(local);
    let mut x0 = world.x * scale - 2.0;
    let mut y0 = world.y * scale - 2.0;
    let mut x1 = (world.x + world.w) * scale + 2.0;
    let mut y1 = (world.y + world.h) * scale + 2.0;
    if cmd.has_clip() {
        let cl = cmd.clip();
        x0 = x0.max(cl.x * scale);
        y0 = y0.max(cl.y * scale);
        x1 = x1.min((cl.x + cl.w) * scale);
        y1 = y1.min((cl.y + cl.h) * scale);
    }
    x0 = x0.clamp(0.0, screen_w);
    y0 = y0.clamp(0.0, screen_h);
    x1 = x1.clamp(0.0, screen_w);
    y1 = y1.clamp(0.0, screen_h);
    (x1 > x0 && y1 > y0).then_some(ScrollbarSnapshot {
        rect: [x0, y0, x1, y1],
        scroll,
        content_len,
    })
}

pub(super) fn quad_draws_anything(
    eff: &crate::effects::Effects,
    computed: crate::layout::Computed,
) -> bool {
    let draws_background = eff.background_clip != crate::effects::BackgroundClip::Text
        && eff.background.has_visible_color();
    let draws_border = eff.border.color.a > 0.0
        && (computed.border.top > 0.0
            || computed.border.right > 0.0
            || computed.border.bottom > 0.0
            || computed.border.left > 0.0);
    let draws_shadow =
        eff.box_shadow.color.a > 0.0 || eff.additional_shadows.iter().any(|s| s.color.a > 0.0);
    draws_background || draws_border || draws_shadow || eff.is_glass()
}

#[cfg(test)]
mod tests;
