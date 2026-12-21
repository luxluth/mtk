use super::ink::InkOverflow;
use super::quadtree::Quadtree;
use super::sparse_set::{NodeId, SparseSet};
use super::transform::{Affine, NodeTransform};
use super::types::{
    CachedTextMeasurement, Computed, Constraints, GridTemplate, Hierarchy, LayoutMode, Overflow,
    Rect, RenderCommand, RenderCommandKind, Size, TextMetrics, TextNode, UnitContext, Vector2,
};
use crate::PointerEvents;

/// What painting reads from a node's constraints.
#[derive(Clone, Copy)]
struct PaintConstraints {
    layout_mode: LayoutMode,
    overflow: Overflow,
    overflow_clip_margin: f32,
    scrollbar_visible: bool,
    unclipped: bool,
    z_index: i32,
}

pub struct LayoutEngine {
    pub hierarchies: SparseSet<Hierarchy>,
    pub constraints: SparseSet<Constraints>,
    pub computed: SparseSet<Computed>,
    pub dirties: SparseSet<()>,
    pub texts: SparseSet<TextNode>,
    pub grids: SparseSet<GridTemplate>,
    /// Each transformed node's own transform (see [`LayoutEngine::set_transform`]).
    pub transforms: SparseSet<NodeTransform>,
    /// World transforms of the nodes the last render list drew transformed:
    /// layout space to screen space, ancestors' transforms included.
    pub world_transforms: SparseSet<Affine>,
    /// What each node paints outside its box (see [`LayoutEngine::set_ink`]).
    pub ink: SparseSet<InkOverflow>,

    pub available_ids: Vec<NodeId>,
    pub next_numeral: u32,
    pub root: Option<NodeId>,

    pub layout_order: Vec<NodeId>,
    pub layout_order_dirty: bool,

    pub render_list: Vec<RenderCommand>,
    pub render_list_dirty: bool,
    pub render_list_generation: u64,
    pub temp_render_list: Vec<(RenderCommand, usize)>,

    pub pick_list: Vec<NodeId>,
    pub scratch_children: Vec<NodeId>,
    pub quadtree: Quadtree,
    pub(crate) taffy: super::layout::TaffyState,
    /// Pixels in one `rem` (default 16). Set with [`LayoutEngine::set_root_font_size`].
    root_font_size: f32,
    /// Device pixels per logical pixel. Set with [`LayoutEngine::set_scale_factor`].
    scale_factor: f32,
    /// Whether boxes are snapped to device pixels after layout (on by default).
    pixel_snapping: bool,
}

impl Default for LayoutEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl LayoutEngine {
    pub fn new() -> Self {
        Self {
            hierarchies: SparseSet::new(),
            constraints: SparseSet::new(),
            computed: SparseSet::new(),
            dirties: SparseSet::new(),
            texts: SparseSet::new(),
            grids: SparseSet::new(),
            transforms: SparseSet::new(),
            world_transforms: SparseSet::new(),
            ink: SparseSet::new(),

            available_ids: Vec::new(),
            next_numeral: 0,
            root: None,

            layout_order: Vec::new(),
            layout_order_dirty: true,

            render_list: Vec::new(),
            render_list_dirty: true,
            render_list_generation: 0,
            temp_render_list: Vec::new(),

            pick_list: Vec::new(),
            scratch_children: Vec::new(),
            quadtree: Quadtree::new(),
            taffy: Default::default(),
            root_font_size: 16.0,
            scale_factor: 1.0,
            pixel_snapping: true,
        }
    }

    #[inline(always)]
    pub fn is_valid(&self, node: NodeId) -> bool {
        node.is_valid() && self.hierarchies.has(node)
    }

    pub fn create_node(&mut self) -> NodeId {
        let node = if let Some(mut recycled) = self.available_ids.pop() {
            recycled.generation = recycled.generation.wrapping_add(1);
            recycled
        } else {
            let id = NodeId {
                index: self.next_numeral,
                generation: 0,
            };
            self.next_numeral += 1;
            id
        };

        self.hierarchies.insert(node, Hierarchy::default());
        self.constraints.insert(node, Constraints::default());
        self.computed.insert(node, Computed::default());
        self.set_dirty(node);

        node
    }

    pub fn destroy_node(&mut self, node: NodeId) {
        self.destroy_node_with(node, |_| {});
    }

    pub fn destroy_node_with<F: FnMut(NodeId)>(&mut self, node: NodeId, mut on_destroy: F) {
        self.destroy_node_internal(node, &mut on_destroy);
    }

    fn destroy_node_internal(&mut self, node: NodeId, on_destroy: &mut impl FnMut(NodeId)) {
        if !self.is_valid(node) {
            return;
        }

        self.remove(node);

        // Recursively destroy children
        if let Some(hrc) = self.hierarchies.get(node).copied() {
            let mut curr = hrc.first_child;
            while let Some(child) = curr {
                let next = self.hierarchies.get(child).and_then(|h| h.next_sibling);
                self.destroy_node_internal(child, on_destroy);
                curr = next;
            }
        }

        self.hierarchies.remove(node);
        self.constraints.remove(node);
        self.computed.remove(node);
        self.dirties.remove(node);
        self.texts.remove(node);
        self.grids.remove(node);
        self.transforms.remove(node);
        self.world_transforms.remove(node);
        self.ink.remove(node);

        self.available_ids.push(node);
        self.layout_order_dirty = true;
        self.render_list_dirty = true;

        on_destroy(node);
    }

    pub fn root_attach(&mut self, node: NodeId) {
        self.root = Some(node);
        self.layout_order_dirty = true;
        self.set_dirty(node);
    }

    pub fn root_drop(&mut self) {
        self.root = None;
        self.layout_order_dirty = true;
        self.render_list_dirty = true;
    }

    /// Sets the transform `node` is drawn and picked with (`None` for none).
    /// Transforms never change layout; they apply to the node and everything
    /// inside it.
    pub fn set_transform(&mut self, node: NodeId, transform: Option<NodeTransform>) {
        if !node.is_valid() || self.transforms.get(node) == transform.as_ref() {
            return;
        }
        match transform {
            Some(t) => self.transforms.insert(node, t),
            None => {
                self.transforms.remove(node);
            }
        }
        self.render_list_dirty = true;
    }

    /// Sets what `node` paints outside its box, or `None` for nothing.
    /// Culling grows the node's box by it, so a node out of view still
    /// draws the shadow that reaches in; picking ignores it.
    pub fn set_ink(&mut self, node: NodeId, ink: Option<InkOverflow>) {
        if !node.is_valid() || self.ink.get(node) == ink.as_ref() {
            return;
        }
        match ink {
            Some(i) => self.ink.insert(node, i),
            None => {
                self.ink.remove(node);
            }
        }
        self.render_list_dirty = true;
    }

    /// The world transform `node` was last drawn with: identity when neither it
    /// nor an ancestor is transformed.
    pub fn world_transform(&self, node: NodeId) -> Affine {
        self.world_transforms
            .get(node)
            .copied()
            .unwrap_or(Affine::IDENTITY)
    }

    #[inline(always)]
    pub fn set_dirty(&mut self, node: NodeId) {
        if node.is_valid() {
            self.dirties.insert(node, ());
            self.render_list_dirty = true;
        }
    }

    #[inline(always)]
    pub fn is_dirty(&self, node: NodeId) -> bool {
        self.dirties.has(node)
    }

    pub fn parent(&self, node: NodeId) -> Option<NodeId> {
        self.hierarchies.get(node).and_then(|h| h.parent)
    }

    pub fn first_child(&self, node: NodeId) -> Option<NodeId> {
        self.hierarchies.get(node).and_then(|h| h.first_child)
    }

    #[inline(always)]
    pub fn last_child(&self, node: NodeId) -> Option<NodeId> {
        self.hierarchies.get(node).and_then(|h| h.last_child)
    }

    pub fn next_sibling(&self, node: NodeId) -> Option<NodeId> {
        self.hierarchies.get(node).and_then(|h| h.next_sibling)
    }

    #[inline(always)]
    pub fn prev_sibling(&self, node: NodeId) -> Option<NodeId> {
        self.hierarchies.get(node).and_then(|h| h.prev_sibling)
    }

    pub fn children(&self, parent: NodeId) -> Vec<NodeId> {
        let mut list = Vec::new();
        let mut curr = self.first_child(parent);
        while let Some(child) = curr {
            list.push(child);
            curr = self.next_sibling(child);
        }
        list
    }

    pub fn is_descendant_of(&self, node: NodeId, ancestor: NodeId) -> bool {
        if node == ancestor {
            return true;
        }
        let mut curr = node;
        while let Some(p) = self.parent(curr) {
            if p == ancestor {
                return true;
            }
            curr = p;
        }
        false
    }

    #[inline(always)]
    pub(crate) fn measure_text_cached<F>(
        texts: &mut SparseSet<TextNode>,
        node: NodeId,
        avail_w: f32,
        avail_h: f32,
        measure_text: &mut F,
    ) -> TextMetrics
    where
        F: FnMut(NodeId, &str, Option<&dyn std::any::Any>, f32, f32) -> TextMetrics,
    {
        let text_node = texts.get_mut(node).unwrap();
        // Text measured at width A came out W wide: any width in [W, A] breaks
        // its lines the same way, so it measures the same.
        if let Some(ref cache) = text_node.cache
            && cache.avail_h == avail_h
            && (cache.avail_w == avail_w
                || (avail_w >= cache.metrics.width && avail_w <= cache.avail_w)
                || (avail_w.is_infinite() && cache.avail_w >= cache.metrics.width))
        {
            return cache.metrics;
        }

        let m = measure_text(
            node,
            &text_node.content,
            text_node.userdata.as_deref(),
            avail_w,
            avail_h,
        );
        text_node.cache = Some(CachedTextMeasurement {
            avail_w,
            avail_h,
            metrics: m,
        });
        m
    }

    pub fn remove(&mut self, node: NodeId) -> bool {
        if !self.is_valid(node) {
            return false;
        }

        let (parent, prev, next) = {
            let Some(hrc) = self.hierarchies.get(node) else {
                return false;
            };
            (hrc.parent, hrc.prev_sibling, hrc.next_sibling)
        };

        let Some(parent_node) = parent else {
            return true;
        };

        if let Some(prev_node) = prev {
            if let Some(prev_hrc) = self.hierarchies.get_mut(prev_node) {
                prev_hrc.next_sibling = next;
            }
        } else if let Some(parent_hrc) = self.hierarchies.get_mut(parent_node) {
            parent_hrc.first_child = next;
        }

        if let Some(next_node) = next {
            if let Some(next_hrc) = self.hierarchies.get_mut(next_node) {
                next_hrc.prev_sibling = prev;
            }
        } else if let Some(parent_hrc) = self.hierarchies.get_mut(parent_node) {
            parent_hrc.last_child = prev;
        }

        if let Some(hrc) = self.hierarchies.get_mut(node) {
            hrc.parent = None;
            hrc.prev_sibling = None;
            hrc.next_sibling = None;
        }

        self.layout_order_dirty = true;
        self.set_dirty(parent_node);
        true
    }

    pub fn append(&mut self, parent: NodeId, child: NodeId) -> bool {
        if !self.is_valid(parent) || !self.is_valid(child) || parent == child {
            return false;
        }

        self.remove(child);

        let last_child = self.hierarchies.get(parent).and_then(|h| h.last_child);

        if let Some(last) = last_child {
            if let Some(last_hrc) = self.hierarchies.get_mut(last) {
                last_hrc.next_sibling = Some(child);
            }
            if let Some(child_hrc) = self.hierarchies.get_mut(child) {
                child_hrc.parent = Some(parent);
                child_hrc.prev_sibling = Some(last);
                child_hrc.next_sibling = None;
            }
            if let Some(parent_hrc) = self.hierarchies.get_mut(parent) {
                parent_hrc.last_child = Some(child);
            }
        } else {
            if let Some(child_hrc) = self.hierarchies.get_mut(child) {
                child_hrc.parent = Some(parent);
                child_hrc.prev_sibling = None;
                child_hrc.next_sibling = None;
            }
            if let Some(parent_hrc) = self.hierarchies.get_mut(parent) {
                parent_hrc.first_child = Some(child);
                parent_hrc.last_child = Some(child);
            }
        }

        self.layout_order_dirty = true;
        self.set_dirty(parent);
        true
    }

    pub fn prepend(&mut self, parent: NodeId, child: NodeId) -> bool {
        if !self.is_valid(parent) || !self.is_valid(child) || parent == child {
            return false;
        }

        self.remove(child);

        let first_child = self.hierarchies.get(parent).and_then(|h| h.first_child);

        if let Some(first) = first_child {
            if let Some(first_hrc) = self.hierarchies.get_mut(first) {
                first_hrc.prev_sibling = Some(child);
            }
            if let Some(child_hrc) = self.hierarchies.get_mut(child) {
                child_hrc.parent = Some(parent);
                child_hrc.prev_sibling = None;
                child_hrc.next_sibling = Some(first);
            }
            if let Some(parent_hrc) = self.hierarchies.get_mut(parent) {
                parent_hrc.first_child = Some(child);
            }
        } else {
            if let Some(child_hrc) = self.hierarchies.get_mut(child) {
                child_hrc.parent = Some(parent);
                child_hrc.prev_sibling = None;
                child_hrc.next_sibling = None;
            }
            if let Some(parent_hrc) = self.hierarchies.get_mut(parent) {
                parent_hrc.first_child = Some(child);
                parent_hrc.last_child = Some(child);
            }
        }

        self.layout_order_dirty = true;
        self.set_dirty(parent);
        true
    }

