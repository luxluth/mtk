//! Turns render commands into quads and draw batches.

use super::clip::{ClipShape, clip_pixels, clip_shapes, hold};
use super::content_blur::{BlurPlan, ContentBlur, Item};
use super::damage_pass::{immediate_screen_bounds, quad_screen_bounds};
use super::pipelines::ImmediateData;
use super::quad_batch::QuadInstance;
use super::retained::prepare_items_retained;
use super::scene_data::SceneData;
use super::svg_textures::SvgStore;
use super::text_batch::RenderTextData;
use super::textures::{Textures, canvas_premultiplied_mode};
use super::visibility::{compute_draw_opacity, focus_ring_visible};
use crate::colors::Background;
use crate::effects::{BackgroundClip, BoxShadow, Effects};
use crate::render::{RenderCommand, RenderCommandKind};
use crate::style::{Computed, Rect, ScrollbarVisibility};
use bytemuck::Zeroable;
use mtk_layout::Affine;
use std::borrow::Cow;
use std::collections::HashMap;
use std::rc::Rc;
use winit::dpi::PhysicalSize;

pub(super) enum DrawBatch {
    SolidQuads {
        start: u32,
        count: u32,
    },
    TextGlyphs {
        start: u32,
        count: u32,
        clip: Option<crate::style::Rect>,
        /// The shapes of that clip (see [`SceneData::push_clip`]).
        clip_shapes: f32,
    },
    CanvasTexture {
        node: crate::Node,
        immediate: ImmediateData,
        clip: Option<crate::style::Rect>,
    },
    ImageTexture {
        node: crate::Node,
        immediate: ImmediateData,
        clip: Option<crate::style::Rect>,
    },
    SvgTexture {
        node: crate::Node,
        immediate: ImmediateData,
        clip: Option<crate::style::Rect>,
    },
    /// A blurred group's texture (see [`super::content_blur`]), by its slot.
    BlurredGroup {
        slot: usize,
        immediate: ImmediateData,
        clip: Option<crate::style::Rect>,
    },
}

#[inline]
pub(super) fn push_solid_quad(
    quad_instances: &mut Vec<QuadInstance>,
    draw_batches: &mut Vec<DrawBatch>,
    instance: QuadInstance,
) {
    let instance_idx = quad_instances.len() as u32;
    quad_instances.push(instance);
    if let Some(DrawBatch::SolidQuads { count, .. }) = draw_batches.last_mut() {
        *count += 1;
    } else {
        draw_batches.push(DrawBatch::SolidQuads {
            start: instance_idx,
            count: 1,
        });
    }
}

