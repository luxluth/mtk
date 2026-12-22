//! Records draw batches into a render pass.

use super::clip::{compute_scissor_rect, intersect_scissor};
use super::commands::DrawBatch;
use super::content_blur;
use super::damage::DamageRect;
use super::pipelines::Pipelines;
use super::quad_batch::SolidPushConstants;
use super::textures::{CanvasGpuResource, ImageGpuResource, SvgGpuResource};
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ActivePipeline {
    Solid,
    Text,
    Texture,
}

pub(super) fn execute_draw_batches<'a>(
    render_pass: &mut wgpu::RenderPass<'a>,
    batches: &[DrawBatch],
    screen_width: u32,
    screen_height: u32,
    damage_scissor: Option<(u32, u32, u32, u32)>,
    pipelines: &'a Pipelines,
    solid_bind_group: &'a wgpu::BindGroup,
    text_bind_group: &'a wgpu::BindGroup,
    quad_buffer: &'a wgpu::Buffer,
    canvas_textures: &'a HashMap<crate::Node, CanvasGpuResource>,
    image_textures: &'a HashMap<crate::Node, ImageGpuResource>,
    svg_textures: &'a HashMap<crate::Node, SvgGpuResource>,
    blur_slots: &'a [content_blur::Slot],
    timer: Option<&mut crate::windowing::frame_stats::GpuTimer>,
) {
    execute_draw_batches_inner(
        render_pass,
        batches,
        None,
        screen_width,
        screen_height,
        damage_scissor,
        pipelines,
        solid_bind_group,
        text_bind_group,
        quad_buffer,
        canvas_textures,
        image_textures,
        svg_textures,
        blur_slots,
        timer,
    );
}

