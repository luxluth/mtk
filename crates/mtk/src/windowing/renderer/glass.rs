//! Frosted glass ([`Style::backdrop_blur`](crate::Style::backdrop_blur)), as
//! CSS's `backdrop-filter`: boxes that show what is drawn before them blurred.
//!
//! The page is drawn in *layers*. The first one is what comes before any glass.
//! Each of the others starts with a glass box, and has a *backdrop*: what the
//! layers before it drew, blurred. Glass boxes share a layer, hence a backdrop,
//! until one lies over something drawn since: that one starts a new layer.
//!
//! The layers are drawn one after the other into the scene texture, which the
//! backdrops are blurred from in turn. When little changed, only the rectangles
//! around that are drawn again, from the first layer up: they hold what is
//! under each backdrop at the time it is blurred. A change under glass thus
//! grows by the reach of its blur, which [`Glass::spread`] works out.
//!
//! A page without glass is one layer, with no backdrop.

use super::commands::DrawBatch;
use super::content_blur::{
    BlurParams, BlurPlan, ContentBlur, Item, Target, downscale_for, intersect, quantize_sigma,
    union,
};
use super::damage::{Change, DamageRect};
use super::execute::execute_draw_batches_inner;
use super::opacity_groups::paints;
use super::pipelines::Pipelines;
use super::quad_batch::{QuadBatch, QuadInstance};
use super::scene::SceneTarget;
use super::signature::batches_signature;
use super::text_batch::TextInstance;
use super::textures::Textures;
use super::visibility::{has_backdrop_blur, is_node_invisible};
use crate::render::RenderCommand;
use crate::style::Rect;
use crate::windowing::frame_stats::GpuTimer;
use std::hash::{BuildHasher, Hash, Hasher};
use winit::dpi::PhysicalSize;

/// What the glass boxes of a pass show: a blurred texture, and where it lies.
#[derive(Clone, Copy)]
pub(super) struct Backdrop<'a> {
    pub bind_group: &'a wgpu::BindGroup,
    /// Its top-left corner on the screen, then what turns pixels from there
    /// into UVs. All zero when there is none.
    pub place: [f32; 4],
}

/// The part of the page from one glass box to the next that needs a backdrop
/// of its own.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Layer {
    /// The item of the draw list it starts with.
    pub first: usize,
    /// Around its glass boxes, in physical pixels.
    glass: Rect,
    /// Of its blur, in physical pixels.
    sigma: f32,
}

