//! Clips: the pixels they let through, scissor rectangles, and the shapes of
//! those with round corners or that are turned.

use crate::style::{Overflow, Rect};
use mtk_layout::Affine;
use winit::dpi::PhysicalSize;

/// The pixels a clip lets through, as `[x0, y0, x1, y1]`: those whose centre is
/// in it, as the box shader decides. Text and textures, clipped by a scissor,
/// then end on the same pixel as the boxes under and over them.
pub(super) fn clip_pixels(clip: Rect) -> [f32; 4] {
    [
        (clip.x - 0.5).ceil(),
        (clip.y - 0.5).ceil(),
        (clip.x + clip.w + 0.5).floor(),
        (clip.y + clip.h + 0.5).floor(),
    ]
}

pub(super) fn compute_scissor_rect(
    clip: Rect,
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

/// Where `node` draws the layout-space point `pt` (logical pixels), from the
/// render list's world transform.
#[cfg(test)]
pub(crate) fn transform_node_point(
    context: &mut crate::Context,
    node: crate::Node,
    pt: (f32, f32),
) -> (f32, f32) {
    context.build_render_list(Rect {
        x: 0.0,
        y: 0.0,
        w: 10_000.0,
        h: 10_000.0,
    });
    context.layout.world_transform(node.0).apply(pt.0, pt.1)
}

/// A clip that is more than a box along the pixels: one with round corners, or
/// turned. In physical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClipShape {
    /// From the screen to the box's own space, around its centre.
    pub to_local: Affine,
    pub half: [f32; 2],
    /// tl, tr, br, bl.
    pub radii: [f32; 4],
    /// A pixel's length in the box's own space, or 0 when it depends on the
    /// direction.
    pub pixel: f32,
}

impl ClipShape {
    /// Whether the shape lets all of `[x0, y0, x1, y1]` through whole. It is
    /// convex: it does when it holds the four corners.
    fn holds(&self, [x0, y0, x1, y1]: [f32; 4]) -> bool {
        let m = &self.to_local;
        // The most half a pixel can be, for edges to stay whole.
        let soft = 0.5 * (m.a * m.a + m.b * m.b + m.c * m.c + m.d * m.d).sqrt();
        [(x0, y0), (x1, y0), (x1, y1), (x0, y1)]
            .into_iter()
            .all(|(x, y)| self.distance(x, y) <= -soft)
    }

    /// How far the point of the screen is from the edge, in the box's own
    /// space: negative inside.
    fn distance(&self, x: f32, y: f32) -> f32 {
        let (x, y) = self.to_local.apply(x, y);
        let [tl, tr, br, bl] = self.radii;
        let r = match (x > 0.0, y > 0.0) {
            (false, false) => tl,
            (true, false) => tr,
            (true, true) => br,
            (false, true) => bl,
        };
        let (dx, dy) = (x.abs() - self.half[0] + r, y.abs() - self.half[1] + r);
        dx.max(dy).min(0.0) + dx.max(0.0).hypot(dy.max(0.0)) - r
    }
}

/// Whether `shapes` all let `bounds` (`[x0, y0, x1, y1]`) through whole.
pub(super) fn hold(shapes: &[ClipShape], bounds: [f32; 4]) -> bool {
    shapes.iter().all(|shape| shape.holds(bounds))
}

/// Whether `node` clips what it holds.
pub(super) fn clips(context: &crate::Context, node: crate::Node) -> bool {
    context
        .layout
        .get_constraints(node.0)
        .is_some_and(|c| matches!(c.overflow, Overflow::Hidden | Overflow::Scroll))
}

/// What cuts the things drawn in `clip_node` besides `clip`, the box on the
/// screen (logical pixels) that it and the clips around it leave: each of these
/// clips up to an unclipped node that is turned, or that has a round corner
/// within `clip`. The innermost is first.
pub(super) fn clip_shapes(
    context: &crate::Context,
    clip_node: crate::Node,
    clip: Rect,
) -> Vec<ClipShape> {
    let mut shapes = Vec::new();
    let mut current = Some(clip_node);
    while let Some(node) = current {
        // Borrowed, not cloned: this runs for every clipped command.
        let cons = context.layout.get_constraints(node.0);
        if clips(context, node)
            && let Some(comp) = node.get_computed(context)
        {
            shapes.extend(clip_shape(context, node, &comp, clip));
        }
        if cons.is_some_and(|c| c.unclipped) {
            break;
        }
        current = node.parent(context);
    }
    shapes
}

