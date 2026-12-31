use super::atlas::{Atlas, CacheKey};
use super::raster_zoom::{RasterZooms, WhileChanging};
use crate::TextRenderInfo;
use crate::render::RenderCommandKind;
use crate::style::TextStyle;
use bytemuck::{Pod, Zeroable};
use parley::layout::{Affinity, PositionedLayoutItem};
use parley::{Cursor, Selection};
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

/// The largest font, in pixels, that text is enlarged to: past it, a few
/// letters would fill the atlas, and an edge is soft over few of their pixels.
const MAX_FONT_PX: f32 = 512.0;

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
    /// Pixels the glyphs were rasterised at for each one laid out.
    pub raster_scale: f32,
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
    /// Texts made sharp at their final size, that nothing else marks as changed.
    pub settled: Vec<crate::Node>,
}

/// Where a text was laid out: its glyphs stay while this does.
#[derive(PartialEq)]
struct TextPlace {
    computed: crate::layout::Computed,
    transform: crate::layout::Affine,
    /// How far the text is scrolled in its own box.
    scroll: Option<[f32; 2]>,
}

impl TextPlace {
    fn of(context: &crate::Context, cmd: &crate::render::RenderCommand<'_>) -> Self {
        let constraints = context.layout.get_constraints(cmd.node().0);
        Self {
            computed: cmd.computed(),
            transform: cmd.transform(),
            scroll: constraints.map(|c| [c.scroll.x, c.scroll.y]),
        }
    }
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
    retained_text_cmds: Vec<(usize, crate::Node, TextPlace)>,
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
    /// The context's opacity groups in the last frame: text that enters or
    /// leaves one changes opacity.
    opacity_groups: HashSet<crate::Node>,
    pub(super) zooms: RasterZooms,
}

