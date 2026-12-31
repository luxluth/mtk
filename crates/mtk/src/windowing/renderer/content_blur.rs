//! Content blurs ([`Style::blur`](crate::Style::blur)), as CSS's
//! `filter: blur()`: a node and everything it holds are drawn into an
//! offscreen texture, blurred there, and laid over the page in their place.
//! So are, but for the blur, the faded nodes whose content would show through
//! itself (see [`super::opacity_groups`]).
//!
//! Each of these nodes makes a *group*: the render commands of its subtree,
//! minus those of blurred descendants, which are groups of their own drawn
//! into it as one already blurred texture. A group takes the place of its
//! first command in its parent's list, so, like a CSS filter, it is a
//! stacking context: its z-indices order its content only.
//!
//! A frame draws the groups innermost first. Each one is drawn into a
//! window-sized scratch texture, blurred along x into its slot's `tmp`
//! texture and along y into its `out` texture, both sized to the group's
//! bounds; `out` is what the page draws.

use super::pipelines::ImmediateData;
use super::visibility::is_group_root;
use crate::Node;
use crate::render::{RenderCommand, RenderCommandKind};
use crate::style::Rect;
use bytemuck::{Pod, Zeroable};
use std::collections::HashMap;

/// An entry of a draw list: a render command, by its index in the render
/// list, or a blurred group, by its index in [`BlurPlan::groups`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Item {
    Cmd(usize),
    Group(usize),
}

/// One blurred node and what it draws.
#[derive(Debug)]
pub(crate) struct GroupPlan {
    /// The blurred node.
    pub root: Node,
    /// Its commands and nested groups, in drawing order.
    pub items: Vec<Item>,
    /// Physical screen position of `root`'s top-left box corner `(ox, oy)`.
    pub origin_phys: [f32; 2],
    /// Linear 2x2 part `[a, b, c, d]` of `root`'s world transform.
    pub linear_transform: [f32; 4],
    /// Physical pixels clipped off `[left, top, right, bottom]` of the
    /// group's unclipped blurred box by the window or clip reach; all zero
    /// while the group sits wholly inside its unclipped reach.
    pub truncation: [u32; 4],
    /// Where the blurred result lands, in physical pixels (x, y, w, h),
    /// within the window. Empty when it shows nowhere.
    pub bounds: [u32; 4],
    /// The Gaussian's standard deviation, in physical pixels.
    pub sigma: f32,
    /// Opacity of this group relative to its enclosing blur group (or root),
    /// applied when compositing `out` so ancestor/root fades hit the cache.
    pub composite_opacity: f32,
    /// The blurred result is computed at 1/`downscale` of the resolution
    /// on each axis (a power of two), and scaled back up when drawn: a
    /// blur this wide has no detail it would lose.
    pub downscale: u32,
    /// The clip the group is shown through (its root's), in physical
    /// pixels, for the scissor.
    pub clip: Option<Rect>,
    /// The clipping node the group's root is clipped by: its commands are
    /// drawn into the group unclipped by it, so the blur spreads past it as
    /// it would in CSS, and the clip applies to the blurred result.
    pub unclip: Option<Node>,
}

impl GroupPlan {
    pub fn is_visible(&self) -> bool {
        self.bounds[2] > 0 && self.bounds[3] > 0
    }
}

/// How a frame is drawn when some node is blurred.
#[derive(Debug)]
pub(crate) struct BlurPlan {
    /// Every group, a parent before its children: drawn in reverse.
    pub groups: Vec<GroupPlan>,
    /// What the page draws: the commands in no group, and the outermost
    /// groups.
    pub top: Vec<Item>,
}

/// A group under construction: its bounds before the blur, in logical
/// pixels, and the command its clip comes from.
struct Pending {
    bounds: Option<Rect>,
    clip_from: usize,
}

pub(super) fn union(a: Option<Rect>, b: Rect) -> Option<Rect> {
    Some(match a {
        None => b,
        Some(a) => {
            let x0 = a.x.min(b.x);
            let y0 = a.y.min(b.y);
            let x1 = (a.x + a.w).max(b.x + b.w);
            let y1 = (a.y + a.h).max(b.y + b.h);
            Rect {
                x: x0,
                y: y0,
                w: x1 - x0,
                h: y1 - y0,
            }
        }
    })
}

pub(super) fn grow(r: Rect, by: f32) -> Rect {
    Rect {
        x: r.x - by,
        y: r.y - by,
        w: r.w + 2.0 * by,
        h: r.h + 2.0 * by,
    }
}

