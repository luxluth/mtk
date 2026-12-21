use super::atlas::{Atlas, CacheKey};
use crate::TextRenderInfo;
use crate::render::RenderCommandKind;
use crate::style::TextStyle;
use bytemuck::{Pod, Zeroable};
use parley::layout::{Affinity, PositionedLayoutItem};
use parley::{Cursor, Selection};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

/// Individual glyph GPU instance payload.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct TextInstance {
    pub pos: [f32; 2],
    pub size: [f32; 2],
    pub uv_pos: [f32; 2],
    pub uv_size: [f32; 2],
    pub color: [f32; 4],
    /// Glyph space to screen: linear part (a, b, c, d) and translation.
    /// Identity for text drawn untransformed (or only moved), whose glyphs
    /// are placed on whole screen pixels directly.
    pub transform: [f32; 4],
    pub translate: [f32; 2],
    pub _pad: [f32; 2],
}

/// Position and color of a text decoration line (underline or strikethrough).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DecorationLine {
    pub rect: [f32; 4],
    pub color: [f32; 4],
}

/// Metadata and sub-rectangles for a single text command.
pub struct RenderTextData {
    pub glyphs: std::ops::Range<usize>,
    pub glyph_bounds: Option<[f32; 4]>,
    pub selections: Vec<[f32; 4]>,
    pub strikethroughs: Vec<DecorationLine>,
    pub underlines: Vec<DecorationLine>,
    pub caret: Option<[f32; 4]>,
    pub selection_bg: [f32; 4],
    pub caret_color: [f32; 4],
    pub alpha: f32,
    pub had_clip_text: bool,
    /// Layout space to screen (logical pixels) for the rectangles above,
    /// which are in layout space.
    pub transform: crate::layout::Affine,
}

/// Result of [`TextBatch::prepare`].
pub struct TextPrepareOutput {
    pub focused_caret: Option<[f32; 4]>,
    pub decorations_changed: bool,
    pub dirty_cmds: Vec<usize>,
    pub full_rebuild: bool,
}

/// Manages glyph instance generation, text decorations (carets, selections, underlines),
/// and the GPU instance storage buffer.
pub struct TextBatch {
    pub buffer: wgpu::Buffer,
    pub bind_group: wgpu::BindGroup,
    pub capacity: usize,
    pub scratch_instances: Vec<TextInstance>,
    /// Retained per-command text metadata, indexed by command index in `render_list`.
    pub retained_ranges: HashMap<usize, RenderTextData>,
    retained_text_cmds: Vec<(
        usize,
        crate::Node,
        crate::layout::Computed,
        crate::layout::Affine,
    )>,
    retained_render_list_len: usize,
    pub last_uploaded_bytes: usize,
    last_focused_caret: Option<[f32; 4]>,
    last_focused_node: Option<crate::Node>,
    last_scale_factor: f32,
    last_render_list_gen: u64,
    retained_valid: bool,
    /// Each drawn text node's glyphs, reused while nothing about them
    /// changes; nodes not drawn in a frame are dropped.
    node_glyphs: foldhash::HashMap<crate::Node, NodeGlyphs>,
    frame: u64,
    atlas_generation: u64,
}