/// The layers of the draw list `items` after the first one: none without glass.
pub(super) fn layers(
    context: &crate::Context,
    cmds: &[RenderCommand<'_>],
    plan: Option<&BlurPlan>,
    items: &[Item],
    screen: PhysicalSize<u32>,
) -> Vec<Layer> {
    let is_glass = |item: &Item| match *item {
        Item::Cmd(i) => has_backdrop_blur(context, &cmds[i]),
        // Glass has nothing to blur inside a group's texture.
        Item::Group(_) => false,
    };
    let Some(first) = items.iter().position(is_glass) else {
        return Vec::new();
    };

    let scale = context.scale_factor.max(0.1);
    let units = context.units();
    let window = Rect {
        x: 0.0,
        y: 0.0,
        w: screen.width as f32,
        h: screen.height as f32,
    };
    let physical = |r: Rect| Rect {
        x: r.x * scale,
        y: r.y * scale,
        w: r.w * scale,
        h: r.h * scale,
    };
    let mut layers: Vec<Layer> = Vec::new();
    // Where the last layer drew.
    let mut painted: Vec<Rect> = Vec::new();
    for (at, item) in items.iter().enumerate().skip(first) {
        let rect = match *item {
            Item::Group(g) => {
                let group = &plan.expect("a group has a plan").groups[g];
                let [x, y, w, h] = group.bounds.map(|v| v as f32);
                let rect = Rect { x, y, w, h };
                group.clip.map_or(rect, |clip| intersect(rect, clip))
            }
            Item::Cmd(i) => {
                let cmd = &cmds[i];
                let visible = if cmd.has_clip() {
                    intersect(physical(cmd.clip()), window)
                } else {
                    window
                };
                if is_glass(item) && !is_node_invisible(context, cmd.node()) {
                    let c = cmd.computed();
                    let world = cmd.transform();
                    let glass = physical(world.bounds(Rect {
                        x: c.x,
                        y: c.y,
                        w: c.w,
                        h: c.h,
                    }));
                    let glass = intersect(glass, visible);
                    if glass.w > 0.0 && glass.h > 0.0 {
                        let (radius, _) = context.effects[&cmd.node()].backdrop();
                        let zoom = (world.a * world.d - world.b * world.c).abs().sqrt();
                        let sigma = quantize_sigma(radius * scale * zoom);
                        let covers = |p: &Rect| {
                            // Boxes side by side may share a hair of an edge.
                            let shared = intersect(*p, glass);
                            shared.w > 0.01 && shared.h > 0.01
                        };
                        match layers.last_mut() {
                            Some(last) if last.sigma == sigma && !painted.iter().any(covers) => {
                                last.glass = union(Some(last.glass), glass).unwrap_or(glass);
                            }
                            _ => {
                                painted.clear();
                                layers.push(Layer {
                                    first: at,
                                    glass,
                                    sigma,
                                });
                            }
                        }
                    }
                }
                if layers.is_empty() || !paints(context, cmd).0 {
                    continue;
                }
                let rect = super::content_blur::painted_rect(context, cmd, &units, 0.0);
                intersect(physical(rect), visible)
            }
        };
        if !layers.is_empty() && rect.w > 0.0 && rect.h > 0.0 {
            painted.push(rect);
        }
    }
    layers
}

/// The layers of a page.
#[derive(Default)]
pub(super) struct Layers {
    /// Those after the first one.
    pub list: Vec<Layer>,
    /// The node each of these starts with.
    starts: Vec<crate::Node>,
    /// The layer of each command, the first being 0; empty when it is alone.
    pub of_commands: Vec<usize>,
}

impl Layers {
    pub fn of(
        context: &crate::Context,
        cmds: &[RenderCommand<'_>],
        plan: Option<&BlurPlan>,
        items: &[Item],
        screen: PhysicalSize<u32>,
    ) -> Self {
        let list = layers(context, cmds, plan, items, screen);
        if list.is_empty() {
            return Self::default();
        }
        let start = |layer: &Layer| match items[layer.first] {
            Item::Cmd(i) => cmds[i].node(),
            Item::Group(_) => unreachable!("a layer starts with glass"),
        };
        Self {
            starts: list.iter().map(start).collect(),
            of_commands: layers_of_commands(cmds.len(), plan, items, &list),
            list,
        }
    }

    pub fn page<'a>(
        &'a self,
        batches: &'a [Vec<DrawBatch>],
        bounds: &'a [Vec<[f32; 4]>],
    ) -> Page<'a> {
        Page {
            layers: &self.list,
            starts: &self.starts,
            batches,
            bounds,
        }
    }
}

/// Which layer each command is drawn in.
fn layers_of_commands(
    count: usize,
    plan: Option<&BlurPlan>,
    items: &[Item],
    layers: &[Layer],
) -> Vec<usize> {
    fn put(item: Item, layer: usize, plan: Option<&BlurPlan>, out: &mut [usize]) {
        match item {
            Item::Cmd(i) => out[i] = layer,
            Item::Group(g) => {
                for &item in &plan.expect("a group has a plan").groups[g].items {
                    put(item, layer, plan, out);
                }
            }
        }
    }
    let mut out = vec![0; count];
    let mut layer = 0;
    for (at, &item) in items.iter().enumerate() {
        while layers.get(layer).is_some_and(|next| next.first <= at) {
            layer += 1;
        }
        if layer > 0 {
            put(item, layer, plan, &mut out);
        }
    }
    out
}

