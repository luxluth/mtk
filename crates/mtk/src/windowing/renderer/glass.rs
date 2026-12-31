//! Frosted glass ([`Style::backdrop_blur`](crate::Style::backdrop_blur)), as
//! CSS's `backdrop-filter`: boxes that show what is drawn before them blurred.
//!
//! The page is drawn in *layers*. The first one is what comes before any glass.
//! Each of the others starts with a glass box, and has a *backdrop*: what the
//! layers before it drew, blurred. Glass boxes share a layer, hence a backdrop,
//! until one lies over something drawn since: that one starts a new layer.
//!
//! All layers but the last are drawn into a texture, which the backdrops are
//! blurred from in turn. The window gets that texture, and the last layer over
//! it. While only the last one changes, the rest is kept.

use super::commands::DrawBatch;
use super::content_blur::{
    BlurParams, BlurPlan, ContentBlur, Item, Target, downscale_for, intersect, quantize_sigma,
    union,
};
use super::execute::execute_draw_batches;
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

/// The part of the window a backdrop covers, at 1/`reduced` of the resolution.
struct Region {
    reduced: f32,
    x0: f32,
    y0: f32,
    width: u32,
    height: u32,
    /// The rows of the window that the blur along y reads.
    top: f32,
    rows: u32,
}

impl Region {
    fn of(layer: &Layer, screen: PhysicalSize<u32>) -> Self {
        let reduced = downscale_for(layer.sigma) as f32;
        // On a grid of `reduced` pixels that stays put when the glass moves, so
        // that what it shows does not shimmer; and with room for the filter
        // that scales it up.
        let low = |v: f32| ((v / reduced).floor() - 2.0) * reduced;
        let high = |v: f32| ((v / reduced).ceil() + 2.0) * reduced;
        let g = layer.glass;
        let (x0, y0, x1, y1) = (low(g.x), low(g.y), high(g.x + g.w), high(g.y + g.h));
        let reach = (3.0 * layer.sigma).ceil() + 1.0;
        let top = (y0 - reach).max(0.0);
        Self {
            reduced,
            x0,
            y0,
            width: ((x1 - x0) / reduced) as u32,
            height: ((y1 - y0) / reduced) as u32,
            top,
            rows: ((y1 + reach).min(screen.height as f32) - top).max(1.0) as u32,
        }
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
    /// What the scene texture holds: every layer but the last.
    scene_signature: Option<u64>,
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

    fn draw(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        batches: &[DrawBatch],
        backdrop: Backdrop<'_>,
        timer: Option<&mut GpuTimer>,
    ) {
        execute_draw_batches(
            pass,
            batches,
            self.screen,
            None,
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

    /// Draws the page to `view`: `batches` has those of the first layer, then
    /// those of each of `layers`. Returns whether every backdrop was kept.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        from: &Sources<'_>,
        scene: &mut SceneTarget,
        view: &wgpu::TextureView,
        layers: &[Layer],
        batches: &[Vec<DrawBatch>],
        mut timer: Option<&mut GpuTimer>,
    ) -> bool {
        let screen = from.screen;
        if scene.resize(
            from.device,
            &from.pipelines.texture_bind_group_layout,
            &from.pipelines.texture_sampler,
            screen.width,
            screen.height,
        ) || from.no_cache
        {
            self.invalidate();
        }
        self.backdrops.resize_with(layers.len(), Kept::default);

        // What is behind each layer, and that with the layer's blur.
        let mut behind = (screen.width as u64) << 32 | screen.height as u64;
        let mut wanted = Vec::with_capacity(layers.len());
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

        // Large enough for all of them at once: it cannot grow between two.
        let half = layers.iter().map(|l| Region::of(l, screen));
        let (width, rows) = half.fold((1, 1), |(w, h), r| (w.max(r.width), h.max(r.rows)));
        let label = "Backdrop Blur X";
        from.ensure(&mut self.half_blurred, width, rows, scene.format, label);

        let scene_wanted = wanted.last().map(|(drawn, _)| *drawn);
        let scene_kept = self.scene_signature == scene_wanted;
        let mut kept_all = scene_kept;
        for (i, layer) in layers.iter().enumerate() {
            if !scene_kept {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Scene Layer Pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &scene.view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: if i == 0 {
                                wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
                            } else {
                                wgpu::LoadOp::Load
                            },
                            store: wgpu::StoreOp::Store,
                        },
                        depth_slice: None,
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: timer.as_deref_mut().map(|t| t.pass("scene pass")),
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                let backdrop = self.backdrop(i, from.pipelines);
                from.draw(&mut pass, &batches[i], backdrop, timer.as_deref_mut());
            }
            if self.backdrops[i].signature != Some(wanted[i].1) {
                self.blur(encoder, from, scene, i, layer, timer.as_deref_mut());
                self.backdrops[i].signature = Some(wanted[i].1);
                kept_all = false;
            }
        }
        self.scene_signature = scene_wanted;

        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Surface Foreground Pass"),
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
            timestamp_writes: timer.as_deref_mut().map(|t| t.pass("foreground pass")),
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_scissor_rect(0, 0, screen.width.max(1), screen.height.max(1));
        pass.set_pipeline(&from.pipelines.blit);
        pass.set_bind_group(0, &scene.blit_bind_group, &[]);
        pass.draw(0..3, 0..1);
        if let Some(timer) = timer.as_deref_mut() {
            timer.mark(&mut pass, "scene blit");
        }
        let backdrop = self.backdrop(layers.len(), from.pipelines);
        from.draw(&mut pass, &batches[layers.len()], backdrop, timer);
        kept_all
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

    /// Blurs what `scene` holds behind the glass of `layer` into the backdrop
    /// `at`.
    fn blur(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        from: &Sources<'_>,
        scene: &SceneTarget,
        at: usize,
        layer: &Layer,
        mut timer: Option<&mut GpuTimer>,
    ) {
        let Region {
            reduced,
            x0,
            y0,
            width,
            height,
            top,
            rows,
        } = Region::of(layer, from.screen);
        let (screen_w, screen_h) = (scene.width as f32, scene.height as f32);
        let kept = &mut self.backdrops[at];
        from.ensure(&mut kept.texture, width, height, scene.format, "Backdrop");
        let half = self.half_blurred.as_ref().expect("made above");
        let out = kept.texture.as_ref().expect("made above");
        kept.place = [
            x0,
            y0,
            1.0 / (reduced * out.width as f32),
            1.0 / (reduced * out.height as f32),
        ];

        let along_x = BlurParams {
            src_origin: [x0, top],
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
            src_origin: [0.0, y0 - top],
            src_scale: [1.0, reduced],
            src_size: [half.width as f32, half.height as f32],
            dir: [0.0, 1.0],
            src_valid: [0.0, 0.0, width as f32, rows as f32],
            ..along_x
        };
        let blur = from.content_blur;
        let source = &scene.blit_bind_group;
        let size = (width, rows);
        let label = "backdrop blur x";
        blur.pass(
            encoder,
            source,
            half,
            size,
            &along_x,
            label,
            timer.as_deref_mut(),
        );
        let size = (width, height);
        let label = "backdrop blur y";
        blur.pass(encoder, &half.bind_group, out, size, &along_y, label, timer);
    }
}