pub(super) fn execute_draw_batches_inner<'a>(
    render_pass: &mut wgpu::RenderPass<'a>,
    batches: &[DrawBatch],
    cull_bounds: Option<&[[f32; 4]]>,
    screen_width: u32,
    screen_height: u32,
    damage_scissor: Option<(u32, u32, u32, u32)>,
    pipelines: &'a Pipelines,
    solid_bind_group: &'a wgpu::BindGroup,
    text_bind_group: &'a wgpu::BindGroup,
    quad_buffer: &'a wgpu::Buffer,
    canvas_textures: &'a HashMap<crate::Node, CanvasGpuResource>,
    image_textures: &'a HashMap<crate::Node, ImageGpuResource>,
    svg_textures: &'a HashMap<crate::Node, SvgGpuResource>,
    blur_slots: &'a [content_blur::Slot],
    mut timer: Option<&mut crate::windowing::frame_stats::GpuTimer>,
) {
    let default_rect = damage_scissor.unwrap_or((0, 0, screen_width.max(1), screen_height.max(1)));
    let damage_rect = DamageRect {
        x: default_rect.0,
        y: default_rect.1,
        w: default_rect.2,
        h: default_rect.3,
    };
    render_pass.set_scissor_rect(
        default_rect.0,
        default_rect.1,
        default_rect.2,
        default_rect.3,
    );
    let mut current_scissor = default_rect;
    let mut active_pipeline: Option<ActivePipeline> = None;

    for (batch_idx, batch) in batches.iter().enumerate() {
        if let Some(bounds) = cull_bounds
            && let Some(&b) = bounds.get(batch_idx)
            && !damage_rect.intersects_f32(b)
        {
            continue;
        }
        let kind = match batch {
            DrawBatch::SolidQuads { .. } => "quads",
            DrawBatch::TextGlyphs { .. } => "text",
            DrawBatch::CanvasTexture { .. } => "canvas",
            DrawBatch::ImageTexture { .. } => "image",
            DrawBatch::SvgTexture { .. } => "svg",
            DrawBatch::BlurredGroup { .. } => "blurred group",
        };
        let batch_clip = match batch {
            DrawBatch::SolidQuads { .. } => None,
            DrawBatch::TextGlyphs { clip, .. }
            | DrawBatch::CanvasTexture { clip, .. }
            | DrawBatch::ImageTexture { clip, .. }
            | DrawBatch::SvgTexture { clip, .. }
            | DrawBatch::BlurredGroup { clip, .. } => *clip,
        };
        let target_scissor = if let Some(c) = batch_clip {
            let Some(clipped) = compute_scissor_rect(c, screen_width, screen_height) else {
                continue;
            };
            let Some(intersected) = intersect_scissor(clipped, default_rect) else {
                continue;
            };
            intersected
        } else {
            default_rect
        };
        if target_scissor != current_scissor {
            render_pass.set_scissor_rect(
                target_scissor.0,
                target_scissor.1,
                target_scissor.2,
                target_scissor.3,
            );
            current_scissor = target_scissor;
        }

        match batch {
            DrawBatch::SolidQuads { start, count } => {
                if active_pipeline != Some(ActivePipeline::Solid) {
                    render_pass.set_pipeline(&pipelines.solid);
                    render_pass.set_bind_group(0, solid_bind_group, &[]);
                    render_pass.set_vertex_buffer(0, quad_buffer.slice(..));
                    let push_constants = SolidPushConstants {
                        screen_size: [screen_width as f32, screen_height as f32],
                    };
                    render_pass.set_immediates(0, bytemuck::bytes_of(&push_constants));
                    active_pipeline = Some(ActivePipeline::Solid);
                }
                render_pass.draw(0..6, *start..(*start + *count));
            }
            DrawBatch::TextGlyphs { start, count, .. } => {
                if active_pipeline != Some(ActivePipeline::Text) {
                    render_pass.set_pipeline(&pipelines.text);
                    render_pass.set_bind_group(0, text_bind_group, &[]);
                    let screen_size = [screen_width as f32, screen_height as f32];
                    render_pass.set_immediates(0, bytemuck::bytes_of(&screen_size));
                    active_pipeline = Some(ActivePipeline::Text);
                }
                render_pass.draw(0..6, *start..(*start + *count));
            }
            DrawBatch::CanvasTexture {
                node, immediate, ..
            } => {
                if let Some(canvas_res) = canvas_textures.get(node) {
                    if active_pipeline != Some(ActivePipeline::Texture) {
                        render_pass.set_pipeline(&pipelines.texture);
                        active_pipeline = Some(ActivePipeline::Texture);
                    }
                    render_pass.set_bind_group(0, &canvas_res.bind_group, &[]);
                    render_pass.set_immediates(0, bytemuck::bytes_of(immediate));
                    render_pass.draw(0..6, 0..1);
                }
            }
            DrawBatch::ImageTexture {
                node, immediate, ..
            } => {
                if let Some(image_res) = image_textures.get(node) {
                    if active_pipeline != Some(ActivePipeline::Texture) {
                        render_pass.set_pipeline(&pipelines.texture);
                        active_pipeline = Some(ActivePipeline::Texture);
                    }
                    render_pass.set_bind_group(0, &image_res.shared.bind_group, &[]);
                    render_pass.set_immediates(0, bytemuck::bytes_of(immediate));
                    render_pass.draw(0..6, 0..1);
                }
            }
            DrawBatch::SvgTexture {
                node, immediate, ..
            } => {
                if let Some(svg_res) = svg_textures.get(node) {
                    if active_pipeline != Some(ActivePipeline::Texture) {
                        render_pass.set_pipeline(&pipelines.texture);
                        active_pipeline = Some(ActivePipeline::Texture);
                    }
                    render_pass.set_bind_group(0, svg_res.bind_group(), &[]);
                    render_pass.set_immediates(0, bytemuck::bytes_of(immediate));
                    render_pass.draw(0..6, 0..1);
                }
            }
            DrawBatch::BlurredGroup {
                slot, immediate, ..
            } => {
                if let Some(slot) = blur_slots.get(*slot) {
                    if active_pipeline != Some(ActivePipeline::Texture) {
                        render_pass.set_pipeline(&pipelines.texture);
                        active_pipeline = Some(ActivePipeline::Texture);
                    }
                    render_pass.set_bind_group(0, &slot.out().bind_group, &[]);
                    render_pass.set_immediates(0, bytemuck::bytes_of(immediate));
                    render_pass.draw(0..6, 0..1);
                }
            }
        }
        if let Some(timer) = timer.as_deref_mut() {
            timer.mark(render_pass, kind);
        }
    }
}
