use super::atlas::{Atlas, CacheKey};
use super::raster_zoom::{RasterZooms, WhileChanging};
use crate::TextRenderInfo;
use crate::render::RenderCommandKind;
use crate::style::TextStyle;
use bytemuck::{Pod, Zeroable};
use parley::layout::PositionedLayoutItem;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

pub(super) mod shown;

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
    /// What shows of it: a long text has only the glyphs around it.
    clip: crate::style::Rect,
}

impl TextPlace {
    fn of(context: &crate::Context, cmd: &crate::render::RenderCommand<'_>) -> Self {
        let constraints = context.layout.get_constraints(cmd.node().0);
        Self {
            computed: cmd.computed(),
            transform: cmd.transform(),
            scroll: constraints.map(|c| [c.scroll.x, c.scroll.y]),
            clip: cmd.clip(),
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
            blur,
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
        let none = crate::text::Spans::default();
        let (text_style, cursor, selection, preedit_range, spans) =
            if let Some(info) = node.get_text_userdata::<TextRenderInfo>(context) {
                (
                    &info.style,
                    info.cursor,
                    info.selection,
                    info.preedit_range,
                    &info.spans,
                )
            } else if let Some(style) = node.get_text_userdata::<TextStyle>(context) {
                (style, None, None, None, &none)
            } else {
                (&default_style, None, None, None, &none)
            };

        let layout_entry =
            text_ctx.get_or_create_layout(Some(node), text, text_style, inner_w, spans);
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

        let horizontal_offset = crate::text::horizontal_offset(text_style, layout, inner_w);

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
            let runs = layout.lines().map(|line| {
                let sizes = line.line.runs().map(|run| run.font_size());
                sizes.fold(0.0, f32::max)
            });
            let largest = runs.fold(0.0, f32::max);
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

        let facts = crate::text::SpansRef::from(spans).facts();
        let origin = [text_x, text_y];
        let largest = facts.largest_font.max(text_style.font_px(&units));
        let needed = shown::needed(cmd, origin, text, largest, blur);
        let area = match (needed, node_glyphs.get(&node)) {
            (None, _) => None,
            (
                Some(needed),
                Some(NodeGlyphs {
                    area: Some(area), ..
                }),
            ) if area.holds(&needed) => Some(*area),
            (Some(needed), _) => Some(needed.with_room()),
        };
        let entry = node_glyphs.entry(node).or_insert_with(|| NodeGlyphs {
            layout: layout_entry.clone(),
            raster_scale,
            phase,
            frame: 0,
            stale: true,
            area,
            selection,
            selection_color: text_style.selection_color,
            selection_rects: Vec::new(),
            caret: None,
            glyphs: Vec::new(),
        });
        entry.frame = frame;
        let anew = entry.stale || !Arc::ptr_eq(&entry.layout, &layout_entry);
        // Finding a place walks its whole line: both are kept.
        if anew || entry.caret.map(|(at, _)| at) != cursor {
            entry.caret = cursor.map(|at| {
                let [x, y, w, mut h] = layout.caret(at);
                if h <= 0.0 {
                    h = layout.height;
                }
                if h <= 0.0 {
                    h = text_style.font_px(&units);
                }
                (at, [x, y, w, h])
            });
        }
        let reselected = anew || entry.area != area || entry.selection != selection;
        if reselected {
            entry.selection_rects = selection.map_or_else(Vec::new, |range| {
                shown::range_rects(layout, range, area.as_ref())
            });
        }
        let selected = Selected {
            rects: &entry.selection_rects,
            from: text_style.color,
            to: text_style.selection_color,
        };

        // Glyphs that take the colours of a background are made each time.
        if text_effects.is_some()
            || reselected
            || entry.raster_scale != raster_scale
            || entry.phase != phase
            || (selection.is_some() && entry.selection_color != text_style.selection_color)
        {
            entry.layout = layout_entry.clone();
            entry.raster_scale = raster_scale;
            entry.phase = phase;
            entry.stale = text_effects.is_some();
            entry.area = area;
            entry.selection = selection;
            entry.selection_color = text_style.selection_color;
            entry.glyphs.clear();
            build_glyphs(
                &mut entry.glyphs,
                layout,
                raster_scale,
                phase,
                text_effects.map(|eff| (eff, actual_text_width, actual_text_height)),
                area.as_ref(),
                &selected,
                atlas,
                queue,
                &mut text_ctx.scale_cx,
            );
        }
        let glyphs = &entry.glyphs;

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

        let caret_rect = entry
            .caret
            .map(|(_, [x, y, w, h])| [text_x + x, text_y + y, w, h]);

        let need_strike = text_style.strikethrough || facts.strikethrough;
        let need_under = text_style.underline || facts.underline;
        let mut strikethroughs: Vec<DecorationLine> = Vec::new();
        let mut underlines: Vec<DecorationLine> = Vec::new();
        if need_strike || need_under {
            for line in shown::lines(layout, area.as_ref()) {
                let paragraph = line.paragraph;
                for item in line.line.items() {
                    let PositionedLayoutItem::GlyphRun(glyph_run) = item else {
                        continue;
                    };
                    let font_size = glyph_run.run().font_size();
                    let base_y = glyph_run.baseline() + paragraph.y;
                    let run = [glyph_run.offset() + paragraph.x, glyph_run.advance()];
                    if run[1] <= 0.0 {
                        continue;
                    }

                    if need_strike && let Some(ref decor) = glyph_run.style().strikethrough {
                        let thickness = decor.size.unwrap_or(font_size * 0.08).max(1.5);
                        let offset = decor.offset.unwrap_or(font_size * 0.28);
                        let line_y = text_y + base_y - offset - (thickness * 0.5);
                        for ([x, w], color) in selected.split(run, base_y, decor.brush) {
                            let rect = [text_x + x, line_y, w, thickness];
                            push_decoration(&mut strikethroughs, rect, color.into());
                        }
                    }

                    if need_under && let Some(ref decor) = glyph_run.style().underline {
                        let thickness = decor.size.unwrap_or(font_size * 0.08).max(1.5);
                        let offset = decor.offset.unwrap_or(font_size * 0.12);
                        let line_y = text_y + base_y + offset;
                        for ([x, w], color) in selected.split(run, base_y, decor.brush) {
                            let rect = [text_x + x, line_y, w, thickness];
                            push_decoration(&mut underlines, rect, color.into());
                        }
                    }
                }
            }
        }

        // Text that the input method composes is underlined.
        if let Some(range) = preedit_range
            && !text_style.underline
        {
            let thickness = (text_style.font_px(&units) * 0.08).max(1.5);
            for [x, y, w, h] in shown::range_rects(layout, range, area.as_ref()) {
                underlines.push(DecorationLine {
                    rect: [text_x + x, text_y + y + h - thickness * 0.5, w, thickness],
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
                selections: selected
                    .rects
                    .iter()
                    .map(|&[x, y, w, h]| [text_x + x, text_y + y, w, h])
                    .collect(),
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
    /// How far blurs spread it.
    pub blur: f32,
}

pub(crate) fn node_render_state(
    context: &crate::Context,
    node: crate::Node,
) -> NodeRenderState<'_> {
    let mut state = NodeRenderState {
        alpha: 1.0,
        full_alpha: 1.0,
        clip_text: None,
        blur: 0.0,
    };
    let mut inside_group = false;
    let mut curr = Some(node);
    while let Some(n) = curr {
        if let Some(eff) = context.effects.get(&n) {
            if super::visibility::is_group_root(context, n) {
                inside_group = true;
            }
            state.full_alpha *= eff.opacity;
            state.blur += eff.blur.max(0.0);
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
    /// The part of the text they are of, or all of it.
    area: Option<shown::Area>,
    selection: Option<(usize, usize)>,
    selection_color: crate::Color,
    /// In layout units from the text's origin, like the caret.
    selection_rects: Vec<[f32; 4]>,
    /// The caret's byte and box.
    caret: Option<(usize, [f32; 4])>,
    glyphs: Vec<CachedGlyph>,
}

/// The selected part of a text, whose letters change colour.
struct Selected<'a> {
    /// In layout units from the text's origin.
    rects: &'a [[f32; 4]],
    /// The text's own colour: letters that a span colours keep theirs.
    from: crate::Color,
    to: crate::Color,
}

impl Selected<'_> {
    /// Where the selection is, from left to right, on a line with this baseline.
    fn on_line(&self, baseline: f32) -> impl Iterator<Item = [f32; 2]> {
        let on_line = move |r: &&[f32; 4]| r[1] <= baseline && baseline < r[1] + r[3];
        self.rects
            .iter()
            .filter(on_line)
            .map(|r| [r[0], r[0] + r[2]])
    }

    /// The parts of a run `[x, width]`, each with its colour.
    fn split(
        &self,
        [x, w]: [f32; 2],
        baseline: f32,
        color: crate::Color,
    ) -> Vec<([f32; 2], crate::Color)> {
        let mut parts = Vec::new();
        let mut at = x;
        let end = x + w;
        if color == self.from {
            let mut spans: Vec<_> = self.on_line(baseline).collect();
            spans.sort_by(|a, b| a[0].total_cmp(&b[0]));
            for [from, to] in spans {
                let (from, to) = (from.clamp(at, end), to.clamp(at, end));
                if from > at {
                    parts.push(([at, from - at], color));
                }
                if to > from {
                    parts.push(([from, to - from], self.to));
                }
                at = to;
            }
        }
        if end > at {
            parts.push(([at, end - at], color));
        }
        parts
    }
}

/// Adds a line under or through a run, to the one before when it goes on.
fn push_decoration(lines: &mut Vec<DecorationLine>, rect: [f32; 4], color: [f32; 4]) {
    if let Some(last) = lines.last_mut()
        && (last.rect[1] - rect[1]).abs() < 0.2
        && (last.rect[3] - rect[3]).abs() < 0.2
        && last.color == color
        && (last.rect[0] + last.rect[2] - rect[0]).abs() < 0.5
    {
        last.rect[2] = rect[0] + rect[2] - last.rect[0];
    } else {
        lines.push(DecorationLine { rect, color });
    }
}

/// Rasterises (or finds in the atlas) every glyph of `layout` for a text
/// drawn `raster_scale` times as large as laid out, with its
/// origin `phase` quarter pixels right of a pixel column, and places each on
/// whole pixels from that column. `clip_text` colours glyphs from a
/// `background-clip: text` ancestor's background. Only the lines and letters
/// in `area` are made, when there is one.
#[allow(clippy::too_many_arguments)]
fn build_glyphs(
    out: &mut Vec<CachedGlyph>,
    layout: &crate::text::Paragraphs,
    raster_scale: f32,
    phase: u8,
    clip_text: Option<(&crate::effects::Effects, f32, f32)>,
    area: Option<&shown::Area>,
    selected: &Selected<'_>,
    atlas: &mut Atlas,
    queue: &wgpu::Queue,
    scale_cx: &mut swash::scale::ScaleContext,
) {
    for line in shown::lines(layout, area) {
        let paragraph = line.paragraph;
        for item in line.line.items() {
            let PositionedLayoutItem::GlyphRun(glyph_run) = item else {
                continue;
            };
            let (run_x, run_w) = (glyph_run.offset() + paragraph.x, glyph_run.advance());
            if area.is_some_and(|area| !area.meets_x(run_x, run_x + run_w)) {
                continue;
            }

            let font_data = glyph_run.run().font();
            let font_size = glyph_run.run().font_size() * raster_scale;
            let brush = glyph_run.style().brush;
            let selection: Vec<[f32; 2]> = if brush == selected.from {
                selected
                    .on_line(glyph_run.baseline() + paragraph.y)
                    .collect()
            } else {
                Vec::new()
            };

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
            for mut glyph in glyph_run.positioned_glyphs() {
                glyph.x += paragraph.x;
                glyph.y += paragraph.y;
                if area.is_some_and(|area| !area.meets_x(glyph.x, glyph.x + glyph.advance)) {
                    continue;
                }
                let middle = glyph.x + glyph.advance * 0.5;
                let is_selected = selection.iter().any(|s| s[0] <= middle && middle < s[1]);
                let brush = if is_selected { selected.to } else { brush };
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