/// The bind group the text pipeline draws `buffer`'s glyphs with.
fn create_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    buffer: &wgpu::Buffer,
    atlas_view: &wgpu::TextureView,
    atlas_sampler: &wgpu::Sampler,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Text Bind Group"),
        layout,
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
    })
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

        let bind_group = create_bind_group(
            device,
            text_bind_group_layout,
            &buffer,
            atlas_view,
            atlas_sampler,
        );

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
            opacity_groups: HashSet::new(),
            zooms: RasterZooms::new(WhileChanging::Step),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare_one_command(
        node_glyphs: &mut foldhash::HashMap<crate::Node, NodeGlyphs>,
        zooms: &mut RasterZooms,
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
                    raster_scale: scale_factor,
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
        let shown = |(start, end)| {
            let range = layout_entry.shown_range(start..end);
            (range.start, range.end)
        };
        let cursor = cursor.map(|c| shown((c, c)).0);
        let selection = selection.map(shown);
        let preedit_range = preedit_range.map(shown);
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
        let zoom = zooms.raster_zoom(node, &world, || {
            let runs = layout.lines().flat_map(|line| line.runs());
            let largest = runs.map(|run| run.font_size()).fold(0.0, f32::max);
            MAX_FONT_PX / (largest * scale_factor).max(1.0)
        });
        let raster_scale = scale_factor * zoom;
        // From rasterised glyphs to the screen. Those as large as on the
        // screen, and upright, are placed on whole pixels: as sharp as text
        // laid out at that size.
        let linear = [world.a, world.b, world.c, world.d].map(|v| v / zoom);
        let moved_only = world.is_translation()
            || (world.b == 0.0
                && world.c == 0.0
                && (linear[0] - 1.0).abs() < 1e-4
                && (linear[3] - 1.0).abs() < 1e-4);
        let (shift_x, shift_y, instance_transform, instance_translate) = if moved_only {
            (world.e, world.f, [1.0, 0.0, 0.0, 1.0], [0.0, 0.0])
        } else {
            (0.0, 0.0, linear, [world.e, world.f])
        };

        let base_x = text_x * raster_scale + shift_x;
        let base_y = text_y * raster_scale + shift_y;
        let base_quarters = (base_x * 4.0).round();
        let phase = (base_quarters as i64).rem_euclid(4) as u8;
        let pixel_x = (base_quarters - phase as f32) * 0.25;

        let fresh;
        let glyphs: &[CachedGlyph] = if let Some(eff) = text_effects {
            let mut out = Vec::new();
            build_glyphs(
                &mut out,
                layout,
                raster_scale,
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
                raster_scale,
                phase,
                frame: 0,
                stale: true,
                glyphs: Vec::new(),
            });
            if entry.stale
                || !Arc::ptr_eq(&entry.layout, &layout_entry)
                || entry.raster_scale != raster_scale
                || entry.phase != phase
            {
                entry.layout = layout_entry.clone();
                entry.raster_scale = raster_scale;
                entry.phase = phase;
                entry.stale = false;
                entry.glyphs.clear();
                build_glyphs(
                    &mut entry.glyphs,
                    layout,
                    raster_scale,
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
                raster_scale,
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
        self.zooms.begin_frame();
        self.last_uploaded_bytes = 0;
        if no_cache || self.atlas_generation != atlas.generation {
            self.node_glyphs.clear();
            self.atlas_generation = atlas.generation;
            self.retained_valid = false;
        }

        let regrouped: HashSet<crate::Node> = self
            .opacity_groups
            .symmetric_difference(&context.opacity_groups)
            .copied()
            .collect();
        if !regrouped.is_empty() {
            self.opacity_groups.clone_from(&context.opacity_groups);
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
                    topology_ok = self.retained_text_cmds.iter().all(|&(ci, node, _)| {
                        context.render_command(ci).is_some_and(|c| {
                            c.kind() == RenderCommandKind::Text && c.node() == node
                        })
                    });
                }
            }

            if topology_ok {
                let mut dirty_cmds = Vec::new();
                for &(cmd_index, node, ref place) in &self.retained_text_cmds {
                    let geom_changed = gen_changed
                        && context
                            .render_command(cmd_index)
                            .is_some_and(|c| TextPlace::of(context, &c) != *place);
                    let ancestor_effect_affects = has_changed_ancestor(context, node, &regrouped)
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
                    if geom_changed
                        || context.dirty_text.contains(&node)
                        || ancestor_effect_affects
                        || self.zooms.is_due(node)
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
                        settled: Vec::new(),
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
                    TextPlace,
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
                            &mut self.zooms,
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
                            TextPlace::of(context, &cmd),
                        ));
                    }
                }

                if can_patch_all {
                    let mut upload_ranges: Vec<(usize, usize)> =
                        Vec::with_capacity(patched_entries.len());
                    let mut actually_dirty_cmds = Vec::with_capacity(patched_entries.len());
                    for (cmd_index, data, instances, fcaret, place) in patched_entries {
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
                        // In the order of the commands.
                        let texts = &mut self.retained_text_cmds;
                        if let Ok(at) = texts.binary_search_by_key(&cmd_index, |text| text.0) {
                            texts[at].2 = place;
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
                        settled: self.zooms.take_settled(),
                    };
                }
            }
        }

        let mut text_instances = std::mem::take(&mut self.scratch_instances);
        text_instances.clear();
        self.retained_ranges.clear();
        self.retained_text_cmds.clear();
        let mut focused_caret = None;
        let mut rebind = false;

        {
            let mut text_ctx = context.text_context.lock().unwrap();

            // An atlas that overflows is emptied of the glyphs no longer
            // shown; if those of this frame alone overflow it, it grows.
            // It may come here already full, from the patch above: a node's
            // cached glyphs then lack those that did not fit.
            let mut emptied = false;
            loop {
                if atlas.overflowed {
                    if emptied {
                        atlas.grow(device);
                        rebind = true;
                    } else {
                        atlas.clear();
                    }
                    emptied = true;
                    self.node_glyphs.clear();
                    self.atlas_generation = atlas.generation;
                    text_instances.clear();
                    self.retained_ranges.clear();
                    self.retained_text_cmds.clear();
                    focused_caret = None;
                }
                // At its largest, it draws what fits.
                let can_retry = !emptied || atlas.can_grow();
                for (cmd_index, cmd) in context.render_list().enumerate() {
                    if cmd.kind() != RenderCommandKind::Text {
                        continue;
                    }

                    if let Some((data, fcaret)) = Self::prepare_one_command(
                        &mut self.node_glyphs,
                        &mut self.zooms,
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
                            TextPlace::of(context, &cmd),
                        ));
                        self.retained_ranges.insert(cmd_index, data);
                    }

                    if atlas.overflowed && can_retry {
                        break;
                    }
                }
                if !atlas.overflowed || !can_retry {
                    break;
                }
            }
        }

        let frame = self.frame;
        self.node_glyphs.retain(|_, g| g.frame == frame);
        self.zooms.retain_seen();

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
                rebind = true;
            }

            let bytes = bytemuck::cast_slice(&text_instances);
            queue.write_buffer(&self.buffer, 0, bytes);
            self.last_uploaded_bytes = bytes.len();
        }
        if rebind {
            self.bind_group = create_bind_group(
                device,
                text_bind_group_layout,
                &self.buffer,
                &atlas.view,
                &atlas.sampler,
            );
        }

        self.scratch_instances = text_instances;
        self.retained_render_list_len = context.layout.render_list.len();
        self.last_focused_caret = focused_caret;
        self.last_focused_node = context.focused_node();
        self.last_scale_factor = scale_factor;
        self.last_render_list_gen = render_list_gen;
        self.retained_valid = !no_cache;
        let dirty_cmds = self.retained_text_cmds.iter().map(|(i, _, _)| *i).collect();
        TextPrepareOutput {
            focused_caret,
            decorations_changed: true,
            dirty_cmds,
            full_rebuild: true,
            settled: self.zooms.take_settled(),
        }
    }
}

