//! Screen-space damage tracking and rect coalescing for Tier 3 partial rendering.

use crate::Node;
use crate::effects::BoxShadow;
use crate::render::{RenderCommand, RenderCommandKind};
use crate::style::Rect;
use foldhash::fast::FixedState;
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, Hash, Hasher};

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

type Key = (Node, RenderCommandKind);

/// What a command painted.
#[derive(Clone, Copy)]
struct Painted {
    key: Key,
    /// Where, in physical pixels (x0, y0, x1, y1); `None` for nothing.
    rect: Option<[f32; 4]>,
    /// A hash of what `rect` does not tell: how its box lies under its clip,
    /// and its text in the box. 0 for a scrollbar.
    geometry: u64,
    /// How far a scrollbar is scrolled, and through how much.
    scroll: [f32; 2],
    /// See [`Change::layer`].
    layer: usize,
}

impl Painted {
    fn looks_like(&self, other: &Painted) -> bool {
        let close = |a: f32, b: f32, by: f32| (a - b).abs() <= by;
        let same_place = match (self.rect, other.rect) {
            (Some(a), Some(b)) => a.iter().zip(b).all(|(&a, b)| close(a, b, 0.01)),
            (None, None) => return true,
            _ => false,
        };
        same_place
            && self.geometry == other.geometry
            && close(self.scroll[0], other.scroll[0], 1e-4)
            && close(self.scroll[1], other.scroll[1], 0.01)
    }

    /// Adds what shows when this gives way to `now`: where it was and where it
    /// is.
    fn give_way(&self, now: &Painted, changes: &mut Vec<Change>) {
        let layer = self.layer.min(now.layer);
        let rects = self.rect.into_iter().chain(now.rect);
        changes.extend(rects.map(|rect| Change { rect, layer }));
    }

    fn show(&self, changes: &mut Vec<Change>) {
        let layer = self.layer;
        changes.extend(self.rect.map(|rect| Change { rect, layer }));
    }
}

/// Tracks what each command painted in the last frame, to redraw only around
/// what changed since.
#[derive(Default)]
pub(crate) struct DamageTracker {
    /// In the order of the commands.
    painted: Vec<Painted>,
    /// The commands of each node, as (node, index in `painted`) in order. Made
    /// when first needed: `by_node_valid`.
    by_node: Vec<(Node, u32)>,
    by_node_valid: bool,
    prev_group_rects: HashMap<Node, [f32; 4]>,
    /// The layer of each group, by its root, on a page with frosted glass.
    group_layers: HashMap<Node, usize>,
    pub scene_valid: bool,
    width: u32,
    height: u32,
    scale_factor: f32,
    atlas_gen: u64,
    prev_focused: Option<Node>,
    /// Where the debugger's highlight was.
    prev_highlight: Option<[f32; 4]>,
}

/// Looks up what a command paints.
struct Painter<'a> {
    context: &'a crate::Context,
    units: crate::style::UnitContext,
    scale: f32,
    screen: [f32; 2],
    canvases: std::cell::Ref<'a, HashMap<Node, crate::CanvasData>>,
    images: std::cell::Ref<'a, HashMap<Node, (crate::image::ImageData, crate::image::ObjectFit)>>,
    svgs: std::cell::Ref<'a, HashMap<Node, (crate::image::SvgData, crate::image::ObjectFit)>>,
}