pub(super) fn intersect(a: Rect, b: Rect) -> Rect {
    let x0 = a.x.max(b.x);
    let y0 = a.y.max(b.y);
    let x1 = (a.x + a.w).min(b.x + b.w);
    let y1 = (a.y + a.h).min(b.y + b.h);
    Rect {
        x: x0,
        y: y0,
        w: (x1 - x0).max(0.0),
        h: (y1 - y0).max(0.0),
    }
}

/// Sigma, in pixels of the reduced resolution, a blur keeps at least: a
/// blur scaled up by bilinear filtering from fewer pixels than this would
/// show their grid.
const MIN_REDUCED_SIGMA: f32 = 1.5;

/// Quantizes `sigma` in physical pixels so easing tail frames reuse cached blurs
/// while preserving standard integer and half-integer radii.
pub(crate) fn quantize_sigma(sigma: f32) -> f32 {
    if sigma <= 0.0 {
        0.0
    } else if sigma < 0.25 {
        (sigma * 16.0).round() / 16.0
    } else if sigma < 4.0 {
        (sigma * 4.0).round() * 0.25
    } else {
        (sigma * 2.0).round() * 0.5
    }
}

/// The power of two (up to 16) a blur of `sigma` physical pixels is
/// computed at a fraction of: its sigma stays at least
/// [`MIN_REDUCED_SIGMA`] there.
pub(crate) fn downscale_for(sigma: f32) -> u32 {
    let mut k = 1;
    while k < 16 && sigma / (2 * k) as f32 >= MIN_REDUCED_SIGMA {
        k *= 2;
    }
    k
}

/// The node's blur radius in logical pixels, 0 for none.
fn blur_of(context: &crate::Context, node: Node) -> f32 {
    context.effects.get(&node).map_or(0.0, |e| e.blur)
}

/// Where `cmd` paints on the screen, its shadows included and `margin` around
/// its box, in logical pixels.
pub(super) fn painted_rect(
    context: &crate::Context,
    cmd: &RenderCommand<'_>,
    units: &crate::style::UnitContext,
    margin: f32,
) -> Rect {
    let c = cmd.computed();
    let [l, t, r, b] = context
        .layout
        .ink
        .get(cmd.node().0)
        .map(|ink| ink.shadow_outsets(c.w, c.h, units))
        .unwrap_or([0.0; 4]);
    cmd.transform().bounds(Rect {
        x: c.x - l - margin,
        y: c.y - t - margin,
        w: c.w + l + r + 2.0 * margin,
        h: c.h + t + b + 2.0 * margin,
    })
}

