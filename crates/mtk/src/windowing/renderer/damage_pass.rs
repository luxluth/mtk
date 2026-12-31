//! Redraws only the parts of the window that changed.

use super::commands::DrawBatch;
use super::content_blur::{BlurPlan, ContentBlur};
use super::damage::{DamageDecision, DamageTracker};
use super::glass::{Glass, Last, Page, Sources};
use super::pipelines::ImmediateData;
use super::quad_batch::QuadInstance;
use super::retained::{RetainedScene, collect_descendants, subtree_looks_changed};
use super::scene::SceneTarget;
use winit::dpi::PhysicalSize;

#[inline]
pub(super) fn quad_screen_bounds(q: &QuadInstance) -> [f32; 4] {
    let lin = mtk_layout::Affine {
        a: q.transform[0],
        b: q.transform[1],
        c: q.transform[2],
        d: q.transform[3],
        e: q.shadow_params[1],
        f: q.shadow_params[2],
    };
    let det = (lin.a * lin.d - lin.b * lin.c).abs().max(1e-6);
    let aa = 1.0 / det.sqrt();
    let pad = 2.0 * aa.max(1.0);
    let mut el = pad;
    let mut er = pad;
    let mut et = pad;
    let mut eb = pad;
    let is_inset = q.shadow_params[0] > 0.5;
    let [ox, oy, blur, spread] = q.shadow_offset;
    if q.shadow_color[3] > 0.0
        && !is_inset
        && (blur > 0.0 || spread != 0.0 || ox != 0.0 || oy != 0.0)
    {
        let blur_ext = blur * 1.5 + 1.0;
        let spread_ext = spread.max(0.0);
        el = el.max((-ox).max(0.0) + spread_ext + blur_ext);
        er = er.max(ox.max(0.0) + spread_ext + blur_ext);
        et = et.max((-oy).max(0.0) + spread_ext + blur_ext);
        eb = eb.max(oy.max(0.0) + spread_ext + blur_ext);
    }
    let b = lin.bounds(crate::style::Rect {
        x: q.pos[0] - el,
        y: q.pos[1] - et,
        w: q.quad_size[0] + el + er,
        h: q.quad_size[1] + et + eb,
    });
    let mut x0 = b.x;
    let mut y0 = b.y;
    let mut x1 = b.x + b.w;
    let mut y1 = b.y + b.h;
    if q.clip_rect[2] > 0.0 && q.clip_rect[3] > 0.0 {
        x0 = x0.max(q.clip_rect[0]);
        y0 = y0.max(q.clip_rect[1]);
        x1 = x1.min(q.clip_rect[0] + q.clip_rect[2]);
        y1 = y1.min(q.clip_rect[1] + q.clip_rect[3]);
    }
    [x0, y0, x1, y1]
}

#[inline]
pub(super) fn immediate_screen_bounds(
    imm: &ImmediateData,
    clip: Option<crate::style::Rect>,
) -> [f32; 4] {
    let lin = mtk_layout::Affine {
        a: imm.transform[0],
        b: imm.transform[1],
        c: imm.transform[2],
        d: imm.transform[3],
        e: imm.translate[0],
        f: imm.translate[1],
    };
    let det = (lin.a * lin.d - lin.b * lin.c).abs().max(1e-6);
    let aa = 1.0 / det.sqrt();
    let pad = 2.0 * aa.max(1.0);
    let mut el = pad;
    let mut er = pad;
    let mut et = pad;
    let mut eb = pad;
    let is_inset = imm.shadow_inset > 0.5;
    if imm.shadow_color[3] > 0.0
        && !is_inset
        && (imm.shadow_blur > 0.0
            || imm.shadow_spread != 0.0
            || imm.shadow_offset[0] != 0.0
            || imm.shadow_offset[1] != 0.0)
    {
        let blur_ext = imm.shadow_blur * 1.5 + 1.0;
        let spread_ext = imm.shadow_spread.max(0.0);
        el = el.max((-imm.shadow_offset[0]).max(0.0) + spread_ext + blur_ext);
        er = er.max(imm.shadow_offset[0].max(0.0) + spread_ext + blur_ext);
        et = et.max((-imm.shadow_offset[1]).max(0.0) + spread_ext + blur_ext);
        eb = eb.max(imm.shadow_offset[1].max(0.0) + spread_ext + blur_ext);
    }
    let b = lin.bounds(crate::style::Rect {
        x: imm.pos[0] - el,
        y: imm.pos[1] - et,
        w: imm.quad_size[0] + el + er,
        h: imm.quad_size[1] + et + eb,
    });
    let mut x0 = b.x;
    let mut y0 = b.y;
    let mut x1 = b.x + b.w;
    let mut y1 = b.y + b.h;
    if let Some(c) = clip {
        x0 = x0.max(c.x);
        y0 = y0.max(c.y);
        x1 = x1.min(c.x + c.w);
        y1 = y1.min(c.y + c.h);
    }
    [x0, y0, x1, y1]
}

