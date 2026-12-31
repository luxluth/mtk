//! The scene kept from one frame to the next, patched in place when little changed.

use super::clip;
use super::commands::{DrawBatch, prepare_commands, prepare_debug_highlight, push_solid_quad};
use super::content_blur;
use super::content_blur::{BlurPlan, ContentBlur, Item};
use super::glass::{self, Layer};
use super::quad_batch::{QuadBatch, QuadInstance};
use super::scene_data::SceneData;
use super::text_batch::RenderTextData;
use super::textures::Textures;
use super::visibility::compute_effective_opacity;
use crate::render::RenderCommandKind;
use std::collections::HashMap;
use winit::dpi::PhysicalSize;

#[derive(Default)]
pub(super) struct RetainedScene {
    pub(super) valid: bool,
    pub(super) render_list_gen: u64,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) scale_factor: f32,
    pub(super) focused_node: Option<crate::Node>,
    pub(super) highlight_node: Option<crate::Node>,
    pub(super) morph_suppressed_count: usize,
    pub(super) opacity_groups: std::collections::HashSet<crate::Node>,
    /// See [`super::glass`].
    pub(super) layers: Vec<Layer>,
    /// The layer being prepared.
    layer: usize,
    pub(super) resource_topology_rev: u64,
    pub(super) blur_plan: Option<BlurPlan>,
    /// Where the quads of each box in `top` are.
    quad_slots: HashMap<crate::Node, QuadSlot>,
    /// The boxes in `top` that draw a texture and quads: not patched.
    mixed_nodes: std::collections::HashSet<crate::Node>,
    /// How many quads to keep for the boxes that have had more than they do
    /// now, or may: they come back without building the scene again.
    room: HashMap<crate::Node, usize>,
    /// `node -> (cmd_index, layer, batch_idx)` for textured `DrawQuad` in `top`.
    tex_slots: HashMap<crate::Node, (usize, usize, usize)>,
    /// Cached effective opacity per node, to detect ancestor opacity changes.
    node_opacity: HashMap<crate::Node, f32>,
    /// Cached `BackgroundClip::Text` flag per node.
    node_clip_text: HashMap<crate::Node, bool>,
    /// The corner radii of the nodes that clip.
    clip_radii: HashMap<crate::Node, crate::Radius>,
    /// Nodes with `blur > 0.0` at the time `blur_plan` was built.
    blur_roots: std::collections::HashSet<crate::Node>,
    /// Nodes inside any `ContentBlur` group.
    blurred_members: std::collections::HashSet<crate::Node>,
    /// Nodes that emitted `ScrollbarV` or `ScrollbarH` in `top`.
    scrollbar_nodes: std::collections::HashSet<crate::Node>,
}

/// The quads a box draws, and after them, those it could.
#[derive(Clone, Copy)]
struct QuadSlot {
    cmd: usize,
    start: usize,
    count: usize,
}

/// A quad that is a point: the GPU draws nothing for it.
fn no_quad() -> QuadInstance {
    bytemuck::Zeroable::zeroed()
}

pub(super) struct RetainPatchResult {
    pub(super) blur_cached: u32,
}