/// Sorts the render list into groups, or returns `None` when no node makes
/// one.
pub(crate) fn plan(
    context: &crate::Context,
    cmds: &[RenderCommand<'_>],
    screen_w: u32,
    screen_h: u32,
) -> Option<BlurPlan> {
    if context.opacity_groups.is_empty() && !context.effects.values().any(|e| e.blur > 0.0) {
        return None;
    }
    let scale = context.scale_factor.max(0.1);
    let units = context.units();

    // The innermost group root at or above each node, memoized.
    let mut owners: HashMap<Node, Option<Node>> = HashMap::new();
    let mut owner_of = |node: Node| -> Option<Node> {
        let mut path = Vec::new();
        let mut cur = Some(node);
        let mut found = None;
        while let Some(n) = cur {
            if let Some(o) = owners.get(&n) {
                found = *o;
                break;
            }
            if is_group_root(context, n) && !super::visibility::is_node_invisible(context, n) {
                found = Some(n);
                break;
            }
            path.push(n);
            cur = n.parent(context);
        }
        for n in path {
            owners.insert(n, found);
        }
        found
    };

    let mut groups: Vec<GroupPlan> = Vec::new();
    let mut pending: Vec<Pending> = Vec::new();
    let mut index_of: HashMap<Node, usize> = HashMap::new();
    let mut top = Vec::new();

    for (i, cmd) in cmds.iter().enumerate() {
        let Some(owner) = owner_of(cmd.node()) else {
            top.push(Item::Cmd(i));
            continue;
        };

        // The group of `owner`, made (with those around it) if it is new.
        let g = match index_of.get(&owner) {
            Some(&g) => g,
            None => {
                // The chain of groups from `owner` outwards that do not exist
                // yet, made outermost first, each placed in its parent here.
                let mut chain = vec![owner];
                let mut parent = owner.parent(context).and_then(&mut owner_of);
                while let Some(p) = parent {
                    if index_of.contains_key(&p) {
                        break;
                    }
                    chain.push(p);
                    parent = p.parent(context).and_then(&mut owner_of);
                }
                for &root in chain.iter().rev() {
                    let g = groups.len();
                    let parent_blur_root = root.parent(context).and_then(&mut owner_of);
                    let item = Item::Group(g);
                    match parent_blur_root {
                        Some(p) => groups[index_of[&p]].items.push(item),
                        None => top.push(item),
                    }
                    let mut composite_opacity = 1.0f32;
                    let mut cur = Some(root);
                    while let Some(n) = cur {
                        if Some(n) == parent_blur_root {
                            break;
                        }
                        if let Some(eff) = context.effects.get(&n) {
                            composite_opacity *= eff.opacity;
                        }
                        cur = n.parent(context);
                    }
                    let world = context.layout.world_transform(root.0);
                    let root_box = context
                        .layout
                        .get_computed(root.0)
                        .copied()
                        .unwrap_or_default();
                    let (ox, oy) = world.apply(root_box.x, root_box.y);
                    let det = (world.a * world.d - world.b * world.c).abs();
                    let sigma = quantize_sigma(blur_of(context, root) * scale * det.sqrt());
                    groups.push(GroupPlan {
                        root,
                        items: Vec::new(),
                        origin_phys: [ox * scale, oy * scale],
                        linear_transform: [world.a, world.b, world.c, world.d],
                        truncation: [0; 4],
                        bounds: [0; 4],
                        sigma,
                        composite_opacity,
                        downscale: downscale_for(sigma),
                        clip: None,
                        unclip: None,
                    });
                    pending.push(Pending {
                        bounds: None,
                        clip_from: i,
                    });
                    index_of.insert(root, g);
                }
                index_of[&owner]
            }
        };

        groups[g].items.push(Item::Cmd(i));
        // The root's own box decides the clip the group shows through.
        if cmd.node() == owner && cmd.kind() == RenderCommandKind::DrawQuad {
            pending[g].clip_from = i;
        }

        // A pixel around for anti-aliased edges and text past its box.
        let mut painted = painted_rect(context, cmd, &units, 1.0);
        // Not to the window's clip, that of no node: `truncation` needs to know
        // of what lies past it.
        if groups[g].sigma == 0.0 && cmd.has_clip() && cmd.clip_node().is_some() {
            painted = intersect(painted, cmd.clip());
            if painted.w <= 0.0 || painted.h <= 0.0 {
                continue;
            }
        }
        pending[g].bounds = union(pending[g].bounds, painted);
    }

    // Bounds, innermost first: a group holds its nested groups' blurred
    // bounds.
    let screen = Rect {
        x: 0.0,
        y: 0.0,
        w: screen_w as f32,
        h: screen_h as f32,
    };
    let mut blurred: Vec<Option<Rect>> = vec![None; groups.len()];
    for g in (0..groups.len()).rev() {
        let mut logical = pending[g].bounds;
        for item in &groups[g].items {
            if let Item::Group(c) = *item
                && let Some(b) = blurred[c]
            {
                logical = union(logical, b);
            }
        }
        let Some(logical) = logical else {
            continue;
        };
        let sigma = groups[g].sigma;
        // Past 3 sigma the Gaussian is invisible.
        let reach = (3.0 * sigma).ceil() + 1.0;
        let mut physical = grow(
            Rect {
                x: logical.x * scale,
                y: logical.y * scale,
                w: logical.w * scale,
                h: logical.h * scale,
            },
            reach,
        );
        blurred[g] = Some(Rect {
            x: physical.x / scale,
            y: physical.y / scale,
            w: physical.w / scale,
            h: physical.h / scale,
        });

        let unclipped = physical;
        let ux0 = unclipped.x.floor();
        let uy0 = unclipped.y.floor();
        let ux1 = (unclipped.x + unclipped.w).ceil();
        let uy1 = (unclipped.y + unclipped.h).ceil();

        // Without a blur nothing spreads past a clip: each command keeps its
        // own, and the group needs none.
        let from = &cmds[pending[g].clip_from];
        if sigma > 0.0 && from.has_clip() {
            let c = from.clip();
            let clip = Rect {
                x: c.x * scale,
                y: c.y * scale,
                w: c.w * scale,
                h: c.h * scale,
            };
            // Content past the clip still blurs into it, from as far as the
            // blur reaches.
            physical = intersect(physical, grow(clip, reach));
            let group = &mut groups[g];
            group.clip = Some(clip);
            group.unclip = from.clip_node();
        }
        let physical = intersect(physical, screen);
        let x0 = physical.x.floor().max(0.0) as u32;
        let y0 = physical.y.floor().max(0.0) as u32;
        let x1 = (physical.x + physical.w).ceil().min(screen.w) as u32;
        let y1 = (physical.y + physical.h).ceil().min(screen.h) as u32;
        let w = x1.saturating_sub(x0);
        let h = y1.saturating_sub(y0);
        groups[g].bounds = [x0, y0, w, h];
        if w > 0 && h > 0 {
            let tl = (x0 as i32 - ux0 as i32).max(0) as u32;
            let tt = (y0 as i32 - uy0 as i32).max(0) as u32;
            let tr = (ux1 as i32 - x1 as i32).max(0) as u32;
            let tb = (uy1 as i32 - y1 as i32).max(0) as u32;
            groups[g].truncation = [tl, tt, tr, tb];
        }
    }

    Some(BlurPlan { groups, top })
}

/// What the page draws for a blurred group: its `out` texture over its
/// bounds, through its root's clip.
pub(crate) fn composite_immediate(
    group: &GroupPlan,
    slot: &Slot,
    screen_w: u32,
    screen_h: u32,
    clip_shapes: f32,
) -> ImmediateData {
    let [x, y] = slot.draw_pos;
    let [_, _, cw, ch] = slot.captured_bounds;
    let (w, h) = (cw as f32, ch as f32);
    ImmediateData {
        pos: [x, y],
        screen_size: [screen_w as f32, screen_h as f32],
        quad_size: [w, h],
        alpha: group.composite_opacity,
        // Drawn with source-over onto a transparent texture: premultiplied.
        premultiplied: 1.0,
        border_radii: [0.0; 4],
        border_color: [0.0; 4],
        shadow_color: [0.0; 4],
        border_widths: [0.0; 4],
        shadow_offset: [0.0; 2],
        shadow_blur: 0.0,
        shadow_spread: 0.0,
        shadow_inset: 0.0,
        // The slot's texture may be larger than the group, and is reduced
        // by `downscale`: the box maps to its top-left `w` × `h` texels,
        // scaled up.
        image_rect: {
            let k = group.downscale as f32;
            [
                0.0,
                0.0,
                slot.out().width as f32 * k,
                slot.out().height as f32 * k,
            ]
        },
        transform: [1.0, 0.0, 0.0, 1.0],
        translate: [0.0; 2],
        clip_shapes,
    }
}

/// The parameters of one blur pass (see `shaders/gaussian.wgsl`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub(super) struct BlurParams {
    pub src_origin: [f32; 2],
    pub src_scale: [f32; 2],
    pub src_size: [f32; 2],
    pub dir: [f32; 2],
    pub src_valid: [f32; 4],
    pub sigma: f32,
    /// 1 when what lies past `src_valid` does not count, 0 when it is
    /// transparent.
    pub within: f32,
    pub _pad: [f32; 2],
}

