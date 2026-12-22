//! Redraws only the parts of the window that changed.

use super::commands::DrawBatch;
use super::content_blur;
use super::content_blur::{BlurPlan, ContentBlur};
use super::damage::{DamageDecision, DamageTracker};
use super::execute::execute_draw_batches_inner;
use super::pipelines::{ImmediateData, Pipelines};
use super::quad_batch::QuadInstance;
use super::retained::{RetainedScene, collect_descendants, subtree_looks_changed};
use super::scene::SceneTarget;
use super::textures::{CanvasGpuResource, ImageGpuResource, SvgGpuResource};
use std::collections::HashMap;

#[inline]
fn quad_screen_bounds(q: &QuadInstance) -> [f32; 4] {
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
fn immediate_screen_bounds(imm: &ImmediateData, clip: Option<crate::style::Rect>) -> [f32; 4] {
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

pub(super) fn compute_batch_bounds(
    batches: &[DrawBatch],
    quads: &[QuadInstance],
    text_instances: &[super::text_batch::TextInstance],
    screen_w: u32,
    screen_h: u32,
    out: &mut Vec<[f32; 4]>,
) {
    out.clear();
    out.reserve(batches.len());
    let sw = screen_w as f32;
    let sh = screen_h as f32;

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
            DrawBatch::TextGlyphs { start, count, clip } => {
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

#[allow(clippy::too_many_arguments)]
pub(super) fn execute_single_pass_with_damage<'a>(
    encoder: &mut wgpu::CommandEncoder,
    device: &wgpu::Device,
    pipelines: &'a Pipelines,
    scene: &'a mut SceneTarget,
    damage: &mut DamageTracker,
    surface_view: &wgpu::TextureView,
    batches: &[DrawBatch],
    batch_bounds: &[[f32; 4]],
    screen_w: u32,
    screen_h: u32,
    scale_factor: f32,
    atlas_gen: u64,
    no_cache: bool,
    context: &crate::Context,
    cmds: &[crate::render::RenderCommand<'_>],
    dirty_nodes: &std::collections::HashSet<crate::Node>,
    group_rects: &[(crate::Node, [f32; 4], bool)],
    text_bind_group: &'a wgpu::BindGroup,
    quad_buffer: &'a wgpu::Buffer,
    canvas_textures: &'a HashMap<crate::Node, CanvasGpuResource>,
    image_textures: &'a HashMap<crate::Node, ImageGpuResource>,
    svg_textures: &'a HashMap<crate::Node, SvgGpuResource>,
    blur_slots: &'a [content_blur::Slot],
    mut timer: Option<&mut crate::windowing::frame_stats::GpuTimer>,
) -> (f32, u32) {
    let decision = damage.compute_damage(
        context,
        cmds,
        dirty_nodes,
        group_rects,
        screen_w,
        screen_h,
        scale_factor,
        atlas_gen,
        no_cache,
    );

    let w = screen_w.max(1);
    let h = screen_h.max(1);

    match decision {
        DamageDecision::FullDirect => {
            let mut surface_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Surface Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: surface_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: timer.as_deref_mut().map(|t| t.pass("surface pass")),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            execute_draw_batches_inner(
                &mut surface_pass,
                batches,
                None,
                screen_w,
                screen_h,
                None,
                pipelines,
                &pipelines.dummy_solid_bind_group,
                text_bind_group,
                quad_buffer,
                canvas_textures,
                image_textures,
                svg_textures,
                blur_slots,
                timer,
            );
            (100.0, 1)
        }
        DamageDecision::WarmScene => {
            scene.resize(
                device,
                &pipelines.texture_bind_group_layout,
                &pipelines.texture_sampler,
                w,
                h,
            );
            {
                let mut scene_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Scene Warm Pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &scene.view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                        depth_slice: None,
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: timer.as_deref_mut().map(|t| t.pass("scene warm")),
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                execute_draw_batches_inner(
                    &mut scene_pass,
                    batches,
                    None,
                    screen_w,
                    screen_h,
                    None,
                    pipelines,
                    &pipelines.dummy_solid_bind_group,
                    text_bind_group,
                    quad_buffer,
                    canvas_textures,
                    image_textures,
                    svg_textures,
                    blur_slots,
                    timer.as_deref_mut(),
                );
            }
            let mut blit_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Surface Blit Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: surface_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::DontCare(unsafe { wgpu::LoadOpDontCare::enabled() }),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: timer.map(|t| t.pass("surface blit")),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            blit_pass.set_scissor_rect(0, 0, w, h);
            blit_pass.set_pipeline(&pipelines.blit);
            blit_pass.set_bind_group(0, &scene.blit_bind_group, &[]);
            blit_pass.draw(0..3, 0..1);
            (100.0, 1)
        }
        DamageDecision::Partial(rects) => {
            scene.resize(
                device,
                &pipelines.texture_bind_group_layout,
                &pipelines.texture_sampler,
                w,
                h,
            );
            let total_area: u64 = rects.iter().map(|r| r.area()).sum();
            let pct = (total_area as f32 / (w as f32 * h as f32)) * 100.0;
            let num_rects = rects.len() as u32;

            {
                let mut scene_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Scene Damage Pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &scene.view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                        depth_slice: None,
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: timer.as_deref_mut().map(|t| t.pass("scene damage")),
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                for dr in &rects {
                    scene_pass.set_scissor_rect(dr.x, dr.y, dr.w, dr.h);
                    scene_pass.set_pipeline(&pipelines.clear_rect);
                    scene_pass.draw(0..3, 0..1);

                    execute_draw_batches_inner(
                        &mut scene_pass,
                        batches,
                        Some(batch_bounds),
                        screen_w,
                        screen_h,
                        Some((dr.x, dr.y, dr.w, dr.h)),
                        pipelines,
                        &pipelines.dummy_solid_bind_group,
                        text_bind_group,
                        quad_buffer,
                        canvas_textures,
                        image_textures,
                        svg_textures,
                        blur_slots,
                        timer.as_deref_mut(),
                    );
                }
            }

            let mut blit_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Surface Blit Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: surface_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::DontCare(unsafe { wgpu::LoadOpDontCare::enabled() }),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: timer.map(|t| t.pass("surface blit")),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            blit_pass.set_scissor_rect(0, 0, w, h);
            blit_pass.set_pipeline(&pipelines.blit);
            blit_pass.set_bind_group(0, &scene.blit_bind_group, &[]);
            blit_pass.draw(0..3, 0..1);
            (pct, num_rects)
        }
        DamageDecision::Unchanged => {
            let mut blit_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Surface Blit Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: surface_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::DontCare(unsafe { wgpu::LoadOpDontCare::enabled() }),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: timer.map(|t| t.pass("surface blit")),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            blit_pass.set_scissor_rect(0, 0, w, h);
            blit_pass.set_pipeline(&pipelines.blit);
            blit_pass.set_bind_group(0, &scene.blit_bind_group, &[]);
            blit_pass.draw(0..3, 0..1);
            (0.0, 0)
        }
    }
}