/// Whether the effects of `node` or of a node above it changed, or whether it
/// is one of `regrouped`.
fn has_changed_ancestor(
    context: &crate::Context,
    mut node: crate::Node,
    regrouped: &HashSet<crate::Node>,
) -> bool {
    if context.dirty_effects.is_empty() && regrouped.is_empty() {
        return false;
    }
    loop {
        if context.dirty_effects.contains(&node) || regrouped.contains(&node) {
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
    let mut inside_group = false;
    let mut curr = Some(node);
    while let Some(n) = curr {
        if let Some(eff) = context.effects.get(&n) {
            if super::visibility::is_group_root(context, n) {
                inside_group = true;
            }
            state.full_alpha *= eff.opacity;
            if !inside_group {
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
/// while its layout, raster scale and quarter-pixel phase are unchanged
/// (the atlas never moves a glyph once placed).
struct NodeGlyphs {
    layout: Arc<crate::text::TextLayoutCacheEntry>,
    raster_scale: f32,
    phase: u8,
    frame: u64,
    stale: bool,
    glyphs: Vec<CachedGlyph>,
}

/// Rasterises (or finds in the atlas) every glyph of `layout` for a text
/// drawn `raster_scale` times as large as laid out, with its
/// origin `phase` quarter pixels right of a pixel column, and places each on
/// whole pixels from that column. `clip_text` colours glyphs from a
/// `background-clip: text` ancestor's background.
#[allow(clippy::too_many_arguments)]
fn build_glyphs(
    out: &mut Vec<CachedGlyph>,
    layout: &parley::Layout<crate::Color>,
    raster_scale: f32,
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
            let font_size = glyph_run.run().font_size() * raster_scale;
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
                let local_x = phase as f32 * 0.25 + glyph.x * raster_scale;
                let quarters = (local_x * 4.0).round() as i32;
                let subpx = quarters.rem_euclid(4) as u8;
                let pixel = (quarters - subpx as i32) / 4;
                let quantized_quarters = (font_size * 4.0).round().max(1.0) as u32;
                let raster_size = quantized_quarters as f32 * 0.25;
                let cache_key = CacheKey::new(
                    font_data,
                    quantized_quarters,
                    glyph.id as u16,
                    subpx,
                    coords_hash,
                );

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
                    effects
                        .background
                        .sample_uv((uv_x, uv_y), (text_w, text_h))
                        .into()
                } else {
                    brush.into()
                };

                out.push(CachedGlyph {
                    x: (pixel + info.offset_x) as f32,
                    baseline: glyph.y * raster_scale,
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
mod tests;