/// Where each batch of each layer draws.
pub(super) fn compute_layer_bounds(
    layers: &[Vec<DrawBatch>],
    quads: &[QuadInstance],
    text_instances: &[super::text_batch::TextInstance],
    screen: PhysicalSize<u32>,
    out: &mut Vec<Vec<[f32; 4]>>,
) {
    out.resize_with(layers.len(), Vec::new);
    for (batches, out) in layers.iter().zip(out) {
        compute_batch_bounds(batches, quads, text_instances, screen, out);
    }
}

fn compute_batch_bounds(
    batches: &[DrawBatch],
    quads: &[QuadInstance],
    text_instances: &[super::text_batch::TextInstance],
    screen: PhysicalSize<u32>,
    out: &mut Vec<[f32; 4]>,
) {
    out.clear();
    out.reserve(batches.len());
    let sw = screen.width as f32;
    let sh = screen.height as f32;

    for batch in batches {
        let mut rect = match batch {
            DrawBatch::SolidQuads { start, count } => {
                let s = *start as usize;
                let e = (s + *count as usize).min(quads.len());
                let mut r = [
                    f32::INFINITY,
                    f32::INFINITY,
                    f32::NEG_INFINITY,
                    f32::NEG_INFINITY,
                ];
                for q in &quads[s..e] {
                    let qb = quad_screen_bounds(q);
                    if qb[2] > qb[0] && qb[3] > qb[1] {
                        r[0] = r[0].min(qb[0]);
                        r[1] = r[1].min(qb[1]);
                        r[2] = r[2].max(qb[2]);
                        r[3] = r[3].max(qb[3]);
                    }
                }
                r
            }
            DrawBatch::TextGlyphs {
                start, count, clip, ..
            } => {
                let s = *start as usize;
                let e = (s + *count as usize).min(text_instances.len());
                let mut r = [
                    f32::INFINITY,
                    f32::INFINITY,
                    f32::NEG_INFINITY,
                    f32::NEG_INFINITY,
                ];
                for t in &text_instances[s..e] {
                    let lin = mtk_layout::Affine {
                        a: t.transform[0],
                        b: t.transform[1],
                        c: t.transform[2],
                        d: t.transform[3],
                        e: t.translate[0],
                        f: t.translate[1],
                    };
                    let tb = lin.bounds(crate::style::Rect {
                        x: t.pos[0],
                        y: t.pos[1],
                        w: t.size[0],
                        h: t.size[1],
                    });
                    r[0] = r[0].min(tb.x);
                    r[1] = r[1].min(tb.y);
                    r[2] = r[2].max(tb.x + tb.w);
                    r[3] = r[3].max(tb.y + tb.h);
                }
                if let Some(c) = clip {
                    r[0] = r[0].max(c.x);
                    r[1] = r[1].max(c.y);
                    r[2] = r[2].min(c.x + c.w);
                    r[3] = r[3].min(c.y + c.h);
                }
                r
            }
            DrawBatch::CanvasTexture {
                immediate, clip, ..
            }
            | DrawBatch::ImageTexture {
                immediate, clip, ..
            }
            | DrawBatch::SvgTexture {
                immediate, clip, ..
            }
            | DrawBatch::BlurredGroup {
                immediate, clip, ..
            } => immediate_screen_bounds(immediate, *clip),
        };
        if rect[0].is_finite() {
            rect[0] = rect[0].clamp(0.0, sw);
            rect[1] = rect[1].clamp(0.0, sh);
            rect[2] = rect[2].clamp(0.0, sw);
            rect[3] = rect[3].clamp(0.0, sh);
        } else {
            rect = [0.0, 0.0, 0.0, 0.0];
        }
        out.push(rect);
    }
}