/// [`prepare_commands`] for a whole page: nothing drawn unclipped.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(super) fn prepare_command_slice<'a, I>(
    commands: I,
    screen: PhysicalSize<u32>,
    text_ranges: &HashMap<usize, RenderTextData>,
    textures: &Textures,
    context: &crate::Context,
    quad_instances: &mut Vec<QuadInstance>,
    draw_batches: &mut Vec<DrawBatch>,
) where
    I: Iterator<Item = (usize, crate::render::RenderCommand<'a>)>,
{
    prepare_commands(
        commands,
        None,
        screen,
        text_ranges,
        textures,
        context,
        &mut SceneData::default(),
        quad_instances,
        draw_batches,
    );
}

/// Turns render commands into quads and draw batches. A command clipped by
/// `unclip` (the clipping node a blurred group is shown through) is drawn
/// unclipped: the group's composite takes that clip.
#[allow(clippy::too_many_arguments)]
pub(super) fn prepare_commands<'a, I>(
    commands: I,
    unclip: Option<crate::Node>,
    screen: PhysicalSize<u32>,
    text_ranges: &HashMap<usize, RenderTextData>,
    textures: &Textures,
    context: &crate::Context,
    scene_data: &mut SceneData,
    quad_instances: &mut Vec<QuadInstance>,
    draw_batches: &mut Vec<DrawBatch>,
) where
    I: Iterator<Item = (usize, RenderCommand<'a>)>,
{
    let mut painter = Painter {
        context,
        textures,
        screen: [screen.width as f32, screen.height as f32],
        scale: context.scale_factor.max(0.1),
        scene_data,
        quads: quad_instances,
        batches: draw_batches,
    };
    // The clips' shapes, by clipping node: one walk up the tree per node.
    let mut shapes: HashMap<crate::Node, Rc<[ClipShape]>> = HashMap::new();

    for (cmd_index, cmd) in commands {
        let clipped = cmd.has_clip() && (unclip.is_none() || cmd.clip_node() != unclip);
        let Some(clip) = painter.command_clip(&cmd, clipped, &mut shapes) else {
            continue;
        };
        let first_quad = painter.quads.len();
        match cmd.kind() {
            RenderCommandKind::DrawQuad => painter.draw_box(&cmd, &clip),
            RenderCommandKind::Text => {
                if let Some(text) = text_ranges.get(&cmd_index) {
                    painter.draw_text(text, &clip);
                }
            }
            RenderCommandKind::ScrollbarV => painter.draw_scrollbar(&cmd, &clip, true),
            RenderCommandKind::ScrollbarH => painter.draw_scrollbar(&cmd, &clip, false),
        }
        if !clip.shapes.is_empty() {
            for i in first_quad..painter.quads.len() {
                let bounds = quad_screen_bounds(&painter.quads[i]);
                painter.quads[i].effects[1] = painter.clip_link(&clip, bounds);
            }
        }
    }
}

/// What clips a command, in physical pixels.
struct CommandClip {
    /// The clip's box, or -1s without a clip.
    rect: [f32; 4],
    /// What it cuts within that box.
    shapes: Rc<[ClipShape]>,
    /// The clip's box, for the batches that are clipped by a scissor.
    scissor: Option<Rect>,
}

/// Where a box is drawn, in physical layout space, and the transform that maps
/// it to the screen on the GPU.
struct BoxPlace {
    pos: [f32; 2],
    size: [f32; 2],
    world: Affine,
}

/// Appends what commands draw to a frame's quads and batches.
struct Painter<'a> {
    context: &'a crate::Context,
    textures: &'a Textures,
    /// The screen's size, in physical pixels.
    screen: [f32; 2],
    /// Physical pixels per logical one.
    scale: f32,
    scene_data: &'a mut SceneData,
    quads: &'a mut Vec<QuadInstance>,
    batches: &'a mut Vec<DrawBatch>,
}

