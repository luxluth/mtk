use crate::sparse_set::NodeId;
use crate::types::{Rect, RenderCommand, RenderCommandKind};

const MAX_DEPTH: usize = 6;
const MAX_ITEMS_PER_NODE: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct QuadItem {
    pub bounds: Rect,
    pub node: NodeId,
    pub render_order: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct QuadNode {
    pub bounds: Rect,
    pub first_child: u32,
    pub item_start: u32,
    pub item_count: u32,
}

#[derive(Default, Debug)]
pub struct Quadtree {
    nodes: Vec<QuadNode>,
    items: Vec<QuadItem>,
    scratch_items: Vec<QuadItem>,
    query_scratch: Vec<QuadItem>,
}

#[inline]
fn classify(b: &Rect, mid_x: f32, mid_y: f32) -> usize {
    if b.x + b.w < mid_x && b.y + b.h < mid_y {
        1 // NW
    } else if b.x > mid_x && b.y + b.h < mid_y {
        2 // NE
    } else if b.x + b.w < mid_x && b.y > mid_y {
        3 // SW
    } else if b.x > mid_x && b.y > mid_y {
        4 // SE
    } else {
        0 // Cross / touches boundary
    }
}

impl Quadtree {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.nodes.clear();
        self.items.clear();
        self.scratch_items.clear();
        self.query_scratch.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    pub fn item_count(&self) -> usize {
        self.items.len()
    }

    pub fn build(&mut self, viewport: Rect, render_list: &[RenderCommand]) {
        self.clear();

        if render_list.is_empty() {
            return;
        }

        let mut min_x = viewport.x;
        let mut min_y = viewport.y;
        let mut max_x = viewport.x + viewport.w;
        let mut max_y = viewport.y + viewport.h;

        for (order, cmd) in render_list.iter().enumerate() {
            // A scrollbar is drawn after its container's children with the
            // container's bounds: picking it would put the container above
            // everything inside it. The container is picked through its own
            // box; scrollbar hits are worked out from its geometry.
            if matches!(
                cmd.kind,
                RenderCommandKind::ScrollbarV | RenderCommandKind::ScrollbarH
            ) {
                continue;
            }
            // Screen-space box: a transformed node is indexed by the box
            // around it; `LayoutEngine::pick` tests its exact shape.
            let shown = cmd.transform.bounds(Rect {
                x: cmd.computed.x,
                y: cmd.computed.y,
                w: cmd.computed.w,
                h: cmd.computed.h,
            });
            let (bx, by, bw, bh) = if cmd.has_clip {
                let x1 = shown.x.max(cmd.clip.x);
                let y1 = shown.y.max(cmd.clip.y);
                let x2 = (shown.x + shown.w).min(cmd.clip.x + cmd.clip.w);
                let y2 = (shown.y + shown.h).min(cmd.clip.y + cmd.clip.h);
                if x2 < x1 || y2 < y1 {
                    continue;
                }
                (x1, y1, x2 - x1, y2 - y1)
            } else {
                if shown.w < 0.0 || shown.h < 0.0 {
                    continue;
                }
                (shown.x, shown.y, shown.w, shown.h)
            };

            min_x = min_x.min(bx);
            min_y = min_y.min(by);
            max_x = max_x.max(bx + bw);
            max_y = max_y.max(by + bh);

            self.items.push(QuadItem {
                bounds: Rect {
                    x: bx,
                    y: by,
                    w: bw,
                    h: bh,
                },
                node: cmd.node,
                render_order: order as u32,
            });
        }

        if self.items.is_empty() {
            return;
        }

        let root_bounds = Rect {
            x: min_x,
            y: min_y,
            w: (max_x - min_x).max(1.0),
            h: (max_y - min_y).max(1.0),
        };

        self.scratch_items.resize(
            self.items.len(),
            QuadItem {
                bounds: Rect::default(),
                node: NodeId::INVALID,
                render_order: 0,
            },
        );

        self.nodes.push(QuadNode {
            bounds: root_bounds,
            first_child: u32::MAX,
            item_start: 0,
            item_count: 0,
        });

        let total_items = self.items.len();
        self.subdivide(0, 0, total_items, 0);
    }

    fn subdivide(&mut self, node_idx: usize, start: usize, len: usize, depth: usize) {
        let node_bounds = self.nodes[node_idx].bounds;
        let can_subdivide = len > MAX_ITEMS_PER_NODE
            && depth < MAX_DEPTH
            && node_bounds.w > 1.0
            && node_bounds.h > 1.0;

        if !can_subdivide {
            self.nodes[node_idx].item_start = start as u32;
            self.nodes[node_idx].item_count = len as u32;
            self.nodes[node_idx].first_child = u32::MAX;
            return;
        }

        let mid_x = node_bounds.x + node_bounds.w * 0.5;
        let mid_y = node_bounds.y + node_bounds.h * 0.5;

        let mut counts = [0usize; 5];
        for i in 0..len {
            let cat = classify(&self.items[start + i].bounds, mid_x, mid_y);
            counts[cat] += 1;
        }

        // If all items cross or boundary-touch the midpoint, keep as leaf
        if counts[0] == len {
            self.nodes[node_idx].item_start = start as u32;
            self.nodes[node_idx].item_count = len as u32;
            self.nodes[node_idx].first_child = u32::MAX;
            return;
        }

        let mut offsets = [0usize; 5];
        offsets[0] = start;
        offsets[1] = offsets[0] + counts[0];
        offsets[2] = offsets[1] + counts[1];
        offsets[3] = offsets[2] + counts[2];
        offsets[4] = offsets[3] + counts[3];

        let base_offsets = offsets;

        for i in 0..len {
            let item = self.items[start + i];
            let cat = classify(&item.bounds, mid_x, mid_y);
            self.scratch_items[offsets[cat]] = item;
            offsets[cat] += 1;
        }

        self.items[start..start + len].copy_from_slice(&self.scratch_items[start..start + len]);

        let first_child = self.nodes.len() as u32;
        self.nodes[node_idx].item_start = start as u32;
        self.nodes[node_idx].item_count = counts[0] as u32;
        self.nodes[node_idx].first_child = first_child;

        let half_w = node_bounds.w * 0.5;
        let half_h = node_bounds.h * 0.5;

        // NW (first_child + 0)
        self.nodes.push(QuadNode {
            bounds: Rect {
                x: node_bounds.x,
                y: node_bounds.y,
                w: half_w,
                h: half_h,
            },
            first_child: u32::MAX,
            item_start: base_offsets[1] as u32,
            item_count: counts[1] as u32,
        });

        // NE (first_child + 1)
        self.nodes.push(QuadNode {
            bounds: Rect {
                x: mid_x,
                y: node_bounds.y,
                w: half_w,
                h: half_h,
            },
            first_child: u32::MAX,
            item_start: base_offsets[2] as u32,
            item_count: counts[2] as u32,
        });

        // SW (first_child + 2)
        self.nodes.push(QuadNode {
            bounds: Rect {
                x: node_bounds.x,
                y: mid_y,
                w: half_w,
                h: half_h,
            },
            first_child: u32::MAX,
            item_start: base_offsets[3] as u32,
            item_count: counts[3] as u32,
        });

        // SE (first_child + 3)
        self.nodes.push(QuadNode {
            bounds: Rect {
                x: mid_x,
                y: mid_y,
                w: half_w,
                h: half_h,
            },
            first_child: u32::MAX,
            item_start: base_offsets[4] as u32,
            item_count: counts[4] as u32,
        });

        if counts[1] > 0 {
            self.subdivide(first_child as usize, base_offsets[1], counts[1], depth + 1);
        }
        if counts[2] > 0 {
            self.subdivide(
                first_child as usize + 1,
                base_offsets[2],
                counts[2],
                depth + 1,
            );
        }
        if counts[3] > 0 {
            self.subdivide(
                first_child as usize + 2,
                base_offsets[3],
                counts[3],
                depth + 1,
            );
        }
        if counts[4] > 0 {
            self.subdivide(
                first_child as usize + 3,
                base_offsets[4],
                counts[4],
                depth + 1,
            );
        }
    }

    pub fn query_point(&mut self, x: f32, y: f32, out: &mut Vec<NodeId>) {
        out.clear();
        self.query_scratch.clear();

        if self.nodes.is_empty() {
            return;
        }

        if !self.nodes[0].bounds.contains(x, y) {
            return;
        }

        let mut curr_idx = 0;

        loop {
            let node = self.nodes[curr_idx];

            let start = node.item_start as usize;
            let count = node.item_count as usize;
            for i in 0..count {
                let item = self.items[start + i];
                if item.bounds.contains(x, y) {
                    self.query_scratch.push(item);
                }
            }

            if node.first_child == u32::MAX {
                break;
            }

            let mid_x = node.bounds.x + node.bounds.w * 0.5;
            let mid_y = node.bounds.y + node.bounds.h * 0.5;

            let in_left = x < mid_x;
            let in_right = x > mid_x;
            let in_top = y < mid_y;
            let in_bottom = y > mid_y;

            let child_offset = if in_left && in_top {
                0 // NW
            } else if in_right && in_top {
                1 // NE
            } else if in_left && in_bottom {
                2 // SW
            } else if in_right && in_bottom {
                3 // SE
            } else {
                // Point is on boundary line; child items were strictly filtered
                break;
            };

            curr_idx = (node.first_child + child_offset) as usize;
        }

        if self.query_scratch.is_empty() {
            return;
        }

        // Descending order by render_order (topmost first)
        self.query_scratch
            .sort_unstable_by_key(|b| std::cmp::Reverse(b.render_order));

        let mut last_node = None;
        for item in &self.query_scratch {
            if Some(item.node) == last_node {
                continue;
            }
            last_node = Some(item.node);
            out.push(item.node);
        }
    }
}

#[cfg(test)]
mod tests;
