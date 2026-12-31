//! Finds the faded nodes to draw as one picture, as CSS does with every one:
//! into a texture of their own, which is then faded (see
//! [`super::content_blur`]).
//!
//! Fading each thing a node draws on its own is cheaper, and looks the same as
//! long as none of them covers another. Where one does, it would show through.

use super::damage::quad_draws_anything;
use super::visibility::{focus_ring_visible, has_backdrop_blur};
use crate::render::{RenderCommand, RenderCommandKind};
use crate::style::Rect;
use crate::{Context, Node};
use std::collections::HashSet;

/// Things to compare with each other before taking for granted that two of
/// them overlap.
const MAX_COMPARED: usize = 64;

/// A faded or blurred node, and what it draws so far.
struct Layer {
    node: Node,
    parent: Option<usize>,
    /// Blurred: a group whatever it holds, which its parent sees as one thing.
    blur: f32,
    /// Where it draws, until two of these overlap.
    painted: Vec<Rect>,
    /// Around everything it draws.
    bounds: Option<Rect>,
    overlaps: bool,
    /// Holds frosted glass, which has nothing to blur inside a texture: it
    /// would go for as long as the fade lasts.
    glass: bool,
}

impl Layer {
    fn paint(&mut self, rect: Rect) {
        self.bounds = super::content_blur::union(self.bounds, rect);
        if self.overlaps {
            return;
        }
        self.overlaps = self.painted.len() >= MAX_COMPARED
            || self.painted.iter().any(|p| {
                // Boxes side by side may share a hair of an edge.
                let shared = super::content_blur::intersect(*p, rect);
                shared.w > 0.01 && shared.h > 0.01
            });
        self.painted.push(rect);
    }
}

/// Where a node is: in which layer, if any, and whether it shows at all.
#[derive(Clone, Copy)]
struct Place {
    layer: Option<usize>,
    hidden: bool,
}

fn fades(opacity: f32) -> bool {
    opacity > 0.0 && opacity < 1.0
}

/// The place of `node`, making the layers it is in, an outer one always before
/// those inside it.
fn place_of(
    context: &Context,
    node: Node,
    layers: &mut Vec<Layer>,
    places: &mut foldhash::HashMap<Node, Place>,
) -> Place {
    let mut path = Vec::new();
    let mut place = Place {
        layer: None,
        hidden: false,
    };
    let mut current = Some(node);
    while let Some(n) = current {
        if let Some(known) = places.get(&n) {
            place = *known;
            break;
        }
        path.push(n);
        current = n.parent(context);
    }
    for n in path.into_iter().rev() {
        if let Some(e) = context.effects.get(&n) {
            place.hidden |= e.opacity <= 0.0;
            if !place.hidden && (fades(e.opacity) || e.blur > 0.0) {
                layers.push(Layer {
                    node: n,
                    parent: place.layer,
                    blur: e.blur,
                    painted: Vec::new(),
                    bounds: None,
                    overlaps: false,
                    glass: false,
                });
                place.layer = Some(layers.len() - 1);
            }
        }
        places.insert(n, place);
    }
    place
}

/// Whether `cmd` draws something, and whether what it draws covers itself.
pub(super) fn paints(context: &Context, cmd: &RenderCommand<'_>) -> (bool, bool) {
    let node = cmd.node();
    match cmd.kind() {
        RenderCommandKind::DrawQuad => {
            let effects = context.effects.get(&node);
            let shows = effects.is_some_and(|e| quad_draws_anything(e, cmd.computed()))
                || focus_ring_visible(context, node)
                || context.images.borrow().contains_key(&node)
                || context.svgs.borrow().contains_key(&node)
                || context.canvases.borrow().contains_key(&node);
            // Each shadow past the first is a box of its own.
            let layered =
                effects.is_some_and(|e| e.additional_shadows.iter().any(|s| s.color.a > 0.0));
            (shows, layered)
        }
        RenderCommandKind::Text => {
            let selected = node
                .get_text_userdata::<crate::TextRenderInfo>(context)
                .and_then(|info| info.selection)
                .is_some_and(|(start, end)| start != end);
            (
                node.get_text(context).is_some_and(|t| !t.is_empty()),
                selected,
            )
        }
        RenderCommandKind::ScrollbarV | RenderCommandKind::ScrollbarH => (true, false),
    }
}