impl Painter<'_> {
    fn push(&mut self, quad: QuadInstance) {
        push_solid_quad(self.quads, self.batches, quad);
    }

    /// A box of one color, with nothing around it.
    fn push_plain(
        &mut self,
        place: BoxPlace,
        color: [f32; 4],
        radii: [f32; 4],
        alpha: f32,
        clip: &CommandClip,
    ) {
        let quad = QuadInstance::solid(
            place.pos,
            place.size,
            color,
            radii,
            [0.0; 4],
            [0.0; 4],
            [0.0; 4],
            [0.0; 4],
            [0.0, 0.0, 0.0, alpha],
            [0.0; 4],
            clip.rect,
        );
        self.push(quad.with_transform(&place.world));
    }

    /// What leads the shaders to the shapes of `clip`, for something drawn
    /// within `bounds` (`[x0, y0, x1, y1]`): 0 when they do not cut it.
    fn clip_link(&mut self, clip: &CommandClip, bounds: [f32; 4]) -> f32 {
        if hold(&clip.shapes, bounds) {
            0.0
        } else {
            self.scene_data.push_clip(&clip.shapes)
        }
    }

    /// The clip of `cmd`, if `clipped`, or `None` when it hides all of it.
    fn command_clip(
        &self,
        cmd: &RenderCommand<'_>,
        clipped: bool,
        shapes: &mut HashMap<crate::Node, Rc<[ClipShape]>>,
    ) -> Option<CommandClip> {
        if !clipped {
            return Some(CommandClip {
                rect: [-1.0; 4],
                shapes: Rc::default(),
                scissor: None,
            });
        }
        let c = cmd.clip();
        let [x, y, w, h] = [c.x, c.y, c.w, c.h].map(|v| v * self.scale);
        if w <= 0.0
            || h <= 0.0
            || x >= self.screen[0]
            || y >= self.screen[1]
            || x + w <= 0.0
            || y + h <= 0.0
        {
            return None;
        }
        let shapes = match cmd.clip_node() {
            Some(node) => shapes
                .entry(node)
                .or_insert_with(|| clip_shapes(self.context, node, c).into())
                .clone(),
            None => Rc::default(),
        };
        Some(CommandClip {
            rect: [x, y, w, h],
            shapes,
            scissor: Some(Rect { x, y, w, h }),
        })
    }

    /// A node's box: its shadows, then its texture or its background and
    /// border, then the focus ring.
    fn draw_box(&mut self, cmd: &RenderCommand<'_>, clip: &CommandClip) {
        let context = self.context;
        let scale = self.scale;
        let node = cmd.node();
        let (alpha, full_alpha) = compute_draw_opacity(context, node);
        if full_alpha <= 0.0 || alpha <= 0.0 {
            return;
        }
        let computed = cmd.computed();
        // Borrowed: a copy is only needed when a morph hides the box.
        let stored = context.effects.get(&node);
        let effects: Cow<'_, Effects> = if context.morph_suppressed_nodes.contains(&node) {
            let mut e = stored.cloned().unwrap_or_default();
            e.background = Background::Color(crate::Color::transparent);
            e.box_shadow = BoxShadow::default();
            e.additional_shadows.clear();
            e.border.color = crate::Color::transparent;
            Cow::Owned(e)
        } else {
            stored.map_or_else(|| Cow::Owned(Default::default()), Cow::Borrowed)
        };
        let place = BoxPlace {
            pos: [computed.x * scale, computed.y * scale],
            size: [computed.w * scale, computed.h * scale],
            world: cmd.transform().scaled_space(scale),
        };
        let units = context.units();
        // Resolved against the box: a percentage of its shorter side.
        let r = effects
            .border
            .radius
            .resolve(computed.w, computed.h, &units)
            .scaled(scale);
        let border_radii = [r.tl, r.tr, r.br, r.bl];

        // Offset (x, y, blur, spread), params and color of a shadow.
        let shadow_data = |s: &BoxShadow| {
            // Resolved against the box, then to physical pixels.
            let g = s.resolve(computed.w, computed.h, &units);
            let offset = [g.offset[0], g.offset[1], g.blur_radius, g.spread_radius];
            let params = [if s.inset { 1.0 } else { 0.0 }, 0.0, 0.0, alpha];
            (offset.map(|v| v * scale), params, s.color.into())
        };
        for s in effects.additional_shadows.iter().rev() {
            let (offset, params, color) = shadow_data(s);
            let quad = QuadInstance::solid(
                place.pos,
                place.size,
                [0.0; 4],
                border_radii,
                [0.0; 4],
                [0.0; 4],
                color,
                offset,
                params,
                [0.0; 4],
                clip.rect,
            );
            self.push(quad.with_transform(&place.world));
        }
        let (shadow_offset, shadow_params, shadow_color) = shadow_data(&effects.box_shadow);

        let glass = f32::from(effects.is_glass());
        let b = computed.border;
        let quad = QuadInstance {
            pos: place.pos,
            quad_size: place.size,
            border_radii,
            border_color: effects.border.color.into(),
            border_widths: [b.top, b.right, b.bottom, b.left].map(|v| v * scale),
            shadow_color,
            shadow_offset,
            shadow_params,
            effects: [effects.backdrop().1, 0.0, glass, 0.0],
            clip_rect: clip.rect,
            transform: [1.0, 0.0, 0.0, 1.0],
            ..QuadInstance::zeroed()
        };
        if !self.draw_texture(node, &place, &quad, clip) {
            self.draw_background(quad, &effects, &computed, &place.world);
        }

        let ring = effects.focus_ring.width * scale;
        if ring > 0.0 && focus_ring_visible(context, node) {
            let quad = QuadInstance::solid(
                [place.pos[0] - ring, place.pos[1] - ring],
                [place.size[0] + ring * 2.0, place.size[1] + ring * 2.0],
                [0.0; 4],
                border_radii.map(|r| r + ring),
                effects.focus_ring.color.into(),
                [ring; 4],
                [0.0; 4],
                [0.0; 4],
                [0.0, 0.0, 0.0, alpha],
                [0.0; 4],
                clip.rect,
            );
            self.push(quad.with_transform(&place.world));
        }
    }

    /// Draws `quad`, a node's box, with the node's background in it.
    fn draw_background(
        &mut self,
        mut quad: QuadInstance,
        effects: &Effects,
        computed: &Computed,
        world: &Affine,
    ) {
        let clip_to_text = effects.background_clip == BackgroundClip::Text;
        // Most boxes are layout containers that draw nothing, yet a quad would
        // run the box shader over their whole area (and pages nest several
        // window-sized ones): skip them.
        let draws_background = !clip_to_text && effects.background.has_visible_color();
        let draws_border =
            quad.border_color[3] > 0.0 && quad.border_widths.iter().any(|w| *w > 0.0);
        let draws_shadow = quad.shadow_color[3] > 0.0;
        let glass = quad.effects[2] > 0.0;
        if !(draws_background || draws_border || draws_shadow || glass) {
            return;
        }
        quad.effects[3] = match effects.background_clip {
            BackgroundClip::BorderBox => 0.0,
            BackgroundClip::PaddingBox => 1.0,
            BackgroundClip::ContentBox => 2.0,
            BackgroundClip::Text => 3.0,
        };
        let p = computed.padding;
        quad.padding_widths = [p.top, p.right, p.bottom, p.left].map(|v| v * self.scale);
        // What a border or a shadow is drawn around may have no color itself.
        if draws_background {
            match &effects.background {
                Background::Color(c) => quad.color = (*c).into(),
                Background::Linear(g) => {
                    quad.gradient_params = [1.0, g.angle, 0.0, 0.0];
                    quad.gradient_range = self.scene_data.push_gradient(&g.stops);
                }
                Background::Radial(g) => {
                    quad.gradient_params = [2.0, g.center.0, g.center.1, g.radius];
                    quad.gradient_range = self.scene_data.push_gradient(&g.stops);
                }
            }
        }
        self.push(quad.with_transform(world));
    }

    /// Draws the canvas, image or SVG of `node` in `quad`, its box. Returns
    /// whether it has one.
    fn draw_texture(
        &mut self,
        node: crate::Node,
        place: &BoxPlace,
        quad: &QuadInstance,
        clip: &CommandClip,
    ) -> bool {
        enum Kind {
            Canvas,
            Image,
            Svg,
        }
        let ([x, y], [w, h]) = (place.pos, place.size);
        let mut immediate = ImmediateData {
            pos: place.pos,
            screen_size: self.screen,
            quad_size: place.size,
            alpha: quad.shadow_params[3],
            premultiplied: 0.0,
            border_radii: quad.border_radii,
            border_color: quad.border_color,
            shadow_color: quad.shadow_color,
            border_widths: quad.border_widths,
            shadow_offset: [quad.shadow_offset[0], quad.shadow_offset[1]],
            shadow_blur: quad.shadow_offset[2],
            shadow_spread: quad.shadow_offset[3],
            shadow_inset: quad.shadow_params[0],
            image_rect: [0.0; 4],
            transform: [1.0, 0.0, 0.0, 1.0],
            translate: [0.0; 2],
            clip_shapes: 0.0,
        };
        let mut world = place.world;
        let kind = if self.textures.canvases.contains_key(&node) {
            immediate.premultiplied =
                canvas_premultiplied_mode(self.context, node, &self.textures.canvases);
            Kind::Canvas
        } else if self.textures.images.contains_key(&node) {
            if let Some((data, fit)) = self.context.images.borrow().get(&node) {
                immediate.image_rect =
                    object_fit_rect(*fit, data.width as f32, data.height as f32, w, h);
            }
            Kind::Image
        } else if let Some(svg) = self.textures.svgs.get(&node) {
            // resvg rasterizes premultiplied.
            immediate.premultiplied = 1.0;
            (immediate.pos, immediate.quad_size, world) =
                svg_quad(x, y, w, h, &place.world, svg.raster.size, svg.zoom);
            if let SvgStore::Icon(slot) = svg.store() {
                let [x, y] = slot.at.map(|v| v as f32);
                // Not read by the shader: it tells the icon from another that
                // was in the same place. A float holds 24 bits.
                let revision = (svg.revision() & 0xff_ffff) as f32;
                let icon = QuadInstance {
                    pos: immediate.pos,
                    quad_size: immediate.quad_size,
                    gradient_params: [3.0, x, y, revision],
                    gradient_range: svg.raster.size,
                    // Nothing behind it, and none of it under its border.
                    effects: [0.0, 0.0, 0.0, 1.0],
                    ..*quad
                };
                self.push(icon.with_transform(&world));
                return true;
            }
            Kind::Svg
        } else {
            return false;
        };
        let mut immediate = immediate.with_transform(&world);
        let bounds = immediate_screen_bounds(&immediate, clip.scissor);
        immediate.clip_shapes = self.clip_link(clip, bounds);
        let clip = clip.scissor;
        self.batches.push(match kind {
            Kind::Canvas => DrawBatch::CanvasTexture {
                node,
                immediate,
                clip,
            },
            Kind::Image => DrawBatch::ImageTexture {
                node,
                immediate,
                clip,
            },
            Kind::Svg => DrawBatch::SvgTexture {
                node,
                immediate,
                clip,
            },
        });
        true
    }

    /// A text: its selection, its glyphs, the caret, then the lines through
    /// and under it.
    fn draw_text(&mut self, text: &RenderTextData, clip: &CommandClip) {
        if text.alpha <= 0.0 {
            return;
        }
        let scale = self.scale;
        let world = text.transform.scaled_space(scale);
        let line = |painter: &mut Self, rect: [f32; 4], color: [f32; 4]| {
            let [x, y, w, h] = rect.map(|v| v * scale);
            let place = BoxPlace {
                pos: [x, y],
                size: [w, h],
                world,
            };
            painter.push_plain(place, color, [0.0; 4], text.alpha, clip);
        };
        for rect in &text.selections {
            line(self, *rect, text.selection_bg);
        }
        self.push_glyphs(text, clip);
        if let Some(rect) = text.caret {
            line(self, rect, text.caret_color);
        }
        for l in text.strikethroughs.iter().chain(&text.underlines) {
            line(self, l.rect, l.color);
        }
    }

    /// Draws the glyphs of `text`, in the last batch when it can take them.
    fn push_glyphs(&mut self, text: &RenderTextData, command_clip: &CommandClip) {
        let start = text.glyphs.start as u32;
        let count = (text.glyphs.end as u32).saturating_sub(start);
        if count == 0 {
            return;
        }
        let mut clip = command_clip.scissor;
        let mut clip_shapes = 0.0;
        if let (Some(c), Some([gx0, gy0, gx1, gy1])) = (clip, text.glyph_bounds) {
            if gx1 <= c.x || gy1 <= c.y || gx0 >= c.x + c.w || gy0 >= c.y + c.h {
                return;
            }
            let shown = [
                gx0.max(c.x),
                gy0.max(c.y),
                gx1.min(c.x + c.w),
                gy1.min(c.y + c.h),
            ];
            clip_shapes = self.clip_link(command_clip, shown);
            // Text that the clip does not cut needs no scissor, and can share
            // its batch with other text.
            let [cx0, cy0, cx1, cy1] = clip_pixels(c);
            if gx0 >= cx0
                && gy0 >= cy0
                && gx1 <= cx1
                && gy1 <= cy1
                && gx0 >= 0.0
                && gy0 >= 0.0
                && gx1 <= self.screen[0]
                && gy1 <= self.screen[1]
            {
                clip = None;
            }
        }
        if let Some(DrawBatch::TextGlyphs {
            start: last_start,
            count: last_count,
            clip: last_clip,
            clip_shapes: last_shapes,
        }) = self.batches.last_mut()
            && *last_clip == clip
            && *last_shapes == clip_shapes
            && *last_start + *last_count == start
        {
            *last_count += count;
        } else {
            self.batches.push(DrawBatch::TextGlyphs {
                start,
                count,
                clip,
                clip_shapes,
            });
        }
    }

    /// The scrollbar on the right (`vertical`) or at the bottom of a node: a
    /// thumb, and the track on both sides of it when it has a color.
    fn draw_scrollbar(&mut self, cmd: &RenderCommand<'_>, clip: &CommandClip, vertical: bool) {
        let context = self.context;
        let scale = self.scale;
        let node = cmd.node();
        let (alpha, full_alpha) = compute_draw_opacity(context, node);
        if full_alpha <= 0.0 || alpha <= 0.0 {
            return;
        }
        let style = node.get_scrollbar_style(context).unwrap_or_default();
        if style.visibility == ScrollbarVisibility::Never {
            return;
        }
        let computed = cmd.computed();
        let scroll = node.get_constraints(context).unwrap_or_default().scroll;
        let (pad, bor) = (computed.padding, computed.border);

        // Logical lengths along the bar, then where its outer edge is across.
        let (content, view, origin, pad_start, pad_end, scrolled, outer_edge) = if vertical {
            (
                node.compute_content_height(context).max(computed.h),
                computed.h,
                computed.y,
                pad.top + bor.top,
                pad.bottom + bor.bottom,
                scroll.y,
                computed.x + computed.w - bor.right,
            )
        } else {
            (
                computed.content_w.max(computed.w),
                computed.w,
                computed.x,
                pad.left + bor.left,
                pad.right + bor.right,
                scroll.x,
                computed.y + computed.h - bor.bottom,
            )
        };
        let content = content * scale;
        let view = view * scale;
        if style.visibility == ScrollbarVisibility::Auto && content <= view + 0.5 {
            return;
        }
        let (pad_start, pad_end) = (pad_start * scale, pad_end * scale);
        let track_len = (view - pad_start - pad_end).max(0.0);
        if track_len <= 0.0 {
            return;
        }

        let min_thumb_len = style.min_thumb_len * scale;
        let ratio = (view / content).clamp(0.0, 1.0);
        let thumb_len = (track_len * ratio).clamp(min_thumb_len.min(track_len), track_len);
        let max_scroll = (content - view).max(0.0);
        let scrolled = if max_scroll > 0.0 {
            ((scrolled * scale) / max_scroll).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let thickness = style.width * scale;
        let gap = style.gap * scale;
        let across = outer_edge * scale - thickness - style.margin * scale;
        let track_start = origin * scale + pad_start;
        let track_end = track_start + track_len;
        let thumb_start = track_start + scrolled * (track_len - thumb_len);

        let world = cmd.transform().scaled_space(scale);
        let segment = |start: f32, len: f32| BoxPlace {
            pos: if vertical {
                [across, start]
            } else {
                [start, across]
            },
            size: if vertical {
                [thickness, len]
            } else {
                [len, thickness]
            },
            world,
        };
        let thumb = segment(thumb_start, thumb_len);
        // Resolved against the thumb (a percentage of its thickness).
        let r = style
            .radius
            .resolve(
                thumb.size[0] / scale,
                thumb.size[1] / scale,
                &context.units(),
            )
            .scaled(scale);
        let radii = [r.tl, r.tr, r.br, r.bl];

        // Material 3 segmented track: it stops `gap` before the thumb, and
        // starts again `gap` after it.
        if let Some(track_color) = style.track_color {
            let after = thumb_start + thumb_len + gap;
            for (start, len) in [
                (track_start, (thumb_start - track_start - gap).max(0.0)),
                (after, (track_end - after).max(0.0)),
            ] {
                if len > 0.5 {
                    self.push_plain(segment(start, len), track_color.into(), radii, alpha, clip);
                }
            }
        }
        self.push_plain(thumb, style.thumb_color.into(), radii, alpha, clip);
    }
}

