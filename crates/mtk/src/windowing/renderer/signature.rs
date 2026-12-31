//! Hashes of what is drawn, which tell whether a cached texture is still good.

use super::clip::clip_shapes;
use super::commands::DrawBatch;
use super::content_blur;
use super::content_blur::{BlurPlan, ContentBlur, Item};
use super::quad_batch::QuadInstance;
use super::textures::{Textures, canvas_premultiplied_mode};
use super::visibility::{compute_draw_opacity, focus_ring_visible};
use crate::effects::Filter;
use crate::render::RenderCommandKind;

/// Deterministic content hash over a prepared `DrawBatch` list and all GPU
/// data/textures it references, used to skip clean offscreen blur passes.
#[allow(clippy::too_many_arguments)]
pub(super) fn batches_signature(
    seed: u64,
    batches: &[DrawBatch],
    quad_instances: &[QuadInstance],
    text_instances: &[super::text_batch::TextInstance],
    atlas_generation: u64,
    textures: &Textures,
    blur_slots: &[content_blur::Slot],
) -> u64 {
    use std::hash::{BuildHasher, Hash, Hasher};

    let hash_clip =
        |h: &mut foldhash::fast::FoldHasher<'_>, clip: &Option<crate::style::Rect>| match clip {
            Some(r) => {
                1u8.hash(h);
                r.x.to_bits().hash(h);
                r.y.to_bits().hash(h);
                r.w.to_bits().hash(h);
                r.h.to_bits().hash(h);
            }
            None => 0u8.hash(h),
        };

    let state = foldhash::fast::FixedState::with_seed(0x4d54_4b5f_424c_5552);
    let mut h = state.build_hasher();
    seed.hash(&mut h);
    batches.len().hash(&mut h);

    for batch in batches {
        match batch {
            DrawBatch::SolidQuads { start, count } => {
                0u8.hash(&mut h);
                let s = *start as usize;
                let e = s + *count as usize;
                h.write(bytemuck::cast_slice(&quad_instances[s..e]));
            }
            DrawBatch::TextGlyphs {
                start,
                count,
                clip,
                clip_shapes,
            } => {
                clip_shapes.to_bits().hash(&mut h);
                1u8.hash(&mut h);
                atlas_generation.hash(&mut h);
                hash_clip(&mut h, clip);
                let s = *start as usize;
                let e = s + *count as usize;
                h.write(bytemuck::cast_slice(&text_instances[s..e]));
            }
            DrawBatch::CanvasTexture {
                node,
                immediate,
                clip,
            } => {
                2u8.hash(&mut h);
                textures.canvases.get(node).map(|r| r.revision).hash(&mut h);
                hash_clip(&mut h, clip);
                h.write(bytemuck::bytes_of(immediate));
            }
            DrawBatch::ImageTexture {
                node,
                immediate,
                clip,
            } => {
                3u8.hash(&mut h);
                textures.images.get(node).map(|r| r.image_id).hash(&mut h);
                hash_clip(&mut h, clip);
                h.write(bytemuck::bytes_of(immediate));
            }
            DrawBatch::SvgTexture {
                node,
                immediate,
                clip,
            } => {
                4u8.hash(&mut h);
                textures.svgs.get(node).map(|r| r.revision()).hash(&mut h);
                hash_clip(&mut h, clip);
                h.write(bytemuck::bytes_of(immediate));
            }
            DrawBatch::BlurredGroup {
                slot,
                immediate,
                clip,
            } => {
                5u8.hash(&mut h);
                blur_slots.get(*slot).and_then(|s| s.signature).hash(&mut h);
                hash_clip(&mut h, clip);
                h.write(bytemuck::bytes_of(immediate));
            }
        }
    }

    h.finish()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn group_local_signature(
    g: usize,
    plan: &BlurPlan,
    cmds: &[crate::render::RenderCommand<'_>],
    context: &crate::Context,
    atlas_generation: u64,
    textures: &Textures,
    text_ranges: &std::collections::HashMap<usize, super::text_batch::RenderTextData>,
    content_blur: &ContentBlur,
) -> u64 {
    use std::hash::{BuildHasher, Hash, Hasher};

    #[inline]
    fn q64(v: f32) -> i64 {
        (v as f64 * 64.0).round() as i64
    }

    fn hash_color(h: &mut impl Hasher, c: crate::Color) {
        c.r.to_bits().hash(h);
        c.g.to_bits().hash(h);
        c.b.to_bits().hash(h);
        c.a.to_bits().hash(h);
    }

    fn hash_radius(
        h: &mut impl Hasher,
        r: &crate::effects::Radius,
        w: f32,
        bh: f32,
        units: &crate::style::UnitContext,
    ) {
        let c = r.resolve(w, bh, units);
        c.tl.to_bits().hash(h);
        c.tr.to_bits().hash(h);
        c.br.to_bits().hash(h);
        c.bl.to_bits().hash(h);
    }

    fn hash_shadow(
        h: &mut impl Hasher,
        s: &crate::effects::BoxShadow,
        w: f32,
        bh: f32,
        units: &crate::style::UnitContext,
    ) {
        hash_color(h, s.color);
        s.offset[0].resolve(w, units).to_bits().hash(h);
        s.offset[1].resolve(bh, units).to_bits().hash(h);
        let basis = w.min(bh);
        s.blur_radius.resolve(basis, units).to_bits().hash(h);
        s.spread_radius.resolve(basis, units).to_bits().hash(h);
        s.inset.hash(h);
    }

    fn hash_effects(
        h: &mut impl Hasher,
        eff: Option<&crate::effects::Effects>,
        w: f32,
        bh: f32,
        units: &crate::style::UnitContext,
    ) {
        let Some(e) = eff else {
            0u8.hash(h);
            return;
        };
        1u8.hash(h);
        match &e.background {
            crate::colors::Background::Color(c) => {
                0u8.hash(h);
                hash_color(h, *c);
            }
            crate::colors::Background::Linear(l) => {
                1u8.hash(h);
                l.angle.to_bits().hash(h);
                l.stops.len().hash(h);
                for st in &l.stops {
                    st.position.to_bits().hash(h);
                    hash_color(h, st.color);
                }
            }
            crate::colors::Background::Radial(r) => {
                2u8.hash(h);
                r.center.0.to_bits().hash(h);
                r.center.1.to_bits().hash(h);
                r.radius.to_bits().hash(h);
                r.stops.len().hash(h);
                for st in &r.stops {
                    st.position.to_bits().hash(h);
                    hash_color(h, st.color);
                }
            }
        }
        (e.background_clip as u8).hash(h);
        hash_color(h, e.border.color);
        hash_radius(h, &e.border.radius, w, bh, units);
        hash_shadow(h, &e.box_shadow, w, bh, units);
        e.additional_shadows.len().hash(h);
        for s in &e.additional_shadows {
            hash_shadow(h, s, w, bh, units);
        }
    }

    fn hash_text_style(
        h: &mut impl Hasher,
        ts: &crate::style::TextStyle,
        units: &crate::style::UnitContext,
    ) {
        ts.font_px(units).to_bits().hash(h);
        ts.line_height.resolve().to_bits().hash(h);
        hash_color(h, ts.color);
        ts.font_family.hash(h);
        ts.font_weight.value().to_bits().hash(h);
        std::mem::discriminant(&ts.font_style).hash(h);
        std::mem::discriminant(&ts.alignment).hash(h);
        std::mem::discriminant(&ts.vertical_alignment).hash(h);
        ts.wrap.hash(h);
        std::mem::discriminant(&ts.overflow_wrap).hash(h);
        ts.ellipsis.hash(h);
        hash_color(h, ts.selection_color);
        hash_color(h, ts.selection_bg);
        match ts.caret_color {
            Some(c) => {
                1u8.hash(h);
                hash_color(h, c);
            }
            None => 0u8.hash(h),
        }
        ts.strikethrough.hash(h);
        ts.underline.hash(h);
    }

    /// The shapes of a clip, from the group's origin.
    fn hash_clip_shapes(
        h: &mut impl Hasher,
        context: &crate::Context,
        node: crate::Node,
        [x, y, w, bh]: [f32; 4],
        [ox, oy]: [f32; 2],
    ) {
        let clip = crate::style::Rect { x, y, w, h: bh };
        for shape in clip_shapes(context, node, clip) {
            let m = shape.to_local;
            let (x, y) = m.apply(ox, oy);
            (q64(x), q64(y)).hash(h);
            let [w, bh] = shape.half;
            let [tl, tr, br, bl] = shape.radii;
            for v in [m.a, m.b, m.c, m.d, w, bh, tl, tr, br, bl] {
                v.to_bits().hash(h);
            }
        }
    }

    let group = &plan.groups[g];
    let scale = context.scale_factor.max(0.1);
    let units = context.units();
    let [ox, oy] = group.origin_phys;

    let state = foldhash::fast::FixedState::with_seed(0x4c4f_4341_4c5f_424c);
    let mut h = state.build_hasher();

    scale.to_bits().hash(&mut h);
    for v in group.linear_transform {
        v.to_bits().hash(&mut h);
    }
    group.sigma.to_bits().hash(&mut h);
    group.downscale.hash(&mut h);
    group.truncation.hash(&mut h);
    group.items.len().hash(&mut h);

    for item in &group.items {
        match *item {
            Item::Group(cg) => {
                0u8.hash(&mut h);
                let child = &plan.groups[cg];
                let child_sig = content_blur.group_slot(cg).and_then(|(_, s)| {
                    if s.dirty {
                        Some(s.pending_sig)
                    } else {
                        s.signature
                    }
                });
                child_sig.hash(&mut h);
                child.composite_opacity.to_bits().hash(&mut h);
                q64(child.origin_phys[0] - ox).hash(&mut h);
                q64(child.origin_phys[1] - oy).hash(&mut h);
                child.downscale.hash(&mut h);
                if child.unclip != group.unclip
                    && let Some(cl) = child.clip
                {
                    1u8.hash(&mut h);
                    q64(cl.x - ox).hash(&mut h);
                    q64(cl.y - oy).hash(&mut h);
                    q64(cl.w).hash(&mut h);
                    q64(cl.h).hash(&mut h);
                    if let Some(node) = child.unclip {
                        let logical = [cl.x, cl.y, cl.w, cl.h].map(|v| v / scale);
                        hash_clip_shapes(&mut h, context, node, logical, [ox, oy]);
                    }
                } else {
                    0u8.hash(&mut h);
                }
            }
            Item::Cmd(i) => {
                1u8.hash(&mut h);
                let cmd = &cmds[i];
                let node = cmd.node();
                std::mem::discriminant(&cmd.kind()).hash(&mut h);

                let w = cmd.transform();
                w.a.to_bits().hash(&mut h);
                w.b.to_bits().hash(&mut h);
                w.c.to_bits().hash(&mut h);
                w.d.to_bits().hash(&mut h);

                let c = cmd.computed();
                let (sx, sy) = w.apply(c.x, c.y);
                q64(sx * scale - ox).hash(&mut h);
                q64(sy * scale - oy).hash(&mut h);
                c.w.to_bits().hash(&mut h);
                c.h.to_bits().hash(&mut h);
                c.padding.top.to_bits().hash(&mut h);
                c.padding.right.to_bits().hash(&mut h);
                c.padding.bottom.to_bits().hash(&mut h);
                c.padding.left.to_bits().hash(&mut h);
                c.border.top.to_bits().hash(&mut h);
                c.border.right.to_bits().hash(&mut h);
                c.border.bottom.to_bits().hash(&mut h);
                c.border.left.to_bits().hash(&mut h);

                // A clip of no node is the window's: `truncation` tells what it cuts.
                if cmd.has_clip() && cmd.clip_node() != group.unclip {
                    1u8.hash(&mut h);
                    let cl = cmd.clip();
                    q64(cl.x * scale - ox).hash(&mut h);
                    q64(cl.y * scale - oy).hash(&mut h);
                    q64(cl.w * scale).hash(&mut h);
                    q64(cl.h * scale).hash(&mut h);
                    if let Some(cn) = cmd.clip_node() {
                        hash_clip_shapes(&mut h, context, cn, [cl.x, cl.y, cl.w, cl.h], [ox, oy]);
                    }
                } else {
                    0u8.hash(&mut h);
                }

                compute_draw_opacity(context, node).0.to_bits().hash(&mut h);
                (context.highlight_node == Some(node)).hash(&mut h);

                match cmd.kind() {
                    RenderCommandKind::DrawQuad => {
                        let effects = context.effects.get(&node);
                        let suppressed = context.morph_suppressed_nodes.contains(&node);
                        suppressed.hash(&mut h);
                        if !suppressed {
                            hash_effects(&mut h, effects, c.w, c.h, &units);
                        }
                        if let Some(e) = effects {
                            e.filters.len().hash(&mut h);
                            for f in &e.filters {
                                match *f {
                                    Filter::Blur {
                                        vibrancy,
                                        vibrancy_darkness,
                                        passes,
                                    } => {
                                        vibrancy.to_bits().hash(&mut h);
                                        vibrancy_darkness.to_bits().hash(&mut h);
                                        passes.to_bits().hash(&mut h);
                                    }
                                }
                            }
                        }
                        let ring = effects.map(|e| e.focus_ring).unwrap_or_default();
                        if ring.width > 0.0 && focus_ring_visible(context, node) {
                            ring.width.to_bits().hash(&mut h);
                            hash_color(&mut h, ring.color);
                        }
                        if let Some(r) = textures.canvases.get(&node) {
                            1u8.hash(&mut h);
                            (r.revision, r.width, r.height).hash(&mut h);
                            canvas_premultiplied_mode(context, node, &textures.canvases)
                                .to_bits()
                                .hash(&mut h);
                        } else if let Some(r) = textures.images.get(&node) {
                            2u8.hash(&mut h);
                            r.image_id.hash(&mut h);
                            context
                                .images
                                .borrow()
                                .get(&node)
                                .map(|(data, fit)| {
                                    (data.width, data.height, std::mem::discriminant(fit))
                                })
                                .hash(&mut h);
                        } else if let Some(r) = textures.svgs.get(&node) {
                            3u8.hash(&mut h);
                            r.revision().hash(&mut h);
                            r.zoom.to_bits().hash(&mut h);
                        } else {
                            0u8.hash(&mut h);
                        }
                    }
                    RenderCommandKind::Text => {
                        atlas_generation.hash(&mut h);
                        // Changes on its own once a zoom settles.
                        text_ranges
                            .get(&i)
                            .map(|t| t.raster_scale.to_bits())
                            .hash(&mut h);
                        node.get_text(context).hash(&mut h);
                        (Some(node) == context.focused_node()).hash(&mut h);
                        if let Some(cs) = node.get_constraints(context) {
                            cs.scroll.x.to_bits().hash(&mut h);
                            cs.scroll.y.to_bits().hash(&mut h);
                        }
                        if let Some(info) = node.get_text_userdata::<crate::TextRenderInfo>(context)
                        {
                            1u8.hash(&mut h);
                            hash_text_style(&mut h, &info.style, &units);
                            info.cursor.hash(&mut h);
                            info.selection.hash(&mut h);
                            info.preedit_range.hash(&mut h);
                            info.spans.len().hash(&mut h);
                            for sp in &info.spans {
                                sp.range.hash(&mut h);
                                match sp.style.color {
                                    Some(col) => {
                                        1u8.hash(&mut h);
                                        hash_color(&mut h, col);
                                    }
                                    None => 0u8.hash(&mut h),
                                }
                                sp.style
                                    .font_weight
                                    .map(|fw| fw.value().to_bits())
                                    .hash(&mut h);
                                sp.style
                                    .font_style
                                    .map(|fs| std::mem::discriminant(&fs))
                                    .hash(&mut h);
                                sp.style.font_size.map(f32::to_bits).hash(&mut h);
                                sp.style.underline.hash(&mut h);
                                sp.style.strikethrough.hash(&mut h);
                            }
                        } else if let Some(ts) =
                            node.get_text_userdata::<crate::style::TextStyle>(context)
                        {
                            2u8.hash(&mut h);
                            hash_text_style(&mut h, ts, &units);
                        } else {
                            0u8.hash(&mut h);
                        }
                        let rs = super::text_batch::node_render_state(context, node);
                        hash_effects(&mut h, rs.clip_text, c.w, c.h, &units);
                    }
                    RenderCommandKind::ScrollbarV | RenderCommandKind::ScrollbarH => {
                        c.content_w.to_bits().hash(&mut h);
                        c.content_h.to_bits().hash(&mut h);
                        if let Some(cs) = node.get_constraints(context) {
                            cs.scroll.x.to_bits().hash(&mut h);
                            cs.scroll.y.to_bits().hash(&mut h);
                        }
                        if let Some(sb) = context.scrollbars.get(&node) {
                            sb.width.to_bits().hash(&mut h);
                            sb.margin.to_bits().hash(&mut h);
                            sb.gap.to_bits().hash(&mut h);
                            hash_color(&mut h, sb.thumb_color);
                            if let Some(tc) = sb.track_color {
                                hash_color(&mut h, tc);
                            }
                        }
                    }
                }
            }
        }
    }

    h.finish()
}