/// The faded nodes that must be drawn as one picture, from the render list.
pub(crate) fn find(context: &Context) -> HashSet<Node> {
    let mut found = HashSet::new();
    if !context.effects.values().any(|e| fades(e.opacity)) {
        return found;
    }

    let mut layers: Vec<Layer> = Vec::new();
    // Looked up once per command: a fast hasher matters here.
    let mut places = foldhash::HashMap::default();
    let units = context.units();
    for cmd in context.render_list() {
        let place = place_of(context, cmd.node(), &mut layers, &mut places);
        let Some(layer) = place.layer.filter(|_| !place.hidden) else {
            continue;
        };
        let layer = &mut layers[layer];
        layer.glass |= has_backdrop_blur(context, &cmd);
        let (shows, layered) = paints(context, &cmd);
        if !shows {
            continue;
        }
        let mut rect = super::content_blur::painted_rect(context, &cmd, &units, 0.0);
        if cmd.has_clip() {
            rect = super::content_blur::intersect(rect, cmd.clip());
        }
        if rect.w > 0.0 && rect.h > 0.0 {
            layer.overlaps |= layered;
            layer.paint(rect);
        }
    }

    // From the innermost out: what is one picture is one thing to its parent.
    while let Some(layer) = layers.pop() {
        let blurred = layer.blur > 0.0;
        let grouped = blurred || (layer.overlaps && !layer.glass);
        if grouped && !blurred {
            found.insert(layer.node);
        }
        let Some(parent) = layer.parent.map(|p| &mut layers[p]) else {
            continue;
        };
        if grouped {
            if let Some(bounds) = layer.bounds {
                let world = context.layout.world_transform(layer.node.0);
                let zoom = (world.a * world.d - world.b * world.c).abs().sqrt();
                // Past 3 sigma a Gaussian is invisible.
                parent.paint(super::content_blur::grow(bounds, 3.0 * layer.blur * zoom));
            }
        } else {
            parent.glass |= layer.glass;
            parent.overlaps |= layer.overlaps;
            for rect in layer.painted {
                parent.paint(rect);
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::{PositionStrategy, Size, Style};
    use crate::{Color, Effects};

    fn page(ctx: &mut Context) -> Node {
        let root = ctx.create_node();
        Style::new()
            .width(Size::px(200.0))
            .height(Size::px(200.0))
            .apply_to_node(ctx, root);
        ctx.root_attach(root);
        root
    }

    fn put(ctx: &mut Context, parent: Node, x: f32, w: f32, style: Style) -> Node {
        let n = ctx.create_node();
        style
            .position(PositionStrategy::absolute().left(x).top(0.0))
            .width(Size::px(w))
            .height(Size::px(20.0))
            .apply_to_node(ctx, n);
        parent.append(ctx, n);
        n
    }

    fn found(ctx: &mut Context) -> HashSet<Node> {
        ctx.compute_layout(200.0, 200.0);
        ctx.build_render_list(Rect {
            x: 0.0,
            y: 0.0,
            w: 200.0,
            h: 200.0,
        });
        ctx.opacity_groups.clone()
    }

    fn red() -> Style {
        Style::new().bg_color(Color::red)
    }

    #[test]
    fn test_only_fades_with_an_overlap_are_groups() {
        let mut ctx = Context::new();
        let root = page(&mut ctx);
        let row = put(&mut ctx, root, 0.0, 100.0, Style::new().opacity(0.5));
        put(&mut ctx, row, 0.0, 20.0, red());
        let second = put(&mut ctx, row, 20.0, 20.0, red());
        assert!(found(&mut ctx).is_empty(), "side by side");

        second.update_constraints(&mut ctx, |c| c.width = Size::px(30.0));
        let third = put(&mut ctx, row, 45.0, 20.0, red());
        assert_eq!(found(&mut ctx), HashSet::from([row]));

        third.update_effects(&mut ctx, |e| e.opacity = 0.0);
        assert!(found(&mut ctx).is_empty(), "the third is hidden");
        third.update_effects(&mut ctx, |e| e.opacity = 1.0);
        for opacity in [0.0, 1.0] {
            row.update_effects(&mut ctx, |e| e.opacity = opacity);
            assert!(found(&mut ctx).is_empty(), "opacity {opacity}");
        }
    }

    #[test]
    fn test_a_group_is_one_thing_to_the_fade_around_it() {
        let mut ctx = Context::new();
        let root = page(&mut ctx);
        let outer = put(&mut ctx, root, 0.0, 100.0, Style::new().opacity(0.5));
        let inner = put(&mut ctx, outer, 0.0, 50.0, red().opacity(0.5));
        let label = put(&mut ctx, inner, 5.0, 10.0, red());
        assert_eq!(found(&mut ctx), HashSet::from([inner]));
        put(&mut ctx, outer, 40.0, 30.0, red());
        assert_eq!(found(&mut ctx), HashSet::from([inner, outer]));

        // Frosted glass keeps the fades around it as they are.
        label.update_effects(&mut ctx, |e: &mut Effects| {
            e.filters.push(crate::effects::Filter::classic_blur())
        });
        assert!(found(&mut ctx).is_empty());
    }
}