/// Prepares a draw list (see [`super::content_blur::Item`]): its commands, in runs,
/// and a blurred group's texture where the group stands.
pub(super) fn prepare_items(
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
) {
    // Prepares `items` into `quad_instances` and `draw_batches`, optionally
    // recording per-node quad/texture slots for Tier 2 incremental patching.
    prepare_items_retained(
        items,
        unclip,
        cmds,
        plan,
        content_blur,
        screen,
        text_ranges,
        textures,
        context,
        scene_data,
        quad_instances,
        draw_batches,
        None,
    );
}

/// Draws the debugger's highlight, over everything else.
pub(super) fn prepare_debug_highlight(
    context: &crate::Context,
    quad_instances: &mut Vec<QuadInstance>,
    draw_batches: &mut Vec<DrawBatch>,
) {
    for quad in highlight_quads(context).into_iter().flatten() {
        push_solid_quad(quad_instances, draw_batches, quad);
    }
}

/// Where the debugger's highlight is on the screen, in physical pixels.
pub(super) fn highlight_bounds(context: &crate::Context) -> Option<[f32; 4]> {
    highlight_quads(context)?
        .iter()
        .map(quad_screen_bounds)
        .reduce(|a, b| {
            [
                a[0].min(b[0]),
                a[1].min(b[1]),
                a[2].max(b[2]),
                a[3].max(b[3]),
            ]
        })
}