/// How far a blur looks for what it shows, in pixels.
fn reach(sigma: f32) -> f32 {
    (3.0 * sigma).ceil() + 2.0
}

/// The part of the window a backdrop covers, at 1/`reduced` of the resolution.
struct Region {
    reduced: f32,
    x0: f32,
    y0: f32,
    width: u32,
    height: u32,
}

/// The texels (x, y, w, h) of a backdrop to blur again.
type Tile = [u32; 4];

impl Region {
    fn of(layer: &Layer) -> Self {
        let reduced = downscale_for(layer.sigma) as f32;
        // On a grid of `reduced` pixels that stays put when the glass moves, so
        // that what it shows does not shimmer; and with room for the filter
        // that scales it up.
        let low = |v: f32| ((v / reduced).floor() - 2.0) * reduced;
        let high = |v: f32| ((v / reduced).ceil() + 2.0) * reduced;
        let g = layer.glass;
        let (x0, y0) = (low(g.x), low(g.y));
        Self {
            reduced,
            x0,
            y0,
            width: ((high(g.x + g.w) - x0) / reduced) as u32,
            height: ((high(g.y + g.h) - y0) / reduced) as u32,
        }
    }

    fn whole(&self) -> Tile {
        [0, 0, self.width, self.height]
    }

    /// The texels that touch `rect`, on the screen.
    fn tile(&self, rect: Rect) -> Option<Tile> {
        let low = |v: f32, max: u32| (v / self.reduced).floor().clamp(0.0, max as f32) as u32;
        let high = |v: f32, max: u32| (v / self.reduced).ceil().clamp(0.0, max as f32) as u32;
        let (x, y) = (rect.x - self.x0, rect.y - self.y0);
        let (tx, ty) = (low(x, self.width), low(y, self.height));
        let w = high(x + rect.w, self.width).saturating_sub(tx);
        let h = high(y + rect.h, self.height).saturating_sub(ty);
        (w > 0 && h > 0).then_some([tx, ty, w, h])
    }

    /// Where `tile` lies on the screen.
    fn place(&self, [x, y, w, h]: Tile) -> Rect {
        Rect {
            x: self.x0 + x as f32 * self.reduced,
            y: self.y0 + y as f32 * self.reduced,
            w: w as f32 * self.reduced,
            h: h as f32 * self.reduced,
        }
    }

    /// The first row of the window that blurring `tile` reads, and how many.
    fn rows(&self, tile: Tile, sigma: f32, screen: PhysicalSize<u32>) -> (f32, u32) {
        let place = self.place(tile);
        let top = (place.y - reach(sigma)).max(0.0);
        let bottom = (place.y + place.h + reach(sigma)).min(screen.height as f32);
        (top, (bottom - top).max(1.0) as u32)
    }
}

/// A backdrop on the GPU.
#[derive(Default)]
struct Kept {
    texture: Option<Target>,
    /// See [`Backdrop::place`].
    place: [f32; 4],
    /// What it was made from.
    signature: Option<u64>,
}

/// What stays from frame to frame to draw frosted glass.
#[derive(Default)]
pub(crate) struct Glass {
    /// One for each layer but the first.
    backdrops: Vec<Kept>,
    /// The blur along x, before the one along y.
    half_blurred: Option<Target>,
    /// What the scene texture holds, when that is every layer but the last.
    scene_signature: Option<u64>,
    /// The layers of the last frame, and the node each one started with.
    drawn: Vec<(crate::Node, Layer)>,
}

/// A page in layers, as [`Glass`] draws it.
#[derive(Clone, Copy)]
pub(super) struct Page<'a> {
    pub layers: &'a [Layer],
    /// The node each of `layers` starts with.
    pub starts: &'a [crate::Node],
    /// The batches of the first layer, then those of each of `layers`.
    pub batches: &'a [Vec<DrawBatch>],
    /// Where each batch draws.
    pub bounds: &'a [Vec<[f32; 4]>],
}

