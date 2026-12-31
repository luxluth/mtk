use super::ink::InkOverflow;
use super::quadtree::Quadtree;
use super::reach::{Reach, ReachState};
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
    /// The nodes that only scrolled since the last layout, with the offset it
    /// placed their content at.
    scrolled: SparseSet<Vector2>,
    pub texts: SparseSet<TextNode>,
    /// See [`LayoutEngine::set_text_width`].
    pub(crate) text_widths: SparseSet<f32>,
    pub grids: SparseSet<GridTemplate>,
    /// See [`LayoutEngine::style_writes`].
    style_writes: SparseSet<u32>,
    /// Each transformed node's own transform (see [`LayoutEngine::set_transform`]).
    pub transforms: SparseSet<NodeTransform>,
    /// World transforms of the nodes the last render list drew transformed:
    /// layout space to screen space, ancestors' transforms included.
    pub world_transforms: SparseSet<Affine>,
    /// What each node paints outside its box (see [`LayoutEngine::set_ink`]).
    pub ink: SparseSet<InkOverflow>,
    /// How far each subtree draws past its root, if `reach_state` says so.
    pub(crate) reaches: SparseSet<Reach>,
    pub(crate) reach_state: ReachState,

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
            scrolled: SparseSet::new(),
            texts: SparseSet::new(),
            text_widths: SparseSet::new(),
            grids: SparseSet::new(),
            style_writes: SparseSet::new(),
            transforms: SparseSet::new(),
            world_transforms: SparseSet::new(),
            ink: SparseSet::new(),
            reaches: SparseSet::new(),
            reach_state: ReachState::Stale,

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
        self.scrolled.remove(node);
        self.texts.remove(node);
        self.text_widths.remove(node);
        self.grids.remove(node);
        self.style_writes.remove(node);
        self.transforms.remove(node);
        self.world_transforms.remove(node);
        self.ink.remove(node);
        self.reaches.remove(node);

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
        self.grow_reach(node);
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
        self.grow_reach(node);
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
                || (avail_w >= cache.metrics.width && avail_w <= cache.avail_w))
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
            if let Some(from) = self.scrolled_from(node, &constraints) {
                if !self.scrolled.has(node) {
                    self.scrolled.insert(node, from);
                }
                self.constraints.insert(node, constraints);
                self.render_list_dirty = true;
                return;
            }
            self.constraints.insert(node, constraints);
            self.style_written(node);
            self.set_dirty(node);
        }
    }

    /// The offset `node` scrolls from, if `next` changes nothing else.
    fn scrolled_from(&self, node: NodeId, next: &Constraints) -> Option<Vector2> {
        let old = self.constraints.get(node)?;
        let from = old.scroll;
        // Negative offsets are percentages, which a layout resolves.
        let known = |v: Vector2| v.x >= 0.0 && v.y >= 0.0;
        if from == next.scroll || !known(from) || !known(next.scroll) {
            return None;
        }
        let mut moved = old.clone();
        moved.scroll = next.scroll;
        (moved == *next).then_some(from)
    }

    /// Whether the next [`Self::compute_layout`] has something to do, the units
    /// aside.
    pub fn needs_layout(&self) -> bool {
        !self.dirties.is_empty() || !self.scrolled.is_empty()
    }

    /// Moves what scrolled, all that a new offset changes. Returns `false` if it
    /// takes a layout instead.
    fn move_scrolled(&mut self) -> bool {
        // Snapped positions move by whole device pixels, to exactly where a
        // layout would put them. Others would drift with the rounding.
        if self.layout_order_dirty || !self.pixel_snapping {
            for i in 0..self.scrolled.len() {
                self.set_dirty(self.scrolled.dense()[i]);
            }
            return false;
        }
        let scale = self.scale_factor;
        let mut shows_past_its_box = false;
        for i in 0..self.scrolled.len() {
            let node = self.scrolled.dense()[i];
            let from = self.scrolled.values()[i];
            let Some(c) = self.constraints.get(node) else {
                continue;
            };
            let to = c.scroll;
            shows_past_its_box |= !c.overflow.clips();
            let dx = self.applied_scroll(from.x) - self.applied_scroll(to.x);
            let dy = self.applied_scroll(from.y) - self.applied_scroll(to.y);
            if dx != 0.0 || dy != 0.0 {
                self.shift_subtree(node, dx, dy, |v| snap_px(v, scale));
            }
        }
        self.scrolled.clear();
        if shows_past_its_box {
            self.reach_state = ReachState::Wanted;
        }
        self.render_list_dirty = true;
        true
    }

    /// How many times the look of `node` was written: its constraints, its
    /// text's style, or what its owner reports with [`Self::style_written`].
    /// While it stays the same, a style applied to the node still holds.
    pub fn style_writes(&self, node: NodeId) -> u32 {
        self.style_writes.get(node).copied().unwrap_or(0)
    }

    /// Counts a write to the look of `node` that the engine does not see.
    pub fn style_written(&mut self, node: NodeId) {
        // A view may have no node yet.
        if !self.is_valid(node) {
            return;
        }
        match self.style_writes.get_mut(node) {
            Some(writes) => *writes = writes.wrapping_add(1),
            None => self.style_writes.insert(node, 1),
        }
    }

    pub fn get_constraints(&self, node: NodeId) -> Option<&Constraints> {
        self.constraints.get(node)
    }

    pub fn get_constraints_mut(&mut self, node: NodeId) -> Option<&mut Constraints> {
        self.style_written(node);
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
            self.style_written(node);
            self.set_dirty(node);
        }
    }

    pub fn get_grid(&self, node: NodeId) -> Option<&GridTemplate> {
        self.grids.get(node)
    }

    pub fn unset_grid(&mut self, node: NodeId) {
        if self.is_valid(node) {
            self.grids.remove(node);
            self.style_written(node);
            self.set_dirty(node);
        }
    }

    pub fn set_text(
        &mut self,
        node: NodeId,
        text: String,
        userdata: Option<Box<dyn std::any::Any>>,
    ) {
        self.set_shared_text(node, text.into(), userdata);
    }

    /// [`set_text`](Self::set_text) with a text that others hold too.
    pub fn set_shared_text(
        &mut self,
        node: NodeId,
        text: std::sync::Arc<String>,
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
            self.style_written(node);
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
            self.style_written(node);
        }
    }

    /// Makes the text of `node` count as `width` logical pixels wide when the
    /// node is sized from it, however wide it is: for a field that scrolls
    /// through its text. `None` goes back to the text's own width.
    pub fn set_text_width(&mut self, node: NodeId, width: Option<f32>) {
        if !self.is_valid(node) || self.text_widths.get(node).copied() == width {
            return;
        }
        match width {
            Some(width) => {
                self.text_widths.insert(node, width);
            }
            None => {
                self.text_widths.remove(node);
            }
        }
        self.set_dirty(node);
    }

    /// See [`LayoutEngine::set_text_width`].
    pub fn text_width(&self, node: NodeId) -> Option<f32> {
        self.text_widths.get(node).copied()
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
        self.style_written(node);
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

    fn shift_subtree(&mut self, node: NodeId, dx: f32, dy: f32, place: impl Fn(f32) -> f32 + Copy) {
        let mut curr = self.first_child(node);
        while let Some(child) = curr {
            if let Some(comp) = self.computed.get_mut(child) {
                comp.x = place(comp.x + dx);
                comp.y = place(comp.y + dy);
            }
            self.shift_subtree(child, dx, dy, place);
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

    /// Lays the tree out again if anything calls for it, and returns whether it
    /// did.
    pub fn compute_layout<F>(
        &mut self,
        viewport_width: f32,
        viewport_height: f32,
        mut measure_text: F,
    ) -> bool
    where
        F: FnMut(NodeId, &str, Option<&dyn std::any::Any>, f32, f32) -> TextMetrics,
    {
        if self.root.is_none() {
            return false;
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
            if self.scrolled.is_empty() {
                return false;
            }
            if self.move_scrolled() {
                return true;
            }
        }
        // A layout places everything from the offsets of now.
        self.scrolled.clear();

        // Nodes marked dirty since the last layout come first in `dirties`: pass 1
        // appends their descendants and `Fit` ancestors after them.
        let changed = self.dirties.len();
        let tree_changed = self.layout_order_dirty || self.layout_order.is_empty();
        self.ensure_layout_order();
        if self.layout_order.is_empty() {
            return false;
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
        self.reach_state = ReachState::Stale;
        self.dirties.clear();
        self.render_list_dirty = true;
        true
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
                // The far padding is added below, for texts and children alike.
                max_w = text_metrics.width + off_w - comp.padding.right;
                max_h = text_metrics.height + off_h - comp.padding.bottom;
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
                self.shift_subtree(node, dx, dy, |v| v);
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
            && c.overflow.clips()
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
                let text_clip = if cons.is_some_and(|c| c.overflow.clips()) {
                    new_clip
                } else {
                    current_clip
                };
                let text_has_clip = if cons.is_some_and(|c| c.overflow.clips()) {
                    new_has_clip
                } else {
                    has_clip
                };
                let text_clip_node = if cons.is_some_and(|c| c.overflow.clips()) {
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

        // World transforms are kept for transformed subtrees, drawn or not.
        let may_skip = self.reach_state == ReachState::Known && new_has_clip && world.is_identity();
        let mut curr = self.first_child(node);
        while let Some(child) = curr {
            if may_skip
                && let Some(reach) = self.reaches.get(child)
                && let Some(c) = self.computed.get(child)
                && reach.is_outside(c, &new_clip)
            {
                curr = self.next_sibling(child);
                continue;
            }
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
        self.ready_reaches();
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
    ///
    /// Clips count as the boxes around them. To leave out what their exact shapes
    /// hide, pass [`Self::pick_among`] only some of [`Self::nodes_at`].
    pub fn pick(&mut self, x: f32, y: f32) -> &[NodeId] {
        self.nodes_at(x, y);
        let nodes = std::mem::take(&mut self.pick_list);
        self.pick_among(nodes)
    }

    /// Every node whose box holds `(x, y)`, topmost first, whether or not it
    /// accepts the pointer or something covers it.
    pub fn nodes_at(&mut self, x: f32, y: f32) -> &[NodeId] {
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
        self.pick_list = list;
        &self.pick_list
    }

    /// What [`Self::pick`] returns, out of the `nodes` that [`Self::nodes_at`]
    /// found.
    pub fn pick_among(&mut self, nodes: Vec<NodeId>) -> &[NodeId] {
        let mut list = nodes;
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
mod tests;