/// The parts of the highlighted box, each in its color (the debugger names
/// them in the same ones): margin, border, padding, content, then an outline.
fn highlight_quads(context: &crate::Context) -> Option<[QuadInstance; 5]> {
    const CLEAR: [f32; 4] = [0.0; 4];
    let node = context.highlight_node?;
    let c = node.get_computed(context)?;
    let scale = context.scale_factor.max(0.1);
    let world = context.layout.world_transform(node.0).scaled_space(scale);

    // A box with a frame of these widths (top, right, bottom, left) inside it.
    let quad = |rect: [f32; 4], fill, frame_color, frame: [f32; 4]| {
        let [x, y, w, h] = rect.map(|v| v * scale);
        QuadInstance::solid(
            [x, y],
            [w.max(0.0), h.max(0.0)],
            fill,
            [0.0; 4],
            frame_color,
            frame.map(|v| v * scale),
            [0.0; 4],
            [0.0; 4],
            // The last is the opacity.
            [0.0, 0.0, 0.0, 1.0],
            [0.0; 4],
            [-1.0; 4],
        )
        .with_transform(&world)
    };
    let sides = |e: crate::style::Edges| [e.top, e.right, e.bottom, e.left].map(|v| v.max(0.0));
    let grow =
        |[x, y, w, h]: [f32; 4], [t, r, b, l]: [f32; 4]| [x - l, y - t, w + l + r, h + t + b];
    let shrink = |rect, by: [f32; 4]| grow(rect, by.map(|v| -v));

    let (margin, border, padding) = (sides(c.margin), sides(c.border), sides(c.padding));
    let border_box = [c.x, c.y, c.w, c.h];
    let padding_box = shrink(border_box, border);
    let content_box = shrink(padding_box, padding);
    Some([
        quad(
            grow(border_box, margin),
            CLEAR,
            [0.96, 0.55, 0.15, 0.45],
            margin,
        ),
        quad(border_box, CLEAR, [0.95, 0.80, 0.20, 0.55], border),
        quad(padding_box, CLEAR, [0.25, 0.75, 0.35, 0.45], padding),
        quad(content_box, [0.15, 0.50, 0.95, 0.30], CLEAR, [0.0; 4]),
        // Around the box, so as not to hide a thin border.
        quad(
            grow(border_box, [1.0; 4]),
            CLEAR,
            [0.06, 0.55, 0.95, 0.9],
            [1.0; 4],
        ),
    ])
}