const _: () = assert!(std::mem::size_of::<BlurParams>() == 64);

impl GroupPlan {
    /// The size of the blur along x: reduced across x only (`w` / k × h).
    fn tmp_size(&self) -> (u32, u32) {
        let [_, _, w, h] = self.bounds;
        (w.div_ceil(self.downscale), h)
    }

    /// The size of the result: reduced on both axes.
    fn out_size(&self) -> (u32, u32) {
        let [_, _, w, h] = self.bounds;
        (w.div_ceil(self.downscale), h.div_ceil(self.downscale))
    }
}

/// A texture a pass draws into and the next one reads from.
pub(crate) struct Target {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    /// Binds it as a source, for the blur and for the texture pipeline.
    pub bind_group: wgpu::BindGroup,
    pub width: u32,
    pub height: u32,
}

impl Target {
    fn new(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        format: wgpu::TextureFormat,
        width: u32,
        height: u32,
        label: &str,
    ) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ],
        });
        Self {
            texture,
            view,
            bind_group,
            width,
            height,
        }
    }

    /// A target of at least `w` × `h`, this one if it is large enough.
    /// Returns `true` when the texture had to be allocated or grown.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn ensure(
        current: &mut Option<Self>,
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        format: wgpu::TextureFormat,
        w: u32,
        h: u32,
        exact: bool,
        label: &str,
    ) -> bool {
        let fits = current.as_ref().is_some_and(|t| {
            if exact {
                t.width == w && t.height == h
            } else {
                t.width >= w && t.height >= h
            }
        });
        if fits {
            return false;
        }
        // Rounded up, so a group that grows a little keeps its textures.
        let (w, h) = if exact {
            (w, h)
        } else {
            let round = |v: u32, old: u32| v.max(old).next_multiple_of(128);
            let (ow, oh) = current.as_ref().map_or((0, 0), |t| (t.width, t.height));
            (round(w, ow), round(h, oh))
        };
        if let Some(old) = current.take() {
            old.texture.destroy();
        }
        *current = Some(Self::new(
            device,
            layout,
            sampler,
            format,
            w.max(1),
            h.max(1),
            label,
        ));
        true
    }
}

