//! Turns render commands into quads and draw batches.

use super::clip::{clip_pixels, pack_clip_radii, rounded_clip_radii};
use super::content_blur::{BlurPlan, ContentBlur, Item};
use super::pipelines::ImmediateData;
use super::quad_batch::QuadInstance;
use super::retained::prepare_items_retained;
use super::text_batch::RenderTextData;
use super::textures::{
    CanvasGpuResource, ImageGpuResource, SvgGpuResource, canvas_premultiplied_mode,
};
use super::visibility::{compute_draw_opacity, focus_ring_visible};
use crate::effects::Filter;
use crate::render::RenderCommandKind;
use crate::style::ScrollbarVisibility;
use std::collections::HashMap;

pub(super) enum DrawBatch {
    SolidQuads {
        start: u32,
        count: u32,
    },
    TextGlyphs {
        start: u32,
        count: u32,
        clip: Option<crate::style::Rect>,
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
fn push_solid_quad(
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
    screen_width: u32,
    screen_height: u32,
    text_ranges: &HashMap<usize, RenderTextData>,
    canvas_textures: &HashMap<crate::Node, CanvasGpuResource>,
    image_textures: &HashMap<crate::Node, ImageGpuResource>,
    svg_textures: &HashMap<crate::Node, SvgGpuResource>,
    context: &crate::Context,
    quad_instances: &mut Vec<QuadInstance>,
    draw_batches: &mut Vec<DrawBatch>,
) where
    I: Iterator<Item = (usize, crate::render::RenderCommand<'a>)>,
{
    prepare_commands(
        commands,
        None,
        screen_width,
        screen_height,
        text_ranges,
        canvas_textures,
        image_textures,
        svg_textures,
        context,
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
    screen_width: u32,
    screen_height: u32,
    text_ranges: &HashMap<usize, RenderTextData>,
    canvas_textures: &HashMap<crate::Node, CanvasGpuResource>,
    image_textures: &HashMap<crate::Node, ImageGpuResource>,
    svg_textures: &HashMap<crate::Node, SvgGpuResource>,
    context: &crate::Context,
    quad_instances: &mut Vec<QuadInstance>,
    draw_batches: &mut Vec<DrawBatch>,
) where
    I: Iterator<Item = (usize, crate::render::RenderCommand<'a>)>,
{
    let screen_w_f32 = screen_width as f32;
    let screen_h_f32 = screen_height as f32;
    let scale_factor = context.scale_factor.max(0.1);

    // Rounded clips, by clipping node: one walk up the tree per node.
    let mut rounded_clips: HashMap<crate::Node, [f32; 4]> = HashMap::new();
    // The quads the previous command pushed, from this index on, are drawn
    // through these packed clip radii.
    let mut pending_clip_radii: Option<(usize, [f32; 2])> = None;
    let apply_clip_radii = |quads: &mut Vec<QuadInstance>, pending: Option<(usize, [f32; 2])>| {
        if let Some((from, packed)) = pending {
            for q in &mut quads[from..] {
                q.effects[1] = packed[0];
                q.effects[2] = packed[1];
            }
        }
    };

    for (cmd_index, cmd) in commands {
        apply_clip_radii(quad_instances, pending_clip_radii.take());
        let has_clip = cmd.has_clip() && (unclip.is_none() || cmd.clip_node() != unclip);
        let clip_rect = if has_clip {
            let c = cmd.clip();
            let cx = c.x * scale_factor;
            let cy = c.y * scale_factor;
            let cw = c.w * scale_factor;
            let ch = c.h * scale_factor;
            if cw <= 0.0
                || ch <= 0.0
                || cx >= screen_w_f32
                || cy >= screen_h_f32
                || cx + cw <= 0.0
                || cy + ch <= 0.0
            {
                continue;
            }
            [cx, cy, cw, ch]
        } else {
            [-1.0, -1.0, -1.0, -1.0]
        };
        // Physical clip radii (tl, tr, br, bl); zero when the clip is square.
        let clip_radii = match cmd.clip_node() {
            Some(clip_node) if has_clip => rounded_clips
                .entry(clip_node)
                .or_insert_with(|| rounded_clip_radii(context, clip_node, cmd.clip()))
                .map(|r| r * scale_factor),
            _ => [0.0; 4],
        };
        if clip_radii.iter().any(|r| *r > 0.0) {
            pending_clip_radii = Some((quad_instances.len(), pack_clip_radii(clip_radii)));
        }

        if cmd.kind() == RenderCommandKind::DrawQuad {
            let node = cmd.node();
            let (effective_alpha, full_alpha) = compute_draw_opacity(context, node);
            if full_alpha <= 0.0 || effective_alpha <= 0.0 {
                continue;
            }
            let computed = cmd.computed();
            // Borrowed: a copy is only needed when a morph hides the box.
            let stored = context.effects.get(&node);
            let effects: std::borrow::Cow<'_, crate::effects::Effects> =
                if context.morph_suppressed_nodes.contains(&node) {
                    let mut e = stored.cloned().unwrap_or_default();
                    e.background = crate::Background::Color(crate::Color::transparent);
                    e.box_shadow = crate::BoxShadow::default();
                    e.additional_shadows.clear();
                    e.border.color = crate::Color::transparent;
                    std::borrow::Cow::Owned(e)
                } else {
                    match stored {
                        Some(e) => std::borrow::Cow::Borrowed(e),
                        None => std::borrow::Cow::Owned(Default::default()),
                    }
                };
            // Geometry stays in (physical) layout space; the node's world
            // transform maps it to the screen on the GPU.
            let world = cmd.transform().scaled_space(scale_factor);
            let scaled_w = computed.w * scale_factor;
            let scaled_h = computed.h * scale_factor;
            let scaled_x = computed.x * scale_factor;
            let scaled_y = computed.y * scale_factor;

            let border_widths = [
                computed.border.top * scale_factor,
                computed.border.right * scale_factor,
                computed.border.bottom * scale_factor,
                computed.border.left * scale_factor,
            ];

            let padding_widths = [
                computed.padding.top * scale_factor,
                computed.padding.right * scale_factor,
                computed.padding.bottom * scale_factor,
                computed.padding.left * scale_factor,
            ];

            let bg_clip_val = match effects.background_clip {
                crate::effects::BackgroundClip::BorderBox => 0.0,
                crate::effects::BackgroundClip::PaddingBox => 1.0,
                crate::effects::BackgroundClip::ContentBox => 2.0,
                crate::effects::BackgroundClip::Text => 3.0,
            };

            let mut vibrancy = 0.0;
            let mut passes = 0.0;
            for f in &effects.filters {
                match *f {
                    Filter::Blur {
                        vibrancy: v,
                        passes: p,
                        ..
                    } => {
                        vibrancy = v;
                        passes = p;
                    }
                }
            }

            // Resolved against the box: a percentage of its shorter side.
            let r = effects
                .border
                .radius
                .resolve(computed.w, computed.h, &context.units())
                .scaled(scale_factor);
            let border_radii = [r.tl, r.tr, r.br, r.bl];

            let shadow_scale = scale_factor;
            let units = context.units();
            let make_shadow_data = |s: &crate::effects::BoxShadow| {
                // Resolved against the box, then to physical pixels.
                let g = s.resolve(computed.w, computed.h, &units);
                let offset = [
                    g.offset[0] * shadow_scale,
                    g.offset[1] * shadow_scale,
                    g.blur_radius * shadow_scale,
                    g.spread_radius * shadow_scale,
                ];
                let params = [if s.inset { 1.0 } else { 0.0 }, 0.0, 0.0, effective_alpha];
                let color: [f32; 4] = s.color.into();
                (offset, params, color)
            };

            for s in effects.additional_shadows.iter().rev() {
                let (s_offset, s_params, s_color) = make_shadow_data(s);
                let shadow_quad = QuadInstance::solid(
                    [scaled_x, scaled_y],
                    [scaled_w, scaled_h],
                    [0.0; 4],
                    border_radii,
                    [0.0; 4],
                    [0.0; 4],
                    s_color,
                    s_offset,
                    s_params,
                    [0.0; 4],
                    clip_rect,
                );
                push_solid_quad(
                    quad_instances,
                    draw_batches,
                    shadow_quad.with_transform(&world),
                );
            }

            let (prim_offset, prim_params, prim_color) = make_shadow_data(&effects.box_shadow);

            if canvas_textures.contains_key(&node) {
                let premultiplied = canvas_premultiplied_mode(context, node, canvas_textures);
                let immediate = ImmediateData {
                    color: [1.0, 1.0, 1.0, 1.0],
                    pos: [scaled_x, scaled_y],
                    screen_size: [screen_w_f32, screen_h_f32],
                    quad_size: [scaled_w, scaled_h],
                    alpha: effective_alpha,
                    premultiplied,
                    border_radii,
                    border_color: effects.border.color.into(),
                    shadow_color: prim_color,
                    border_widths,
                    shadow_offset: [prim_offset[0], prim_offset[1]],
                    shadow_blur: prim_offset[2],
                    shadow_spread: prim_offset[3],
                    shadow_inset: prim_params[0],
                    vibrancy,
                    vibrancy_darkness: 0.0,
                    passes,
                    image_rect: [0.0; 4],
                    transform: [1.0, 0.0, 0.0, 1.0],
                    translate: [0.0; 2],
                    _pad1: [0.0; 2],
                    clip_rect,
                    clip_radii,
                };
                let immediate = immediate.with_transform(&world);
                draw_batches.push(DrawBatch::CanvasTexture {
                    node,
                    immediate,
                    clip: if has_clip {
                        let c = cmd.clip();
                        Some(crate::style::Rect {
                            x: c.x * scale_factor,
                            y: c.y * scale_factor,
                            w: c.w * scale_factor,
                            h: c.h * scale_factor,
                        })
                    } else {
                        None
                    },
                });
            } else if image_textures.contains_key(&node) {
                let image_rect = context
                    .images
                    .borrow()
                    .get(&node)
                    .map(|(data, fit)| {
                        object_fit_rect(
                            *fit,
                            data.width as f32,
                            data.height as f32,
                            scaled_w,
                            scaled_h,
                        )
                    })
                    .unwrap_or([0.0; 4]);
                let immediate = ImmediateData {
                    color: [1.0, 1.0, 1.0, 1.0],
                    pos: [scaled_x, scaled_y],
                    screen_size: [screen_w_f32, screen_h_f32],
                    quad_size: [scaled_w, scaled_h],
                    alpha: effective_alpha,
                    premultiplied: 0.0,
                    border_radii,
                    border_color: effects.border.color.into(),
                    shadow_color: prim_color,
                    border_widths,
                    shadow_offset: [prim_offset[0], prim_offset[1]],
                    shadow_blur: prim_offset[2],
                    shadow_spread: prim_offset[3],
                    shadow_inset: prim_params[0],
                    vibrancy,
                    vibrancy_darkness: 0.0,
                    passes,
                    image_rect,
                    transform: [1.0, 0.0, 0.0, 1.0],
                    translate: [0.0; 2],
                    _pad1: [0.0; 2],
                    clip_rect,
                    clip_radii,
                };
                let immediate = immediate.with_transform(&world);
                draw_batches.push(DrawBatch::ImageTexture {
                    node,
                    immediate,
                    clip: if has_clip {
                        let c = cmd.clip();
                        Some(crate::style::Rect {
                            x: c.x * scale_factor,
                            y: c.y * scale_factor,
                            w: c.w * scale_factor,
                            h: c.h * scale_factor,
                        })
                    } else {
                        None
                    },
                });
            } else if svg_textures.contains_key(&node) {
                let (svg_pos, svg_size, svg_world) =
                    svg_quad(scaled_x, scaled_y, scaled_w, scaled_h, &world);
                let immediate = ImmediateData {
                    color: [1.0, 1.0, 1.0, 1.0],
                    pos: svg_pos,
                    screen_size: [screen_w_f32, screen_h_f32],
                    quad_size: svg_size,
                    alpha: effective_alpha,
                    // resvg rasterizes premultiplied.
                    premultiplied: 1.0,
                    border_radii,
                    border_color: effects.border.color.into(),
                    shadow_color: prim_color,
                    border_widths,
                    shadow_offset: [prim_offset[0], prim_offset[1]],
                    shadow_blur: prim_offset[2],
                    shadow_spread: prim_offset[3],
                    shadow_inset: prim_params[0],
                    vibrancy,
                    vibrancy_darkness: 0.0,
                    passes,
                    image_rect: [0.0; 4],
                    transform: [1.0, 0.0, 0.0, 1.0],
                    translate: [0.0; 2],
                    _pad1: [0.0; 2],
                    clip_rect,
                    clip_radii,
                };
                let immediate = immediate.with_transform(&svg_world);
                draw_batches.push(DrawBatch::SvgTexture {
                    node,
                    immediate,
                    clip: if has_clip {
                        let c = cmd.clip();
                        Some(crate::style::Rect {
                            x: c.x * scale_factor,
                            y: c.y * scale_factor,
                            w: c.w * scale_factor,
                            h: c.h * scale_factor,
                        })
                    } else {
                        None
                    },
                });
            } else {
                let (color, grad_color, grad_color2, grad_params, grad_stops) =
                    match &effects.background {
                        crate::Background::Color(c) => (
                            (*c).into(),
                            [0.0; 4],
                            [0.0; 4],
                            [0.0; 4],
                            [0.0, 1.0, 1.0, 1.0],
                        ),
                        crate::Background::Linear(lin) => {
                            let (c0, c1, c2, p0, p1, p2, num) = match lin.stops.len() {
                                0 => ([0.0; 4], [0.0; 4], [0.0; 4], 0.0, 1.0, 1.0, 0.0),
                                1 => (
                                    lin.stops[0].color.into(),
                                    [0.0; 4],
                                    [0.0; 4],
                                    0.0,
                                    1.0,
                                    1.0,
                                    1.0,
                                ),
                                2 => (
                                    lin.stops[0].color.into(),
                                    lin.stops[1].color.into(),
                                    [0.0; 4],
                                    lin.stops[0].position,
                                    lin.stops[1].position,
                                    1.0,
                                    2.0,
                                ),
                                _ => (
                                    lin.stops[0].color.into(),
                                    lin.stops[1].color.into(),
                                    lin.stops[2].color.into(),
                                    lin.stops[0].position,
                                    lin.stops[1].position,
                                    lin.stops[2].position,
                                    3.0,
                                ),
                            };
                            (c0, c1, c2, [1.0, lin.angle, 0.0, 0.0], [p0, p1, p2, num])
                        }
                        crate::Background::Radial(rad) => {
                            let (c0, c1, c2, p0, p1, p2, num) = match rad.stops.len() {
                                0 => ([0.0; 4], [0.0; 4], [0.0; 4], 0.0, 1.0, 1.0, 0.0),
                                1 => (
                                    rad.stops[0].color.into(),
                                    [0.0; 4],
                                    [0.0; 4],
                                    0.0,
                                    1.0,
                                    1.0,
                                    1.0,
                                ),
                                2 => (
                                    rad.stops[0].color.into(),
                                    rad.stops[1].color.into(),
                                    [0.0; 4],
                                    rad.stops[0].position,
                                    rad.stops[1].position,
                                    1.0,
                                    2.0,
                                ),
                                _ => (
                                    rad.stops[0].color.into(),
                                    rad.stops[1].color.into(),
                                    rad.stops[2].color.into(),
                                    rad.stops[0].position,
                                    rad.stops[1].position,
                                    rad.stops[2].position,
                                    3.0,
                                ),
                            };
                            (
                                c0,
                                c1,
                                c2,
                                [2.0, rad.center.0, rad.center.1, rad.radius],
                                [p0, p1, p2, num],
                            )
                        }
                    };
                // Most boxes are layout containers that draw nothing, yet a
                // quad would run the box shader over their whole area (and
                // pages nest several window-sized ones): skip them.
                let border_color: [f32; 4] = effects.border.color.into();
                let draws_background = bg_clip_val < 2.5
                    && (color[3] > 0.0 || grad_color[3] > 0.0 || grad_color2[3] > 0.0);
                let draws_border = border_color[3] > 0.0 && border_widths.iter().any(|w| *w > 0.0);
                let draws_shadow = prim_color[3] > 0.0;
                let draws_something =
                    draws_background || draws_border || draws_shadow || vibrancy > 0.0;
                if draws_something && effective_alpha > 0.0 {
                    let quad = QuadInstance {
                        pos: [scaled_x, scaled_y],
                        quad_size: [scaled_w, scaled_h],
                        color,
                        border_radii,
                        border_color: effects.border.color.into(),
                        border_widths,
                        shadow_color: prim_color,
                        shadow_offset: prim_offset,
                        shadow_params: prim_params,
                        effects: [vibrancy, 0.0, 0.0, bg_clip_val],
                        clip_rect,
                        gradient_color: grad_color,
                        gradient_color2: grad_color2,
                        gradient_params: grad_params,
                        gradient_stops: grad_stops,
                        padding_widths,
                        transform: [1.0, 0.0, 0.0, 1.0],
                    }
                    .with_transform(&world);
                    push_solid_quad(quad_instances, draw_batches, quad);
                }
            }

            if focus_ring_visible(context, node) {
                let ring_thickness = 2.0 * scale_factor;
                let ring_radii = [
                    border_radii[0] + ring_thickness,
                    border_radii[1] + ring_thickness,
                    border_radii[2] + ring_thickness,
                    border_radii[3] + ring_thickness,
                ];
                let ring_quad = QuadInstance::solid(
                    [scaled_x - ring_thickness, scaled_y - ring_thickness],
                    [
                        scaled_w + ring_thickness * 2.0,
                        scaled_h + ring_thickness * 2.0,
                    ],
                    [0.0; 4],
                    ring_radii,
                    [0.0, 0.47, 1.0, 1.0],
                    [ring_thickness; 4],
                    [0.0; 4],
                    [0.0; 4],
                    [0.0, 0.0, 0.0, effective_alpha],
                    [0.0; 4],
                    clip_rect,
                );
                push_solid_quad(
                    quad_instances,
                    draw_batches,
                    ring_quad.with_transform(&world),
                );
            }
        } else if cmd.kind() == RenderCommandKind::Text {
            let text_clip = if has_clip {
                let c = cmd.clip();
                Some(crate::style::Rect {
                    x: c.x * scale_factor,
                    y: c.y * scale_factor,
                    w: c.w * scale_factor,
                    h: c.h * scale_factor,
                })
            } else {
                None
            };

            if let Some(range) = text_ranges.get(&cmd_index) {
                if range.alpha <= 0.0 {
                    continue;
                }
                let text_world = range.transform.scaled_space(scale_factor);
                for s_rect in &range.selections {
                    let s_quad = QuadInstance::solid(
                        [s_rect[0] * scale_factor, s_rect[1] * scale_factor],
                        [s_rect[2] * scale_factor, s_rect[3] * scale_factor],
                        range.selection_bg,
                        [0.0; 4],
                        [0.0; 4],
                        [0.0; 4],
                        [0.0; 4],
                        [0.0; 4],
                        [0.0, 0.0, 0.0, range.alpha],
                        [0.0; 4],
                        clip_rect,
                    );
                    push_solid_quad(
                        quad_instances,
                        draw_batches,
                        s_quad.with_transform(&text_world),
                    );
                }

                let glyph_start = range.glyphs.start as u32;
                let glyph_end = range.glyphs.end as u32;
                let count = glyph_end.saturating_sub(glyph_start);
                if count > 0 {
                    let effective_clip = match (text_clip, range.glyph_bounds) {
                        (Some(clip), Some([gx0, gy0, gx1, gy1])) => {
                            let [cx0, cy0, cx1, cy1] = clip_pixels(clip);
                            if gx1 <= clip.x
                                || gy1 <= clip.y
                                || gx0 >= clip.x + clip.w
                                || gy0 >= clip.y + clip.h
                            {
                                None
                            } else if gx0 >= cx0
                                && gy0 >= cy0
                                && gx1 <= cx1
                                && gy1 <= cy1
                                && gx0 >= 0.0
                                && gy0 >= 0.0
                                && gx1 <= screen_w_f32
                                && gy1 <= screen_h_f32
                            {
                                Some(None)
                            } else {
                                Some(Some(clip))
                            }
                        }
                        _ => Some(text_clip),
                    };
                    if let Some(batch_clip) = effective_clip {
                        if let Some(DrawBatch::TextGlyphs {
                            start: prev_start,
                            count: prev_count,
                            clip: prev_clip,
                        }) = draw_batches.last_mut()
                        {
                            if *prev_clip == batch_clip && *prev_start + *prev_count == glyph_start
                            {
                                *prev_count += count;
                            } else {
                                draw_batches.push(DrawBatch::TextGlyphs {
                                    start: glyph_start,
                                    count,
                                    clip: batch_clip,
                                });
                            }
                        } else {
                            draw_batches.push(DrawBatch::TextGlyphs {
                                start: glyph_start,
                                count,
                                clip: batch_clip,
                            });
                        }
                    }
                }

                if let Some(c_rect) = range.caret {
                    let c_quad = QuadInstance::solid(
                        [c_rect[0] * scale_factor, c_rect[1] * scale_factor],
                        [c_rect[2] * scale_factor, c_rect[3] * scale_factor],
                        range.caret_color,
                        [0.0; 4],
                        [0.0; 4],
                        [0.0; 4],
                        [0.0; 4],
                        [0.0; 4],
                        [0.0, 0.0, 0.0, range.alpha],
                        [0.0; 4],
                        clip_rect,
                    );
                    push_solid_quad(
                        quad_instances,
                        draw_batches,
                        c_quad.with_transform(&text_world),
                    );
                }

                for st in &range.strikethroughs {
                    let st_quad = QuadInstance::solid(
                        [st.rect[0] * scale_factor, st.rect[1] * scale_factor],
                        [st.rect[2] * scale_factor, st.rect[3] * scale_factor],
                        st.color,
                        [0.0; 4],
                        [0.0; 4],
                        [0.0; 4],
                        [0.0; 4],
                        [0.0; 4],
                        [0.0, 0.0, 0.0, range.alpha],
                        [0.0; 4],
                        clip_rect,
                    );
                    push_solid_quad(
                        quad_instances,
                        draw_batches,
                        st_quad.with_transform(&text_world),
                    );
                }

                for un in &range.underlines {
                    let un_quad = QuadInstance::solid(
                        [un.rect[0] * scale_factor, un.rect[1] * scale_factor],
                        [un.rect[2] * scale_factor, un.rect[3] * scale_factor],
                        un.color,
                        [0.0; 4],
                        [0.0; 4],
                        [0.0; 4],
                        [0.0; 4],
                        [0.0; 4],
                        [0.0, 0.0, 0.0, range.alpha],
                        [0.0; 4],
                        clip_rect,
                    );
                    push_solid_quad(
                        quad_instances,
                        draw_batches,
                        un_quad.with_transform(&text_world),
                    );
                }
            }
        } else if cmd.kind() == RenderCommandKind::ScrollbarV {
            let world = cmd.transform().scaled_space(scale_factor);
            let node = cmd.node();
            let (effective_alpha, full_alpha) = compute_draw_opacity(context, node);
            if full_alpha <= 0.0 || effective_alpha <= 0.0 {
                continue;
            }
            let scrollbar_style = node.get_scrollbar_style(context).unwrap_or_default();
            if scrollbar_style.visibility == ScrollbarVisibility::Never {
                continue;
            }

            let computed = cmd.computed();
            let constraints = node.get_constraints(context).unwrap_or_default();
            let content_h = node.compute_content_height(context).max(computed.h) * scale_factor;
            let computed_h_scaled = computed.h * scale_factor;

            let should_render = match scrollbar_style.visibility {
                ScrollbarVisibility::Always => true,
                ScrollbarVisibility::Auto => content_h > computed_h_scaled + 0.5,
                ScrollbarVisibility::Never => false,
            };

            if should_render {
                let padding_top = (computed.padding.top + computed.border.top) * scale_factor;
                let padding_bottom =
                    (computed.padding.bottom + computed.border.bottom) * scale_factor;
                let track_h = (computed_h_scaled - padding_top - padding_bottom).max(0.0);
                if track_h > 0.0 {
                    let min_thumb_len = scrollbar_style.min_thumb_len * scale_factor;
                    let ratio = (computed_h_scaled / content_h).clamp(0.0, 1.0);
                    let thumb_h = (track_h * ratio).clamp(min_thumb_len.min(track_h), track_h);
                    let max_scroll_y = (content_h - computed_h_scaled).max(0.0);
                    let scroll_pct = if max_scroll_y > 0.0 {
                        ((constraints.scroll.y * scale_factor) / max_scroll_y).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    let thumb_w = scrollbar_style.width * scale_factor;
                    let margin = scrollbar_style.margin * scale_factor;
                    let gap = scrollbar_style.gap * scale_factor;
                    let thumb_x = (computed.x + computed.w - computed.border.right) * scale_factor
                        - thumb_w
                        - margin;
                    let track_top = computed.y * scale_factor + padding_top;
                    let track_bottom = track_top + track_h;
                    let thumb_y = track_top + scroll_pct * (track_h - thumb_h);

                    // Resolved against the thumb (a percentage of its thickness).
                    let r = scrollbar_style
                        .radius
                        .resolve(
                            thumb_w / scale_factor,
                            thumb_h / scale_factor,
                            &context.units(),
                        )
                        .scaled(scale_factor);
                    let border_radii = [r.tl, r.tr, r.br, r.bl];

                    // Material 3 segmented track quads
                    if let Some(track_color) = scrollbar_style.track_color {
                        let track_rgba: [f32; 4] = track_color.into();

                        // Top track segment: [track_top .. thumb_y - gap]
                        let top_track_h = (thumb_y - track_top - gap).max(0.0);
                        if top_track_h > 0.5 {
                            let top_track_quad = QuadInstance::solid(
                                [thumb_x, track_top],
                                [thumb_w, top_track_h],
                                track_rgba,
                                border_radii,
                                [0.0; 4],
                                [0.0; 4],
                                [0.0; 4],
                                [0.0; 4],
                                [0.0, 0.0, 0.0, effective_alpha],
                                [0.0; 4],
                                clip_rect,
                            );
                            push_solid_quad(
                                quad_instances,
                                draw_batches,
                                top_track_quad.with_transform(&world),
                            );
                        }

                        // Bottom track segment: [thumb_y + thumb_h + gap .. track_bottom]
                        let bot_track_y = thumb_y + thumb_h + gap;
                        let bot_track_h = (track_bottom - bot_track_y).max(0.0);
                        if bot_track_h > 0.5 {
                            let bot_track_quad = QuadInstance::solid(
                                [thumb_x, bot_track_y],
                                [thumb_w, bot_track_h],
                                track_rgba,
                                border_radii,
                                [0.0; 4],
                                [0.0; 4],
                                [0.0; 4],
                                [0.0; 4],
                                [0.0, 0.0, 0.0, effective_alpha],
                                [0.0; 4],
                                clip_rect,
                            );
                            push_solid_quad(
                                quad_instances,
                                draw_batches,
                                bot_track_quad.with_transform(&world),
                            );
                        }
                    }

                    // Draggable Thumb
                    let thumb_quad = QuadInstance::solid(
                        [thumb_x, thumb_y],
                        [thumb_w, thumb_h],
                        scrollbar_style.thumb_color.into(),
                        border_radii,
                        [0.0; 4],
                        [0.0; 4],
                        [0.0; 4],
                        [0.0; 4],
                        [0.0, 0.0, 0.0, effective_alpha],
                        [0.0; 4],
                        clip_rect,
                    );
                    push_solid_quad(
                        quad_instances,
                        draw_batches,
                        thumb_quad.with_transform(&world),
                    );
                }
            }
        } else if cmd.kind() == RenderCommandKind::ScrollbarH {
            let world = cmd.transform().scaled_space(scale_factor);
            let node = cmd.node();
            let (effective_alpha, full_alpha) = compute_draw_opacity(context, node);
            if full_alpha <= 0.0 || effective_alpha <= 0.0 {
                continue;
            }
            let scrollbar_style = node.get_scrollbar_style(context).unwrap_or_default();
            if scrollbar_style.visibility == ScrollbarVisibility::Never {
                continue;
            }

            let computed = cmd.computed();
            let constraints = node.get_constraints(context).unwrap_or_default();
            let content_w = computed.content_w.max(computed.w) * scale_factor;
            let computed_w_scaled = computed.w * scale_factor;

            let should_render = match scrollbar_style.visibility {
                ScrollbarVisibility::Always => true,
                ScrollbarVisibility::Auto => content_w > computed_w_scaled + 0.5,
                ScrollbarVisibility::Never => false,
            };

            if should_render {
                let padding_left = (computed.padding.left + computed.border.left) * scale_factor;
                let padding_right = (computed.padding.right + computed.border.right) * scale_factor;
                let track_w = (computed_w_scaled - padding_left - padding_right).max(0.0);
                if track_w > 0.0 {
                    let min_thumb_len = scrollbar_style.min_thumb_len * scale_factor;
                    let ratio = (computed_w_scaled / content_w).clamp(0.0, 1.0);
                    let thumb_w = (track_w * ratio).clamp(min_thumb_len.min(track_w), track_w);
                    let max_scroll_x = (content_w - computed_w_scaled).max(0.0);
                    let scroll_pct = if max_scroll_x > 0.0 {
                        ((constraints.scroll.x * scale_factor) / max_scroll_x).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    let thumb_h = scrollbar_style.width * scale_factor;
                    let margin = scrollbar_style.margin * scale_factor;
                    let gap = scrollbar_style.gap * scale_factor;
                    let track_left = computed.x * scale_factor + padding_left;
                    let track_right = track_left + track_w;
                    let thumb_x = track_left + scroll_pct * (track_w - thumb_w);
                    let thumb_y = (computed.y + computed.h - computed.border.bottom) * scale_factor
                        - thumb_h
                        - margin;

                    // Resolved against the thumb (a percentage of its thickness).
                    let r = scrollbar_style
                        .radius
                        .resolve(
                            thumb_w / scale_factor,
                            thumb_h / scale_factor,
                            &context.units(),
                        )
                        .scaled(scale_factor);
                    let border_radii = [r.tl, r.tr, r.br, r.bl];

                    // Material 3 segmented track quads
                    if let Some(track_color) = scrollbar_style.track_color {
                        let track_rgba: [f32; 4] = track_color.into();

                        // Left track segment: [track_left .. thumb_x - gap]
                        let left_track_w = (thumb_x - track_left - gap).max(0.0);
                        if left_track_w > 0.5 {
                            let left_track_quad = QuadInstance::solid(
                                [track_left, thumb_y],
                                [left_track_w, thumb_h],
                                track_rgba,
                                border_radii,
                                [0.0; 4],
                                [0.0; 4],
                                [0.0; 4],
                                [0.0; 4],
                                [0.0, 0.0, 0.0, effective_alpha],
                                [0.0; 4],
                                clip_rect,
                            );
                            push_solid_quad(
                                quad_instances,
                                draw_batches,
                                left_track_quad.with_transform(&world),
                            );
                        }

                        // Right track segment: [thumb_x + thumb_w + gap .. track_right]
                        let right_track_x = thumb_x + thumb_w + gap;
                        let right_track_w = (track_right - right_track_x).max(0.0);
                        if right_track_w > 0.5 {
                            let right_track_quad = QuadInstance::solid(
                                [right_track_x, thumb_y],
                                [right_track_w, thumb_h],
                                track_rgba,
                                border_radii,
                                [0.0; 4],
                                [0.0; 4],
                                [0.0; 4],
                                [0.0; 4],
                                [0.0, 0.0, 0.0, effective_alpha],
                                [0.0; 4],
                                clip_rect,
                            );
                            push_solid_quad(
                                quad_instances,
                                draw_batches,
                                right_track_quad.with_transform(&world),
                            );
                        }
                    }

                    // Draggable Thumb
                    let thumb_quad = QuadInstance::solid(
                        [thumb_x, thumb_y],
                        [thumb_w, thumb_h],
                        scrollbar_style.thumb_color.into(),
                        border_radii,
                        [0.0; 4],
                        [0.0; 4],
                        [0.0; 4],
                        [0.0; 4],
                        [0.0, 0.0, 0.0, effective_alpha],
                        [0.0; 4],
                        clip_rect,
                    );
                    push_solid_quad(
                        quad_instances,
                        draw_batches,
                        thumb_quad.with_transform(&world),
                    );
                }
            }
        }
    }
    apply_clip_radii(quad_instances, pending_clip_radii.take());
}

/// Prepares a draw list (see [`super::content_blur::Item`]): its commands, in runs,
/// and a blurred group's texture where the group stands.
pub(super) fn prepare_items(
    items: &[Item],
    unclip: Option<crate::Node>,
    cmds: &[crate::render::RenderCommand<'_>],
    plan: Option<&BlurPlan>,
    content_blur: &ContentBlur,
    screen_width: u32,
    screen_height: u32,
    text_ranges: &HashMap<usize, RenderTextData>,
    canvas_textures: &HashMap<crate::Node, CanvasGpuResource>,
    image_textures: &HashMap<crate::Node, ImageGpuResource>,
    svg_textures: &HashMap<crate::Node, SvgGpuResource>,
    context: &crate::Context,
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
        screen_width,
        screen_height,
        text_ranges,
        canvas_textures,
        image_textures,
        svg_textures,
        context,
        quad_instances,
        draw_batches,
        None,
    );
}

pub(super) fn prepare_debug_highlight(
    context: &crate::Context,
    quad_instances: &mut Vec<QuadInstance>,
    draw_batches: &mut Vec<DrawBatch>,
) {
    let Some(highlighted) = context.highlight_node else {
        return;
    };

    let scale_factor = context.scale_factor.max(0.1);
    if let Some(computed) = highlighted.get_computed(context) {
        let effects = highlighted.get_effects(context).unwrap_or_default();
        let outline_thickness = 2.0 * scale_factor;
        let highlight_quad = QuadInstance::solid(
            [computed.x * scale_factor, computed.y * scale_factor],
            [computed.w * scale_factor, computed.h * scale_factor],
            [0.06, 0.72, 0.95, 0.15],
            {
                let r = effects
                    .border
                    .radius
                    .resolve(computed.w, computed.h, &context.units())
                    .scaled(scale_factor);
                [r.tl, r.tr, r.br, r.bl]
            },
            [0.06, 0.72, 0.95, 0.9],
            [outline_thickness; 4],
            [0.0; 4],
            [0.0; 4],
            [0.0; 4],
            [0.0; 4],
            [-1.0, -1.0, -1.0, -1.0],
        );
        let world = context
            .layout
            .world_transform(highlighted.0)
            .scaled_space(scale_factor);
        push_solid_quad(
            quad_instances,
            draw_batches,
            highlight_quad.with_transform(&world),
        );
    }
}

/// Where an SVG's quad goes, as its position, its size and the transform it
/// is drawn through, from its box in physical layout space (`x`, `y`, `w`,
/// `h`) and the node's world transform. The SVG is rasterized at its box's
/// size rounded to device pixels (`update_svg_textures`). A node that is
/// only moved is drawn at that size, its move folded into its position and
/// rounded to a whole device pixel, so each texel covers one pixel: the
/// texture pipeline's linear sampler would blur it anywhere in between.
/// A scaled or turned SVG is resampled anyway and keeps its exact box.
fn svg_quad(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    world: &mtk_layout::Affine,
) -> ([f32; 2], [f32; 2], mtk_layout::Affine) {
    if world.is_translation() {
        (
            [(x + world.e).round(), (y + world.f).round()],
            [w.round().max(1.0), h.round().max(1.0)],
            mtk_layout::Affine::IDENTITY,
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
            let (pos, size, world) = svg_quad(x, 5.5, 14.0, 14.4, &Affine::translate(e, 0.4));
            assert_eq!(pos, [(x + e).round(), 6.0], "x {x}, moved by {e}");
            assert_eq!(size, [14.0, 14.0]);
            assert_eq!(world, Affine::IDENTITY);
        }
        // At a fractional scale factor (1.2), the raster's size in device
        // pixels: `update_svg_textures` rounds the same product.
        let w = 14.0_f32 * 1.2;
        let (_, size, _) = svg_quad(0.0, 0.0, w, w, &Affine::IDENTITY);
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
        let (pos, size, w) = svg_quad(5.5, 5.5, 14.4, 14.4, &world);
        assert_eq!((pos, size), ([5.5, 5.5], [14.4, 14.4]));
        assert_eq!(w, world);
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