pub(super) fn collect_dirty_damage_nodes(
    context: &crate::Context,
    retained: &RetainedScene,
    text_out: &super::text_batch::TextPrepareOutput,
    cmds: &[crate::render::RenderCommand<'_>],
    out: &mut std::collections::HashSet<crate::Node>,
) {
    let mut desc = Vec::new();
    for &n in &context.dirty_effects {
        out.insert(n);
        if subtree_looks_changed(retained, context, n) {
            desc.clear();
            collect_descendants(context, n, &mut desc);
            out.extend(desc.iter().copied());
        }
    }
    for &n in &context.dirty_text {
        out.insert(n);
    }
    out.extend(text_out.settled.iter().copied());
    if !text_out.full_rebuild {
        for &ci in &text_out.dirty_cmds {
            if let Some(cmd) = cmds.get(ci) {
                out.insert(cmd.node());
            }
        }
    }
}

pub(super) fn collect_group_rects(
    plan: Option<&BlurPlan>,
    content_blur: Option<&ContentBlur>,
) -> Vec<(crate::Node, [f32; 4], bool)> {
    let Some(plan) = plan else {
        return Vec::new();
    };
    plan.groups
        .iter()
        .enumerate()
        .filter(|(_, g)| g.is_visible())
        .map(|(gi, g)| {
            let dirty = content_blur.is_some_and(|cb| cb.is_group_dirty(gi));
            let rect = [
                g.bounds[0] as f32,
                g.bounds[1] as f32,
                (g.bounds[0] + g.bounds[2]) as f32,
                (g.bounds[1] + g.bounds[3]) as f32,
            ];
            (g.root, rect, dirty)
        })
        .collect()
}

/// What [`draw_page`] looks at to tell what changed since the last frame.
pub(super) struct Changed<'a> {
    pub context: &'a crate::Context,
    pub cmds: &'a [crate::render::RenderCommand<'a>],
    /// The layer of each command.
    pub cmd_layers: &'a [usize],
    pub dirty_nodes: &'a std::collections::HashSet<crate::Node>,
    pub group_rects: &'a [(crate::Node, [f32; 4], bool)],
    /// Whether the boxes were kept from the last frame: only `dirty_nodes` may
    /// look different.
    pub kept: bool,
}

/// What [`draw_page`] had to draw.
pub(super) struct Drawn {
    /// How much of the window, in percent.
    pub damage_pct: f32,
    pub damage_rects: u32,
    /// Whether there is frosted glass, and none of it was blurred again.
    pub backdrops_kept: bool,
}

/// Draws the page to `view`, only where it changed if that is little.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_page(
    encoder: &mut wgpu::CommandEncoder,
    from: &Sources<'_>,
    page: &Page<'_>,
    changed: &Changed<'_>,
    glass: &mut Glass,
    scene: &mut SceneTarget,
    damage: &mut DamageTracker,
    view: &wgpu::TextureView,
    timer: Option<&mut crate::windowing::frame_stats::GpuTimer>,
) -> Drawn {
    let has_glass = !page.layers.is_empty();
    if !has_glass {
        glass.release();
    }
    let screen = from.screen;
    let mut tiles = Vec::new();
    let decision = damage.compute_damage(
        changed.context,
        changed.cmds,
        if has_glass { changed.cmd_layers } else { &[] },
        changed.dirty_nodes,
        changed.group_rects,
        screen.width,
        screen.height,
        changed.context.scale_factor.max(0.1),
        from.atlas_generation,
        from.no_cache,
        changed.kept,
        |changes| tiles = glass.spread(page, changes),
    );

    let (damage_pct, damage_rects, kept) = match decision {
        DamageDecision::FullDirect => {
            let last = Last::Window;
            let kept = glass.draw_full(encoder, from, scene, view, page, last, timer);
            (100.0, 1, kept)
        }
        DamageDecision::WarmScene => {
            let last = Last::Scene;
            let kept = glass.draw_full(encoder, from, scene, view, page, last, timer);
            (100.0, 1, kept)
        }
        DamageDecision::Partial(rects) => {
            glass.draw_changes(encoder, from, scene, view, page, &rects, &tiles, timer);
            let area: u64 = rects.iter().map(|r| r.area()).sum();
            let window = screen.width.max(1) as f32 * screen.height.max(1) as f32;
            let kept = tiles.iter().all(Option::is_none);
            (area as f32 / window * 100.0, rects.len() as u32, kept)
        }
        DamageDecision::Unchanged => {
            from.blit(encoder, scene, view, timer);
            (0.0, 0, true)
        }
    };
    Drawn {
        damage_pct,
        damage_rects,
        backdrops_kept: has_glass && kept,
    }
}
