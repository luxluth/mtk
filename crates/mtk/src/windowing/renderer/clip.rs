//! Clips: the pixels they let through, scissor rectangles, and rounded corners.

use winit::dpi::PhysicalSize;

/// The pixels a clip lets through, as `[x0, y0, x1, y1]`: those whose centre is
/// in it, as the box shader decides. Text and textures, clipped by a scissor,
/// then end on the same pixel as the boxes under and over them.
pub(super) fn clip_pixels(clip: crate::style::Rect) -> [f32; 4] {
    [
        (clip.x - 0.5).ceil(),
        (clip.y - 0.5).ceil(),
        (clip.x + clip.w + 0.5).floor(),
        (clip.y + clip.h + 0.5).floor(),
    ]
}

pub(super) fn compute_scissor_rect(
    clip: crate::style::Rect,
    screen: PhysicalSize<u32>,
) -> Option<(u32, u32, u32, u32)> {
    let max_w = screen.width as f32;
    let max_h = screen.height as f32;

    let [x0, y0, x1, y1] = clip_pixels(clip);
    let x0 = x0.clamp(0.0, max_w) as u32;
    let y0 = y0.clamp(0.0, max_h) as u32;
    let x1 = x1.clamp(0.0, max_w) as u32;
    let y1 = y1.clamp(0.0, max_h) as u32;

    let cw = x1.saturating_sub(x0);
    let ch = y1.saturating_sub(y0);

    if cw > 0 && ch > 0 {
        Some((x0, y0, cw, ch))
    } else {
        None
    }
}

#[inline]
/// Where `node` draws the layout-space point `pt` (logical pixels), from the
/// render list's world transform.
#[cfg(test)]
pub(crate) fn transform_node_point(
    context: &mut crate::Context,
    node: crate::Node,
    pt: (f32, f32),
) -> (f32, f32) {
    context.build_render_list(crate::style::Rect {
        x: 0.0,
        y: 0.0,
        w: 10_000.0,
        h: 10_000.0,
    });
    context.layout.world_transform(node.0).apply(pt.0, pt.1)
}