    pub fn put_before(&mut self, sibling: NodeId, node: NodeId) -> bool {
        if !self.is_valid(sibling) || !self.is_valid(node) || sibling == node {
            return false;
        }

        let Some(parent) = self.parent(sibling) else {
            return false;
        };

        self.remove(node);

        let sibling_prev = self.hierarchies.get(sibling).and_then(|h| h.prev_sibling);

        if let Some(prev) = sibling_prev {
            if let Some(prev_hrc) = self.hierarchies.get_mut(prev) {
                prev_hrc.next_sibling = Some(node);
            }
        } else if let Some(parent_hrc) = self.hierarchies.get_mut(parent) {
            parent_hrc.first_child = Some(node);
        }

        if let Some(node_hrc) = self.hierarchies.get_mut(node) {
            node_hrc.parent = Some(parent);
            node_hrc.prev_sibling = sibling_prev;
            node_hrc.next_sibling = Some(sibling);
        }

        if let Some(sibling_hrc) = self.hierarchies.get_mut(sibling) {
            sibling_hrc.prev_sibling = Some(node);
        }

        self.layout_order_dirty = true;
        self.set_dirty(parent);
        true
    }

    pub fn put_after(&mut self, sibling: NodeId, node: NodeId) -> bool {
        if !self.is_valid(sibling) || !self.is_valid(node) || sibling == node {
            return false;
        }

        let Some(parent) = self.parent(sibling) else {
            return false;
        };

        self.remove(node);

        let sibling_next = self.hierarchies.get(sibling).and_then(|h| h.next_sibling);

        if let Some(next) = sibling_next {
            if let Some(next_hrc) = self.hierarchies.get_mut(next) {
                next_hrc.prev_sibling = Some(node);
            }
        } else if let Some(parent_hrc) = self.hierarchies.get_mut(parent) {
            parent_hrc.last_child = Some(node);
        }

        if let Some(node_hrc) = self.hierarchies.get_mut(node) {
            node_hrc.parent = Some(parent);
            node_hrc.prev_sibling = Some(sibling);
            node_hrc.next_sibling = sibling_next;
        }

        if let Some(sibling_hrc) = self.hierarchies.get_mut(sibling) {
            sibling_hrc.next_sibling = Some(node);
        }

        self.layout_order_dirty = true;
        self.set_dirty(parent);
        true
    }

    pub fn set_constraints(&mut self, node: NodeId, constraints: Constraints) {
        if self.is_valid(node) {
            self.constraints.insert(node, constraints);
            self.set_dirty(node);
        }
    }

    pub fn get_constraints(&self, node: NodeId) -> Option<&Constraints> {
        self.constraints.get(node)
    }

    pub fn get_constraints_mut(&mut self, node: NodeId) -> Option<&mut Constraints> {
        self.constraints.get_mut(node)
    }

    pub fn get_computed(&self, node: NodeId) -> Option<&Computed> {
        self.computed.get(node)
    }

    pub fn get_computed_mut(&mut self, node: NodeId) -> Option<&mut Computed> {
        self.computed.get_mut(node)
    }

    pub fn set_grid(&mut self, node: NodeId, template: GridTemplate) {
        if self.is_valid(node) {
            self.grids.insert(node, template);
            self.set_dirty(node);
        }
    }

    pub fn get_grid(&self, node: NodeId) -> Option<&GridTemplate> {
        self.grids.get(node)
    }

    pub fn unset_grid(&mut self, node: NodeId) {
        if self.is_valid(node) {
            self.grids.remove(node);
            self.set_dirty(node);
        }
    }

    pub fn set_text(
        &mut self,
        node: NodeId,
        text: String,
        userdata: Option<Box<dyn std::any::Any>>,
    ) {
        if self.is_valid(node) {
            self.texts.insert(
                node,
                TextNode {
                    content: text,
                    userdata,
                    cache: None,
                },
            );
            self.set_dirty(node);
        }
    }

    /// Clears `node`'s cached text measurement and marks it layout-dirty
    /// without reallocating its text string or userdata box.
    pub fn invalidate_text_measurement(&mut self, node: NodeId) {
        if let Some(t) = self.texts.get_mut(node) {
            t.cache = None;
            self.set_dirty(node);
        }
    }

