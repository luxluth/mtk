//! Draws the blurred groups that changed, and keeps the others.

use super::Renderer;
use super::commands::DrawBatch;
use super::content_blur::{BlurPlan, ContentBlur};
use super::execute::execute_draw_batches;
use super::pipelines::Pipelines;
use super::quad_batch::QuadBatch;
use super::signature::group_local_signature;
use super::textures::Textures;
use winit::dpi::PhysicalSize;

/// Evaluates local-space content signatures for each blurred group (innermost
/// first) so groups that only moved by pure translation reuse their cached
/// `out` texture at the shifted screen offset without re-preparing batches or
/// re-running Gaussian passes.
#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate_blur_group_caches(
    plan: &BlurPlan,
    cmds: &[crate::render::RenderCommand<'_>],
    context: &crate::Context,
    atlas_generation: u64,
    no_cache: bool,
    textures: &Textures,
    text_ranges: &std::collections::HashMap<usize, super::text_batch::RenderTextData>,
    content_blur: &mut ContentBlur,
) {
    for g in (0..plan.groups.len()).rev() {
        let group = &plan.groups[g];
        let Some(&slot_idx) = content_blur.group_slots.get(g) else {
            continue;
        };
        if !group.is_visible() {
            content_blur.slots[slot_idx].dirty = false;
            continue;
        }

        let sig = group_local_signature(
            g,
            plan,
            cmds,
            context,
            atlas_generation,
            textures,
            text_ranges,
            content_blur,
        );

        let slot = &mut content_blur.slots[slot_idx];
        let mut dx = group.origin_phys[0] - slot.captured_origin[0];
        let mut dy = group.origin_phys[1] - slot.captured_origin[1];
        let mut reusable = !no_cache && slot.signature == Some(sig);
        if group.sigma == 0.0 {
            // Between two pixels, a sharp picture would soften.
            reusable &= (dx - dx.round()).abs() < 0.01 && (dy - dy.round()).abs() < 0.01;
            (dx, dy) = (dx.round(), dy.round());
        }
        if reusable {
            slot.dirty = false;
            slot.draw_pos = [
                slot.captured_bounds[0] as f32 + dx,
                slot.captured_bounds[1] as f32 + dy,
            ];
        } else {
            slot.dirty = true;
            slot.pending_sig = sig;
            slot.captured_origin = group.origin_phys;
            slot.captured_bounds = group.bounds;
            slot.draw_pos = [group.bounds[0] as f32, group.bounds[1] as f32];
        }
    }
}

/// Draws each dirty blurred group into the scratch texture and blurs it into its
/// slot, innermost first; clean groups keep their cached `out` texture.
/// Returns `(redrawn_groups, cached_groups)`.
#[allow(clippy::too_many_arguments)]
pub(super) fn encode_blur_groups(
    encoder: &mut wgpu::CommandEncoder,
    plan: &BlurPlan,
    group_batches: &[Vec<DrawBatch>],
    screen: PhysicalSize<u32>,
    pipelines: &Pipelines,
    text_bind_group: &wgpu::BindGroup,
    quad_batch: &QuadBatch,
    textures: &Textures,
    content_blur: &mut ContentBlur,
    mut timer: Option<&mut crate::windowing::frame_stats::GpuTimer>,
) -> (u32, u32) {
    let mut redrawn = 0u32;
    let mut cached = 0u32;

    for g in (0..plan.groups.len()).rev() {
        let group = &plan.groups[g];
        if !group.is_visible() {
            continue;
        }
        let Some(&slot_idx) = content_blur.group_slots.get(g) else {
            continue;
        };

        if !content_blur.slots[slot_idx].dirty {
            cached += 1;
            continue;
        }

        {
            let needs_full_clear = content_blur.take_scratch_needs_clear();
            let [bx, by, bw, bh] = group.bounds;
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Content Blur Group Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: content_blur.scratch_view(),
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: if needs_full_clear {
                            wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
                        } else {
                            wgpu::LoadOp::Load
                        },
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: timer.as_deref_mut().map(|t| t.pass("blur draw")),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            if !needs_full_clear {
                pass.set_scissor_rect(bx, by, bw, bh);
                pass.set_pipeline(&pipelines.clear_rect);
                pass.draw(0..3, 0..1);
            }
            // No frosted glass inside a blurred group: there is no backdrop
            // to blur there.
            execute_draw_batches(
                &mut pass,
                &group_batches[g],
                screen,
                Some((bx, by, bw, bh)),
                pipelines,
                &pipelines.dummy_solid_bind_group,
                text_bind_group,
                quad_batch,
                textures,
                &content_blur.slots,
                None,
            );
        }
        content_blur.blur(encoder, slot_idx, group, timer.as_deref_mut());
        content_blur.slots[slot_idx].signature = Some(content_blur.slots[slot_idx].pending_sig);
        content_blur.slots[slot_idx].dirty = false;
        redrawn += 1;
    }

    (redrawn, cached)
}

impl Renderer {
    /// Draws the frame's dirty blurred groups and reuses cached ones (see [`encode_blur_groups`]).
    pub(super) fn draw_blur_groups(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        plan: Option<&BlurPlan>,
        group_batches: &[Vec<DrawBatch>],
    ) {
        if let Some(plan) = plan {
            let (redrawn, cached) = encode_blur_groups(
                encoder,
                plan,
                group_batches,
                self.size,
                &self.pipelines,
                &self.text_batch.bind_group,
                &self.quad_batch,
                &self.textures,
                &mut self.content_blur,
                self.gpu_timer.as_mut(),
            );
            self.timings.blur_groups += redrawn;
            self.timings.blur_groups_cached += cached;
        }
    }
}