/// Where an SVG's quad goes, as its position, its size and the transform it
/// is drawn through, from its box in physical layout space (`x`, `y`, `w`,
/// `h`) and the node's world transform. The SVG is rasterized at its box's
/// size rounded to device pixels, `zoom` times enlarged into a texture of
/// `raster` pixels (see `svg_textures`). A node that is
/// only moved is drawn at that size, its move folded into its position and
/// rounded to a whole device pixel, so each texel covers one pixel: the
/// texture pipeline's linear sampler would blur it anywhere in between.
/// One scaled by just `zoom` lands on whole pixels too, still drawn through
/// its scale, which its corners and borders need. Any other scaled or turned
/// SVG is resampled anyway and keeps its exact box.
fn svg_quad(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    world: &mtk_layout::Affine,
    raster: [u32; 2],
    zoom: f32,
) -> ([f32; 2], [f32; 2], mtk_layout::Affine) {
    if world.is_translation() {
        (
            [(x + world.e).round(), (y + world.f).round()],
            [w.round().max(1.0), h.round().max(1.0)],
            mtk_layout::Affine::IDENTITY,
        )
    } else if world.b == 0.0
        && world.c == 0.0
        && (world.a / zoom - 1.0).abs() < 1e-4
        && (world.d / zoom - 1.0).abs() < 1e-4
    {
        let shift = |v: f32, by: f32| (v * zoom + by).round() - v * zoom;
        (
            [x, y],
            raster.map(|side| side as f32 / zoom),
            mtk_layout::Affine {
                a: zoom,
                d: zoom,
                e: shift(x, world.e),
                f: shift(y, world.f),
                ..*world
            },
        )
    } else {
        ([x, y], [w, h], *world)
    }
}