impl TextBatch {
    pub fn new(
        device: &wgpu::Device,
        text_bind_group_layout: &wgpu::BindGroupLayout,
        atlas_view: &wgpu::TextureView,
        atlas_sampler: &wgpu::Sampler,
    ) -> Self {
        let capacity = 1024;
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Text Instance Storage Buffer"),
            size: (capacity * std::mem::size_of::<TextInstance>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Text Bind Group"),
            layout: text_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(atlas_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(atlas_sampler),
                },
            ],
        });

        Self {
            buffer,
            bind_group,
            capacity,
            scratch_instances: Vec::with_capacity(capacity),
            retained_ranges: HashMap::new(),
            retained_text_cmds: Vec::new(),
            retained_render_list_len: 0,
            last_uploaded_bytes: 0,
            last_focused_caret: None,
            last_focused_node: None,
            last_scale_factor: 1.0,
            last_render_list_gen: 0,
            retained_valid: false,
            node_glyphs: Default::default(),
            frame: 0,
            atlas_generation: 0,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare_one_command(
        node_glyphs: &mut foldhash::HashMap<crate::Node, NodeGlyphs>,
        frame: u64,
        atlas: &mut Atlas,
        queue: &wgpu::Queue,
        text_ctx: &mut crate::text::TextContext,
        context: &crate::Context,
        cmd: &crate::render::RenderCommand<'_>,
        scale_factor: f32,
        text_instances: &mut Vec<TextInstance>,
    ) -> Option<(RenderTextData, Option<[f32; 4]>)> {
        let start = text_instances.len() as u32;
        let node = cmd.node();
        let text = node.get_text(context)?;
        let NodeRenderState {
            alpha,
            full_alpha,
            clip_text: text_effects,
        } = node_render_state(context, node);
        if full_alpha <= 0.0 {
            return Some((
                RenderTextData {
                    glyphs: (start as usize)..(start as usize),
                    glyph_bounds: None,
                    selections: Vec::new(),
                    strikethroughs: Vec::new(),
                    underlines: Vec::new(),
                    caret: None,
                    selection_bg: [0.0; 4],
                    caret_color: [0.0; 4],
                    alpha: 0.0,
                    had_clip_text: false,
                    transform: cmd.transform(),
                },
                None,
            ));
        }
        let units = text_ctx.units;

        let computed = cmd.computed();
        let constraints = node.get_constraints(context).unwrap_or_default();

        let inner_w = (computed.w - computed.padding.left - computed.padding.right).max(0.0);
        let inner_h = (computed.h - computed.padding.top - computed.padding.bottom).max(0.0);

        let default_style = TextStyle::default();
        let (text_style, cursor, selection, preedit_range, spans) =
            if let Some(info) = node.get_text_userdata::<TextRenderInfo>(context) {
                (
                    &info.style,
                    info.cursor,
                    info.selection,
                    info.preedit_range,
                    &info.spans[..],
                )
            } else if let Some(style) = node.get_text_userdata::<TextStyle>(context) {
                (style, None, None, None, &[][..])
            } else {
                (&default_style, None, None, None, &[][..])
            };

        let layout_entry = text_ctx.get_or_create_layout(
            text,
            text_style,
            inner_w,
            selection,
            preedit_range,
            spans,
        );
        let layout = &layout_entry.layout;
        let actual_text_width = layout_entry.actual_text_width;
        let actual_text_height = layout_entry.actual_text_height;

        let horizontal_offset = match text_style.alignment {
            parley::layout::Alignment::Center => ((inner_w - actual_text_width) / 2.0).max(0.0),
            parley::layout::Alignment::End | parley::layout::Alignment::Right => {
                (inner_w - actual_text_width).max(0.0)
            }
            _ => 0.0,
        };

        let vertical_offset = match text_style.vertical_alignment {
            crate::style::VerticalAlignment::Top => 0.0,
            crate::style::VerticalAlignment::Center => {
                ((inner_h - actual_text_height) / 2.0).max(0.0)
            }
            crate::style::VerticalAlignment::Bottom => (inner_h - actual_text_height).max(0.0),
        };

        let text_x = computed.x + computed.padding.left + horizontal_offset - constraints.scroll.x;
        let text_y = computed.y + computed.padding.top + vertical_offset - constraints.scroll.y;

        let world = cmd.transform().scaled_space(scale_factor);
        let moved_only = world.is_translation();
        let (shift_x, shift_y, instance_transform, instance_translate) = if moved_only {
            (world.e, world.f, [1.0, 0.0, 0.0, 1.0], [0.0, 0.0])
        } else {
            (
                0.0,
                0.0,
                [world.a, world.b, world.c, world.d],
                [world.e, world.f],
            )
        };

        let base_x = text_x * scale_factor + shift_x;
        let base_y = text_y * scale_factor + shift_y;
        let base_quarters = (base_x * 4.0).round();
        let phase = (base_quarters as i64).rem_euclid(4) as u8;
        let pixel_x = (base_quarters - phase as f32) * 0.25;

        let fresh;
        let glyphs: &[CachedGlyph] = if let Some(eff) = text_effects {
            let mut out = Vec::new();
            build_glyphs(
                &mut out,
                layout,
                scale_factor,
                phase,
                Some((eff, actual_text_width, actual_text_height)),
                atlas,
                queue,
                &mut text_ctx.scale_cx,
            );
            fresh = out;
            &fresh
        } else {
            let entry = node_glyphs.entry(node).or_insert_with(|| NodeGlyphs {
                layout: layout_entry.clone(),
                scale_factor,
                phase,
                frame: 0,
                stale: true,
                glyphs: Vec::new(),
            });
            if entry.stale
                || !Arc::ptr_eq(&entry.layout, &layout_entry)
                || entry.scale_factor != scale_factor
                || entry.phase != phase
            {
                entry.layout = layout_entry.clone();
                entry.scale_factor = scale_factor;
                entry.phase = phase;
                entry.stale = false;
                entry.glyphs.clear();
                build_glyphs(
                    &mut entry.glyphs,
                    layout,
                    scale_factor,
                    phase,
                    None,
                    atlas,
                    queue,
                    &mut text_ctx.scale_cx,
                );
            }
            entry.frame = frame;
            &entry.glyphs
        };

        let mut glyph_bounds: Option<[f32; 4]> = None;
        for g in glyphs {
            let mut color = g.color;
            color[3] *= alpha;
            let baseline = base_y + g.baseline;
            let baseline = if moved_only {
                baseline.round()
            } else {
                baseline
            };
            let gx = pixel_x + g.x;
            let gy = baseline + g.y;
            let (bmin_x, bmin_y, bmax_x, bmax_y) = if moved_only {
                (gx, gy, gx + g.w, gy + g.h)
            } else {
                let [a, b, c, d] = instance_transform;
                let [tx, ty] = instance_translate;
                let corners = [
                    (gx, gy),
                    (gx + g.w, gy),
                    (gx, gy + g.h),
                    (gx + g.w, gy + g.h),
                ];
                let mut x0 = f32::INFINITY;
                let mut y0 = f32::INFINITY;
                let mut x1 = f32::NEG_INFINITY;
                let mut y1 = f32::NEG_INFINITY;
                for (cx, cy) in corners {
                    let sx = a * cx + c * cy + tx;
                    let sy = b * cx + d * cy + ty;
                    x0 = x0.min(sx);
                    y0 = y0.min(sy);
                    x1 = x1.max(sx);
                    y1 = y1.max(sy);
                }
                (x0, y0, x1, y1)
            };
            glyph_bounds = Some(match glyph_bounds {
                Some([x0, y0, x1, y1]) => [
                    x0.min(bmin_x),
                    y0.min(bmin_y),
                    x1.max(bmax_x),
                    y1.max(bmax_y),
                ],
                None => [bmin_x, bmin_y, bmax_x, bmax_y],
            });
            text_instances.push(TextInstance {
                pos: [gx, gy],
                size: [g.w, g.h],
                uv_pos: g.uv_pos,
                uv_size: g.uv_size,
                color,
                transform: instance_transform,
                translate: instance_translate,
                _pad: [0.0; 2],
            });
        }

        let mut caret_rect = None;
        if let Some(c) = cursor {
            let cursor_layout = Cursor::from_byte_index(layout, c, Affinity::Downstream);
            let geom = cursor_layout.geometry(layout, 1.0);
            let mut ch = (geom.y1 - geom.y0) as f32;
            if ch <= 0.0 {
                ch = layout.height();
            }
            if ch <= 0.0 {
                ch = text_style.font_px(&units);
            }
            caret_rect = Some([
                text_x + geom.x0 as f32,
                text_y + geom.y0 as f32,
                (geom.x1 - geom.x0) as f32,
                ch,
            ]);
        }

        let mut selection_rects = Vec::new();
        if let Some((start, end)) = selection {
            let start_cursor = Cursor::from_byte_index(layout, start, Affinity::Downstream);
            let end_cursor = Cursor::from_byte_index(layout, end, Affinity::Upstream);

            let selection_obj = Selection::new(start_cursor, end_cursor);
            for rect in selection_obj.geometry(layout) {
                selection_rects.push([
                    text_x + rect.0.x0 as f32,
                    text_y + rect.0.y0 as f32,
                    (rect.0.x1 - rect.0.x0) as f32,
                    (rect.0.y1 - rect.0.y0) as f32,
                ]);
            }
        }

        let need_strike = text_style.strikethrough || spans.iter().any(|s| s.style.strikethrough);
        let need_under = text_style.underline || spans.iter().any(|s| s.style.underline);
        let mut strikethroughs: Vec<DecorationLine> = Vec::new();
        let mut underlines: Vec<DecorationLine> = Vec::new();
        if need_strike || need_under {
            for line in layout.lines() {
                for item in line.items() {
                    let PositionedLayoutItem::GlyphRun(glyph_run) = item else {
                        continue;
                    };
                    let font_size = glyph_run.run().font_size();
                    let base_y = glyph_run.baseline();
                    let run_x = text_x + glyph_run.offset();
                    let run_w = glyph_run.advance();
                    if run_w <= 0.0 {
                        continue;
                    }

                    if need_strike && let Some(ref decor) = glyph_run.style().strikethrough {
                        let thickness = decor.size.unwrap_or(font_size * 0.08).max(1.5);
                        let offset = decor.offset.unwrap_or(font_size * 0.28);
                        let line_y = text_y + base_y - offset - (thickness * 0.5);
                        let color: [f32; 4] = decor.brush.into();

                        if let Some(last) = strikethroughs.last_mut()
                            && (last.rect[1] - line_y).abs() < 0.2
                            && (last.rect[3] - thickness).abs() < 0.2
                            && last.color == color
                            && (last.rect[0] + last.rect[2] - run_x).abs() < 0.5
                        {
                            last.rect[2] = (run_x + run_w) - last.rect[0];
                        } else {
                            strikethroughs.push(DecorationLine {
                                rect: [run_x, line_y, run_w, thickness],
                                color,
                            });
                        }
                    }

                    if need_under && let Some(ref decor) = glyph_run.style().underline {
                        let thickness = decor.size.unwrap_or(font_size * 0.08).max(1.5);
                        let offset = decor.offset.unwrap_or(font_size * 0.12);
                        let line_y = text_y + base_y + offset;
                        let color: [f32; 4] = decor.brush.into();

                        if let Some(last) = underlines.last_mut()
                            && (last.rect[1] - line_y).abs() < 0.2
                            && (last.rect[3] - thickness).abs() < 0.2
                            && last.color == color
                            && (last.rect[0] + last.rect[2] - run_x).abs() < 0.5
                        {
                            last.rect[2] = (run_x + run_w) - last.rect[0];
                        } else {
                            underlines.push(DecorationLine {
                                rect: [run_x, line_y, run_w, thickness],
                                color,
                            });
                        }
                    }
                }
            }
        }

        if let Some((start, end)) = preedit_range
            && start < end
            && underlines.is_empty()
        {
            let start_cursor = Cursor::from_byte_index(layout, start, Affinity::Downstream);
            let end_cursor = Cursor::from_byte_index(layout, end, Affinity::Upstream);

            let selection_obj = Selection::new(start_cursor, end_cursor);
            let thickness = (text_style.font_px(&units) * 0.08).max(1.5);
            for rect in selection_obj.geometry(layout) {
                let u_x = text_x + rect.0.x0 as f32;
                let u_y = text_y + rect.0.y1 as f32 - (thickness * 0.5);
                let u_w = (rect.0.x1 - rect.0.x0) as f32;
                let u_h = thickness;
                underlines.push(DecorationLine {
                    rect: [u_x, u_y, u_w, u_h],
                    color: text_style.color.into(),
                });
            }
        }

        let end = text_instances.len() as u32;
        let focused_caret = if Some(node) == context.focused_node() {
            caret_rect.map(|[x, y, w, h]| {
                let b = cmd.transform().bounds(crate::style::Rect { x, y, w, h });
                [b.x, b.y, b.w, b.h]
            })
        } else {
            None
        };

        Some((
            RenderTextData {
                glyphs: (start as usize)..(end as usize),
                glyph_bounds,
                selections: selection_rects,
                strikethroughs,
                underlines,
                caret: caret_rect,
                selection_bg: text_style.selection_bg.into(),
                caret_color: text_style.resolved_caret_color().into(),
                alpha,
                had_clip_text: text_effects.is_some(),
                transform: cmd.transform(),
            },
            focused_caret,
        ))
    }

    /// Iterates over text commands in `context`, performs glyph layout and caching,
    /// uploads glyph instances to the GPU storage buffer, and returns change metadata.
    /// The retained map is available at `self.retained_ranges`.
    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        atlas: &mut Atlas,
        text_bind_group_layout: &wgpu::BindGroupLayout,
        context: &crate::Context,
        no_cache: bool,
    ) -> TextPrepareOutput {
        let scale_factor = context.scale_factor.max(0.1);
        let render_list_gen = context.layout.render_list_generation;
        self.frame += 1;
        self.last_uploaded_bytes = 0;
        if no_cache || self.atlas_generation != atlas.generation {
            self.node_glyphs.clear();
            self.atlas_generation = atlas.generation;
            self.retained_valid = false;
        }

        let can_retain = !no_cache
            && self.retained_valid
            && self.last_scale_factor == scale_factor
            && self.last_focused_node == context.focused_node();

        if can_retain {
            let gen_changed = self.last_render_list_gen != render_list_gen;
            let mut topology_ok = !gen_changed;
            if gen_changed && context.layout.render_list.len() == self.retained_render_list_len {
                let text_count = context
                    .render_list()
                    .filter(|c| c.kind() == RenderCommandKind::Text)
                    .count();
                if text_count == self.retained_text_cmds.len() {
                    topology_ok = self.retained_text_cmds.iter().all(|&(ci, node, _, _)| {
                        context.render_command(ci).is_some_and(|c| {
                            c.kind() == RenderCommandKind::Text && c.node() == node
                        })
                    });
                }
            }

            if topology_ok {
                let mut dirty_cmds = Vec::new();
                for &(cmd_index, node, ref prev_comp, prev_tf) in &self.retained_text_cmds {
                    let geom_changed = gen_changed
                        && context.render_command(cmd_index).is_some_and(|c| {
                            c.computed() != *prev_comp || c.transform() != prev_tf
                        });
                    let ancestor_effect_affects = has_dirty_effect_ancestor(context, node)
                        && match self.retained_ranges.get(&cmd_index) {
                            None => true,
                            Some(existing) => {
                                let state = node_render_state(context, node);
                                let draw_alpha = if state.full_alpha <= 0.0 {
                                    0.0
                                } else {
                                    state.alpha
                                };
                                (draw_alpha - existing.alpha).abs() > 1e-6
                                    || state.clip_text.is_some()
                                    || existing.had_clip_text
                            }
                        };
                    if geom_changed || context.dirty_text.contains(&node) || ancestor_effect_affects
                    {
                        dirty_cmds.push(cmd_index);
                    }
                }

                if dirty_cmds.is_empty() {
                    self.last_render_list_gen = render_list_gen;
                    return TextPrepareOutput {
                        focused_caret: self.last_focused_caret,
                        decorations_changed: false,
                        dirty_cmds: Vec::new(),
                        full_rebuild: false,
                    };
                }

                // Try in-place patching of affected text commands.
                let mut can_patch_all = true;
                let mut decorations_changed = false;
                let mut patch_instances = Vec::new();
                let mut patched_entries: Vec<(
                    usize,
                    RenderTextData,
                    Vec<TextInstance>,
                    Option<[f32; 4]>,
                    crate::layout::Computed,
                    crate::layout::Affine,
                )> = Vec::with_capacity(dirty_cmds.len());

                {
                    let mut text_ctx = context.text_context.lock().unwrap();
                    atlas.overflowed = false;
                    for &cmd_index in &dirty_cmds {
                        let Some(cmd) = context.render_command(cmd_index) else {
                            can_patch_all = false;
                            break;
                        };
                        let Some(existing) = self.retained_ranges.get(&cmd_index) else {
                            can_patch_all = false;
                            break;
                        };
                        patch_instances.clear();
                        let Some((mut data, fcaret)) = Self::prepare_one_command(
                            &mut self.node_glyphs,
                            self.frame,
                            atlas,
                            queue,
                            &mut text_ctx,
                            context,
                            &cmd,
                            scale_factor,
                            &mut patch_instances,
                        ) else {
                            can_patch_all = false;
                            break;
                        };
                        if atlas.overflowed || patch_instances.len() != existing.glyphs.len() {
                            can_patch_all = false;
                            break;
                        }
                        data.glyphs = existing.glyphs.clone();
                        if data.glyph_bounds != existing.glyph_bounds
                            || data.selections != existing.selections
                            || data.strikethroughs != existing.strikethroughs
                            || data.underlines != existing.underlines
                            || data.caret != existing.caret
                            || data.transform != existing.transform
                            || (data.alpha != existing.alpha
                                && (!data.selections.is_empty()
                                    || !data.strikethroughs.is_empty()
                                    || !data.underlines.is_empty()
                                    || data.caret.is_some()))
                        {
                            decorations_changed = true;
                        }
                        patched_entries.push((
                            cmd_index,
                            data,
                            patch_instances.clone(),
                            fcaret,
                            cmd.computed(),
                            cmd.transform(),
                        ));
                    }
                }

                if can_patch_all {
                    let mut upload_ranges: Vec<(usize, usize)> =
                        Vec::with_capacity(patched_entries.len());
                    let mut actually_dirty_cmds = Vec::with_capacity(patched_entries.len());
                    for (cmd_index, data, instances, fcaret, comp, tf) in patched_entries {
                        let range = data.glyphs.clone();
                        let glyphs_changed = !instances.is_empty()
                            && bytemuck::cast_slice::<TextInstance, u8>(&instances)
                                != bytemuck::cast_slice::<TextInstance, u8>(
                                    &self.scratch_instances[range.clone()],
                                );
                        let meta_changed =
                            self.retained_ranges.get(&cmd_index).is_none_or(|existing| {
                                data.glyph_bounds != existing.glyph_bounds
                                    || data.selections != existing.selections
                                    || data.strikethroughs != existing.strikethroughs
                                    || data.underlines != existing.underlines
                                    || data.caret != existing.caret
                                    || data.transform != existing.transform
                                    || (data.alpha - existing.alpha).abs() > 1e-6
                                    || data.had_clip_text != existing.had_clip_text
                            });

                        if glyphs_changed {
                            self.scratch_instances[range.clone()].copy_from_slice(&instances);
                            upload_ranges.push((range.start, range.end));
                        }
                        if glyphs_changed || meta_changed {
                            actually_dirty_cmds.push(cmd_index);
                        }
                        if context
                            .render_command(cmd_index)
                            .is_some_and(|c| Some(c.node()) == context.focused_node())
                        {
                            self.last_focused_caret = fcaret;
                        }
                        self.retained_ranges.insert(cmd_index, data);
                        if let Some(entry) = self
                            .retained_text_cmds
                            .iter_mut()
                            .find(|(ci, _, _, _)| *ci == cmd_index)
                        {
                            entry.2 = comp;
                            entry.3 = tf;
                        }
                    }

                    let mut uploaded = 0usize;
                    if !upload_ranges.is_empty() {
                        upload_ranges.sort_unstable_by_key(|&(start, _)| start);
                        let mut coalesced: Vec<(usize, usize)> =
                            Vec::with_capacity(upload_ranges.len());
                        for (start, end) in upload_ranges {
                            if let Some(last) = coalesced.last_mut()
                                && start <= last.1 + 8
                            {
                                last.1 = last.1.max(end);
                            } else {
                                coalesced.push((start, end));
                            }
                        }
                        let inst_size = std::mem::size_of::<TextInstance>();
                        for (start, end) in coalesced {
                            let byte_offset = (start * inst_size) as u64;
                            let bytes = bytemuck::cast_slice(&self.scratch_instances[start..end]);
                            queue.write_buffer(&self.buffer, byte_offset, bytes);
                            uploaded += bytes.len();
                        }
                    }
                    self.last_uploaded_bytes = uploaded;
                    self.last_render_list_gen = render_list_gen;
                    return TextPrepareOutput {
                        focused_caret: self.last_focused_caret,
                        decorations_changed,
                        dirty_cmds: actually_dirty_cmds,
                        full_rebuild: false,
                    };
                }
            }
        }

        let mut text_instances = std::mem::take(&mut self.scratch_instances);
        text_instances.clear();
        self.retained_ranges.clear();
        self.retained_text_cmds.clear();
        let mut focused_caret = None;

        {
            let mut text_ctx = context.text_context.lock().unwrap();

            for attempt in 0..2 {
                atlas.overflowed = false;
                for (cmd_index, cmd) in context.render_list().enumerate() {
                    if cmd.kind() != RenderCommandKind::Text {
                        continue;
                    }

                    if let Some((data, fcaret)) = Self::prepare_one_command(
                        &mut self.node_glyphs,
                        self.frame,
                        atlas,
                        queue,
                        &mut text_ctx,
                        context,
                        &cmd,
                        scale_factor,
                        &mut text_instances,
                    ) {
                        if fcaret.is_some() {
                            focused_caret = fcaret;
                        }
                        self.retained_text_cmds.push((
                            cmd_index,
                            cmd.node(),
                            cmd.computed(),
                            cmd.transform(),
                        ));
                        self.retained_ranges.insert(cmd_index, data);
                    }

                    if atlas.overflowed && attempt == 0 {
                        break;
                    }
                }

                if atlas.overflowed && attempt == 0 {
                    atlas.clear();
                    self.node_glyphs.clear();
                    self.atlas_generation = atlas.generation;
                    text_instances.clear();
                    self.retained_ranges.clear();
                    self.retained_text_cmds.clear();
                    focused_caret = None;
                    continue;
                }
                break;
            }
        }

        let frame = self.frame;
        self.node_glyphs.retain(|_, g| g.frame == frame);

        // Upload instances to GPU buffer (reallocating if capacity exceeded)
        if !text_instances.is_empty() {
            if text_instances.len() > self.capacity {
                self.capacity = (text_instances.len() * 2).max(1024);
                self.buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Text Instance Storage Buffer"),
                    size: (self.capacity * std::mem::size_of::<TextInstance>()) as u64,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                self.bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Text Bind Group"),
                    layout: text_bind_group_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: self.buffer.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&atlas.view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::Sampler(&atlas.sampler),
                        },
                    ],
                });
            }

            let bytes = bytemuck::cast_slice(&text_instances);
            queue.write_buffer(&self.buffer, 0, bytes);
            self.last_uploaded_bytes = bytes.len();
        }

        self.scratch_instances = text_instances;
        self.retained_render_list_len = context.layout.render_list.len();
        self.last_focused_caret = focused_caret;
        self.last_focused_node = context.focused_node();
        self.last_scale_factor = scale_factor;
        self.last_render_list_gen = render_list_gen;
        self.retained_valid = !no_cache;
        let dirty_cmds = self
            .retained_text_cmds
            .iter()
            .map(|(i, _, _, _)| *i)
            .collect();
        TextPrepareOutput {
            focused_caret,
            decorations_changed: true,
            dirty_cmds,
            full_rebuild: true,
        }
    }
}