/// Prepares the draw list `top` into the batches of each of its layers.
#[allow(clippy::too_many_arguments)]
pub(super) fn prepare_layers(
    top: &[Item],
    layers: &[Layer],
    cmds: &[crate::render::RenderCommand<'_>],
    plan: Option<&BlurPlan>,
    content_blur: &ContentBlur,
    screen: PhysicalSize<u32>,
    text_ranges: &HashMap<usize, RenderTextData>,
    textures: &Textures,
    context: &crate::Context,
    scene_data: &mut SceneData,
    quads: &mut Vec<QuadInstance>,
    batches: &mut Vec<Vec<DrawBatch>>,
    mut retained: Option<&mut RetainedScene>,
) {
    if let Some(ret) = retained.as_deref_mut() {
        ret.quad_slots.clear();
        ret.tex_slots.clear();
        ret.mixed_nodes.clear();
        ret.node_opacity.clear();
        ret.node_clip_text.clear();
        ret.clip_radii.clear();
        ret.blur_roots.clear();
        ret.blurred_members.clear();
        ret.scrollbar_nodes.clear();
    }
    batches.resize_with(layers.len() + 1, Vec::new);
    for (i, batches) in batches.iter_mut().enumerate() {
        let start = i.checked_sub(1).map_or(0, |i| layers[i].first);
        let end = layers.get(i).map_or(top.len(), |next| next.first);
        if let Some(ret) = retained.as_deref_mut() {
            ret.layer = i;
        }
        batches.clear();
        prepare_items_retained(
            &top[start..end],
            None,
            cmds,
            plan,
            content_blur,
            screen,
            text_ranges,
            textures,
            context,
            scene_data,
            quads,
            batches,
            retained.as_deref_mut(),
        );
    }
    prepare_debug_highlight(context, quads, &mut batches[layers.len()]);
}

pub(super) fn prepare_items_retained(
    items: &[Item],
    unclip: Option<crate::Node>,
    cmds: &[crate::render::RenderCommand<'_>],
    plan: Option<&BlurPlan>,
    content_blur: &ContentBlur,
    screen: PhysicalSize<u32>,
    text_ranges: &HashMap<usize, RenderTextData>,
    textures: &Textures,
    context: &crate::Context,
    scene_data: &mut SceneData,
    quad_instances: &mut Vec<QuadInstance>,
    draw_batches: &mut Vec<DrawBatch>,
    mut retained: Option<&mut RetainedScene>,
) {
    let mut k = 0;
    while k < items.len() {
        let start = k;
        while k < items.len() && matches!(items[k], Item::Cmd(_)) {
            k += 1;
        }
        if k > start {
            if let Some(ret) = retained.as_deref_mut() {
                for item in &items[start..k] {
                    let Item::Cmd(i) = *item else { continue };
                    let cmd = cmds[i].clone();
                    let node = cmd.node();
                    let eff_alpha = compute_effective_opacity(context, node);
                    ret.node_opacity.insert(node, eff_alpha);
                    let is_clip_text = context
                        .effects
                        .get(&node)
                        .is_some_and(|e| e.background_clip == crate::effects::BackgroundClip::Text);
                    ret.node_clip_text.insert(node, is_clip_text);
                    if clip::clips(context, node) {
                        ret.clip_radii.insert(node, radius_of(context, node));
                    }

                    let q_start = quad_instances.len();
                    let b_start = draw_batches.len();
                    prepare_commands(
                        std::iter::once((i, cmd)),
                        unclip,
                        screen,
                        text_ranges,
                        textures,
                        context,
                        scene_data,
                        quad_instances,
                        draw_batches,
                    );
                    let is_texture = |batch: &DrawBatch| {
                        matches!(
                            batch,
                            DrawBatch::CanvasTexture { .. }
                                | DrawBatch::ImageTexture { .. }
                                | DrawBatch::SvgTexture { .. }
                        )
                    };
                    let textured = draw_batches[b_start..].iter().any(is_texture);
                    if cmds[i].kind() == RenderCommandKind::DrawQuad {
                        if !textured {
                            let room = ret.room.get(&node).copied().unwrap_or(0);
                            while quad_instances.len() - q_start < room {
                                push_solid_quad(quad_instances, draw_batches, no_quad());
                            }
                            let slot = QuadSlot {
                                cmd: i,
                                start: q_start,
                                count: quad_instances.len() - q_start,
                            };
                            ret.quad_slots.insert(node, slot);
                        } else if quad_instances.len() == q_start {
                            ret.tex_slots.insert(node, (i, ret.layer, b_start));
                        } else {
                            ret.mixed_nodes.insert(node);
                        }
                    } else if matches!(
                        cmds[i].kind(),
                        RenderCommandKind::ScrollbarV | RenderCommandKind::ScrollbarH
                    ) {
                        ret.scrollbar_nodes.insert(node);
                    }
                }
            } else {
                let run = items[start..k].iter().filter_map(|item| match *item {
                    Item::Cmd(i) => Some((i, cmds[i].clone())),
                    Item::Group(_) => None,
                });
                prepare_commands(
                    run,
                    unclip,
                    screen,
                    text_ranges,
                    textures,
                    context,
                    scene_data,
                    quad_instances,
                    draw_batches,
                );
            }
        }
        if let Some(Item::Group(g)) = items.get(k).copied() {
            if let Some(group) = plan.map(|p| &p.groups[g])
                && group.is_visible()
                && let Some((slot_idx, slot)) = content_blur.group_slot(g)
            {
                let clip_shapes = match (group.clip, group.unclip) {
                    (Some(c), Some(node)) => {
                        let scale = context.scale_factor.max(0.1);
                        let logical = crate::style::Rect {
                            x: c.x / scale,
                            y: c.y / scale,
                            w: c.w / scale,
                            h: c.h / scale,
                        };
                        scene_data.push_clip(&clip::clip_shapes(context, node, logical))
                    }
                    _ => 0.0,
                };
                draw_batches.push(DrawBatch::BlurredGroup {
                    slot: slot_idx,
                    immediate: content_blur::composite_immediate(
                        group,
                        slot,
                        screen.width,
                        screen.height,
                        clip_shapes,
                    ),
                    clip: group.clip,
                });
            }
            k += 1;
        }
    }
}

impl RetainedScene {
    pub(super) fn finish_build(
        &mut self,
        context: &crate::Context,
        layers: Vec<Layer>,
        plan: Option<BlurPlan>,
        screen: PhysicalSize<u32>,
        resource_topology_rev: u64,
    ) {
        self.valid = true;
        self.render_list_gen = context.layout.render_list_generation;
        self.width = screen.width;
        self.height = screen.height;
        self.scale_factor = context.scale_factor.max(0.1);
        self.focused_node = context.focused_node();
        self.highlight_node = context.highlight_node;
        self.morph_suppressed_count = context.morph_suppressed_nodes.len();
        self.opacity_groups.clone_from(&context.opacity_groups);
        self.layers = layers;
        self.room.retain(|n, _| self.quad_slots.contains_key(n));
        self.resource_topology_rev = resource_topology_rev;
        if let Some(ref p) = plan {
            for g in &p.groups {
                self.blur_roots.insert(g.root);
                for item in &g.items {
                    if let Item::Cmd(ci) = *item
                        && let Some(cmd) = context.render_command(ci)
                    {
                        self.blurred_members.insert(cmd.node());
                    }
                }
            }
        }
        self.blur_plan = plan;
    }
}

pub(super) fn collect_descendants(
    context: &crate::Context,
    root: crate::Node,
    out: &mut Vec<crate::Node>,
) {
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        out.push(n);
        let mut child = n.first_child(context);
        while let Some(c) = child {
            stack.push(c);
            child = c.next_sibling(context);
        }
    }
}

pub(super) fn upload_quads_diff(
    quad_batch: &mut QuadBatch,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    quads: &[QuadInstance],
    prev: &mut Vec<QuadInstance>,
    no_cache: bool,
) -> usize {
    quad_batch.upload_scene_data(queue);
    if quads.len() > quad_batch.capacity {
        quad_batch.ensure_capacity(device, quads.len());
        prev.clear();
    }
    if !no_cache && quads.len() == prev.len() {
        let mut first = None;
        let mut last = 0usize;
        for (i, (a, b)) in quads.iter().zip(prev.iter()).enumerate() {
            if bytemuck::bytes_of(a) != bytemuck::bytes_of(b) {
                if first.is_none() {
                    first = Some(i);
                }
                last = i;
            }
        }
        let Some(lo) = first else {
            return 0;
        };
        quad_batch.upload_range(queue, lo, &quads[lo..=last]);
        prev[lo..=last].copy_from_slice(&quads[lo..=last]);
        (last - lo + 1) * std::mem::size_of::<QuadInstance>()
    } else {
        quad_batch.upload(queue, quads);
        prev.clear();
        prev.extend_from_slice(quads);
        std::mem::size_of_val(quads)
    }
}

fn radius_of(context: &crate::Context, node: crate::Node) -> crate::Radius {
    let effects = context.effects.get(&node);
    effects.map(|e| e.border.radius.clone()).unwrap_or_default()
}

/// Whether `node` clips to other corners than in the retained scene.
fn clip_looks_changed(
    retained: &RetainedScene,
    context: &crate::Context,
    node: crate::Node,
) -> bool {
    clip::clips(context, node) && retained.clip_radii.get(&node) != Some(&radius_of(context, node))
}

/// Whether a change of `node`'s effects shows on its descendants: its opacity,
/// its `BackgroundClip::Text` or the corners it clips to changed since the
/// retained scene. A node that draws
/// nothing itself is not in that scene, so its old opacity is unknown: it counts
/// as changed.
pub(super) fn subtree_looks_changed(
    retained: &RetainedScene,
    context: &crate::Context,
    node: crate::Node,
) -> bool {
    let (Some(&opacity), Some(&clip_text)) = (
        retained.node_opacity.get(&node),
        retained.node_clip_text.get(&node),
    ) else {
        return true;
    };
    clip_looks_changed(retained, context, node)
        || (opacity - compute_effective_opacity(context, node)).abs() > 1e-6
        || clip_text
            != context
                .effects
                .get(&node)
                .is_some_and(|e| e.background_clip == crate::effects::BackgroundClip::Text)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn try_retain_and_patch_scene(
    retained: &mut RetainedScene,
    context: &crate::Context,
    cmds: &[crate::render::RenderCommand<'_>],
    text_out: &super::text_batch::TextPrepareOutput,
    text_ranges: &HashMap<usize, RenderTextData>,
    screen: PhysicalSize<u32>,
    resource_topology_rev: u64,
    no_cache: bool,
    textures: &Textures,
    quad_instances: &mut [QuadInstance],
    batches: &mut [Vec<DrawBatch>],
    quad_batch: &mut QuadBatch,
    last_uploaded_quads: &mut [QuadInstance],
    queue: &wgpu::Queue,
) -> Option<RetainPatchResult> {
    let scale = context.scale_factor.max(0.1);
    if no_cache
        || !retained.valid
        || retained.render_list_gen != context.layout.render_list_generation
        || retained.width != screen.width
        || retained.height != screen.height
        || (retained.scale_factor - scale).abs() > 1e-6
        || retained.focused_node != context.focused_node()
        || retained.highlight_node != context.highlight_node
        || retained.morph_suppressed_count != context.morph_suppressed_nodes.len()
        || retained.opacity_groups != context.opacity_groups
        || retained.resource_topology_rev != resource_topology_rev
        || text_out.decorations_changed
        || text_out.full_rebuild
        || quad_batch.scene_data.is_full()
    {
        return None;
    }

    // If any node in dirty_effects has a blur, fall back to full rebuild.
    for &n in &context.dirty_effects {
        let eff = context.effects.get(&n);
        let has_blur = eff.is_some_and(|e| e.blur > 0.0);
        // The clip of a text is in its batch, which is not patched.
        if has_blur || retained.blur_roots.contains(&n) || clip_looks_changed(retained, context, n)
        {
            return None;
        }
    }

    // Glass that moved, or blurs otherwise, or now covers something: the
    // layers are not the same.
    let is_glass = |n| context.effects.get(n).is_some_and(|e| e.is_glass());
    if !retained.layers.is_empty() || context.dirty_effects.iter().any(is_glass) {
        let all: Vec<Item>;
        let plan = retained.blur_plan.as_ref();
        let top = match plan {
            Some(plan) => &plan.top,
            None => {
                all = (0..cmds.len()).map(Item::Cmd).collect();
                &all
            }
        };
        if glass::layers(context, cmds, plan, top, screen) != retained.layers {
            return None;
        }
    }

    // Expand dirty_effects to descendants if opacity or BackgroundClip::Text changed.
    let mut affected: std::collections::HashSet<crate::Node> =
        std::collections::HashSet::with_capacity(context.dirty_effects.len());
    let mut desc = Vec::new();
    for &n in &context.dirty_effects {
        affected.insert(n);
        if subtree_looks_changed(retained, context, n) {
            desc.clear();
            collect_descendants(context, n, &mut desc);
            affected.extend(desc.iter().copied());
        }
    }

    // If any affected node or dirty text command is inside a ContentBlur group,
    // or has scrollbar quads (whose quad slots are not tracked per-node), fall back.
    if affected.iter().any(|n| {
        retained.blurred_members.contains(n)
            || retained.scrollbar_nodes.contains(n)
            || retained.mixed_nodes.contains(n)
    }) || text_out.dirty_cmds.iter().any(|&ci| {
        cmds.get(ci)
            .is_some_and(|c| retained.blurred_members.contains(&c.node()))
    }) {
        return None;
    }

    let mut patch_quads = Vec::new();
    let mut patch_batches = Vec::new();
    let mut dirty_quad_ranges: Vec<(usize, usize)> = Vec::new();

    for &node in &affected {
        if let Some(&slot) = retained.quad_slots.get(&node) {
            let cmd = cmds.get(slot.cmd)?;
            patch_quads.clear();
            patch_batches.clear();
            prepare_commands(
                std::iter::once((slot.cmd, cmd.clone())),
                None,
                screen,
                text_ranges,
                textures,
                context,
                &mut quad_batch.scene_data,
                &mut patch_quads,
                &mut patch_batches,
            );
            if patch_quads.len() != slot.count {
                let most = patch_quads.len().max(slot.count);
                retained.room.insert(node, most);
                if most > slot.count {
                    return None;
                }
                patch_quads.resize(most, no_quad());
            }
            if slot.count > 0 {
                let range = slot.start..slot.start + slot.count;
                quad_instances[range].copy_from_slice(&patch_quads);
                dirty_quad_ranges.push((slot.start, slot.count));
            }
            retained
                .node_opacity
                .insert(node, compute_effective_opacity(context, node));
            retained.node_clip_text.insert(
                node,
                context
                    .effects
                    .get(&node)
                    .is_some_and(|e| e.background_clip == crate::effects::BackgroundClip::Text),
            );
        } else if let Some(&(cmd_idx, layer, b_idx)) = retained.tex_slots.get(&node) {
            let cmd = cmds.get(cmd_idx)?;
            patch_quads.clear();
            patch_batches.clear();
            prepare_commands(
                std::iter::once((cmd_idx, cmd.clone())),
                None,
                screen,
                text_ranges,
                textures,
                context,
                &mut quad_batch.scene_data,
                &mut patch_quads,
                &mut patch_batches,
            );
            if patch_batches.len() != 1 || !patch_quads.is_empty() {
                return None;
            }
            batches[layer][b_idx] = patch_batches.pop().unwrap();
            retained
                .node_opacity
                .insert(node, compute_effective_opacity(context, node));
        }
    }

    quad_batch.upload_scene_data(queue);
    if !dirty_quad_ranges.is_empty() {
        let can_diff = last_uploaded_quads.len() == quad_instances.len();
        let mut upload_spans: Vec<(usize, usize)> = Vec::with_capacity(dirty_quad_ranges.len());
        for (start, count) in dirty_quad_ranges {
            let end = start + count;
            if can_diff
                && bytemuck::cast_slice::<QuadInstance, u8>(&quad_instances[start..end])
                    == bytemuck::cast_slice::<QuadInstance, u8>(&last_uploaded_quads[start..end])
            {
                continue;
            }
            upload_spans.push((start, end));
        }
        if !upload_spans.is_empty() {
            upload_spans.sort_unstable_by_key(|&(start, _)| start);
            let mut coalesced: Vec<(usize, usize)> = Vec::with_capacity(upload_spans.len());
            for (start, end) in upload_spans {
                if let Some(last) = coalesced.last_mut()
                    && start <= last.1 + 4
                {
                    last.1 = last.1.max(end);
                } else {
                    coalesced.push((start, end));
                }
            }
            for (start, end) in coalesced {
                quad_batch.upload_range(queue, start, &quad_instances[start..end]);
                if can_diff {
                    last_uploaded_quads[start..end].copy_from_slice(&quad_instances[start..end]);
                }
            }
        }
    }

    let blur_cached = retained.blur_plan.as_ref().map_or(0, |p| {
        p.groups.iter().filter(|g| g.is_visible()).count() as u32
    });
    Some(RetainPatchResult { blur_cached })
}