/// What [`Glass::draw_full`] draws the last layer to.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Last {
    /// Straight to the window: quicker, when the next frame changes as much.
    Window,
    /// The scene texture, which then holds the whole frame.
    Scene,
}

/// What drawing the layers takes from the renderer.
pub(super) struct Sources<'a> {
    pub device: &'a wgpu::Device,
    pub pipelines: &'a Pipelines,
    pub content_blur: &'a ContentBlur,
    pub text_bind_group: &'a wgpu::BindGroup,
    pub text_instances: &'a [TextInstance],
    pub atlas_generation: u64,
    pub quad_batch: &'a QuadBatch,
    pub quads: &'a [QuadInstance],
    pub textures: &'a Textures,
    pub screen: PhysicalSize<u32>,
    pub no_cache: bool,
}

impl Sources<'_> {
    fn ensure(
        &self,
        target: &mut Option<Target>,
        w: u32,
        h: u32,
        format: wgpu::TextureFormat,
        label: &str,
    ) {
        Target::ensure(
            target,
            self.device,
            &self.pipelines.texture_bind_group_layout,
            &self.pipelines.texture_sampler,
            format,
            w,
            h,
            false,
            label,
        );
    }

    /// A pass over the whole of `view`, or, to `keep` it, over some of it.
    fn pass<'e>(
        &self,
        encoder: &'e mut wgpu::CommandEncoder,
        view: &wgpu::TextureView,
        keep: bool,
        label: &'static str,
        timer: Option<&mut GpuTimer>,
    ) -> wgpu::RenderPass<'e> {
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(label),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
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
        })
    }

    /// A pass that starts with the scene texture over the whole window.
    pub fn blit<'e>(
        &self,
        encoder: &'e mut wgpu::CommandEncoder,
        scene: &SceneTarget,
        view: &wgpu::TextureView,
        mut timer: Option<&mut GpuTimer>,
    ) -> wgpu::RenderPass<'e> {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Surface Blit Pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                resolve_target: None,
                ops: wgpu::Operations {
                    // The scene covers the whole window.
                    load: wgpu::LoadOp::DontCare(unsafe { wgpu::LoadOpDontCare::enabled() }),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: timer.as_deref_mut().map(|t| t.pass("surface blit")),
            occlusion_query_set: None,
            multiview_mask: None,
        });
        let (w, h) = (self.screen.width.max(1), self.screen.height.max(1));
        pass.set_scissor_rect(0, 0, w, h);
        pass.set_pipeline(&self.pipelines.blit);
        pass.set_bind_group(0, &scene.blit_bind_group, &[]);
        pass.draw(0..3, 0..1);
        if let Some(timer) = timer {
            timer.mark(&mut pass, "scene blit");
        }
        pass
    }

    /// Draws a layer, or only what of it is in `only`.
    fn draw(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        page: &Page<'_>,
        layer: usize,
        only: Option<DamageRect>,
        backdrop: Backdrop<'_>,
        timer: Option<&mut GpuTimer>,
    ) {
        execute_draw_batches_inner(
            pass,
            &page.batches[layer],
            only.map(|_| &page.bounds[layer][..]),
            self.screen,
            only.map(|r| (r.x, r.y, r.w, r.h)),
            self.pipelines,
            backdrop,
            self.text_bind_group,
            self.quad_batch,
            self.textures,
            &self.content_blur.slots,
            timer,
        );
    }
}

impl Glass {
    /// Forgets what the textures hold: the next frame draws them again.
    pub fn invalidate(&mut self) {
        self.scene_signature = None;
        for kept in &mut self.backdrops {
            kept.signature = None;
        }
    }