fn has_dirty_effect_ancestor(context: &crate::Context, mut node: crate::Node) -> bool {
    if context.dirty_effects.is_empty() {
        return false;
    }
    loop {
        if context.dirty_effects.contains(&node) {
            return true;
        }
        let Some(parent) = node.parent(context) else {
            return false;
        };
        node = parent;
    }
}

/// What a text node inherits from its ancestors, gathered in one walk up
/// the tree.
pub(crate) struct NodeRenderState<'a> {
    pub alpha: f32,
    pub full_alpha: f32,
    /// The nearest `background-clip: text` box, the node included.
    pub clip_text: Option<&'a crate::effects::Effects>,
}

pub(crate) fn node_render_state(
    context: &crate::Context,
    node: crate::Node,
) -> NodeRenderState<'_> {
    let mut state = NodeRenderState {
        alpha: 1.0,
        full_alpha: 1.0,
        clip_text: None,
    };
    let mut inside_blur = false;
    let mut curr = Some(node);
    while let Some(n) = curr {
        if let Some(eff) = context.effects.get(&n) {
            if eff.blur > 0.0 {
                inside_blur = true;
            }
            state.full_alpha *= eff.opacity;
            if !inside_blur {
                state.alpha *= eff.opacity;
            }
            if state.clip_text.is_none()
                && eff.background_clip == crate::effects::BackgroundClip::Text
            {
                state.clip_text = Some(eff);
            }
        }
        curr = n.parent(context);
    }
    state
}

