//! What a node shows: its opacity, whether it is drawn at all, and its focus ring.

use crate::effects::Filter;
use crate::render::RenderCommandKind;

#[inline]
pub(crate) fn is_node_invisible(context: &crate::Context, mut node: crate::Node) -> bool {
    loop {
        if let Some(eff) = context.effects.get(&node)
            && eff.opacity <= 0.0
        {
            return true;
        }
        if let Some(parent) = node.parent(context) {
            node = parent;
        } else {
            return false;
        }
    }
}

/// Whether `node` and all it holds are drawn into a texture first, which then
/// takes its opacity: it is blurred, or faded with content that overlaps.
#[inline]
pub(crate) fn is_group_root(context: &crate::Context, node: crate::Node) -> bool {
    context.opacity_groups.contains(&node)
        || context.effects.get(&node).is_some_and(|e| e.blur > 0.0)
}

#[inline]
pub(crate) fn compute_effective_opacity(context: &crate::Context, mut node: crate::Node) -> f32 {
    let mut alpha = 1.0;
    loop {
        if let Some(eff) = context.effects.get(&node) {
            alpha *= eff.opacity;
        }
        if let Some(parent) = node.parent(context) {
            node = parent;
        } else {
            break;
        }
    }
    alpha
}

/// The opacity `node` is drawn with, without what its group's texture takes
/// (see [`is_group_root`]), and its whole opacity.
#[inline]
pub(crate) fn compute_draw_opacity(context: &crate::Context, mut node: crate::Node) -> (f32, f32) {
    let mut local_alpha = 1.0;
    let mut full_alpha = 1.0;
    let mut inside_group = false;
    loop {
        if let Some(eff) = context.effects.get(&node) {
            if is_group_root(context, node) {
                inside_group = true;
            }
            full_alpha *= eff.opacity;
            if !inside_group {
                local_alpha *= eff.opacity;
            }
        }
        if let Some(parent) = node.parent(context) {
            node = parent;
        } else {
            break;
        }
    }
    (local_alpha, full_alpha)
}

/// Whether `node` gets the focus ring: it holds focus and no modal or
/// blocking layer that leaves it out is showing.
pub(super) fn focus_ring_visible(context: &crate::Context, node: crate::Node) -> bool {
    if Some(node) != context.focused_node() {
        return false;
    }
    let layer_root = if context.modal_layer.state.visible {
        Some(context.modal_layer.state.root_node)
    } else {
        context
            .intermediate_layers
            .iter()
            .rfind(|l| l.state.visible && l.blocking)
            .map(|l| l.state.root_node)
    };
    match layer_root {
        None => true,
        Some(Some(root)) => node == root || node.is_descendant_of(context, root),
        Some(None) => false,
    }
}

/// Whether the command draws a frosted-glass box, which blurs what is drawn
/// before it.
pub(super) fn has_backdrop_blur(
    context: &crate::Context,
    cmd: &crate::render::RenderCommand<'_>,
) -> bool {
    cmd.kind() == RenderCommandKind::DrawQuad
        && context.effects.get(&cmd.node()).is_some_and(|e| {
            e.filters.iter().any(|f| {
                let Filter::Blur { vibrancy, .. } = *f;
                vibrancy > 0.0
            })
        })
}