/// The textures of one group: after the blur along x, for a blurred one, and
/// the result. They exist once the slot is prepared.
pub(crate) struct Slot {
    /// Blurred root node currently owning this slot's cached `out` texture.
    pub owner: Option<Node>,
    /// Local-space content hash of the last blurred frame stored in `out`; `None` when dirty.
    pub signature: Option<u64>,
    /// Hash computed for the current frame when `dirty` is `true`.
    pub pending_sig: u64,
    /// Whether this slot must be redrawn and blurred on the current frame.
    pub dirty: bool,
    /// Physical `origin_phys` of the group when `out` was last blurred.
    pub captured_origin: [f32; 2],
    /// Physical `[x, y, w, h]` bounds captured into `out` when last blurred.
    pub captured_bounds: [u32; 4],
    /// Physical screen `[x, y]` where `out` should be composited this frame.
    pub draw_pos: [f32; 2],
    tmp: Option<Target>,
    out: Option<Target>,
    /// How many plans in a row had no use for this slot.
    idle: u32,
}

impl Slot {
    fn tmp(&self) -> &Target {
        self.tmp.as_ref().expect("prepared slot")
    }

    pub fn out(&self) -> &Target {
        self.out.as_ref().expect("prepared slot")
    }
}

/// The pipeline and textures of content blurs.
pub(crate) struct ContentBlur {
    pipeline: wgpu::RenderPipeline,
    format: wgpu::TextureFormat,
    /// Window-sized: each group is drawn here before it is blurred.
    scratch: Option<Target>,
    scratch_needs_clear: bool,
    /// Pool of reusable blur targets keyed by group root node across frames.
    pub slots: Vec<Slot>,
    /// Maps each group index `g` in the current `BlurPlan` to its index in `slots`.
    pub group_slots: Vec<usize>,
}