/// A glyph ready to draw, before the node's transform and opacity.
#[derive(Clone, Copy)]
struct CachedGlyph {
    /// Left edge of the bitmap in whole pixels from the text origin's pixel column.
    x: f32,
    /// Baseline below the text origin, in pixels (fractional; rounded when placed).
    baseline: f32,
    /// Top edge of the bitmap in whole pixels from the baseline.
    y: f32,
    w: f32,
    h: f32,
    uv_pos: [f32; 2],
    uv_size: [f32; 2],
    color: [f32; 4],
}

/// A text node's glyphs from the last frame it was drawn. They stay valid
/// while its layout, scale factor and quarter-pixel phase are unchanged
/// (the atlas never moves a glyph once placed).
struct NodeGlyphs {
    layout: Arc<crate::text::TextLayoutCacheEntry>,
    scale_factor: f32,
    phase: u8,
    frame: u64,
    stale: bool,
    glyphs: Vec<CachedGlyph>,
}

/// Rasterises (or finds in the atlas) every glyph of `layout` for a text
/// origin `phase` quarter pixels right of a pixel column, and places each on
/// whole pixels from that column. `clip_text` colours glyphs from a
/// `background-clip: text` ancestor's background.
#[allow(clippy::too_many_arguments)]
fn build_glyphs(
    out: &mut Vec<CachedGlyph>,
    layout: &parley::Layout<crate::Color>,
    scale_factor: f32,
    phase: u8,
    clip_text: Option<(&crate::effects::Effects, f32, f32)>,
    atlas: &mut Atlas,
    queue: &wgpu::Queue,
    scale_cx: &mut swash::scale::ScaleContext,
) {
    for line in layout.lines() {
        for item in line.items() {
            let PositionedLayoutItem::GlyphRun(glyph_run) = item else {
                continue;
            };

            let font_data = glyph_run.run().font();
            let font_size = glyph_run.run().font_size() * scale_factor;
            let font_ptr = font_data.data.as_ref().as_ptr() as usize;
            let brush = glyph_run.style().brush;

            // Variable-font coordinates are part of the glyph's identity:
            // hash them in place (most runs have none).
            let norm_coords = glyph_run.run().normalized_coords();
            let coords_hash = if norm_coords.is_empty() {
                0
            } else {
                let mut hasher = std::collections::hash_map::DefaultHasher::new();
                norm_coords.hash(&mut hasher);
                hasher.finish()
            };

            let mut scaler = None;
            for glyph in glyph_run.positioned_glyphs() {
                // Pen position from the origin's pixel column, on the
                // quarter-pixel grid: the variant is rasterised that far into
                // the pixel, and its bitmap starts on the pixel itself.
                let local_x = phase as f32 * 0.25 + glyph.x * scale_factor;
                let quarters = (local_x * 4.0).round() as i32;
                let subpx = quarters.rem_euclid(4) as u8;
                let pixel = (quarters - subpx as i32) / 4;
                let quantized_quarters = (font_size * 4.0).round().max(1.0) as u32;
                let raster_size = quantized_quarters as f32 * 0.25;
                let cache_key = CacheKey {
                    font_ptr,
                    font_size: quantized_quarters,
                    glyph_id: glyph.id as u16,
                    subpx,
                    coords_hash,
                    hinted: false,
                };

                let info = match atlas.get(cache_key) {
                    Some(info) => info,
                    None => {
                        if scaler.is_none() {
                            let font = swash::FontRef::from_index(
                                font_data.data.as_ref(),
                                font_data.index as usize,
                            )
                            .unwrap();
                            scaler = Some(
                                scale_cx
                                    .builder(font)
                                    .size(raster_size)
                                    .hint(false)
                                    .normalized_coords(norm_coords.iter().map(|c| c.to_bits()))
                                    .build(),
                            );
                        }
                        let Some(info) =
                            atlas.get_or_insert(queue, scaler.as_mut().unwrap(), cache_key)
                        else {
                            continue;
                        };
                        info
                    }
                };
                if info.physical_w == 0 || info.physical_h == 0 {
                    continue;
                }

                let color: [f32; 4] = if info.is_color {
                    [1.0, 1.0, 1.0, brush.a]
                } else if let Some((effects, text_w, text_h)) = clip_text {
                    let uv_x = if text_w > 0.0 {
                        (glyph.x / text_w).clamp(0.0, 1.0)
                    } else {
                        0.5
                    };
                    let uv_y = if text_h > 0.0 {
                        (glyph.y / text_h).clamp(0.0, 1.0)
                    } else {
                        0.5
                    };
                    effects.background.sample_uv((uv_x, uv_y)).into()
                } else {
                    brush.into()
                };

                out.push(CachedGlyph {
                    x: (pixel + info.offset_x) as f32,
                    baseline: glyph.y * scale_factor,
                    y: info.offset_y as f32,
                    w: info.physical_w as f32,
                    h: info.physical_h as f32,
                    uv_pos: [info.uv_x, info.uv_y],
                    uv_size: [info.uv_w, info.uv_h],
                    color,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Context;
    use crate::style::Size;

    /// A headless device, or `None` where there is no GPU (CI).
    fn gpu() -> Option<(wgpu::Device, wgpu::Queue, wgpu::BindGroupLayout)> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
        let (device, queue) =
            pollster::block_on(adapter.request_device(&Default::default())).ok()?;
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        Some((device, queue, layout))
    }

    fn instances(
        batch: &mut TextBatch,
        gpu: &(wgpu::Device, wgpu::Queue, wgpu::BindGroupLayout),
        atlas: &mut Atlas,
        ctx: &mut Context,
    ) -> Vec<[f32; 12]> {
        ctx.compute_layout(400.0, 300.0);
        ctx.build_render_list(crate::style::Rect {
            x: 0.0,
            y: 0.0,
            w: 400.0,
            h: 300.0,
        });
        batch.prepare(&gpu.0, &gpu.1, atlas, &gpu.2, ctx, false);
        batch
            .scratch_instances
            .iter()
            .map(|g| {
                let mut v = [0.0; 12];
                v[..2].copy_from_slice(&g.pos);
                v[2..4].copy_from_slice(&g.size);
                v[4..6].copy_from_slice(&g.uv_pos);
                v[6..8].copy_from_slice(&g.uv_size);
                v[8..].copy_from_slice(&g.color);
                v
            })
            .collect()
    }

    #[test]
    fn test_unscaled_glyphs_land_on_whole_pixels() {
        let Some(gpu) = gpu() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let mut atlas = Atlas::new(&gpu.0);
        let mut batch = TextBatch::new(&gpu.0, &gpu.2, &atlas.view, &atlas.sampler);

        let mut ctx = Context::new();
        ctx.scale_factor = 1.25;
        let root = ctx.create_node();
        root.update_constraints(&mut ctx, |c| {
            c.width = Size::px(400.0);
            c.height = Size::px(300.0);
        });
        let card = ctx.create_node();
        root.append(&mut ctx, card);
        let label = ctx.create_node();
        label.set_text(&mut ctx, "Small text, sharp edges: 0123456789");
        card.append(&mut ctx, label);
        ctx.root_attach(root);

        // Fractional offsets, at a fractional scale factor: nothing lines up by luck.
        for pad in [0.0, 3.3, 7.55, 10.9] {
            card.update_constraints(&mut ctx, |k| {
                k.padding = crate::style::Edges::all(pad).into()
            });
            let glyphs = instances(&mut batch, &gpu, &mut atlas, &mut ctx);
            assert!(!glyphs.is_empty());
            for g in &glyphs {
                assert_eq!(g[0], g[0].round(), "x off the pixel grid at padding {pad}");
                assert_eq!(g[1], g[1].round(), "y off the pixel grid at padding {pad}");
            }
        }

        // Scaled text keeps its exact, fractional placement.
        card.update_effects(&mut ctx, |e| e.transform.scale = [0.9, 0.9]);
        let scaled = instances(&mut batch, &gpu, &mut atlas, &mut ctx);
        assert!(scaled.iter().any(|g| g[1] != g[1].round()));
    }

    #[test]
    fn test_cached_glyphs_match_a_cold_build() {
        let Some(gpu) = gpu() else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let mut atlas = Atlas::new(&gpu.0);
        let mut warm = TextBatch::new(&gpu.0, &gpu.2, &atlas.view, &atlas.sampler);

        let mut ctx = Context::new();
        ctx.scale_factor = 1.25;
        let root = ctx.create_node();
        root.update_constraints(&mut ctx, |c| {
            c.width = Size::px(400.0);
            c.height = Size::px(300.0);
        });
        let card = ctx.create_node();
        root.append(&mut ctx, card);
        let label = ctx.create_node();
        label.set_text(&mut ctx, "Cached glyphs, moved");
        card.append(&mut ctx, label);
        ctx.root_attach(root);

        let changes: Vec<Box<dyn Fn(&mut Context)>> = vec![
            Box::new(|_| {}),
            // Moves by whole and by fractional pixels (new sub-pixel phase).
            Box::new(move |c| {
                card.update_constraints(c, |k| k.padding = crate::style::Edges::all(8.0).into())
            }),
            Box::new(move |c| {
                card.update_constraints(c, |k| k.padding = crate::style::Edges::all(8.3).into())
            }),
            Box::new(move |c| {
                card.update_constraints(c, |k| k.padding = crate::style::Edges::all(8.55).into())
            }),
            Box::new(move |c| label.set_text(c, "Different text now")),
            Box::new(move |c| card.update_effects(c, |e| e.transform.scale = [0.9, 0.9])),
            Box::new(move |c| card.update_effects(c, |e| e.opacity = 0.5)),
            Box::new(move |c| c.scale_factor = 2.0),
        ];
        for (step, change) in changes.iter().enumerate() {
            change(&mut ctx);
            let reused = instances(&mut warm, &gpu, &mut atlas, &mut ctx);
            let mut cold = TextBatch::new(&gpu.0, &gpu.2, &atlas.view, &atlas.sampler);
            let fresh = instances(&mut cold, &gpu, &mut atlas, &mut ctx);
            assert!(!fresh.is_empty());
            assert_eq!(reused.len(), fresh.len(), "step {step}");
            for (a, b) in reused.iter().zip(&fresh) {
                for (x, y) in a.iter().zip(b) {
                    assert!((x - y).abs() < 1e-3, "step {step}: {a:?} vs {b:?}");
                }
            }
        }
    }
}