    /// Replaces `node`'s text userdata in place without cloning its string,
    /// marking layout dirty only when `affects_layout` is `true`.
    pub fn set_text_userdata_only<T: 'static>(
        &mut self,
        node: NodeId,
        userdata: T,
        affects_layout: bool,
    ) {
        if let Some(t) = self.texts.get_mut(node) {
            t.userdata = Some(Box::new(userdata));
            if affects_layout {
                t.cache = None;
                self.set_dirty(node);
            }
        }
    }

    pub fn unset_text(&mut self, node: NodeId) {
        if self.is_valid(node) {
            self.texts.remove(node);
            self.set_dirty(node);
        }
    }

    pub fn get_text(&self, node: NodeId) -> Option<&str> {
        self.texts.get(node).map(|t| t.content.as_str())
    }

    pub fn get_text_userdata<T: 'static>(&self, node: NodeId) -> Option<&T> {
        self.texts
            .get(node)
            .and_then(|t| t.userdata.as_ref())
            .and_then(|b| b.downcast_ref::<T>())
    }

    pub fn get_text_userdata_mut<T: 'static>(&mut self, node: NodeId) -> Option<&mut T> {
        self.texts
            .get_mut(node)
            .and_then(|t| t.userdata.as_mut())
            .and_then(|b| b.downcast_mut::<T>())
    }

    fn collect_layout_order_recursive(&mut self, node: NodeId) {
        self.layout_order.push(node);
        let mut curr = self.first_child(node);
        while let Some(child) = curr {
            self.collect_layout_order_recursive(child);
            curr = self.next_sibling(child);
        }
    }

    pub fn ensure_layout_order(&mut self) {
        if !self.layout_order_dirty && !self.layout_order.is_empty() {
            return;
        }
        self.layout_order.clear();
        if let Some(root) = self.root {
            self.collect_layout_order_recursive(root);
        }
        self.layout_order_dirty = false;
    }

    /// The scroll offset `v` (logical pixels) as boxes are moved by it: on
    /// the device-pixel grid when snapping is on. Every box under a scroll
    /// container then moves by whole device pixels, so snapping each one
    /// gives the same rounding at any offset and nothing shifts against its
    /// neighbours while scrolling. The stored offset stays exact.
    pub(crate) fn applied_scroll(&self, v: f32) -> f32 {
        if self.pixel_snapping {
            snap_px(v, self.scale_factor)
        } else {
            v
        }
    }

    fn shift_subtree(&mut self, node: NodeId, dx: f32, dy: f32) {
        let mut curr = self.first_child(node);
        while let Some(child) = curr {
            if let Some(comp) = self.computed.get_mut(child) {
                comp.x += dx;
                comp.y += dy;
            }
            self.shift_subtree(child, dx, dy);
            curr = self.next_sibling(child);
        }
    }

    /// Sets the pixels in one `rem` (default 16). Lengths in `rem` follow at
    /// the next layout.
    pub fn set_root_font_size(&mut self, px: f32) {
        self.root_font_size = px;
    }

    /// Pixels in one `rem`.
    pub fn root_font_size(&self) -> f32 {
        self.root_font_size
    }

    /// Sets the device pixels per logical pixel (the window's scale factor,
    /// 1 by default), the grid boxes snap to. A change lays everything out
    /// again.
    pub fn set_scale_factor(&mut self, scale: f32) {
        if scale > 0.0 && scale.is_finite() && scale != self.scale_factor {
            self.scale_factor = scale;
            if self.pixel_snapping
                && let Some(root) = self.root
            {
                self.set_dirty(root);
            }
        }
    }

    /// Device pixels per logical pixel.
    pub fn scale_factor(&self) -> f32 {
        self.scale_factor
    }

    /// Turns snapping boxes to device pixels on or off (on by default).
    ///
    /// Snapping puts every box's edges on the device-pixel grid, so borders
    /// and edges are crisp, not smeared across two pixels. Each edge is
    /// rounded from the box's exact position, so neighbours never gap or
    /// overlap, and rounding does not add up down the tree. A box with text
    /// only grows, so the text keeps the room it was measured with.
    pub fn set_pixel_snapping(&mut self, on: bool) {
        if on != self.pixel_snapping {
            self.pixel_snapping = on;
            if let Some(root) = self.root {
                self.set_dirty(root);
            }
        }
    }

    /// Whether boxes are snapped to device pixels.
    pub fn pixel_snapping(&self) -> bool {
        self.pixel_snapping
    }

    /// What viewport and `rem` lengths refer to, for a viewport of this size.
    pub fn units(&self, viewport_width: f32, viewport_height: f32) -> UnitContext {
        UnitContext {
            viewport_width,
            viewport_height,
            root_font_size: self.root_font_size,
        }
    }

    pub fn compute_layout<F>(
        &mut self,
        viewport_width: f32,
        viewport_height: f32,
        mut measure_text: F,
    ) where
        F: FnMut(NodeId, &str, Option<&dyn std::any::Any>, f32, f32) -> TextMetrics,
    {
        if self.root.is_none() {
            return;
        }

        // Viewport and `rem` lengths change with the units, dirty or not.
        let units = self.units(viewport_width, viewport_height);
        if self.dirties.is_empty()
            && self.taffy.units_changed(&units)
            && let Some(root) = self.root
        {
            self.set_dirty(root);
        }

        if self.dirties.is_empty() {
            return;
        }

        // Nodes marked dirty since the last layout come first in `dirties`: pass 1
        // appends their descendants and `Fit` ancestors after them.
        let changed = self.dirties.len();
        let tree_changed = self.layout_order_dirty || self.layout_order.is_empty();
        self.ensure_layout_order();
        if self.layout_order.is_empty() {
            return;
        }

        // PASS 1: Dirty Propagation
        let mut dirty_idx = 0;
        while dirty_idx < self.dirties.len() {
            let dirty_node = self.dirties.dense()[dirty_idx];
            dirty_idx += 1;

            if !self.constraints.has(dirty_node) {
                continue;
            }
            let Some(hrc) = self.hierarchies.get(dirty_node).copied() else {
                continue;
            };

            // A) Pull up
            let mut curr_parent = hrc.parent;
            while let Some(parent) = curr_parent {
                if self.dirties.has(parent) {
                    break;
                }
                let is_fit = self
                    .constraints
                    .get(parent)
                    .map(|c| c.width == Size::Fit || c.height == Size::Fit);
                if let Some(fit) = is_fit {
                    self.set_dirty(parent);
                    if fit {
                        curr_parent = self.parent(parent);
                    } else {
                        break;
                    }
                } else {
                    break;
                }
            }

            // B) Push down
            let mut curr_child = hrc.first_child;
            while let Some(child) = curr_child {
                if !self.dirties.has(child) {
                    self.set_dirty(child);
                }
                curr_child = self.next_sibling(child);
            }
        }

        // PASS 2-5: sizing and positioning, through taffy
        self.taffy_layout(units, changed, tree_changed, &mut measure_text);

        // PASS 5.5: Content Bounds Calculation (Bottom-Up)
        self.content_bounds(&mut measure_text);

        // PASS 5.75: Snapping to device pixels, from the exact boxes.
        if self.pixel_snapping {
            self.snap_to_pixels();
        }

        // PASS 6: Clear dirties
        self.dirties.clear();
        self.render_list_dirty = true;
    }

    /// Pass 5.75: puts the edges of every box laid out on the device-pixel
    /// grid. Positions are absolute and still exact here, so each box rounds
    /// its own edges: neighbours share their rounded edge, and no error
    /// carries from a parent to its children.
    fn snap_to_pixels(&mut self) {
        let scale = self.scale_factor;
        let snap = |v: f32| snap_px(v, scale);
        // Up to the next device pixel, past float noise on an exact one.
        let grow = |v: f32| ((v * scale) - 1e-3).ceil().max(0.0) / scale;
        for i in 0..self.dirties.len() {
            let node = self.dirties.dense()[i];
            let has_text = self.texts.has(node);
            let Some(c) = self.computed.get_mut(node) else {
                continue;
            };
            let (x, y) = (snap(c.x), snap(c.y));
            let (w, h) = if has_text {
                // Never less room than the text was measured in.
                (grow(c.w), grow(c.h))
            } else {
                (
                    (snap(c.x + c.w) - x).max(0.0),
                    (snap(c.y + c.h) - y).max(0.0),
                )
            };
            // The content's far edge snaps like the box's own, from the exact
            // position: content that fits keeps exactly the box's size, so
            // no stray device pixel shows a scrollbar.
            c.content_w = (snap(c.x + c.content_w) - x).max(w);
            c.content_h = (snap(c.y + c.content_h) - y).max(h);
            (c.x, c.y, c.w, c.h) = (x, y, w, h);
        }
    }

    /// Pass 5.5: content bounds and percentage scroll offsets (bottom-up).
    fn content_bounds<F>(&mut self, mut measure_text: &mut F)
    where
        F: FnMut(NodeId, &str, Option<&dyn std::any::Any>, f32, f32) -> TextMetrics,
    {
        let order_len = self.layout_order.len();
        for i in (0..order_len).rev() {
            let node = self.layout_order[i];
            if !self.dirties.has(node) {
                continue;
            }

            let Some(comp) = self.computed.get(node).copied() else {
                continue;
            };
            // Read, not cloned: `self` changes below.
            let (scroll, style_sets_height) = self
                .constraints
                .get(node)
                .map_or((Vector2::from(0.0), false), |c| {
                    (c.scroll, c.height.is_definite())
                });

            let mut max_w = comp.w;
            let mut max_h = comp.h;

            // A negative offset is a percentage-encoded one: none here. The
            // children were moved by the applied (snapped) offset.
            let scroll_x = if scroll.x < 0.0 {
                0.0
            } else {
                self.applied_scroll(scroll.x)
            };
            let scroll_y = if scroll.y < 0.0 {
                0.0
            } else {
                self.applied_scroll(scroll.y)
            };

            if self.texts.has(node) {
                let off_w = comp.inset_w();
                let off_h = comp.inset_h();
                let avail_w = if comp.w > off_w {
                    comp.w - off_w
                } else {
                    f32::INFINITY
                };
                // Same height as layout measured with, so the text cache hits.
                let avail_h = if style_sets_height && comp.h > off_h {
                    comp.h - off_h
                } else {
                    f32::INFINITY
                };

                let text_metrics = Self::measure_text_cached(
                    &mut self.texts,
                    node,
                    avail_w,
                    avail_h,
                    &mut measure_text,
                );
                max_w = text_metrics.width + off_w;
                max_h = text_metrics.height + off_h;
            } else {
                let mut curr = self.first_child(node);
                while let Some(child) = curr {
                    if let Some(c_comp) = self.computed.get(child) {
                        let child_bottom = (c_comp.y - comp.y) + c_comp.h + scroll_y;
                        let child_right = (c_comp.x - comp.x) + c_comp.w + scroll_x;
                        if child_bottom > max_h {
                            max_h = child_bottom;
                        }
                        if child_right > max_w {
                            max_w = child_right;
                        }
                    }
                    curr = self.next_sibling(child);
                }
            }

            max_h += comp.padding.bottom;
            max_w += comp.padding.right;

            let content_w = max_w.max(comp.w);
            let content_h = max_h.max(comp.h);

            if let Some(comp_mut) = self.computed.get_mut(node) {
                comp_mut.content_w = content_w;
                comp_mut.content_h = content_h;
            }

            let mut dx = 0.0;
            let mut dy = 0.0;

            if let Some(cons_mut) = self.constraints.get_mut(node) {
                if cons_mut.scroll.y < 0.0 {
                    let inner_h = (comp.h - comp.padding.top - comp.padding.bottom).max(0.0);
                    let max_y = (content_h - inner_h).max(0.0);
                    let pct = (-cons_mut.scroll.y - 0.0001).clamp(0.0, 1.0);
                    let new_scroll_y = pct * max_y;
                    cons_mut.scroll.y = new_scroll_y;
                    dy = -new_scroll_y;
                }
                if cons_mut.scroll.x < 0.0 {
                    let inner_w = (comp.w - comp.padding.left - comp.padding.right).max(0.0);
                    let max_x = (content_w - inner_w).max(0.0);
                    let pct = (-cons_mut.scroll.x - 0.0001).clamp(0.0, 1.0);
                    let new_scroll_x = pct * max_x;
                    cons_mut.scroll.x = new_scroll_x;
                    dx = -new_scroll_x;
                }
            }

            let (dx, dy) = (-self.applied_scroll(-dx), -self.applied_scroll(-dy));
            if dx != 0.0 || dy != 0.0 {
                self.shift_subtree(node, dx, dy);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn flatten_recursive(
        &mut self,
        node: NodeId,
        list: &mut Vec<(RenderCommand, usize)>,
        seq: &mut usize,
        viewport: Rect,
        current_clip: Rect,
        has_clip: bool,
        clip_node: Option<NodeId>,
        inherited_z: i32,
        parent_world: Affine,
    ) {
        if !self.is_valid(node) {
            return;
        }

        // The few fields painting reads, copied out: the node's constraints
        // are not `Copy`, and `self` changes below.
        let cons = self.constraints.get(node).map(|c| PaintConstraints {
            layout_mode: c.layout_mode,
            overflow: c.overflow,
            overflow_clip_margin: c.overflow_clip_margin,
            scrollbar_visible: c.scrollbar_visible,
            unclipped: c.unclipped,
            z_index: c.z_index,
        });
        if cons.is_some_and(|c| c.layout_mode == LayoutMode::None) {
            return;
        }
        let unclipped = cons.is_some_and(|c| c.unclipped);
        let current_clip = if unclipped { viewport } else { current_clip };
        let has_clip = if unclipped { true } else { has_clip };
        let clip_node = if unclipped { None } else { clip_node };

        let z = cons
            .and_then(|c| {
                if c.z_index != 0 {
                    Some(c.z_index)
                } else {
                    None
                }
            })
            .unwrap_or(inherited_z);
        let Some(comp) = self.computed.get(node).copied() else {
            return;
        };

        // Clips and visibility are worked out in screen space, on the
        // axis-aligned boxes around transformed rectangles.
        let world = match self.transforms.get(node) {
            Some(t) => {
                parent_world.mul(&t.local(comp.x, comp.y, comp.w, comp.h, &self.layout_units()))
            }
            None => parent_world,
        };
        if !world.is_identity() {
            self.world_transforms.insert(node, world);
        }
        let box_bounds = world.bounds(Rect {
            x: comp.x,
            y: comp.y,
            w: comp.w,
            h: comp.h,
        });

        let mut new_clip = current_clip;
        let mut new_has_clip = has_clip;
        let mut new_clip_node = clip_node;

        if let Some(c) = cons
            && matches!(c.overflow, Overflow::Hidden | Overflow::Scroll)
        {
            // The padding box, grown by `overflow-clip-margin` (hidden only:
            // a scroll container's content must not show past its edge).
            let m = if c.overflow == Overflow::Hidden {
                c.overflow_clip_margin.max(0.0)
            } else {
                0.0
            };
            let inner = world.bounds(Rect {
                x: comp.x + comp.border.left - m,
                y: comp.y + comp.border.top - m,
                w: comp.w - comp.border.left - comp.border.right + 2.0 * m,
                h: comp.h - comp.border.top - comp.border.bottom + 2.0 * m,
            });
            let (cx, cy, cw, ch) = (inner.x, inner.y, inner.w, inner.h);

            if has_clip {
                let x1 = current_clip.x.max(cx);
                let y1 = current_clip.y.max(cy);
                let x2 = (current_clip.x + current_clip.w).min(cx + cw);
                let y2 = (current_clip.y + current_clip.h).min(cy + ch);

                new_clip.x = x1;
                new_clip.y = y1;
                new_clip.w = (x2 - x1).max(0.0);
                new_clip.h = (y2 - y1).max(0.0);
            } else {
                new_clip = Rect {
                    x: cx,
                    y: cy,
                    w: cw,
                    h: ch,
                };
                new_has_clip = true;
            }
            new_clip_node = Some(node);
        }

        // Culled on its ink: the box grown by the shadows it casts, which
        // show where the box itself does not.
        let ink_bounds = match self.ink.get(node) {
            Some(ink) => {
                let [l, t, r, b] = ink.outsets(comp.w, comp.h, &self.layout_units());
                world.bounds(Rect {
                    x: comp.x - l,
                    y: comp.y - t,
                    w: comp.w + l + r,
                    h: comp.h + t + b,
                })
            }
            None => box_bounds,
        };
        let mut visible = true;
        if has_clip
            && (ink_bounds.x >= current_clip.x + current_clip.w
                || ink_bounds.x + ink_bounds.w <= current_clip.x
                || ink_bounds.y >= current_clip.y + current_clip.h
                || ink_bounds.y + ink_bounds.h <= current_clip.y)
        {
            visible = false;
        }

        if visible {
            let item_seq = *seq;
            *seq += 1;
            list.push((
                RenderCommand {
                    node,
                    kind: RenderCommandKind::DrawQuad,
                    computed: comp,
                    clip: current_clip,
                    z_index: z,
                    has_clip,
                    clip_node,
                    transform: world,
                },
                item_seq,
            ));

            if self.texts.has(node) {
                let text_clip = if cons
                    .is_some_and(|c| matches!(c.overflow, Overflow::Hidden | Overflow::Scroll))
                {
                    new_clip
                } else {
                    current_clip
                };
                let text_has_clip = if cons
                    .is_some_and(|c| matches!(c.overflow, Overflow::Hidden | Overflow::Scroll))
                {
                    new_has_clip
                } else {
                    has_clip
                };
                let text_clip_node = if cons
                    .is_some_and(|c| matches!(c.overflow, Overflow::Hidden | Overflow::Scroll))
                {
                    new_clip_node
                } else {
                    clip_node
                };
                let text_seq = *seq;
                *seq += 1;
                list.push((
                    RenderCommand {
                        node,
                        kind: RenderCommandKind::Text,
                        computed: comp,
                        clip: text_clip,
                        z_index: z,
                        has_clip: text_has_clip,
                        clip_node: text_clip_node,
                        transform: world,
                    },
                    text_seq,
                ));
            }
        }

        if new_has_clip && (new_clip.w <= 0.0 || new_clip.h <= 0.0) {
            return;
        }

        let mut curr = self.first_child(node);
        while let Some(child) = curr {
            self.flatten_recursive(
                child,
                list,
                seq,
                viewport,
                new_clip,
                new_has_clip,
                new_clip_node,
                z,
                world,
            );
            curr = self.next_sibling(child);
        }

        // Scrollbars
        if let Some(c) = cons
            && matches!(c.overflow, Overflow::Scroll | Overflow::Auto)
            && c.scrollbar_visible
        {
            let inner_h = comp.h - comp.padding.top - comp.padding.bottom;
            let inner_w = comp.w - comp.padding.left - comp.padding.right;

            if comp.content_h > comp.h + 0.5 && inner_h > 0.0 {
                let sb_seq = *seq;
                *seq += 1;
                list.push((
                    RenderCommand {
                        node,
                        kind: RenderCommandKind::ScrollbarV,
                        computed: comp,
                        clip: new_clip,
                        z_index: z,
                        has_clip: new_has_clip,
                        clip_node: new_clip_node,
                        transform: world,
                    },
                    sb_seq,
                ));
            }

            if comp.content_w > comp.w + 0.5 && inner_w > 0.0 {
                let sb_seq = *seq;
                *seq += 1;
                list.push((
                    RenderCommand {
                        node,
                        kind: RenderCommandKind::ScrollbarH,
                        computed: comp,
                        clip: new_clip,
                        z_index: z,
                        has_clip: new_has_clip,
                        clip_node: new_clip_node,
                        transform: world,
                    },
                    sb_seq,
                ));
            }
        }
    }

    pub fn build_render_list(&mut self, viewport: Rect) {
        let Some(root) = self.root else {
            if !self.render_list.is_empty() {
                self.render_list_generation = self.render_list_generation.wrapping_add(1);
            }
            self.render_list.clear();
            self.temp_render_list.clear();
            self.quadtree.clear();
            return;
        };

        if !self.render_list_dirty {
            return;
        }

        self.render_list.clear();
        let mut temp_list = std::mem::take(&mut self.temp_render_list);
        temp_list.clear();
        let mut seq = 0;

        self.world_transforms.clear();
        self.flatten_recursive(
            root,
            &mut temp_list,
            &mut seq,
            viewport,
            viewport,
            true,
            None,
            0,
            Affine::IDENTITY,
        );

        // Stable sort: primary z_index, secondary sequence
        temp_list.sort_by(|a, b| {
            if a.0.z_index != b.0.z_index {
                a.0.z_index.cmp(&b.0.z_index)
            } else {
                a.1.cmp(&b.1)
            }
        });

        self.render_list
            .extend(temp_list.drain(..).map(|(cmd, _)| cmd));
        self.temp_render_list = temp_list;
        self.render_list_dirty = false;
        self.render_list_generation = self.render_list_generation.wrapping_add(1);

        self.quadtree.build(viewport, &self.render_list);
    }

    /// Returns the nodes under `(x, y)`, topmost first: the target and those of its
    /// ancestors that also contain the point. The target is the topmost node that
    /// accepts pointer input (see [`PointerEvents`]).
    ///
    /// Nodes that are merely underneath, outside that ancestor chain, are left out:
    /// whatever paints on top occludes them, so a flyout over a list hides the rows
    /// beneath it from hover and clicks.
    pub fn pick(&mut self, x: f32, y: f32) -> &[NodeId] {
        self.pick_list.clear();

        if self.root.is_none() || self.render_list.is_empty() {
            return &self.pick_list;
        }

        self.quadtree.query_point(x, y, &mut self.pick_list);

        let mut list = std::mem::take(&mut self.pick_list);
        // The quadtree holds boxes around transformed nodes: keep those whose
        // own box, mapped back into layout space, holds the point.
        if !self.world_transforms.is_empty() {
            list.retain(|&n| self.contains_point(n, x, y));
        }
        match list.iter().position(|&n| self.accepts_pointer(n)) {
            Some(i) => {
                let top = list[i];
                // Nodes painted above the target ignore the pointer; keep them only
                // when they are its ancestors, like the rest of the chain.
                list.retain(|&n| self.is_descendant_of(top, n));
            }
            None => list.clear(),
        }
        self.pick_list = list;
        &self.pick_list
    }

    /// Whether the screen point `(x, y)` falls inside `node`'s box as drawn.
    fn contains_point(&self, node: NodeId, x: f32, y: f32) -> bool {
        let Some(world) = self.world_transforms.get(node) else {
            return true;
        };
        let (Some(inv), Some(c)) = (world.inverse(), self.computed.get(node)) else {
            return false;
        };
        let (lx, ly) = inv.apply(x, y);
        lx >= c.x && lx <= c.x + c.w && ly >= c.y && ly <= c.y + c.h
    }

    /// Resolves the inherited [`PointerEvents`] value of `node`.
    fn accepts_pointer(&self, node: NodeId) -> bool {
        let mut curr = Some(node);
        while let Some(n) = curr {
            match self.constraints.get(n).map(|c| c.pointer_events) {
                Some(PointerEvents::Auto) => return true,
                Some(PointerEvents::None) => return false,
                _ => curr = self.parent(n),
            }
        }
        true
    }
}

/// `v` (logical pixels) on the nearest device pixel at `scale`. Shifting `v`
/// by whole device pixels shifts the result by the same: halves always round
/// up, negative ones too, and float noise from the shift (52.4999 against
/// 52.5) is ground off first. Scrolled boxes keep their snapped shape.
fn snap_px(v: f32, scale: f32) -> f32 {
    let d = ((v * scale) * 1024.0).round() / 1024.0;
    (d + 0.5).floor() / scale
}

#[cfg(test)]
#[allow(clippy::field_reassign_with_default)] // tests build constraints field by field
mod tests {
    use super::*;
    use crate::{Affine, NodeTransform};
    use crate::{AlignItems, FlexDirection, Length, LengthArithmetic, PositionStrategy};

    fn dummy_measure(
        _node: NodeId,
        _text: &str,
        _userdata: Option<&dyn std::any::Any>,
        _avail_w: f32,
        _avail_h: f32,
    ) -> TextMetrics {
        TextMetrics::default()
    }

    #[test]
    fn test_w3c_flex_grow_freeze_and_loop_max_violation() {
        let mut engine = LayoutEngine::new();

        let root = engine.create_node();
        let mut root_cons = Constraints::default();
        root_cons.width = Size::px(500.0);
        root_cons.height = Size::px(100.0);
        root_cons.flex_direction = FlexDirection::Row;
        engine.set_constraints(root, root_cons);

        let child_a = engine.create_node();
        let mut cons_a = Constraints::default();
        cons_a.width = Size::px(100.0);
        cons_a.height = Size::px(100.0);
        cons_a.flex_grow = 1.0;
        cons_a.max_width = Length::Px(150.0);
        engine.set_constraints(child_a, cons_a);

        let child_b = engine.create_node();
        let mut cons_b = Constraints::default();
        cons_b.width = Size::px(100.0);
        cons_b.height = Size::px(100.0);
        cons_b.flex_grow = 1.0;
        engine.set_constraints(child_b, cons_b);

        engine.append(root, child_a);
        engine.append(root, child_b);
        engine.root_attach(root);

        engine.compute_layout(500.0, 100.0, dummy_measure);

        let comp_a = engine.get_computed(child_a).unwrap();
        let comp_b = engine.get_computed(child_b).unwrap();

        // Total width: 500. Basis A=100, B=100. Free space=300.
        // Equal split would give +150 to both (A=250, B=250).
        // But A has max_width 150, so A freezes at 150 (takes 50).
        // Remaining free space 250 goes entirely to B (100 + 250 = 350).
        assert!((comp_a.w - 150.0).abs() < 1e-3, "comp_a.w was {}", comp_a.w);
        assert!((comp_b.w - 350.0).abs() < 1e-3, "comp_b.w was {}", comp_b.w);
    }

    #[test]
    fn test_w3c_flex_shrink_freeze_and_loop_min_violation() {
        let mut engine = LayoutEngine::new();

        let root = engine.create_node();
        let mut root_cons = Constraints::default();
        root_cons.width = Size::px(300.0);
        root_cons.height = Size::px(100.0);
        root_cons.flex_direction = FlexDirection::Row;
        engine.set_constraints(root, root_cons);

        let child_a = engine.create_node();
        let mut cons_a = Constraints::default();
        cons_a.width = Size::px(200.0);
        cons_a.height = Size::px(100.0);
        cons_a.flex_shrink = 1.0;
        cons_a.min_width = Length::Px(180.0);
        engine.set_constraints(child_a, cons_a);

        let child_b = engine.create_node();
        let mut cons_b = Constraints::default();
        cons_b.width = Size::px(200.0);
        cons_b.height = Size::px(100.0);
        cons_b.flex_shrink = 1.0;
        engine.set_constraints(child_b, cons_b);

        engine.append(root, child_a);
        engine.append(root, child_b);
        engine.root_attach(root);

        engine.compute_layout(300.0, 100.0, dummy_measure);

        let comp_a = engine.get_computed(child_a).unwrap();
        let comp_b = engine.get_computed(child_b).unwrap();

        // Total basis: 400. Available: 300. Overflow to shrink: 100.
        // Equal shrink would shrink each by 50 (A=150, B=150).
        // But A has min_width 180, so A freezes at 180 (only shrinks by 20).
        // B absorbs remaining 80 overflow (200 - 80 = 120).
        // Total = 180 + 120 = 300.
        assert!((comp_a.w - 180.0).abs() < 1e-3, "comp_a.w was {}", comp_a.w);
        assert!((comp_b.w - 120.0).abs() < 1e-3, "comp_b.w was {}", comp_b.w);
    }

    #[test]
    fn test_wrapped_text_expands_fit_parent_container() {
        let mut engine = LayoutEngine::new();

        let root = engine.create_node();
        let mut root_cons = Constraints::default();
        root_cons.width = Size::px(400.0);
        root_cons.height = Size::px(600.0);
        root_cons.flex_direction = FlexDirection::Column;
        engine.set_constraints(root, root_cons);

        let card = engine.create_node();
        let mut card_cons = Constraints::default();
        card_cons.width = Size::px(200.0);
        card_cons.height = Size::Fit;
        card_cons.padding = crate::LengthEdges {
            top: Length::Px(10.0),
            bottom: Length::Px(10.0),
            left: Length::Px(10.0),
            right: Length::Px(10.0),
        };
        engine.set_constraints(card, card_cons);

        let text_child = engine.create_node();
        let mut text_cons = Constraints::default();
        text_cons.width = Size::Fill;
        text_cons.height = Size::Fit;
        engine.set_constraints(text_child, text_cons);
        engine.set_text(
            text_child,
            "Some long wrapping description text".to_string(),
            None,
        );

        let other_child = engine.create_node();
        let mut other_cons = Constraints::default();
        other_cons.width = Size::Fill;
        other_cons.height = Size::px(50.0);
        engine.set_constraints(other_child, other_cons);

        engine.append(card, text_child);
        engine.append(card, other_child);
        engine.append(root, card);
        engine.root_attach(root);

        let wrapping_measure = |_node: NodeId,
                                _text: &str,
                                _userdata: Option<&dyn std::any::Any>,
                                avail_w: f32,
                                _avail_h: f32| {
            if avail_w < 190.0 && avail_w > 0.0 {
                TextMetrics {
                    width: 180.0,
                    height: 60.0,
                    baseline_offset: 15.0,
                }
            } else {
                TextMetrics {
                    width: 250.0,
                    height: 20.0,
                    baseline_offset: 15.0,
                }
            }
        };

        engine.compute_layout(400.0, 600.0, wrapping_measure);

        let card_comp = engine.get_computed(card).unwrap();
        let text_comp = engine.get_computed(text_child).unwrap();
        let other_comp = engine.get_computed(other_child).unwrap();

        assert_eq!(text_comp.h, 60.0);
        assert_eq!(card_comp.h, 130.0);
        assert_eq!(other_comp.y, 70.0);
        assert!(other_comp.y + other_comp.h <= card_comp.h);
    }

    #[test]
    fn test_scrollbar_visible_flag_controls_scrollbar_generation() {
        let mut engine = LayoutEngine::new();
        let root = engine.create_node();
        let mut root_cons = Constraints::default();
        root_cons.width = Size::px(100.0);
        root_cons.height = Size::px(100.0);
        root_cons.overflow = Overflow::Scroll;
        root_cons.scrollbar_visible = true;
        engine.set_constraints(root, root_cons.clone());

        let child = engine.create_node();
        let mut child_cons = Constraints::default();
        child_cons.width = Size::px(200.0);
        child_cons.height = Size::px(200.0);
        engine.set_constraints(child, child_cons);

        engine.append(root, child);
        engine.root_attach(root);

        let no_measure = |_node: NodeId,
                          _text: &str,
                          _userdata: Option<&dyn std::any::Any>,
                          _w: f32,
                          _h: f32| TextMetrics {
            width: 0.0,
            height: 0.0,
            baseline_offset: 0.0,
        };

        engine.compute_layout(100.0, 100.0, no_measure);
        engine.build_render_list(Rect {
            x: 0.0,
            y: 0.0,
            w: 100.0,
            h: 100.0,
        });

        let has_v = engine
            .render_list
            .iter()
            .any(|cmd| matches!(cmd.kind, RenderCommandKind::ScrollbarV));
        let has_h = engine
            .render_list
            .iter()
            .any(|cmd| matches!(cmd.kind, RenderCommandKind::ScrollbarH));
        assert!(
            has_v,
            "Vertical scrollbar should be present when scrollbar_visible is true"
        );
        assert!(
            has_h,
            "Horizontal scrollbar should be present when scrollbar_visible is true"
        );

        // Now disable scrollbar_visible and rebuild render list
        root_cons.scrollbar_visible = false;
        engine.set_constraints(root, root_cons);
        engine.compute_layout(100.0, 100.0, no_measure);
        engine.build_render_list(Rect {
            x: 0.0,
            y: 0.0,
            w: 100.0,
            h: 100.0,
        });

        let has_v_disabled = engine
            .render_list
            .iter()
            .any(|cmd| matches!(cmd.kind, RenderCommandKind::ScrollbarV));
        let has_h_disabled = engine
            .render_list
            .iter()
            .any(|cmd| matches!(cmd.kind, RenderCommandKind::ScrollbarH));
        assert!(
            !has_v_disabled,
            "Vertical scrollbar should NOT be present when scrollbar_visible is false"
        );
        assert!(
            !has_h_disabled,
            "Horizontal scrollbar should NOT be present when scrollbar_visible is false"
        );
    }

    #[test]
    fn test_flex_row_wrapped_text_expands_fit_row_and_parent_column() {
        let mut engine = LayoutEngine::new();

        // Root container: 400 x 600 fixed
        let root = engine.create_node();
        let mut root_cons = Constraints::default();
        root_cons.width = Size::px(400.0);
        root_cons.height = Size::px(600.0);
        root_cons.flex_direction = FlexDirection::Column;
        engine.set_constraints(root, root_cons);

        // Outer column: width Fill (400), height Fit, padding 10 on all sides
        let column = engine.create_node();
        let mut col_cons = Constraints::default();
        col_cons.width = Size::Fill;
        col_cons.height = Size::Fit;
        col_cons.flex_direction = FlexDirection::Column;
        col_cons.padding = crate::LengthEdges {
            top: Length::Px(10.0),
            bottom: Length::Px(10.0),
            left: Length::Px(10.0),
            right: Length::Px(10.0),
        };
        engine.set_constraints(column, col_cons);

        // Inner row: width Fill (380), height Fit, gap 4, align_items Center
        let row = engine.create_node();
        let mut row_cons = Constraints::default();
        row_cons.width = Size::Fill;
        row_cons.height = Size::Fit;
        row_cons.flex_direction = FlexDirection::Row;
        row_cons.set_gap(4.0);
        row_cons.align_items = AlignItems::Center;
        engine.set_constraints(row, row_cons);

        // Svg icon: fixed 18 x 18
        let svg = engine.create_node();
        let mut svg_cons = Constraints::default();
        svg_cons.width = Size::px(18.0);
        svg_cons.height = Size::px(18.0);
        engine.set_constraints(svg, svg_cons);

        // Text child: flex_grow 1.0, width Fill, height Fit
        let text_child = engine.create_node();
        let mut text_cons = Constraints::default();
        text_cons.flex_grow = 1.0;
        text_cons.width = Size::Fill;
        text_cons.height = Size::Fit;
        engine.set_constraints(text_child, text_cons);
        engine.set_text(text_child, "Album name that wraps".to_string(), None);

        engine.append(row, svg);
        engine.append(row, text_child);
        engine.append(column, row);
        engine.append(root, column);
        engine.root_attach(root);

        // Available width inside row is 380 - 18 (svg) - 4 (gap) = 358.
        // When avail_w <= 360, text wraps into 3 lines (height 54.0).
        // Otherwise on single line, height is 18.0.
        let wrapping_measure = |_node: NodeId,
                                _text: &str,
                                _userdata: Option<&dyn std::any::Any>,
                                avail_w: f32,
                                _avail_h: f32| {
            if avail_w <= 360.0 && avail_w > 0.0 {
                TextMetrics {
                    width: 358.0,
                    height: 54.0,
                    baseline_offset: 14.0,
                }
            } else {
                TextMetrics {
                    width: 500.0,
                    height: 18.0,
                    baseline_offset: 14.0,
                }
            }
        };

        engine.compute_layout(400.0, 600.0, wrapping_measure);

        let text_comp = engine.get_computed(text_child).unwrap();
        let row_comp = engine.get_computed(row).unwrap();
        let col_comp = engine.get_computed(column).unwrap();
        let svg_comp = engine.get_computed(svg).unwrap();

        // text width is 380 - 18 - 4 = 358
        assert_eq!(text_comp.w, 358.0);
        // text height expanded to 54.0 because it wrapped
        assert_eq!(text_comp.h, 54.0);
        // row height expanded to fit the 54.0 text
        assert_eq!(row_comp.h, 54.0);
        // column height expanded to row height (54.0) + padding top (10.0) + padding bottom (10.0) = 74.0
        assert_eq!(col_comp.h, 74.0);
        // svg icon should be vertically centered: (54.0 - 18.0) / 2 = 18.0 offset within row
        assert_eq!(svg_comp.y - row_comp.y, 18.0);
    }

    #[test]
    fn test_flex_row_with_nested_column_wrapped_text() {
        let mut engine = LayoutEngine::new();

        let root = engine.create_node();
        let mut root_cons = Constraints::default();
        root_cons.width = Size::px(300.0);
        root_cons.height = Size::px(400.0);
        root_cons.flex_direction = FlexDirection::Column;
        engine.set_constraints(root, root_cons);

        let row = engine.create_node();
        let mut row_cons = Constraints::default();
        row_cons.width = Size::Fill;
        row_cons.height = Size::Fit;
        row_cons.flex_direction = FlexDirection::Row;
        engine.set_constraints(row, row_cons);

        let inner_col = engine.create_node();
        let mut inner_col_cons = Constraints::default();
        inner_col_cons.flex_grow = 1.0;
        inner_col_cons.width = Size::Fill;
        inner_col_cons.height = Size::Fit;
        inner_col_cons.flex_direction = FlexDirection::Column;
        engine.set_constraints(inner_col, inner_col_cons);

        let text_child = engine.create_node();
        let mut text_cons = Constraints::default();
        text_cons.width = Size::Fill;
        text_cons.height = Size::Fit;
        engine.set_constraints(text_child, text_cons);
        engine.set_text(text_child, "Nested text".to_string(), None);

        engine.append(inner_col, text_child);
        engine.append(row, inner_col);
        engine.append(root, row);
        engine.root_attach(root);

        let wrapping_measure = |_node: NodeId,
                                _text: &str,
                                _userdata: Option<&dyn std::any::Any>,
                                avail_w: f32,
                                _avail_h: f32| {
            if avail_w <= 300.0 && avail_w > 0.0 {
                TextMetrics {
                    width: 300.0,
                    height: 70.0,
                    baseline_offset: 14.0,
                }
            } else {
                TextMetrics {
                    width: 500.0,
                    height: 20.0,
                    baseline_offset: 14.0,
                }
            }
        };

        engine.compute_layout(300.0, 400.0, wrapping_measure);

        let text_comp = engine.get_computed(text_child).unwrap();
        let inner_col_comp = engine.get_computed(inner_col).unwrap();
        let row_comp = engine.get_computed(row).unwrap();

        assert_eq!(text_comp.h, 70.0);
        assert_eq!(inner_col_comp.h, 70.0);
        assert_eq!(row_comp.h, 70.0);
    }

    #[test]
    fn test_pick_puts_scroll_content_above_its_container() {
        // A scroll container draws its scrollbar after its children; that
        // must not make the whole container the topmost hit.
        let mut engine = LayoutEngine::new();
        let page = engine.create_node();
        let list = engine.create_node();
        let filler = engine.create_node();
        let mut c = Constraints::default();
        c.width = Size::px(400.0);
        c.height = Size::px(300.0);
        c.overflow = Overflow::Scroll;
        c.flex_direction = FlexDirection::Column;
        engine.set_constraints(page, c);
        let mut c = Constraints::default();
        c.width = Size::px(200.0);
        c.height = Size::px(100.0);
        c.overflow = Overflow::Scroll;
        engine.set_constraints(list, c);
        let row = engine.create_node();
        let mut c = Constraints::default();
        c.width = Size::px(200.0);
        c.height = Size::px(500.0);
        engine.set_constraints(row, c);
        let mut c = Constraints::default();
        c.width = Size::px(200.0);
        c.height = Size::px(900.0);
        engine.set_constraints(filler, c);
        engine.append(list, row);
        engine.append(page, list);
        engine.append(page, filler);
        engine.root_attach(page);
        engine.compute_layout(400.0, 300.0, dummy_measure);
        engine.build_render_list(Rect::new(0.0, 0.0, 400.0, 300.0));
        assert!(
            engine
                .render_list
                .iter()
                .any(|c| c.kind == RenderCommandKind::ScrollbarV)
        );

        assert_eq!(engine.pick(50.0, 50.0), &[row, list, page]);
    }

    #[test]
    fn test_pick_drops_nodes_occluded_by_an_overlay() {
        // A menu with two rows, and a flyout opened from the first row that
        // covers the second: the second row must not count as hit.
        let mut engine = LayoutEngine::new();
        let root = engine.create_node();
        let menu = engine.create_node();
        let row_a = engine.create_node();
        let row_b = engine.create_node();
        let flyout = engine.create_node();

        let mut c = Constraints::default();
        c.width = Size::px(400.0);
        c.height = Size::px(300.0);
        engine.set_constraints(root, c);
        let mut c = Constraints::default();
        c.width = Size::px(200.0);
        c.height = Size::Fit;
        c.flex_direction = FlexDirection::Column;
        engine.set_constraints(menu, c);
        for row in [row_a, row_b] {
            let mut c = Constraints::default();
            c.width = Size::px(200.0);
            c.height = Size::px(40.0);
            engine.set_constraints(row, c);
        }
        let mut c = Constraints::default();
        c.width = Size::px(150.0);
        c.height = Size::px(100.0);
        c.unclipped = true;
        c.z_index = 9000;
        c.positioning = PositionStrategy::Absolute {
            top: Length::Px(20.0),
            left: Length::Px(50.0),
            bottom: Length::Auto,
            right: Length::Auto,
        };
        engine.set_constraints(flyout, c);

        engine.append(root, menu);
        engine.append(menu, row_a);
        engine.append(menu, row_b);
        engine.append(row_a, flyout);
        engine.root_attach(root);
        engine.compute_layout(400.0, 300.0, dummy_measure);
        engine.build_render_list(Rect::new(0.0, 0.0, 400.0, 300.0));

        // Over row_b, under the flyout: only the flyout and its ancestors under the point.
        assert_eq!(engine.pick(100.0, 60.0), &[flyout, menu, root]);
        // Over row_b, clear of the flyout: row_b as usual.
        assert_eq!(engine.pick(20.0, 60.0), &[row_b, menu, root]);
    }

    #[test]
    fn test_pick_skips_pointer_events_none() {
        // A button under a full-size overlay layer that ignores the pointer, with
        // one child of the overlay that opts back in.
        let mut engine = LayoutEngine::new();
        let root = engine.create_node();
        let button = engine.create_node();
        let layer = engine.create_node();
        let badge = engine.create_node();
        let label = engine.create_node();

        let mut c = Constraints::default();
        c.width = Size::px(400.0);
        c.height = Size::px(300.0);
        engine.set_constraints(root, c);
        let mut c = Constraints::default();
        c.width = Size::px(100.0);
        c.height = Size::px(40.0);
        engine.set_constraints(button, c);
        let mut c = Constraints::default();
        c.width = Size::px(400.0);
        c.height = Size::px(300.0);
        c.z_index = 10;
        c.pointer_events = PointerEvents::None;
        c.positioning = PositionStrategy::Absolute {
            top: Length::Px(0.0),
            left: Length::Px(0.0),
            bottom: Length::Auto,
            right: Length::Auto,
        };
        engine.set_constraints(layer, c);
        // Inherits `None` from the layer.
        let mut c = Constraints::default();
        c.width = Size::px(100.0);
        c.height = Size::px(40.0);
        engine.set_constraints(label, c);
        // Opts back in.
        let mut c = Constraints::default();
        c.width = Size::px(50.0);
        c.height = Size::px(50.0);
        c.pointer_events = PointerEvents::Auto;
        engine.set_constraints(badge, c);

        engine.append(root, button);
        engine.append(root, layer);
        engine.append(layer, label);
        engine.append(layer, badge);
        engine.root_attach(root);
        engine.compute_layout(400.0, 300.0, dummy_measure);
        engine.build_render_list(Rect::new(0.0, 0.0, 400.0, 300.0));

        // Over the button, under the layer and its inheriting label: the button.
        assert_eq!(engine.pick(20.0, 20.0), &[button, root]);
        // Over the badge: the badge, then its `None` parent, which still sees it.
        assert_eq!(engine.pick(20.0, 60.0), &[badge, layer, root]);
    }

    /// A 100x100 root with one 100x40 child at its top-left and a 20x20
    /// grandchild at the child's top-left.
    fn transform_fixture() -> (LayoutEngine, NodeId, NodeId, NodeId) {
        let mut engine = LayoutEngine::new();
        let root = engine.create_node();
        let child = engine.create_node();
        let grandchild = engine.create_node();
        let mut c = Constraints::default();
        c.width = Size::px(100.0);
        c.height = Size::px(100.0);
        engine.set_constraints(root, c);
        let mut c = Constraints::default();
        c.width = Size::px(100.0);
        c.height = Size::px(40.0);
        engine.set_constraints(child, c);
        let mut c = Constraints::default();
        c.width = Size::px(20.0);
        c.height = Size::px(20.0);
        engine.set_constraints(grandchild, c);
        engine.append(root, child);
        engine.append(child, grandchild);
        engine.root_attach(root);
        engine.compute_layout(100.0, 100.0, dummy_measure);
        (engine, root, child, grandchild)
    }

    fn viewport() -> Rect {
        Rect::new(0.0, 0.0, 100.0, 100.0)
    }

    /// Translations and origins are lengths against the node's own box, as
    /// in CSS: `translate(-50%, -50%)` moves a 100 × 40 box by (-50, -20).
    #[test]
    fn test_transform_lengths_resolve_against_the_box() {
        let (mut engine, _, child, _) = transform_fixture();
        let close =
            |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).abs() < 1e-4 && (a.1 - b.1).abs() < 1e-4;

        engine.set_transform(
            child,
            Some(
                NodeTransform::new(Affine::IDENTITY)
                    .translate(Length::Percent(-0.5), Length::Percent(-0.5)),
            ),
        );
        engine.build_render_list(viewport());
        let world = engine.world_transform(child);
        assert!(close(world.apply(0.0, 0.0), (-50.0, -20.0)));

        // Viewport units follow the last layout's viewport (100 × 100).
        engine.set_transform(
            child,
            Some(NodeTransform::new(Affine::IDENTITY).translate(Length::Vw(0.1), Length::ZERO)),
        );
        engine.build_render_list(viewport());
        assert!(close(
            engine.world_transform(child).apply(0.0, 0.0),
            (10.0, 0.0)
        ));

        // A doubling about the bottom-right corner (100%, 100%) keeps that
        // corner in place; the same origin in pixels does the same.
        for origin in [
            [Length::Percent(1.0), Length::Percent(1.0)],
            [Length::Px(100.0), Length::Px(40.0)],
        ] {
            let [x, y] = origin;
            engine.set_transform(
                child,
                Some(NodeTransform::new(Affine::scale(2.0, 2.0)).origin(x, y)),
            );
            engine.build_render_list(viewport());
            let world = engine.world_transform(child);
            assert!(close(world.apply(100.0, 40.0), (100.0, 40.0)));
            assert!(close(world.apply(0.0, 0.0), (-100.0, -40.0)));
        }
    }

    #[test]
    fn test_pick_follows_a_rotated_node() {
        let (mut engine, root, child, _) = transform_fixture();
        // A quarter turn about the child's centre (50, 20): it now spans
        // x 30..70, y -30..70.
        engine.set_transform(
            child,
            Some(NodeTransform::new(Affine::rotate(
                std::f32::consts::FRAC_PI_2,
            ))),
        );
        engine.build_render_list(viewport());

        // Inside the layout box, outside the rotated one.
        assert_eq!(engine.pick(10.0, 20.0), &[root]);
        // Outside the layout box, inside the rotated one.
        assert!(engine.pick(50.0, 60.0).contains(&child));
    }

    #[test]
    fn test_scaled_node_is_picked_where_it_is_drawn() {
        let (mut engine, root, child, grandchild) = transform_fixture();
        engine.set_transform(
            child,
            Some(NodeTransform::new(Affine::scale(2.0, 2.0)).origin(0.0, 0.0)),
        );
        engine.build_render_list(viewport());

        // The grandchild (0..20) is drawn at 0..40, inheriting the scale.
        assert_eq!(engine.pick(30.0, 30.0), &[grandchild, child, root]);
        assert_eq!(engine.world_transform(grandchild), Affine::scale(2.0, 2.0));
        // The child's own box now reaches y = 80.
        assert_eq!(engine.pick(60.0, 70.0), &[child, root]);
    }

    #[test]
    fn test_clearing_a_transform_restores_layout_placement() {
        let (mut engine, root, child, _) = transform_fixture();
        let t = NodeTransform::new(Affine::IDENTITY).translate(0.0, 50.0);
        engine.set_transform(child, Some(t));
        engine.build_render_list(viewport());
        assert_eq!(engine.pick(50.0, 10.0), &[root]);

        engine.set_transform(child, None);
        engine.build_render_list(viewport());
        assert_eq!(engine.pick(50.0, 10.0), &[child, root]);
        assert!(engine.world_transforms.is_empty());
    }

    #[test]
    fn test_engine_pick_quadtree() {
        let mut engine = LayoutEngine::new();
        let root = engine.create_node();
        let child1 = engine.create_node();
        let child2 = engine.create_node();

        let mut root_cons = Constraints::default();
        root_cons.width = Size::px(400.0);
        root_cons.height = Size::px(300.0);
        engine.set_constraints(root, root_cons);

        let mut c1_cons = Constraints::default();
        c1_cons.width = Size::px(50.0);
        c1_cons.height = Size::px(50.0);
        engine.set_constraints(child1, c1_cons);

        let mut c2_cons = Constraints::default();
        c2_cons.width = Size::px(50.0);
        c2_cons.height = Size::px(50.0);
        engine.set_constraints(child2, c2_cons);

        engine.append(root, child1);
        engine.append(root, child2);
        engine.root_attach(root);

        let dummy_measure = |_node: NodeId,
                             _text: &str,
                             _userdata: Option<&dyn std::any::Any>,
                             _w: f32,
                             _h: f32| TextMetrics::default();

        engine.compute_layout(400.0, 300.0, dummy_measure);
        engine.build_render_list(Rect::new(0.0, 0.0, 400.0, 300.0));

        // Child 1 is at (0, 0, 50, 50), Child 2 is at (0, 50, 50, 50)
        let hit_c1 = engine.pick(25.0, 25.0);
        assert_eq!(hit_c1, &[child1, root]);

        let hit_c2 = engine.pick(25.0, 75.0);
        assert_eq!(hit_c2, &[child2, root]);

        let hit_bg = engine.pick(200.0, 200.0);
        assert_eq!(hit_bg, &[root]);

        let hit_outside = engine.pick(500.0, 500.0);
        assert!(hit_outside.is_empty());
    }

    /// A box just outside its clip is still drawn when its shadow reaches
    /// in, and culled when it casts none. Picking keeps the plain box.
    #[test]
    fn test_ink_keeps_shadow_of_box_outside_clip() {
        use crate::{InkOverflow, InkShadow};
        let mut engine = LayoutEngine::new();
        let root = engine.create_node();
        let clip = engine.create_node();
        let card = engine.create_node();

        let mut root_cons = Constraints::default();
        root_cons.width = Size::px(800.0);
        root_cons.height = Size::px(600.0);
        engine.set_constraints(root, root_cons);

        let mut clip_cons = Constraints::default();
        clip_cons.width = Size::px(100.0);
        clip_cons.height = Size::px(100.0);
        clip_cons.overflow = Overflow::Hidden;
        engine.set_constraints(clip, clip_cons);

        // 10 px below the clip; a 20 px blur, offset 4 px up, reaches
        // 20 * 1.5 + 1 + 4 = 35 px above the card.
        let mut card_cons = Constraints::default();
        card_cons.width = Size::px(50.0);
        card_cons.height = Size::px(50.0);
        card_cons.positioning = PositionStrategy::Absolute {
            top: Length::Px(110.0),
            left: Length::Px(10.0),
            bottom: Length::Auto,
            right: Length::Auto,
        };
        engine.set_constraints(card, card_cons);

        engine.append(root, clip);
        engine.append(clip, card);
        engine.root_attach(root);

        let viewport = Rect::new(0.0, 0.0, 800.0, 600.0);
        engine.compute_layout(800.0, 600.0, dummy_measure);
        engine.build_render_list(viewport);
        let drawn = |e: &LayoutEngine| e.render_list.iter().any(|c| c.node == card);
        assert!(!drawn(&engine), "no ink: the card is culled");

        engine.set_ink(
            card,
            Some(InkOverflow {
                spread: 0.0,
                shadows: vec![InkShadow {
                    offset: [Length::ZERO, Length::Px(-4.0)],
                    blur_radius: Length::Px(20.0),
                    spread_radius: Length::ZERO,
                }],
            }),
        );
        engine.build_render_list(viewport);
        assert!(drawn(&engine), "its shadow reaches into the clip");
        // The shadow is not hit: the point is inside the clip, above the card.
        assert!(!engine.pick(30.0, 95.0).contains(&card));

        engine.set_ink(card, None);
        engine.build_render_list(viewport);
        assert!(!drawn(&engine));
    }

    #[test]
    fn test_ink_outsets_follow_offset_and_box() {
        use crate::{InkOverflow, InkShadow};
        let ink = InkOverflow {
            spread: 0.0,
            shadows: vec![InkShadow {
                offset: [Length::Px(3.0), Length::Percent(0.1)],
                blur_radius: Length::Px(10.0),
                spread_radius: Length::Px(2.0),
            }],
        };
        // reach = 2 + 10 * 1.5 + 1 = 18; offset (3, 10% of 100).
        let o = ink.outsets(200.0, 100.0, &UnitContext::default());
        assert_eq!(o, [15.0, 8.0, 21.0, 28.0]);
    }

    #[test]
    fn test_unclipped_child_escapes_overflow_hidden() {
        let mut engine = LayoutEngine::new();
        let root = engine.create_node();
        let scroll_box = engine.create_node();
        let clipped_child = engine.create_node();
        let unclipped_overlay = engine.create_node();

        let mut root_cons = Constraints::default();
        root_cons.width = Size::px(800.0);
        root_cons.height = Size::px(600.0);
        engine.set_constraints(root, root_cons);

        let mut sb_cons = Constraints::default();
        sb_cons.width = Size::px(100.0);
        sb_cons.height = Size::px(100.0);
        sb_cons.overflow = Overflow::Hidden;
        engine.set_constraints(scroll_box, sb_cons);

        // Clipped child positioned outside parent scroll_box (at x=150, y=10)
        let mut cc_cons = Constraints::default();
        cc_cons.width = Size::px(50.0);
        cc_cons.height = Size::px(50.0);
        cc_cons.positioning = PositionStrategy::Absolute {
            top: Length::Px(10.0),
            left: Length::Px(150.0),
            bottom: Length::Auto,
            right: Length::Auto,
        };
        engine.set_constraints(clipped_child, cc_cons);

        // Unclipped overlay positioned outside parent scroll_box (at x=150, y=70)
        let mut uo_cons = Constraints::default();
        uo_cons.width = Size::px(50.0);
        uo_cons.height = Size::px(50.0);
        uo_cons.unclipped = true;
        uo_cons.z_index = 100;
        uo_cons.positioning = PositionStrategy::Absolute {
            top: Length::Px(70.0),
            left: Length::Px(150.0),
            bottom: Length::Auto,
            right: Length::Auto,
        };
        engine.set_constraints(unclipped_overlay, uo_cons);

        engine.append(root, scroll_box);
        engine.append(scroll_box, clipped_child);
        engine.append(scroll_box, unclipped_overlay);
        engine.root_attach(root);

        let dummy_measure = |_node: NodeId,
                             _text: &str,
                             _userdata: Option<&dyn std::any::Any>,
                             _w: f32,
                             _h: f32| TextMetrics::default();

        let viewport = Rect::new(0.0, 0.0, 800.0, 600.0);
        engine.compute_layout(800.0, 600.0, dummy_measure);
        engine.build_render_list(viewport);

        // Clipped child at (150, 10) is outside the (0, 0, 100, 100) clip, so pick fails:
        let hit_clipped = engine.pick(160.0, 20.0);
        assert!(!hit_clipped.contains(&clipped_child));

        // Unclipped overlay at (150, 70) escapes scroll_box clipping and is hit:
        let hit_unclipped = engine.pick(160.0, 80.0);
        assert!(hit_unclipped.contains(&unclipped_overlay));

        // Verify that the unclipped overlay's render command received viewport clipping
        let uo_cmd = engine
            .render_list
            .iter()
            .find(|c| c.node == unclipped_overlay)
            .expect("unclipped_overlay should be in render_list");
        assert_eq!(uo_cmd.clip, viewport);
    }

    /// A node with text keeps its text size when it gets children: a tooltip
    /// attaches its bubble as an absolute child of the hovered button, whose
    /// label is the button node's own text.
    #[test]
    fn test_text_node_with_absolute_child_keeps_text_size() {
        let mut engine = LayoutEngine::new();
        let root = engine.create_node();
        engine.set_constraints(
            root,
            Constraints {
                width: Size::px(400.0),
                height: Size::px(200.0),
                flex_direction: FlexDirection::Row,
                ..Default::default()
            },
        );
        let button = engine.create_node();
        let mut button_cons = Constraints::default();
        button_cons.padding = crate::LengthEdges::all(5.0);
        engine.set_constraints(button, button_cons);
        engine.set_text(button, "Primary".to_string(), None);
        engine.append(root, button);
        engine.root_attach(root);

        let measure =
            |_: NodeId, _: &str, _: Option<&dyn std::any::Any>, _: f32, _: f32| TextMetrics {
                width: 60.0,
                height: 20.0,
                baseline_offset: 0.0,
            };
        engine.compute_layout(400.0, 200.0, measure);
        let before = *engine.get_computed(button).unwrap();
        assert_eq!((before.w, before.h), (70.0, 30.0));

        let bubble = engine.create_node();
        engine.set_constraints(
            bubble,
            Constraints {
                width: Size::px(50.0),
                height: Size::px(16.0),
                positioning: PositionStrategy::Absolute {
                    top: Length::Px(-20.0),
                    left: Length::Px(10.0),
                    bottom: Length::Auto,
                    right: Length::Auto,
                },
                ..Default::default()
            },
        );
        engine.append(button, bubble);
        engine.compute_layout(400.0, 200.0, measure);

        let after = *engine.get_computed(button).unwrap();
        assert_eq!((after.w, after.h), (70.0, 30.0));
        let b = *engine.get_computed(bubble).unwrap();
        assert_eq!(
            (b.x, b.y, b.w, b.h),
            (after.x + 10.0, after.y - 20.0, 50.0, 16.0)
        );
    }

    /// Text is measured once per node, and scrolling, which only moves
    /// things, measures nothing: a long scrolled list stays smooth.
    #[test]
    fn test_scrolling_does_not_remeasure_text() {
        let mut engine = LayoutEngine::new();
        let root = engine.create_node();
        engine.set_constraints(
            root,
            Constraints {
                width: Size::percent(1.0),
                height: Size::percent(1.0),
                overflow: Overflow::Scroll,
                ..Default::default()
            },
        );
        let list = engine.create_node();
        engine.set_constraints(
            list,
            Constraints {
                padding: crate::LengthEdges::all(10.0),
                row_gap: Length::Px(10.0),
                ..Default::default()
            },
        );
        engine.append(root, list);
        for i in 0..1000 {
            let row = engine.create_node();
            engine.set_constraints(
                row,
                Constraints {
                    padding: crate::LengthEdges::all(20.0),
                    ..Default::default()
                },
            );
            engine.set_text(row, format!("row({i})"), None);
            engine.append(list, row);
        }
        engine.root_attach(root);

        let calls = std::cell::Cell::new(0);
        let measure = |_: NodeId, text: &str, _: Option<&dyn std::any::Any>, w: f32, _: f32| {
            calls.set(calls.get() + 1);
            TextMetrics {
                width: (text.len() as f32 * 8.0).min(w),
                height: 18.0,
                baseline_offset: 0.0,
            }
        };
        engine.compute_layout(800.0, 600.0, measure);
        assert_eq!(calls.get(), 1000);

        let first_row = engine.first_child(list).unwrap();
        let y_before = engine.get_computed(first_row).unwrap().y;
        calls.set(0);
        engine.get_constraints_mut(root).unwrap().scroll.y = 100.0;
        engine.set_dirty(root);
        engine.compute_layout(800.0, 600.0, measure);
        assert_eq!(calls.get(), 0);
        assert_eq!(engine.get_computed(first_row).unwrap().y, y_before - 100.0);
    }

    /// Scrolling moves the content by whole device pixels: boxes of
    /// fractional height keep the same snapped sizes and gaps at every
    /// offset, so nothing jiggles against its neighbours.
    #[test]
    fn test_scrolling_keeps_snapped_boxes_steady() {
        for scale in [1.0_f32, 1.25, 1.5, 2.0] {
            let mut engine = LayoutEngine::new();
            engine.set_scale_factor(scale);
            let root = engine.create_node();
            engine.set_constraints(
                root,
                Constraints {
                    width: Size::px(200.0),
                    height: Size::px(100.0),
                    overflow: Overflow::Scroll,
                    ..Default::default()
                },
            );
            engine.root_attach(root);
            let rows: Vec<NodeId> = [10.4, 13.7, 7.3, 21.1, 18.45, 9.9, 30.25, 12.6]
                .into_iter()
                .map(|h| {
                    let row = engine.create_node();
                    engine.set_constraints(
                        row,
                        Constraints {
                            width: Size::percent(1.0),
                            height: Size::px(h),
                            ..Default::default()
                        },
                    );
                    engine.append(root, row);
                    row
                })
                .collect();
            engine.compute_layout(200.0, 100.0, dummy_measure);
            // In device pixels, where snapped edges are whole numbers.
            let shape = |engine: &LayoutEngine| -> Vec<(i32, i32)> {
                let px = |v: f32| {
                    let d = v * scale;
                    assert!((d - d.round()).abs() < 1e-3, "{d} off the device grid");
                    d.round() as i32
                };
                let first = px(engine.get_computed(rows[0]).unwrap().y);
                rows.iter()
                    .map(|&r| {
                        let c = engine.get_computed(r).unwrap();
                        (px(c.y) - first, px(c.h))
                    })
                    .collect()
            };
            let at_rest = shape(&engine);

            let mut s = 0.0_f32;
            while s < 30.0 {
                engine.get_constraints_mut(root).unwrap().scroll.y = s;
                engine.set_dirty(root);
                engine.compute_layout(200.0, 100.0, dummy_measure);
                assert_eq!(shape(&engine), at_rest, "scale {scale}, scroll {s}");
                s += 0.07;
            }
        }
    }

    fn fixed_box(engine: &mut LayoutEngine, parent: NodeId, w: u32, h: u32) -> NodeId {
        let node = engine.create_node();
        engine.set_constraints(
            node,
            Constraints {
                width: Size::px(w as f32),
                height: Size::px(h as f32),
                ..Default::default()
            },
        );
        engine.append(parent, node);
        node
    }

    /// A root filling an 800 × 600 viewport, holding one child with
    /// `constraints`. Returns the engine, the root and the child.
    fn root_with_child(constraints: Constraints) -> (LayoutEngine, NodeId, NodeId) {
        let mut engine = LayoutEngine::new();
        let root = engine.create_node();
        engine.set_constraints(
            root,
            Constraints {
                width: Size::Fill,
                height: Size::Fill,
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Start,
                ..Default::default()
            },
        );
        let child = engine.create_node();
        engine.set_constraints(child, constraints);
        engine.append(root, child);
        engine.root_attach(root);
        engine.compute_layout(800.0, 600.0, dummy_measure);
        (engine, root, child)
    }

    /// Viewport units refer to the viewport, `rem` to the root font size.
    #[test]
    fn test_viewport_and_rem_units() {
        let (engine, _, child) = root_with_child(Constraints {
            width: Size::vw(0.5),
            height: Size::vh(0.25),
            padding: crate::LengthEdges {
                left: Length::Rem(1.0),
                top: Length::Vmin(0.01),
                right: Length::Vmax(0.01),
                bottom: Length::ZERO,
            },
            ..Default::default()
        });
        let c = *engine.get_computed(child).unwrap();
        assert_eq!((c.w, c.h), (400.0, 150.0));
        assert_eq!(
            (c.padding.left, c.padding.top, c.padding.right),
            (16.0, 6.0, 8.0)
        );
    }

    /// A new viewport size or root font size restyles viewport and `rem`
    /// lengths, without anything marked dirty.
    #[test]
    fn test_viewport_and_rem_units_follow_changes() {
        let (mut engine, _, child) = root_with_child(Constraints {
            width: Size::vw(0.5),
            height: Size::rem(2.0),
            ..Default::default()
        });
        engine.compute_layout(1000.0, 600.0, dummy_measure);
        let c = *engine.get_computed(child).unwrap();
        assert_eq!((c.w, c.h), (500.0, 32.0));

        engine.set_root_font_size(20.0);
        engine.compute_layout(1000.0, 600.0, dummy_measure);
        assert_eq!(engine.get_computed(child).unwrap().h, 40.0);
    }

    /// `calc()` sizes: a percentage minus pixels, minus `rem`, and with
    /// viewport units, for a size, padding and an absolute offset.
    #[test]
    fn test_calc_lengths() {
        let (engine, _, child) = root_with_child(Constraints {
            // calc(100% - 20px - 1rem) of 800: 764.
            width: Size::from(Length::Percent(1.0) - Length::Px(20.0) - Length::Rem(1.0)),
            // calc(50% + 10vh) of 600: 300 + 60.
            height: (Length::Percent(0.5) + Length::Vh(0.1)).into(),
            // calc(10% - 4px) of the containing block's width (800): 76.
            padding: crate::LengthEdges::all(Length::Percent(0.1) - Length::Px(4.0)),
            ..Default::default()
        });
        let c = *engine.get_computed(child).unwrap();
        assert_eq!((c.w, c.h), (764.0, 360.0));
        assert_eq!(c.padding, crate::Edges::all(76.0));

        let (engine, _, abs) = root_with_child(Constraints {
            width: Size::px(100.0),
            height: Size::px(100.0),
            // calc(100% - 100px - 10px) from the left: 690.
            positioning: PositionStrategy::absolute()
                .left(Length::Percent(1.0) - Length::Px(110.0))
                .top(Length::Vh(0.5) - Length::Px(50.0))
                .build(),
            ..Default::default()
        });
        let c = *engine.get_computed(abs).unwrap();
        assert_eq!((c.x, c.y), (690.0, 250.0));
    }

    /// A calc without a percentage is a definite length even where the
    /// parent's size is unknown (sized by its content), and follows the
    /// viewport like a plain viewport length.
    #[test]
    fn test_calc_without_percent_ignores_unknown_basis() {
        let mut engine = LayoutEngine::new();
        let root = engine.create_node();
        engine.set_constraints(
            root,
            Constraints {
                width: Size::Fill,
                height: Size::Fill,
                align_items: AlignItems::Start,
                ..Default::default()
            },
        );
        // Sized by its content on both axes.
        let column = engine.create_node();
        engine.set_constraints(
            column,
            Constraints {
                flex_direction: FlexDirection::Column,
                ..Default::default()
            },
        );
        engine.append(root, column);
        let child = engine.create_node();
        engine.set_constraints(
            child,
            Constraints {
                // calc(min(30vw, 52vh) * 1.5) of 800 × 600: 360.
                width: Size::from(Length::Vw(0.3).min(Length::Vh(0.52)) * 1.5),
                // calc(10vh + 10px) of 600: 70.
                height: (Length::Vh(0.1) + Length::Px(10.0)).into(),
                ..Default::default()
            },
        );
        engine.append(column, child);
        engine.root_attach(root);
        engine.compute_layout(800.0, 600.0, dummy_measure);

        let c = *engine.get_computed(child).unwrap();
        assert_eq!((c.w, c.h), (360.0, 70.0));
        assert_eq!(engine.get_computed(column).unwrap().h, 70.0);

        engine.compute_layout(800.0, 1000.0, dummy_measure);
        assert_eq!(engine.get_computed(child).unwrap().h, 110.0);
    }

    /// Taffy holds calcs as raw pointers to their programs: a style keeps
    /// its programs alive even when the constraints that held them change
    /// without the node being marked dirty, until the style is rebuilt.
    #[test]
    fn test_calc_program_outlives_replaced_constraints() {
        let (mut engine, root, child) = root_with_child(Constraints {
            width: Size::from(Length::Percent(0.5) - Length::Px(10.0)),
            height: Size::px(10.0),
            ..Default::default()
        });
        let sibling = fixed_box(&mut engine, root, 10, 10);
        engine.compute_layout(800.0, 600.0, dummy_measure);
        assert_eq!(engine.get_computed(child).unwrap().w, 390.0);

        // Dropped from the constraints, behind the engine's back.
        engine.get_constraints_mut(child).unwrap().width =
            Size::from(Length::Percent(0.25) + Length::Px(1.0));
        // The sibling changes and relays the parent out, which reads the
        // child's old style.
        engine.get_constraints_mut(sibling).unwrap().height = Size::px(20.0);
        engine.set_dirty(sibling);
        engine.compute_layout(800.0, 600.0, dummy_measure);
        assert_eq!(engine.get_computed(child).unwrap().w, 390.0);

        // Once marked dirty, the new program applies.
        engine.set_dirty(child);
        engine.compute_layout(800.0, 600.0, dummy_measure);
        assert_eq!(engine.get_computed(child).unwrap().w, 201.0);
    }

    /// Arithmetic builds a flat postfix program; a lone unit stays a plain
    /// length.
    #[test]
    fn test_length_arithmetic() {
        use crate::types::CalcOp;
        let units = UnitContext {
            viewport_width: 1000.0,
            viewport_height: 500.0,
            root_font_size: 10.0,
        };

        let calc = Length::Px(10.0) - Length::Percent(0.5);
        assert_eq!(
            calc.ops(),
            [CalcOp::Px(10.0), CalcOp::Percent(0.5), CalcOp::Sub]
        );
        assert_eq!(calc.resolve(100.0, &units), -40.0);
        assert!(Length::from(calc.clone()).calc().is_some());

        // calc(100% - (2rem + 10px)) * 2 / 4, negated.
        let nested =
            -(((Length::Percent(1.0) - (Length::Rem(2.0) + Length::Px(10.0))) * 2.0) / 4.0);
        assert_eq!(
            nested.ops(),
            [
                CalcOp::Percent(1.0),
                CalcOp::Rem(2.0),
                CalcOp::Px(10.0),
                CalcOp::Add,
                CalcOp::Sub,
                CalcOp::Num(2.0),
                CalcOp::Mul,
                CalcOp::Num(4.0),
                CalcOp::Div,
                CalcOp::Neg,
            ]
        );
        assert_eq!(nested.resolve(400.0, &units), -185.0);

        // min(), max() and clamp(), as in CSS.
        let capped = Length::Percent(0.5).min(Length::Px(300.0));
        assert_eq!(
            capped.ops(),
            [CalcOp::Percent(0.5), CalcOp::Px(300.0), CalcOp::Min]
        );
        assert_eq!(capped.resolve(400.0, &units), 200.0);
        assert_eq!(capped.resolve(1000.0, &units), 300.0);
        let floor = (Length::Percent(1.0) - Length::Rem(4.0)).max(Length::Px(100.0));
        assert_eq!(floor.resolve(1000.0, &units), 960.0);
        assert_eq!(floor.resolve(120.0, &units), 100.0);
        // clamp(1rem, 2vw, 32px): 2vw of 1000 is 20, within [10, 32].
        let fluid = Length::Vw(0.02).clamp(Length::Rem(1.0), Length::Px(32.0));
        assert_eq!(fluid.resolve(f32::NAN, &units), 20.0);
        let tiny = UnitContext {
            viewport_width: 100.0,
            ..units
        };
        assert_eq!(fluid.resolve(f32::NAN, &tiny), 10.0);
        // Crossed bounds: the minimum wins, as in CSS.
        let crossed = Length::Px(50.0).clamp(Length::Px(40.0), Length::Px(30.0));
        assert_eq!(Length::from(crossed), Length::Px(40.0));
        // Two lengths of one unit fold to a plain length, with no program.
        let folded = Length::from(Length::Px(10.0).max(Length::Px(20.0)));
        assert_eq!(folded, Length::Px(20.0));
        assert!(folded.calc().is_none());
        // Extrema nest in arithmetic like any other length.
        let sum = Length::Px(10.0) + Length::Percent(0.1).max(Length::Px(5.0));
        assert_eq!(sum.resolve(100.0, &units), 20.0);
        assert_eq!(sum.resolve(10.0, &units), 15.0);

        // round(), with CSS's strategies: halfway goes up, the step's sign
        // does not count, and a zero step leaves the value.
        use crate::types::Rounding;
        for (mode, v, expected) in [
            (Rounding::Nearest, 12.0, 10.0),
            (Rounding::Nearest, 15.0, 20.0),
            (Rounding::Nearest, -15.0, -10.0),
            (Rounding::Up, 11.0, 20.0),
            (Rounding::Down, 19.0, 10.0),
            (Rounding::Down, -11.0, -20.0),
            (Rounding::ToZero, -19.0, -10.0),
            (Rounding::ToZero, 19.0, 10.0),
        ] {
            assert_eq!(mode.apply(v, 10.0), expected, "{mode:?} {v}");
            assert_eq!(
                mode.apply(v, -10.0),
                expected,
                "{mode:?} {v}, negative step"
            );
        }
        assert_eq!(Rounding::Up.apply(13.0, 0.0), 13.0);
        assert_eq!(Rounding::Up.apply(13.0, f32::INFINITY), 13.0);
        // A third of the width on an 8 px grid: a program, resolved at layout
        // (the third itself is a plain percentage already).
        let column = (Length::Percent(1.0) / 3.0).round(Rounding::Down, Length::Px(8.0));
        assert_eq!(
            column.ops(),
            [
                CalcOp::Percent(1.0 / 3.0),
                CalcOp::Px(8.0),
                CalcOp::Round(Rounding::Down)
            ]
        );
        assert_eq!(column.resolve(1000.0, &units), 328.0);
        assert_eq!(column.resolve(600.0, &units), 200.0);
        // One unit: folded now. Steps in another unit stay a program.
        let snapped = Length::from(Length::Px(13.0).round(Rounding::Nearest, Length::Px(4.0)));
        assert_eq!(snapped, Length::Px(12.0));
        let in_rem = Length::Px(13.0).round(Rounding::Up, Length::Rem(1.0));
        assert_eq!(in_rem.resolve(f32::NAN, &units), 20.0);

        // Viewport units, and a percentage of an unknown basis as zero.
        let mixed = Length::Vw(0.1) + Length::Vmin(0.1) + Length::Vmax(0.1) + Length::Vh(0.1);
        assert_eq!(mixed.resolve(f32::NAN, &units), 100.0 + 50.0 + 100.0 + 50.0);
        assert_eq!(
            (Length::Percent(0.5) + Length::Px(1.0)).resolve(f32::INFINITY, &units),
            1.0
        );

        // Scaling single units keeps them plain; `Auto` stays `Auto` and is
        // zero in a sum.
        assert_eq!(Length::Vw(0.5) / 2.0, Length::Vw(0.25));
        assert_eq!(-Length::Rem(1.0), Length::Rem(-1.0));
        assert_eq!(Length::Auto * 2.0, Length::Auto);
        assert_eq!((Length::Auto + Length::Px(3.0)).resolve(0.0, &units), 3.0);
        assert_eq!(
            Length::from(LengthArithmetic::from(Length::Rem(1.0))),
            Length::Rem(1.0)
        );

        // Deeper than the inline stack: evaluated on the heap.
        let mut deep = Length::Px(1.0);
        for _ in 0..40 {
            deep = (Length::Px(1.0) + deep).into();
        }
        assert_eq!(deep.resolve(0.0, &units), 41.0);
    }

    /// Percentage padding resolves against the parent's width (on every side,
    /// as in CSS) and is reported in pixels on `Computed`.
    #[test]
    fn test_percent_padding_resolves_to_pixels() {
        let mut engine = LayoutEngine::new();
        let root = engine.create_node();
        engine.set_constraints(
            root,
            Constraints {
                width: Size::px(400.0),
                height: Size::px(300.0),
                ..Default::default()
            },
        );
        let card = engine.create_node();
        engine.set_constraints(
            card,
            Constraints {
                padding: crate::LengthEdges::all(Length::Percent(0.05)),
                border: crate::LengthEdges::all(2.0),
                ..Default::default()
            },
        );
        engine.append(root, card);
        let child = fixed_box(&mut engine, card, 50, 50);
        engine.root_attach(root);
        engine.compute_layout(400.0, 300.0, dummy_measure);

        let c = *engine.get_computed(card).unwrap();
        // 5% of 400 = 20 on all four sides, plus a 2 px border.
        assert_eq!(c.padding, crate::Edges::all(20.0));
        assert_eq!(c.border, crate::Edges::all(2.0));
        assert_eq!((c.w, c.h), (50.0 + 44.0, 50.0 + 44.0));
        let ch = *engine.get_computed(child).unwrap();
        assert_eq!((ch.x, ch.y), (22.0, 22.0));
    }

    /// An `Auto` left margin in a row takes the free space, pushing the item
    /// to the end; auto margins on both sides center it.
    #[test]
    fn test_auto_margins_push_and_center() {
        let mut engine = LayoutEngine::new();
        let root = engine.create_node();
        engine.set_constraints(
            root,
            Constraints {
                width: Size::px(400.0),
                height: Size::px(100.0),
                flex_direction: FlexDirection::Row,
                ..Default::default()
            },
        );
        let first = fixed_box(&mut engine, root, 50, 20);
        let pushed = fixed_box(&mut engine, root, 50, 20);
        engine.get_constraints_mut(pushed).unwrap().margin.left = Length::Auto;
        engine.root_attach(root);
        engine.compute_layout(400.0, 100.0, dummy_measure);
        assert_eq!(engine.get_computed(first).unwrap().x, 0.0);
        assert_eq!(engine.get_computed(pushed).unwrap().x, 350.0);

        engine.get_constraints_mut(pushed).unwrap().margin = crate::LengthEdges::lr(Length::Auto);
        engine.set_dirty(pushed);
        engine.compute_layout(400.0, 100.0, dummy_measure);
        // 300 px free after both boxes, split between the two auto margins.
        assert_eq!(engine.get_computed(pushed).unwrap().x, 50.0 + 150.0);
    }

    /// Pixel margins space items out and are reported on `Computed`.
    #[test]
    fn test_pixel_margins_offset_items() {
        let mut engine = LayoutEngine::new();
        let root = engine.create_node();
        engine.set_constraints(
            root,
            Constraints {
                width: Size::px(400.0),
                height: Size::px(100.0),
                flex_direction: FlexDirection::Row,
                ..Default::default()
            },
        );
        let a = fixed_box(&mut engine, root, 50, 20);
        engine.get_constraints_mut(a).unwrap().margin = crate::LengthEdges::all(10.0);
        let b = fixed_box(&mut engine, root, 50, 20);
        engine.root_attach(root);
        engine.compute_layout(400.0, 100.0, dummy_measure);
        let ca = *engine.get_computed(a).unwrap();
        assert_eq!((ca.x, ca.y), (10.0, 10.0));
        assert_eq!(ca.margin, crate::Edges::all(10.0));
        assert_eq!(engine.get_computed(b).unwrap().x, 70.0);
    }

    /// Percentages for gaps, min/max sizes and absolute offsets.
    #[test]
    fn test_percent_gap_min_max_and_offsets() {
        let mut engine = LayoutEngine::new();
        let root = engine.create_node();
        engine.set_constraints(
            root,
            Constraints {
                width: Size::px(400.0),
                height: Size::px(200.0),
                flex_direction: FlexDirection::Row,
                column_gap: Length::Percent(0.1),
                ..Default::default()
            },
        );
        let a = fixed_box(&mut engine, root, 50, 20);
        let b = engine.create_node();
        engine.set_constraints(
            b,
            Constraints {
                width: Size::px(10.0),
                height: Size::px(300.0),
                min_width: Length::Percent(0.25),
                max_height: Length::Percent(0.5),
                ..Default::default()
            },
        );
        engine.append(root, b);
        let overlay = engine.create_node();
        engine.set_constraints(
            overlay,
            Constraints {
                width: Size::px(20.0),
                height: Size::px(20.0),
                positioning: PositionStrategy::absolute()
                    .right(Length::Percent(0.05))
                    .top(Length::Percent(0.1))
                    .build(),
                ..Default::default()
            },
        );
        engine.append(root, overlay);
        engine.root_attach(root);
        engine.compute_layout(400.0, 200.0, dummy_measure);

        // Gap: 10% of 400. Min width: 25% of 400. Max height: 50% of 200.
        assert_eq!(engine.get_computed(a).unwrap().x, 0.0);
        let cb = *engine.get_computed(b).unwrap();
        assert_eq!((cb.x, cb.w, cb.h), (50.0 + 40.0, 100.0, 100.0));
        // Right: 5% of 400 from the right edge. Top: 10% of 200.
        let co = *engine.get_computed(overlay).unwrap();
        assert_eq!((co.x, co.y), (400.0 - 20.0 - 20.0, 20.0));
    }

    /// Three equal columns in 100 px.
    fn thirds(engine: &mut LayoutEngine) -> [NodeId; 3] {
        let root = engine.create_node();
        engine.set_constraints(
            root,
            Constraints {
                width: Size::px(100.0),
                height: Size::px(10.0),
                flex_direction: FlexDirection::Row,
                ..Default::default()
            },
        );
        engine.root_attach(root);
        [0; 3].map(|_| {
            let col = engine.create_node();
            engine.set_constraints(
                col,
                Constraints {
                    width: Size::Fill,
                    height: Size::Fill,
                    ..Default::default()
                },
            );
            engine.append(root, col);
            col
        })
    }

    fn edges(engine: &LayoutEngine, nodes: &[NodeId]) -> Vec<(f32, f32)> {
        nodes
            .iter()
            .map(|&n| {
                let c = engine.computed.get(n).unwrap();
                (c.x, c.x + c.w)
            })
            .collect()
    }

    /// Boxes snap to device pixels: each edge rounds from its exact place, so
    /// neighbours share their edge, at any scale.
    #[test]
    fn test_pixel_snapping() {
        let mut engine = LayoutEngine::new();
        let cols = thirds(&mut engine);
        engine.compute_layout(100.0, 10.0, dummy_measure);
        // 33.33 px each: edges at 0, 33, 67, 100.
        assert_eq!(
            edges(&engine, &cols),
            [(0.0, 33.0), (33.0, 67.0), (67.0, 100.0)]
        );

        // At 2x, half pixels: 33.5, 66.5. A change of scale lays out again.
        engine.set_scale_factor(2.0);
        engine.compute_layout(100.0, 10.0, dummy_measure);
        assert_eq!(
            edges(&engine, &cols),
            [(0.0, 33.5), (33.5, 66.5), (66.5, 100.0)]
        );

        // Off: the exact boxes.
        engine.set_pixel_snapping(false);
        engine.compute_layout(100.0, 10.0, dummy_measure);
        let exact = edges(&engine, &cols);
        assert!((exact[0].1 - 100.0 / 3.0).abs() < 1e-4);
        assert!((exact[2].0 - 200.0 / 3.0).abs() < 1e-4);
    }

    /// A box with text only grows when snapped: its text keeps the room it
    /// was measured in, so it never wraps where layout did not.
    #[test]
    fn test_pixel_snapping_keeps_text_room() {
        let mut engine = LayoutEngine::new();
        let root = engine.create_node();
        engine.set_constraints(
            root,
            Constraints {
                width: Size::px(200.0),
                height: Size::px(50.0),
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Start,
                ..Default::default()
            },
        );
        engine.root_attach(root);
        let spacer = engine.create_node();
        engine.set_constraints(
            spacer,
            Constraints {
                width: Size::px(10.4),
                height: Size::px(1.0),
                ..Default::default()
            },
        );
        engine.append(root, spacer);
        let label = engine.create_node();
        engine.set_constraints(label, Constraints::default());
        engine.set_text(label, "label".into(), None);
        engine.append(root, label);

        let measure =
            |_: NodeId, _: &str, _: Option<&dyn std::any::Any>, _: f32, _: f32| TextMetrics {
                width: 36.4,
                height: 14.2,
                baseline_offset: 11.0,
            };
        engine.compute_layout(200.0, 50.0, measure);
        let c = engine.computed.get(label).unwrap();
        // At 10.4 → 10; 36.4 wide, 14.2 tall → 37 and 15, never less.
        assert_eq!((c.x, c.w, c.h), (10.0, 37.0, 15.0));
        // A whole size stays as it is.
        let s = engine.computed.get(spacer).unwrap();
        assert_eq!((s.x, s.w), (0.0, 10.0));
    }

    /// Content that fits its scroll container snaps to the container's size
    /// at a fractional scale: no scrollbar, nothing to scroll.
    #[test]
    fn test_pixel_snapping_keeps_fitting_content_unscrollable() {
        let mut engine = LayoutEngine::new();
        engine.set_scale_factor(1.2);
        let root = engine.create_node();
        engine.set_constraints(
            root,
            Constraints {
                width: Size::px(400.0),
                height: Size::px(200.0),
                align_items: AlignItems::Start,
                ..Default::default()
            },
        );
        engine.root_attach(root);
        let lead = engine.create_node();
        engine.set_constraints(
            lead,
            Constraints {
                width: Size::px(0.1),
                height: Size::px(1.0),
                ..Default::default()
            },
        );
        engine.append(root, lead);
        let scroller = engine.create_node();
        engine.set_constraints(
            scroller,
            Constraints {
                width: Size::px(300.3),
                height: Size::px(100.3),
                overflow: Overflow::Scroll,
                scrollbar_visible: true,
                ..Default::default()
            },
        );
        engine.append(root, scroller);
        let child = engine.create_node();
        engine.set_constraints(
            child,
            Constraints {
                width: Size::percent(1.0),
                height: Size::percent(1.0),
                ..Default::default()
            },
        );
        engine.append(scroller, child);
        engine.compute_layout(400.0, 200.0, dummy_measure);
        engine.build_render_list(Rect {
            x: 0.0,
            y: 0.0,
            w: 400.0,
            h: 200.0,
        });

        let c = *engine.get_computed(scroller).unwrap();
        assert_eq!((c.content_w, c.content_h), (c.w, c.h));
        assert!(!engine.render_list.iter().any(|cmd| matches!(
            cmd.kind,
            RenderCommandKind::ScrollbarH | RenderCommandKind::ScrollbarV
        )));
    }
}