    /// Frees everything, for a page without glass.
    pub fn release(&mut self) {
        *self = Self::default();
    }

    /// Adds to `changes`, what changed on the page, all that must be drawn
    /// again for it: the glass that shows it, and what that glass blurs.
    /// Returns what to blur again of each backdrop.
    pub fn spread(&self, page: &Page<'_>, changes: &mut Vec<Change>) -> Vec<Option<Tile>> {
        // Other layers than in the last frame: no backdrop is worth keeping.
        let same = self.drawn.iter().map(|(start, _)| start).eq(page.starts);
        let mut tiles = Vec::with_capacity(page.layers.len());
        for (i, layer) in page.layers.iter().enumerate() {
            let region = Region::of(layer);
            let kept = same
                && self.drawn[i].1.glass == layer.glass
                && self.drawn[i].1.sigma == layer.sigma
                && self.backdrops[i]
                    .texture
                    .as_ref()
                    .is_some_and(|t| t.width >= region.width && t.height >= region.height);
            let tile = if kept {
                // As far as the blur carries a change, and then the filter that
                // scales it up. The 2 pixels are those damage is grown by.
                let by = reach(layer.sigma) + 2.0 * region.reduced + 2.0;
                let mut touched = None;
                for change in changes.iter().filter(|c| c.layer <= i) {
                    let [x0, y0, x1, y1] = change.rect;
                    let rect = Rect {
                        x: x0 - by,
                        y: y0 - by,
                        w: x1 - x0 + 2.0 * by,
                        h: y1 - y0 + 2.0 * by,
                    };
                    let rect = intersect(rect, layer.glass);
                    if rect.w > 0.0 && rect.h > 0.0 {
                        touched = union(touched, rect);
                    }
                }
                // The filter reads one more texel on each side.
                touched.and_then(|r| region.tile(super::content_blur::grow(r, region.reduced)))
            } else {
                Some(region.whole())
            };
            if let Some(tile) = tile {
                let place = region.place(tile);
                let edges = |r: Rect| [r.x, r.y, r.x + r.w, r.y + r.h];
                // The glass changes with it, which the next backdrops may show.
                changes.push(Change {
                    rect: edges(intersect(place, layer.glass)),
                    layer: i + 1,
                });
                // What it blurs does not change, but the scene texture has the
                // layers above over it.
                changes.push(Change {
                    rect: edges(super::content_blur::grow(place, reach(layer.sigma))),
                    layer: usize::MAX,
                });
            }
            tiles.push(tile);
        }
        tiles
    }

    /// Before drawing `page` into `scene`, blurring at most these `tiles`.
    fn begin(
        &mut self,
        from: &Sources<'_>,
        scene: &mut SceneTarget,
        page: &Page<'_>,
        tiles: impl Iterator<Item = Option<Tile>>,
    ) {
        let pipelines = from.pipelines;
        if scene.resize(
            from.device,
            &pipelines.texture_bind_group_layout,
            &pipelines.texture_sampler,
            from.screen.width.max(1),
            from.screen.height.max(1),
        ) || from.no_cache
        {
            self.invalidate();
        }
        self.backdrops.resize_with(page.layers.len(), Kept::default);
        // Large enough for all of them at once: it cannot grow between two.
        let mut size = (0, 0);
        for (layer, tile) in page.layers.iter().zip(tiles) {
            if let Some(tile) = tile {
                let (_, rows) = Region::of(layer).rows(tile, layer.sigma, from.screen);
                size = (tile[2].max(size.0), rows.max(size.1));
            }
        }
        if size.0 > 0 {
            let label = "Backdrop Blur X";
            from.ensure(&mut self.half_blurred, size.0, size.1, scene.format, label);
        }
    }

    fn end(&mut self, page: &Page<'_>) {
        self.drawn.clear();
        let starts = page.starts.iter().copied();
        self.drawn.extend(starts.zip(page.layers.iter().copied()));
    }