impl Painter<'_> {
    fn painted(&self, cmd: &RenderCommand<'_>, layer: usize) -> Painted {
        let [w, h] = self.screen;
        let kind = cmd.kind();
        let (rect, scroll) = match kind {
            RenderCommandKind::ScrollbarV | RenderCommandKind::ScrollbarH => {
                let bar = scrollbar_snapshot(self.context, cmd, self.scale, w, h);
                (
                    bar.map(|bar| bar.rect),
                    bar.map_or([0.0; 2], |bar| [bar.scroll, bar.content_len]),
                )
            }
            _ => {
                let rect = command_screen_ink(
                    self.context,
                    cmd,
                    self.scale,
                    w,
                    h,
                    &self.units,
                    &self.canvases,
                    &self.images,
                    &self.svgs,
                );
                (rect, [0.0; 2])
            }
        };
        Painted {
            key: (cmd.node(), kind),
            geometry: match (kind, rect) {
                (RenderCommandKind::DrawQuad | RenderCommandKind::Text, Some(_)) => {
                    self.geometry(cmd)
                }
                _ => 0,
            },
            rect,
            scroll,
            layer,
        }
    }

    /// See [`Painted::geometry`].
    fn geometry(&self, cmd: &RenderCommand<'_>) -> u64 {
        let c = cmd.computed();
        let t = cmd.transform();
        let mut h = FixedState::default().build_hasher();
        let mut add = |values: [f32; 4]| values.map(f32::to_bits).hash(&mut h);
        add([c.x, c.y, c.w, c.h]);
        add([t.a, t.b, t.c, t.d]);
        add([t.e, t.f, 0.0, 0.0]);
        for edges in [c.border, c.padding] {
            add([edges.left, edges.top, edges.right, edges.bottom]);
        }
        if cmd.kind() == RenderCommandKind::Text
            && let Some(c) = self.context.layout.get_constraints(cmd.node().0)
        {
            add([c.scroll.x, c.scroll.y, 0.0, 0.0]);
        }
        h.finish()
    }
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
        // Whether the commands are those of the last frame, and only
        // `dirty_nodes` may look different.
        same_commands: bool,
        // Adds what the changes make change.
        spread: impl FnOnce(&mut Vec<Change>),
    ) -> DamageDecision {
        let painter = Painter {
            context,
            units: context.units(),
            scale: scale_factor,
            screen: [width as f32, height as f32],
            canvases: context.canvases.borrow(),
            images: context.images.borrow(),
            svgs: context.svgs.borrow(),
        };
        let layer_of = |i: usize| cmd_layers.get(i).copied().unwrap_or(0);

        let mut curr_group_rects: HashMap<Node, [f32; 4]> =
            HashMap::with_capacity(group_rects.len());
        for &(root, rect, _) in group_rects {
            curr_group_rects.insert(root, rect);
        }

        let hard_reset = no_cache
            || self.width != width
            || self.height != height
            || (self.scale_factor - scale_factor).abs() > 1e-6
            || self.atlas_gen != atlas_gen
            || self.painted.is_empty();

        let focus_changed = self.prev_focused != context.focused_node();
        let highlight = super::commands::highlight_bounds(context);
        let mut changes: Vec<Change> = Vec::new();
        let mut reordered = false;
        // Where a group is or was, like a command.
        let mut prev_group_layers = HashMap::new();
        if same_commands && !hard_reset && !focus_changed && self.painted.len() == cmds.len() {
            if !self.by_node_valid {
                self.by_node.clear();
                let nodes = self.painted.iter().map(|p| p.key.0);
                self.by_node.extend(nodes.zip(0..));
                self.by_node
                    .sort_unstable_by_key(|(node, i)| (node.index, *i));
                self.by_node_valid = true;
            }
            for node in dirty_nodes {
                let first = self.by_node.partition_point(|(n, _)| n.index < node.index);
                for &(n, i) in &self.by_node[first..] {
                    if n != *node {
                        break;
                    }
                    let i = i as usize;
                    let now = painter.painted(&cmds[i], layer_of(i));
                    self.painted[i].give_way(&now, &mut changes);
                    self.painted[i] = now;
                }
            }
        } else {
            let now: Vec<Painted> = cmds
                .iter()
                .enumerate()
                .map(|(i, cmd)| painter.painted(cmd, layer_of(i)))
                .collect();
            let before = std::mem::replace(&mut self.painted, now);
            self.by_node_valid = false;
            prev_group_layers = std::mem::take(&mut self.group_layers);
            if !cmd_layers.is_empty() && !group_rects.is_empty() {
                for p in &self.painted {
                    if curr_group_rects.contains_key(&p.key.0) {
                        let lowest = self.group_layers.entry(p.key.0).or_insert(p.layer);
                        *lowest = p.layer.min(*lowest);
                    }
                }
            }
            if !hard_reset {
                let touched = |node: Node| {
                    let focus = [self.prev_focused, context.focused_node()];
                    dirty_nodes.contains(&node) || (focus_changed && focus.contains(&Some(node)))
                };
                reordered = !compare(&before, &self.painted, touched, &mut changes);
            }
        }
        drop(painter);

        let mut change = |rect: [f32; 4], root: Node| {
            let layers = [&prev_group_layers, &self.group_layers];
            let layers = layers.into_iter().filter_map(|of| of.get(&root));
            let layer = layers.min().copied().unwrap_or(0);
            changes.push(Change { rect, layer })
        };

        if !hard_reset && !reordered {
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

        self.prev_group_rects = curr_group_rects;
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

/// Adds to `changes` what is not in `now` as it was in `before`, or is of a
/// node that is `touched`. Returns false when what both have is not in the same
/// order.
fn compare(
    before: &[Painted],
    now: &[Painted],
    touched: impl Fn(Node) -> bool,
    changes: &mut Vec<Change>,
) -> bool {
    let pair = |was: &Painted, is: &Painted, changes: &mut Vec<Change>| {
        if !was.looks_like(is) || touched(is.key.0) {
            was.give_way(is, changes);
        }
    };
    // Most often the commands are the same ones, or some came or went in one
    // place.
    let same = |(was, is): &(&Painted, &Painted)| was.key == is.key;
    let start = before.iter().zip(now).take_while(same).count();
    let ends = before[start..].iter().rev().zip(now[start..].iter().rev());
    let end = ends.take_while(same).count();
    for (was, is) in before[..start].iter().zip(now) {
        pair(was, is, changes);
    }
    let (gone, come) = (before.len() - end, now.len() - end);
    for (was, is) in before[gone..].iter().zip(&now[come..]) {
        pair(was, is, changes);
    }

    let (before, now) = (&before[start..gone], &now[start..come]);
    let mut index: HashMap<Key, usize, FixedState> = HashMap::default();
    index.extend(before.iter().map(|p| p.key).zip(0..));
    let mut matched = vec![false; before.len()];
    let mut last = None;
    let mut in_order = true;
    for is in now {
        match index.get(&is.key) {
            Some(&i) => {
                matched[i] = true;
                pair(&before[i], is, changes);
                // What does not show in both may be anywhere.
                if before[i].rect.is_some() && is.rect.is_some() {
                    in_order &= last < Some(i);
                    last = Some(i);
                }
            }
            None => is.show(changes),
        }
    }
    for (was, matched) in before.iter().zip(matched) {
        if !matched {
            was.show(changes);
        }
    }
    in_order
}

/// The few rectangles to draw again for `changes`.
fn coalesce_rects(changes: &[Change], width: u32, height: u32) -> Vec<DamageRect> {
    /// How many are kept apart while more come in: each new one is compared
    /// with all of these.
    const MAX_APART: usize = 12;
    const MAX_RECTS: usize = 4;

    let mut rects: Vec<DamageRect> = Vec::with_capacity(MAX_APART + 1);
    for Change { rect: r, .. } in changes {
        let x0 = (r[0] - 2.0).floor().clamp(0.0, width as f32) as u32;
        let y0 = (r[1] - 2.0).floor().clamp(0.0, height as f32) as u32;
        let x1 = (r[2] + 2.0).ceil().clamp(0.0, width as f32) as u32;
        let y1 = (r[3] + 2.0).ceil().clamp(0.0, height as f32) as u32;
        let w = x1.saturating_sub(x0);
        let h = y1.saturating_sub(y0);
        if w > 0 && h > 0 {
            add_rect(&mut rects, DamageRect { x: x0, y: y0, w, h });
            if rects.len() > MAX_APART {
                merge_closest(&mut rects);
            }
        }
    }
    while rects.len() > MAX_RECTS {
        merge_closest(&mut rects);
    }
    rects
}

/// Adds `rect`, merged with those that overlap it or are close (<= 16px).
fn add_rect(rects: &mut Vec<DamageRect>, mut rect: DamageRect) {
    while let Some(i) = rects.iter().position(|&r| near_or_overlap(r, rect, 16)) {
        rect = union_damage(rects.swap_remove(i), rect);
    }
    rects.push(rect);
}

/// Merges the two whose union adds the least area.
fn merge_closest(rects: &mut Vec<DamageRect>) {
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
    let second = rects.swap_remove(j);
    let first = rects.swap_remove(i);
    add_rect(rects, union_damage(first, second));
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