/// Where an image of `img_w` x `img_h` lands inside a `box_w` x `box_h` box
/// for `fit`, as `[x, y, w, h]` from the box's top-left, like CSS
/// `object-fit` (centred). May extend past the box (`Cover`, `None`).
fn object_fit_rect(
    fit: crate::image::ObjectFit,
    img_w: f32,
    img_h: f32,
    box_w: f32,
    box_h: f32,
) -> [f32; 4] {
    use crate::image::ObjectFit;
    if img_w <= 0.0 || img_h <= 0.0 || box_w <= 0.0 || box_h <= 0.0 {
        return [0.0; 4];
    }
    let (sx, sy) = (box_w / img_w, box_h / img_h);
    let scale = match fit {
        ObjectFit::Fill => return [0.0, 0.0, box_w, box_h],
        ObjectFit::Contain => sx.min(sy),
        ObjectFit::Cover => sx.max(sy),
        ObjectFit::None => 1.0,
        ObjectFit::ScaleDown => sx.min(sy).min(1.0),
    };
    let (w, h) = (img_w * scale, img_h * scale);
    [(box_w - w) * 0.5, (box_h - h) * 0.5, w, h]
}

#[cfg(test)]
mod svg_quad_tests {
    use super::svg_quad;
    use mtk_layout::Affine;