    /// Draws the whole page to `view`, but for the backdrops that are still
    /// good, and the layers under the last if the scene texture has them.
    /// Returns whether every backdrop was kept.
    pub fn draw_full(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        from: &Sources<'_>,
        scene: &mut SceneTarget,
        view: &wgpu::TextureView,
        page: &Page<'_>,
        last: Last,
        mut timer: Option<&mut GpuTimer>,
    ) -> bool {
        let Page {
            layers, batches, ..
        } = *page;
        let count = layers.len();
        if count == 0 && last == Last::Window {
            self.scene_signature = None;
            let label = "surface pass";
            let mut pass = from.pass(encoder, view, false, label, timer.as_deref_mut());
            from.draw(
                &mut pass,
                page,
                0,
                None,
                from.pipelines.no_backdrop(),
                timer,
            );
            self.end(page);
            return true;
        }
        let whole = layers.iter().map(|l| Some(Region::of(l).whole()));
        self.begin(from, scene, page, whole);

        // What is behind each layer, and that with the layer's blur.
        let mut behind = (from.screen.width as u64) << 32 | from.screen.height as u64;
        let mut wanted = Vec::with_capacity(count);
        for (layer, batches) in layers.iter().zip(batches) {
            let drawn = batches_signature(
                behind,
                batches,
                from.quads,
                from.text_instances,
                from.atlas_generation,
                from.textures,
                &from.content_blur.slots,
            );
            let mut h = foldhash::fast::FixedState::default().build_hasher();
            drawn.hash(&mut h);
            let g = layer.glass;
            for v in [g.x, g.y, g.w, g.h, layer.sigma] {
                v.to_bits().hash(&mut h);
            }
            behind = h.finish();
            wanted.push((drawn, behind));
        }

        let scene_wanted = wanted.last().map(|(drawn, _)| *drawn);
        let scene_kept = count > 0 && self.scene_signature == scene_wanted;
        let mut kept_all = true;
        for (i, layer) in layers.iter().enumerate() {
            if !scene_kept {
                let label = "scene pass";
                let timed = timer.as_deref_mut();
                let mut pass = from.pass(encoder, &scene.view, i > 0, label, timed);
                let backdrop = self.backdrop(i, from.pipelines);
                from.draw(&mut pass, page, i, None, backdrop, timer.as_deref_mut());
            }
            if self.backdrops[i].signature != Some(wanted[i].1) {
                let tile = Region::of(layer).whole();
                self.blur(encoder, from, scene, i, layer, tile, timer.as_deref_mut());
                self.backdrops[i].signature = Some(wanted[i].1);
                kept_all = false;
            }
        }

        let backdrop = self.backdrop(count, from.pipelines);
        match last {
            Last::Window => {
                let mut pass = from.blit(encoder, scene, view, timer.as_deref_mut());
                from.draw(&mut pass, page, count, None, backdrop, timer);
                self.scene_signature = scene_wanted;
            }
            Last::Scene => {
                let label = "scene pass";
                let timed = timer.as_deref_mut();
                let mut pass = from.pass(encoder, &scene.view, count > 0, label, timed);
                from.draw(&mut pass, page, count, None, backdrop, timer.as_deref_mut());
                drop(pass);
                from.blit(encoder, scene, view, timer);
                self.scene_signature = None;
            }
        }
        self.end(page);
        kept_all
    }