/// Whether the shapes of the clips around `node` let the point (`x`, `y`) of the
/// screen (logical pixels) through.
pub(crate) fn shows(context: &crate::Context, node: crate::Node, x: f32, y: f32) -> bool {
    let cons = context.layout.get_constraints(node.0);
    if cons.is_some_and(|c| c.unclipped) {
        return true;
    }
    let Some(parent) = node.parent(context) else {
        return true;
    };
    let scale = context.scale_factor.max(0.1);
    let (px, py) = (x * scale, y * scale);
    let point = Rect {
        x: x - 0.5,
        y: y - 0.5,
        w: 1.0,
        h: 1.0,
    };
    // Only what cuts around the point matters.
    let shapes = clip_shapes(context, parent, point);
    shapes.iter().all(|shape| shape.distance(px, py) <= 0.0)
}

/// The shape `node` clips to, if `clip` alone does not tell it.
fn clip_shape(
    context: &crate::Context,
    node: crate::Node,
    comp: &crate::style::Computed,
    clip: Rect,
) -> Option<ClipShape> {
    let radii = context.effects.get(&node).map_or([0.0; 4], |e| {
        let r = e.border.radius.resolve(comp.w, comp.h, &context.units());
        [r.tl, r.tr, r.br, r.bl]
    });
    let world = context.layout.world_transform(node.0);
    let turned = world.b != 0.0 || world.c != 0.0;
    if !turned && radii.iter().all(|r| *r <= 0.0) {
        return None;
    }

    let outer = css_corner_radii(radii, comp.w, comp.h);
    let bd = comp.border;
    // `overflow-clip-margin` grows the clip, and a round corner with it, the
    // way a shadow's spread does.
    let m = context
        .layout
        .get_constraints(node.0)
        .filter(|c| c.overflow == Overflow::Hidden)
        .map_or(0.0, |c| c.overflow_clip_margin.max(0.0));
    let inner = |r: f32, side: f32, other: f32| {
        let r = r - side.max(other);
        if r > 0.0 { r + m } else { 0.0 }
    };
    let radii = [
        inner(outer[0], bd.top, bd.left),
        inner(outer[1], bd.top, bd.right),
        inner(outer[2], bd.bottom, bd.right),
        inner(outer[3], bd.bottom, bd.left),
    ];
    let (x, y) = (comp.x + bd.left - m, comp.y + bd.top - m);
    let w = comp.w - bd.left - bd.right + 2.0 * m;
    let h = comp.h - bd.top - bd.bottom + 2.0 * m;

    // Upright, it cuts nothing more than `clip` but at its corners.
    let corners = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)];
    let cuts = |k: usize| {
        let (r, (right, bottom)) = (radii[k], corners[k]);
        let corner = world.bounds(Rect {
            x: x + right * (w - r),
            y: y + bottom * (h - r),
            w: r,
            h: r,
        });
        let shared = super::content_blur::intersect(corner, clip);
        shared.w > 0.01 && shared.h > 0.01
    };
    if !turned && !(0..4).any(cuts) {
        return None;
    }

    let scale = context.scale_factor.max(0.1);
    // Collapsed by its transform, it shows nothing to cut.
    let inverse = world.scaled_space(scale).inverse()?;
    let to_local = Affine {
        e: inverse.e - (x + w * 0.5) * scale,
        f: inverse.f - (y + h * 0.5) * scale,
        ..inverse
    };
    let (a, b, c, d) = (inverse.a, inverse.b, inverse.c, inverse.d);
    // The same in every direction: turned, scaled or mirrored, not skewed.
    let (across, down) = (a.hypot(b), c.hypot(d));
    let even =
        (across - down).abs() < 1e-4 * across && (a * c + b * d).abs() < 1e-4 * across * down;
    Some(ClipShape {
        to_local,
        half: [w * 0.5 * scale, h * 0.5 * scale],
        radii: radii.map(|r| r * scale),
        pixel: if even { across } else { 0.0 },
    })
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