impl ContentBlur {
    pub fn new(
        device: &wgpu::Device,
        texture_layout: &wgpu::BindGroupLayout,
        format: wgpu::TextureFormat,
    ) -> Self {
        let shader = device.create_shader_module(wgpu::include_wgsl!("shaders/gaussian.wgsl"));
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Content Blur Pipeline Layout"),
            bind_group_layouts: &[Some(texture_layout)],
            immediate_size: std::mem::size_of::<BlurParams>() as u32,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Content Blur Pipeline"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        Self {
            pipeline,
            format,
            scratch: None,
            scratch_needs_clear: true,
            slots: Vec::new(),
            group_slots: Vec::new(),
        }
    }

    /// Returns `(slot_index, &Slot)` assigned to group `g` in the prepared plan.
    pub fn group_slot(&self, g: usize) -> Option<(usize, &Slot)> {
        let &slot_idx = self.group_slots.get(g)?;
        Some((slot_idx, self.slots.get(slot_idx)?))
    }

    /// Returns `true` if group `g` needs to be drawn and blurred this frame.
    pub fn is_group_dirty(&self, g: usize) -> bool {
        self.group_slots
            .get(g)
            .and_then(|&idx| self.slots.get(idx))
            .is_some_and(|s| s.dirty)
    }

    /// Makes the scratch texture window-sized and assigns each group a persistent
    /// slot keyed by `group.root`, preserving cached `out` textures for clean groups.
    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        texture_layout: &wgpu::BindGroupLayout,
        sampler: &wgpu::Sampler,
        screen_w: u32,
        screen_h: u32,
        groups: &[GroupPlan],
    ) {
        if Target::ensure(
            &mut self.scratch,
            device,
            texture_layout,
            sampler,
            self.format,
            screen_w.max(1),
            screen_h.max(1),
            true,
            "Content Blur Scratch",
        ) {
            self.scratch_needs_clear = true;
        }

        self.release_unused(groups);

        self.group_slots.clear();
        self.group_slots.reserve(groups.len());
        let format = self.format;

        for group in groups {
            let slot_idx =
                if let Some(idx) = self.slots.iter().position(|s| s.owner == Some(group.root)) {
                    idx
                } else if let Some(idx) = self.free_slot(group) {
                    self.slots[idx].owner = Some(group.root);
                    self.slots[idx].signature = None;
                    self.slots[idx].dirty = true;
                    idx
                } else {
                    let idx = self.slots.len();
                    self.slots.push(Slot {
                        owner: Some(group.root),
                        signature: None,
                        pending_sig: 0,
                        dirty: true,
                        captured_origin: [0.0; 2],
                        captured_bounds: [0; 4],
                        draw_pos: [0.0; 2],
                        tmp: None,
                        out: None,
                        idle: 0,
                    });
                    idx
                };

            let slot = &mut self.slots[slot_idx];
            slot.draw_pos = [group.bounds[0] as f32, group.bounds[1] as f32];
            if slot.signature.is_none() {
                slot.captured_origin = group.origin_phys;
                slot.captured_bounds = group.bounds;
            }
            if group.sigma > 0.0 {
                let (tmp_w, tmp_h) = group.tmp_size();
                Target::ensure(
                    &mut slot.tmp,
                    device,
                    texture_layout,
                    sampler,
                    format,
                    tmp_w.max(1),
                    tmp_h.max(1),
                    false,
                    "Content Blur Tmp",
                );
            }
            let (out_w, out_h) = group.out_size();
            let out_reallocated = Target::ensure(
                &mut slot.out,
                device,
                texture_layout,
                sampler,
                format,
                out_w.max(1),
                out_h.max(1),
                false,
                "Content Blur Out",
            );
            if out_reallocated {
                slot.signature = None;
            }

            self.group_slots.push(slot_idx);
        }
    }

    /// Frees the slots whose root is not in `groups`, and in time the textures
    /// that no group takes again. For every new plan, an empty one too.
    pub fn release_unused(&mut self, groups: &[GroupPlan]) {
        const KEPT_IDLE: u32 = 120;
        for slot in &mut self.slots {
            if let Some(owner) = slot.owner
                && !groups.iter().any(|g| g.root == owner)
            {
                slot.owner = None;
                slot.signature = None;
                slot.idle = 0;
            }
            if slot.owner.is_none() {
                slot.idle = slot.idle.saturating_add(1);
                if slot.idle > KEPT_IDLE {
                    for unused in [slot.tmp.take(), slot.out.take()].into_iter().flatten() {
                        unused.texture.destroy();
                    }
                }
            }
        }
    }

    /// A free slot for `group`: one whose texture is about its size, or that
    /// has none. Any other would leave small groups with window-sized textures.
    fn free_slot(&self, group: &GroupPlan) -> Option<usize> {
        let (w, h) = group.out_size();
        let area = |w: u32, h: u32| w as u64 * h as u64;
        let needed = area(w.next_multiple_of(128), h.next_multiple_of(128));
        let free = || {
            let slots = self.slots.iter().enumerate();
            slots.filter(|(_, s)| s.owner.is_none())
        };
        free()
            .filter_map(|(i, s)| Some((i, s.out.as_ref()?)))
            .filter(|(_, t)| t.width >= w && t.height >= h)
            .map(|(i, t)| (i, area(t.width, t.height)))
            .filter(|(_, size)| *size <= needed * 4)
            .min_by_key(|(_, size)| *size)
            .map(|(i, _)| i)
            .or_else(|| free().find(|(_, s)| s.out.is_none()).map(|(i, _)| i))
    }

    /// The scratch texture, for the pass that draws a group.
    pub fn scratch_view(&self) -> &wgpu::TextureView {
        &self.scratch.as_ref().expect("prepared").view
    }

    pub fn take_scratch_needs_clear(&mut self) -> bool {
        std::mem::replace(&mut self.scratch_needs_clear, false)
    }

    /// Blurs what was drawn into the scratch texture for `group` into
    /// `slots[slot_idx].out`, or only takes it there without a blur.
    pub fn blur(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        slot_idx: usize,
        group: &GroupPlan,
        mut timer: Option<&mut crate::windowing::frame_stats::GpuTimer>,
    ) {
        let scratch = self.scratch.as_ref().expect("prepared");
        let slot = &self.slots[slot_idx];
        let out = slot.out();
        let [x, y, w, h] = group.bounds;
        let k = group.downscale as f32;
        // Along x, from the group's place in the scratch texture (all of it
        // this group's), reduced along x. A sigma of 0 copies.
        let from_scratch = BlurParams {
            src_origin: [x as f32, y as f32],
            src_scale: [k, 1.0],
            src_size: [scratch.width as f32, scratch.height as f32],
            dir: [1.0, 0.0],
            src_valid: [x as f32, y as f32, (x + w) as f32, (y + h) as f32],
            sigma: group.sigma,
            within: 0.0,
            _pad: [0.0; 2],
        };
        let mut passes = Vec::with_capacity(2);
        if group.sigma > 0.0 {
            let tmp = slot.tmp();
            let (tmp_w, tmp_h) = group.tmp_size();
            passes.push((scratch, tmp, (tmp_w, tmp_h), from_scratch, "blur x"));
            // Along y, from the used part of `tmp`, reduced along y.
            let from_tmp = BlurParams {
                src_origin: [0.0, 0.0],
                src_scale: [1.0, k],
                src_size: [tmp.width as f32, tmp.height as f32],
                dir: [0.0, 1.0],
                src_valid: [0.0, 0.0, tmp_w as f32, tmp_h as f32],
                ..from_scratch
            };
            passes.push((tmp, out, group.out_size(), from_tmp, "blur y"));
        } else {
            passes.push((scratch, out, (w, h), from_scratch, "group copy"));
        }
        for (src, dst, (w, h), params, label) in passes {
            let (src, to) = (&src.bind_group, [0, 0, w, h]);
            let timer = timer.as_deref_mut();
            self.pass(encoder, src, dst, to, false, &params, label, timer);
        }
    }

    /// Blurs `src` in one direction into the rectangle (x, y, w, h) of `dst`,
    /// whose other pixels stay if `keep`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn pass(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        src: &wgpu::BindGroup,
        dst: &Target,
        [x, y, w, h]: [u32; 4],
        keep: bool,
        params: &BlurParams,
        label: &'static str,
        timer: Option<&mut crate::windowing::frame_stats::GpuTimer>,
    ) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Content Blur Pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &dst.view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: if keep {
                        wgpu::LoadOp::Load
                    } else {
                        wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
                    },
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: timer.map(|t| t.pass(label)),
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_scissor_rect(x, y, w.min(dst.width - x), h.min(dst.height - y));
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, src, &[]);
        pass.set_immediates(0, bytemuck::bytes_of(params));
        pass.draw(0..3, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::{Overflow, PositionStrategy, Size};
    use crate::{Context, Style};

    /// A `w` × `h` box at (`x`, `y`) in its parent, blurred by `blur`.
    fn boxed(ctx: &mut Context, x: f32, y: f32, w: f32, h: f32, blur: f32) -> Node {
        let n = ctx.create_node();
        Style::new()
            .position(PositionStrategy::absolute().top(y).left(x))
            .width(Size::px(w))
            .height(Size::px(h))
            .bg_color(crate::Color::white)
            .blur(blur)
            .apply_to_node(ctx, n);
        n
    }

    fn page(ctx: &mut Context) -> Node {
        let n = ctx.create_node();
        Style::new()
            .width(Size::px(200.0))
            .height(Size::px(200.0))
            .apply_to_node(ctx, n);
        ctx.root_attach(n);
        n
    }

    fn plan_of(ctx: &mut Context) -> Option<BlurPlan> {
        ctx.compute_layout(200.0, 200.0);
        ctx.build_render_list(Rect {
            x: 0.0,
            y: 0.0,
            w: 200.0,
            h: 200.0,
        });
        let cmds: Vec<_> = ctx.render_list().collect();
        plan(ctx, &cmds, 200, 200)
    }

    /// What a draw list holds: `Ok(node)` for a node's command, `Err(root)`
    /// for a group.
    fn seen(ctx: &Context, plan: &BlurPlan, items: &[Item]) -> Vec<Result<Node, Node>> {
        let cmds: Vec<_> = ctx.render_list().collect();
        items
            .iter()
            .map(|item| match *item {
                Item::Cmd(i) => Ok(cmds[i].node()),
                Item::Group(g) => Err(plan.groups[g].root),
            })
            .collect()
    }

    #[test]
    fn test_no_blur_no_plan() {
        let mut ctx = Context::new();
        let root = page(&mut ctx);
        let b = boxed(&mut ctx, 10.0, 10.0, 20.0, 20.0, 0.0);
        root.append(&mut ctx, b);
        assert!(plan_of(&mut ctx).is_none());
    }

    /// A blurred node's subtree is its group, drawn where the node is; a
    /// blurred descendant is a group inside it, made after it, so drawn
    /// (in reverse) first.
    #[test]
    fn test_nested_groups_take_their_subtrees() {
        let mut ctx = Context::new();
        let root = page(&mut ctx);
        let a = boxed(&mut ctx, 10.0, 10.0, 100.0, 100.0, 2.0);
        let a1 = boxed(&mut ctx, 0.0, 0.0, 10.0, 10.0, 0.0);
        let b = boxed(&mut ctx, 20.0, 20.0, 50.0, 50.0, 1.0);
        let b1 = boxed(&mut ctx, 0.0, 0.0, 10.0, 10.0, 0.0);
        let c = boxed(&mut ctx, 150.0, 150.0, 10.0, 10.0, 0.0);
        root.append(&mut ctx, a);
        a.append(&mut ctx, a1);
        a.append(&mut ctx, b);
        b.append(&mut ctx, b1);
        root.append(&mut ctx, c);

        let plan = plan_of(&mut ctx).expect("a plan");
        assert_eq!(plan.groups.len(), 2);
        assert_eq!((plan.groups[0].root, plan.groups[1].root), (a, b));
        assert_eq!(seen(&ctx, &plan, &plan.top), vec![Ok(root), Err(a), Ok(c)]);
        assert_eq!(
            seen(&ctx, &plan, &plan.groups[0].items),
            vec![Ok(a), Ok(a1), Err(b)]
        );
        assert_eq!(
            seen(&ctx, &plan, &plan.groups[1].items),
            vec![Ok(b), Ok(b1)]
        );
    }

    /// The blurred result covers the box, a pixel around it and the blur's
    /// reach (3 sigma, rounded up, and a pixel), within the window; a group
    /// out of the window shows nowhere.
    #[test]
    fn test_group_bounds_cover_the_blur() {
        let mut ctx = Context::new();
        let root = page(&mut ctx);
        let b = boxed(&mut ctx, 40.0, 40.0, 20.0, 20.0, 4.0);
        let edge = boxed(&mut ctx, 190.0, 0.0, 20.0, 20.0, 4.0);
        root.append(&mut ctx, b);
        root.append(&mut ctx, edge);

        let plan = plan_of(&mut ctx).expect("a plan");
        let group = |n| plan.groups.iter().find(|g| g.root == n).unwrap();
        assert_eq!(group(b).sigma, 4.0);
        // 40 − 1 − 13 = 26, and 20 + 2 × 14 wide.
        assert_eq!(group(b).bounds, [26, 26, 48, 48]);
        assert_eq!(group(edge).bounds[0] + group(edge).bounds[2], 200);
        assert_eq!(group(edge).bounds[1], 0);
    }

    /// Under an `overflow: hidden` parent, a group's content is drawn
    /// unclipped by it, the result shown through it, and only as far past
    /// it as the blur reaches.
    #[test]
    fn test_group_is_shown_through_its_clip() {
        let mut ctx = Context::new();
        let root = page(&mut ctx);
        let clip = ctx.create_node();
        Style::new()
            .position(PositionStrategy::absolute().top(0.0).left(0.0))
            .width(Size::px(50.0))
            .height(Size::px(50.0))
            .overflow(Overflow::Hidden)
            .apply_to_node(&mut ctx, clip);
        let b = boxed(&mut ctx, 40.0, 10.0, 100.0, 20.0, 2.0);
        root.append(&mut ctx, clip);
        clip.append(&mut ctx, b);

        let plan = plan_of(&mut ctx).expect("a plan");
        let group = &plan.groups[0];
        assert_eq!(group.unclip, Some(clip));
        let c = group.clip.expect("clipped");
        assert_eq!((c.x, c.y, c.w, c.h), (0.0, 0.0, 50.0, 50.0));
        // Reach 3 × 2 + 1 = 7: up to x = 57, not the box's 141 + 7.
        assert_eq!(group.bounds[0] + group.bounds[2], 57);
    }
}