    /// Draws the page again within `rects`, over the last frame that `scene`
    /// holds, then all of `scene` to `view`. `rects` and `tiles` come from
    /// [`Self::spread`].
    #[allow(clippy::too_many_arguments)]
    pub fn draw_changes(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        from: &Sources<'_>,
        scene: &mut SceneTarget,
        view: &wgpu::TextureView,
        page: &Page<'_>,
        rects: &[DamageRect],
        tiles: &[Option<Tile>],
        mut timer: Option<&mut GpuTimer>,
    ) {
        self.begin(from, scene, page, tiles.iter().copied());
        for i in 0..=page.layers.len() {
            let label = "scene damage";
            let timed = timer.as_deref_mut();
            let mut pass = from.pass(encoder, &scene.view, true, label, timed);
            for &rect in rects {
                if i == 0 {
                    pass.set_scissor_rect(rect.x, rect.y, rect.w, rect.h);
                    pass.set_pipeline(&from.pipelines.clear_rect);
                    pass.draw(0..3, 0..1);
                }
                let backdrop = self.backdrop(i, from.pipelines);
                let timed = timer.as_deref_mut();
                from.draw(&mut pass, page, i, Some(rect), backdrop, timed);
            }
            drop(pass);
            if let Some(&Some(tile)) = tiles.get(i) {
                let layer = &page.layers[i];
                self.blur(encoder, from, scene, i, layer, tile, timer.as_deref_mut());
                self.backdrops[i].signature = None;
            }
        }
        self.scene_signature = None;
        from.blit(encoder, scene, view, timer);
        self.end(page);
    }

    /// What the glass of layer `layer` shows: the first has none.
    fn backdrop<'a>(&'a self, layer: usize, pipelines: &'a Pipelines) -> Backdrop<'a> {
        let kept = layer.checked_sub(1).and_then(|i| self.backdrops.get(i));
        match kept.and_then(|k| Some((k.texture.as_ref()?, k.place))) {
            Some((texture, place)) => Backdrop {
                bind_group: &texture.bind_group,
                place,
            },
            None => pipelines.no_backdrop(),
        }
    }

    /// Blurs what `scene` holds behind the glass of `layer` into the `tile` of
    /// the backdrop `at`.
    #[allow(clippy::too_many_arguments)]
    fn blur(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        from: &Sources<'_>,
        scene: &SceneTarget,
        at: usize,
        layer: &Layer,
        tile: Tile,
        mut timer: Option<&mut GpuTimer>,
    ) {
        let region = Region::of(layer);
        let reduced = region.reduced;
        let (top, rows) = region.rows(tile, layer.sigma, from.screen);
        let (screen_w, screen_h) = (scene.width as f32, scene.height as f32);
        let kept = &mut self.backdrops[at];
        let (width, height) = (region.width, region.height);
        from.ensure(&mut kept.texture, width, height, scene.format, "Backdrop");
        let half = self.half_blurred.as_ref().expect("made before");
        let out = kept.texture.as_ref().expect("made above");
        kept.place = [
            region.x0,
            region.y0,
            1.0 / (reduced * out.width as f32),
            1.0 / (reduced * out.height as f32),
        ];

        let [x, _, w, _] = tile;
        let along_x = BlurParams {
            src_origin: [region.place(tile).x, top],
            src_scale: [reduced, 1.0],
            src_size: [screen_w, screen_h],
            dir: [1.0, 0.0],
            src_valid: [0.0, 0.0, screen_w, screen_h],
            sigma: layer.sigma,
            // Past the window is nothing, not something transparent.
            within: 1.0,
            _pad: [0.0; 2],
        };
        let along_y = BlurParams {
            src_origin: [-(x as f32), region.y0 - top],
            src_scale: [1.0, reduced],
            src_size: [half.width as f32, half.height as f32],
            dir: [0.0, 1.0],
            src_valid: [0.0, 0.0, w as f32, rows as f32],
            ..along_x
        };
        let blur = from.content_blur;
        let (source, to) = (&scene.blit_bind_group, [0, 0, w, rows]);
        let (label, timed) = ("backdrop blur x", timer.as_deref_mut());
        blur.pass(encoder, source, half, to, false, &along_x, label, timed);
        let (source, keep) = (&half.bind_group, tile != region.whole());
        let label = "backdrop blur y";
        blur.pass(encoder, source, out, tile, keep, &along_y, label, timer);
    }
}