/// The corner radii (tl, tr, br, bl, logical pixels) of the rounded clip a
/// command is drawn through: `clip` (logical, screen space) rounded at each
/// corner it shares with the padding box of a rounded `overflow: hidden`
/// ancestor of `clip_node`. Every clipping ancestor up to an unclipped one
/// counts, and a corner keeps the largest radius among them, since the clips
/// intersect. Corners match within half a device pixel, as pixel snapping
/// moves box edges but not borders; the radius shrinks by the offset. A
/// corner an outer clip cuts off stays square, as does one under a rotated
/// or skewed clip.
pub(super) fn rounded_clip_radii(
    context: &crate::Context,
    clip_node: crate::Node,
    clip: crate::style::Rect,
) -> [f32; 4] {
    let eps = 0.5 / context.scale_factor.max(0.1) + 0.01;
    let corners = [
        (clip.x, clip.y),
        (clip.x + clip.w, clip.y),
        (clip.x + clip.w, clip.y + clip.h),
        (clip.x, clip.y + clip.h),
    ];
    let mut radii = [0.0f32; 4];
    let mut current = Some(clip_node);
    while let Some(node) = current {
        // Borrowed, not cloned: this runs for every clipped command.
        let cons = context.layout.get_constraints(node.0);
        if cons.is_some_and(|c| {
            matches!(
                c.overflow,
                crate::style::Overflow::Hidden | crate::style::Overflow::Scroll
            )
        }) && let Some(comp) = node.get_computed(context)
            && let Some(eff) = context.effects.get(&node)
        {
            let r = eff.border.radius.resolve(comp.w, comp.h, &context.units());
            if r.tl > 0.0 || r.tr > 0.0 || r.br > 0.0 || r.bl > 0.0 {
                let world = context.layout.world_transform(node.0);
                // Only axis-aligned clips under a uniform scale keep round corners.
                let scale = world.a;
                let uniform = world.b == 0.0 && world.c == 0.0 && (world.a - world.d).abs() < 1e-4;
                if uniform && scale > 0.0 {
                    let outer = css_corner_radii([r.tl, r.tr, r.br, r.bl], comp.w, comp.h);
                    let bd = comp.border;
                    // `overflow-clip-margin` grows the clip, and a round corner
                    // with it, the way a shadow's spread does.
                    let m = cons
                        .filter(|c| c.overflow == crate::style::Overflow::Hidden)
                        .map_or(0.0, |c| c.overflow_clip_margin.max(0.0));
                    let grow = |v: f32| if v > 0.0 { v + m } else { 0.0 };
                    let inner_radii = [
                        grow((outer[0] - bd.top.max(bd.left)).max(0.0)),
                        grow((outer[1] - bd.top.max(bd.right)).max(0.0)),
                        grow((outer[2] - bd.bottom.max(bd.right)).max(0.0)),
                        grow((outer[3] - bd.bottom.max(bd.left)).max(0.0)),
                    ];
                    let inner = world.bounds(crate::style::Rect {
                        x: comp.x + bd.left - m,
                        y: comp.y + bd.top - m,
                        w: comp.w - bd.left - bd.right + 2.0 * m,
                        h: comp.h - bd.top - bd.bottom + 2.0 * m,
                    });
                    let inner_corners = [
                        (inner.x, inner.y),
                        (inner.x + inner.w, inner.y),
                        (inner.x + inner.w, inner.y + inner.h),
                        (inner.x, inner.y + inner.h),
                    ];
                    for k in 0..4 {
                        if inner_radii[k] <= 0.0
                            || (inner_corners[k].0 - corners[k].0).abs() > eps
                            || (inner_corners[k].1 - corners[k].1).abs() > eps
                        {
                            continue;
                        }
                        let (dx, dy) = match k {
                            0 => (
                                corners[0].0 - inner_corners[0].0,
                                corners[0].1 - inner_corners[0].1,
                            ),
                            1 => (
                                inner_corners[1].0 - corners[1].0,
                                corners[1].1 - inner_corners[1].1,
                            ),
                            2 => (
                                inner_corners[2].0 - corners[2].0,
                                inner_corners[2].1 - corners[2].1,
                            ),
                            _ => (
                                corners[3].0 - inner_corners[3].0,
                                inner_corners[3].1 - corners[3].1,
                            ),
                        };
                        let inset = dx.max(0.0).max(dy.max(0.0));
                        let rad = (inner_radii[k] * scale - inset).max(0.0);
                        radii[k] = radii[k].max(rad);
                    }
                }
            }
        }
        if cons.is_some_and(|c| c.unclipped) {
            break;
        }
        current = node.parent(context);
    }
    radii
}

/// Scales corner radii (tl, tr, br, bl) the CSS way: when two adjacent radii
/// add up to more than their side, all four shrink by the same factor.
pub(super) fn css_corner_radii(r: [f32; 4], w: f32, h: f32) -> [f32; 4] {
    let ratio = |side: f32, a: f32, b: f32| if a + b > 0.0 { side / (a + b) } else { 1.0 };
    let f = 1.0f32
        .min(ratio(w, r[0], r[1]))
        .min(ratio(w, r[3], r[2]))
        .min(ratio(h, r[0], r[3]))
        .min(ratio(h, r[1], r[2]))
        .max(0.0);
    r.map(|v| v.max(0.0) * f)
}

/// Packs clip radii (tl, tr, br, bl, physical pixels) two per float, in
/// quarter pixels up to 1023.75: integers below 2^24, so floats carry them
/// exactly. The solid shader unpacks them from `effects.yz`.
pub(super) fn pack_clip_radii(r: [f32; 4]) -> [f32; 2] {
    let q = |v: f32| (v * 4.0).round().clamp(0.0, 4095.0) as u32;
    [
        (q(r[0]) + q(r[1]) * 4096) as f32,
        (q(r[2]) + q(r[3]) * 4096) as f32,
    ]
}

#[inline]
pub(super) fn intersect_scissor(
    a: (u32, u32, u32, u32),
    b: (u32, u32, u32, u32),
) -> Option<(u32, u32, u32, u32)> {
    let x0 = a.0.max(b.0);
    let y0 = a.1.max(b.1);
    let x1 = (a.0 + a.2).min(b.0 + b.2);
    let y1 = (a.1 + a.3).min(b.1 + b.3);
    let w = x1.saturating_sub(x0);
    let h = y1.saturating_sub(y0);
    (w > 0 && h > 0).then_some((x0, y0, w, h))
}