    /// A 14 px icon centred in a 25 px box starts at 5.5 px, and a scroll
    /// or a `translate` can move it by a fraction too: its quad lands on a
    /// whole pixel, at the size it was rasterized at, so it is not blurred.
    #[test]
    fn test_moved_svg_quads_land_on_whole_pixels() {
        for (x, e) in [(5.5, 0.0), (5.0, 0.3), (6.0, -12.7), (5.5, 100.25)] {
            let (pos, size, world) = svg_quad(
                x,
                5.5,
                14.0,
                14.4,
                &Affine::translate(e, 0.4),
                [14, 14],
                1.0,
            );
            assert_eq!(pos, [(x + e).round(), 6.0], "x {x}, moved by {e}");
            assert_eq!(size, [14.0, 14.0]);
            assert_eq!(world, Affine::IDENTITY);
        }
        // At a fractional scale factor (1.2), the raster's size in device
        // pixels: `SvgRasters::sync` rounds the same product.
        let w = 14.0_f32 * 1.2;
        let (_, size, _) = svg_quad(0.0, 0.0, w, w, &Affine::IDENTITY, [17, 17], 1.0);
        assert_eq!(size[0], ((w.round() as u32).max(1)) as f32);
    }

    /// A scaled SVG is resampled anyway: it keeps its exact box and its
    /// transform, so it scales smoothly.
    #[test]
    fn test_transformed_svg_quads_keep_their_box() {
        let world = Affine {
            a: 1.5,
            d: 1.5,
            e: 3.3,
            ..Affine::IDENTITY
        };
        let (pos, size, w) = svg_quad(5.5, 5.5, 14.4, 14.4, &world, [14, 14], 1.0);
        assert_eq!((pos, size), ([5.5, 5.5], [14.4, 14.4]));
        assert_eq!(w, world);

        // Rasterized at that scale, it covers its texture's pixels.
        let (pos, size, w) = svg_quad(5.5, 5.5, 14.4, 14.4, &world, [22, 22], 1.5);
        let (x0, y0) = w.apply(pos[0], pos[1]);
        let (x1, y1) = w.apply(pos[0] + size[0], pos[1] + size[1]);
        for (edge, whole) in [(x0, 12.0), (y0, 8.0), (x1, 34.0), (y1, 30.0)] {
            assert!((edge - whole).abs() < 1e-4, "{edge} is not {whole}");
        }
    }
}

#[cfg(test)]
mod object_fit_tests {
    use super::object_fit_rect;
    use crate::image::ObjectFit;

    #[test]
    fn test_object_fit_rects() {
        // A square image in a 300 x 150 box.
        assert_eq!(
            object_fit_rect(ObjectFit::Cover, 100.0, 100.0, 300.0, 150.0),
            [0.0, -75.0, 300.0, 300.0]
        );
        assert_eq!(
            object_fit_rect(ObjectFit::Contain, 100.0, 100.0, 300.0, 150.0),
            [75.0, 0.0, 150.0, 150.0]
        );
        assert_eq!(
            object_fit_rect(ObjectFit::Fill, 100.0, 100.0, 300.0, 150.0),
            [0.0, 0.0, 300.0, 150.0]
        );
        assert_eq!(
            object_fit_rect(ObjectFit::None, 100.0, 100.0, 300.0, 150.0),
            [100.0, 25.0, 100.0, 100.0]
        );
        assert_eq!(
            object_fit_rect(ObjectFit::ScaleDown, 100.0, 100.0, 300.0, 150.0),
            [100.0, 25.0, 100.0, 100.0]
        );
    }
}
