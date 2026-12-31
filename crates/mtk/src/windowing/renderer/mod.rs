pub(crate) mod atlas;
pub(crate) mod blur;
mod blur_groups;
mod clip;
mod commands;
pub(crate) mod content_blur;
pub(crate) mod damage;
mod damage_pass;
mod execute;
pub(crate) mod gradients;
pub(crate) mod opacity_groups;
pub(crate) mod pipelines;
pub(crate) mod quad_batch;
mod retained;
pub(crate) mod scene;
mod signature;
pub(crate) mod svg_cache;
pub(crate) mod text_batch;
mod text_zoom;
mod textures;
mod visibility;

use self::atlas::Atlas;
use self::blur::BlurPipeline;
use self::blur_groups::evaluate_blur_group_caches;
use self::commands::{DrawBatch, prepare_debug_highlight, prepare_items};
use self::content_blur::{BlurPlan, ContentBlur, Item};
use self::damage::DamageTracker;
use self::damage_pass::{
    collect_dirty_damage_nodes, collect_group_rects, compute_batch_bounds,
    execute_single_pass_with_damage,
};
use self::execute::execute_draw_batches;
use self::pipelines::Pipelines;
use self::quad_batch::{QuadBatch, QuadInstance};
use self::retained::{
    RetainedScene, prepare_items_retained, try_retain_and_patch_scene, upload_quads_diff,
};
use self::scene::SceneTarget;
use self::signature::batches_signature;
use self::svg_cache::SvgRasterPool;
use self::text_batch::TextBatch;
use self::textures::{ImageSharedTexture, SvgSharedTexture, Textures};
use self::visibility::{has_backdrop_blur, is_node_invisible};
use std::collections::HashMap;
use std::sync::Arc;
use winit::event_loop::OwnedDisplayHandle;
use winit::window::Window;

#[cfg(test)]
use self::blur_groups::encode_blur_groups;
#[cfg(test)]
use self::clip::{css_corner_radii, transform_node_point};
#[cfg(test)]
use self::commands::prepare_command_slice;
#[cfg(test)]
use self::text_batch::RenderTextData;
#[cfg(test)]
use self::textures::{SvgGpuResource, canvas_premultiplied_mode, sync_canvas_textures};
#[cfg(test)]
use crate::render::RenderCommandKind;
#[cfg(test)]
use winit::dpi::PhysicalSize;

pub struct Renderer {
    /// What the last `render` call spent its time on (frame stats).
    pub(crate) timings: crate::windowing::frame_stats::RenderTimings,
    gpu_timer: Option<crate::windowing::frame_stats::GpuTimer>,
    /// Whether to measure what costs time to measure.
    measuring: bool,
    _instance: wgpu::Instance,
    window: Arc<dyn Window>,
    pub surface: wgpu::Surface<'static>,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub config: wgpu::SurfaceConfiguration,
    pub size: winit::dpi::PhysicalSize<u32>,
    pub surface_format: wgpu::TextureFormat,
    pub pipelines: Pipelines,
    pub atlas: Atlas,
    pub blur: BlurPipeline,
    pub(crate) content_blur: ContentBlur,
    pub scene: SceneTarget,
    scene_signature: Option<u64>,
    pub text_batch: TextBatch,
    pub quad_batch: QuadBatch,
    textures: Textures,
    pub image_gpu_cache: HashMap<u64, Arc<ImageSharedTexture>>,
    pub svg_raster_cache: HashMap<(u64, u32, u32, crate::image::ObjectFit), Arc<SvgSharedTexture>>,
    pub(crate) svg_pool: SvgRasterPool,
    pub(crate) svg_generations: HashMap<crate::Node, u64>,
    pub(crate) svg_requested_sizes: HashMap<crate::Node, (u64, u32, u32, crate::image::ObjectFit)>,
    pub(crate) next_svg_gen: u64,
    next_resource_rev: u64,
    no_cache: bool,
    supports_view_formats: bool,
    scratch: Scratch,
    last_uploaded_quads: Vec<QuadInstance>,
    retained: RetainedScene,
    damage: DamageTracker,
    resource_topology_rev: u64,
    /// When a scaled text is to be made sharp (see [`text_zoom`]).
    wake_at: Option<std::time::Instant>,
}

/// What a frame draws. [`Renderer::render`] takes it out of the renderer and
/// puts it back, so that the next frame reuses the memory, and the quads and
/// batches when the scene is only patched.
#[derive(Default)]
struct Scratch {
    quads: Vec<QuadInstance>,
    /// The draw list of a frame without blurred groups.
    items: Vec<Item>,
    /// The batches of each blurred group.
    group_batches: Vec<Vec<DrawBatch>>,
    /// The batches drawn straight to the window, or, under frosted glass,
    /// those from the first glass box on.
    batches: Vec<DrawBatch>,
    batch_bounds: Vec<[f32; 4]>,
    /// The batches behind the first frosted glass box.
    backdrop_batches: Vec<DrawBatch>,
}

/// What every way of drawing a frame needs to know about it.
struct Frame<'a> {
    context: &'a crate::Context,
    cmds: &'a [crate::render::RenderCommand<'a>],
    /// The window's texture.
    view: &'a wgpu::TextureView,
    /// The nodes whose content or opacity changed since the last frame.
    dirty_nodes: &'a std::collections::HashSet<crate::Node>,
}

/// Picks the best swapchain alpha mode for `transparent`: opaque windows skip
/// OS compositor alpha blending, while transparent ones prefer premultiplied.
fn choose_alpha_mode(
    modes: &[wgpu::CompositeAlphaMode],
    transparent: bool,
) -> wgpu::CompositeAlphaMode {
    let rank = |mode: wgpu::CompositeAlphaMode| {
        if transparent {
            match mode {
                wgpu::CompositeAlphaMode::PreMultiplied => 0,
                wgpu::CompositeAlphaMode::PostMultiplied => 1,
                wgpu::CompositeAlphaMode::Inherit => 2,
                wgpu::CompositeAlphaMode::Auto => 3,
                wgpu::CompositeAlphaMode::Opaque => 4,
            }
        } else {
            match mode {
                wgpu::CompositeAlphaMode::Opaque => 0,
                wgpu::CompositeAlphaMode::Auto => 1,
                wgpu::CompositeAlphaMode::Inherit => 2,
                wgpu::CompositeAlphaMode::PreMultiplied => 3,
                wgpu::CompositeAlphaMode::PostMultiplied => 4,
            }
        }
    };
    modes
        .iter()
        .copied()
        .min_by_key(|&m| rank(m))
        .unwrap_or(wgpu::CompositeAlphaMode::Auto)
}

/// The surface of `window` on one of `backends`, the GPU that draws it, and
/// the instance they come from.
async fn open_surface(
    backends: wgpu::Backends,
    display: OwnedDisplayHandle,
    window: &Arc<dyn Window>,
) -> Option<(wgpu::Instance, wgpu::Surface<'static>, wgpu::Adapter)> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends,
        ..wgpu::InstanceDescriptor::new_with_display_handle(Box::new(display))
    });
    let surface = instance.create_surface(Arc::clone(window)).ok()?;
    let adapter = instance
        .request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::default(),
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        })
        .await
        .ok()?;
    Some((instance, surface, adapter))
}

impl Renderer {
    pub async fn new(
        display: OwnedDisplayHandle,
        window: Arc<dyn Window>,
        transparent: bool,
        can_measure: bool,
    ) -> Self {
        let size = window.surface_size();

        // On Windows, a Vulkan surface shows nothing from each new size to
        // the next frame, so the window flickers while it is resized.
        // DirectX 12 keeps the last frame, but cannot draw through the window.
        let mut opened = None;
        if cfg!(target_os = "windows") && !transparent {
            opened = open_surface(wgpu::Backends::DX12, display.clone(), &window)
                .await
                .filter(|(_, _, adapter)| adapter.get_info().device_type != wgpu::DeviceType::Cpu);
        }
        let (instance, surface, adapter) = match opened {
            Some(opened) => opened,
            None => open_surface(wgpu::Backends::default(), display, &window)
                .await
                .expect("no GPU can draw in the window"),
        };

        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("Primary GPU Device"),
                required_features: wgpu::Features::IMMEDIATES
                    // GPU frame timing, only when it may be asked for.
                    | if can_measure {
                        crate::windowing::frame_stats::GpuTimer::wanted_features(&adapter)
                    } else {
                        wgpu::Features::empty()
                    },
                required_limits: adapter.limits(),
                memory_hints: wgpu::MemoryHints::default(),
                ..Default::default()
            })
            .await
            .unwrap();

        let supports_view_formats = adapter
            .get_downlevel_capabilities()
            .flags
            .contains(wgpu::DownlevelFlags::VIEW_FORMATS);
        let cap = surface.get_capabilities(&adapter);
        // Draw through a non-sRGB view of the surface: colors reach the GPU
        // sRGB-encoded and are blended as such, as in CSS. An sRGB view
        // would blend in linear light (white at 3 % over `#101010` would
        // come out as `#363636` instead of `#171717`). `surface_format` is
        // the format of that view, and of every pipeline and offscreen
        // target; the surface itself may still be sRGB when it offers no
        // plain format, the view then reinterprets it.
        let texture_format = match cap.formats.iter().copied().find(|f| f.has_srgb_suffix()) {
            Some(srgb) if cap.formats.contains(&srgb.remove_srgb_suffix()) => {
                srgb.remove_srgb_suffix()
            }
            Some(srgb) => srgb,
            None => cap.formats[0],
        };
        let surface_format = texture_format.remove_srgb_suffix();

        let mut config = surface
            .get_default_config(&adapter, size.width.max(1), size.height.max(1))
            .unwrap();
        config.alpha_mode = choose_alpha_mode(&cap.alpha_modes, transparent);
        config.desired_maximum_frame_latency = 2;
        config.format = texture_format;
        if texture_format != surface_format {
            config.view_formats.push(surface_format);
        }

        if cap.present_modes.contains(&wgpu::PresentMode::AutoVsync) {
            config.present_mode = wgpu::PresentMode::AutoVsync;
        } else if cap.present_modes.contains(&wgpu::PresentMode::FifoRelaxed) {
            config.present_mode = wgpu::PresentMode::FifoRelaxed;
        } else if cap.present_modes.contains(&wgpu::PresentMode::Mailbox) {
            config.present_mode = wgpu::PresentMode::Mailbox;
        }

        surface.configure(&device, &config);

        let pipelines = Pipelines::new(
            &device,
            &wgpu::SurfaceConfiguration {
                format: surface_format,
                ..config.clone()
            },
        );
        let atlas = Atlas::new(&device);
        let mut blur = BlurPipeline::new(
            &device,
            &pipelines.solid_bind_group_layout,
            &pipelines.texture_sampler,
            size.width,
            size.height,
        );
        let content_blur = ContentBlur::new(
            &device,
            &pipelines.texture_bind_group_layout,
            surface_format,
        );
        let scene = SceneTarget::new(
            &device,
            &pipelines.texture_bind_group_layout,
            &pipelines.texture_sampler,
            surface_format,
            size.width,
            size.height,
        );
        blur.ensure_pass0_bind_group(&device, &scene.view, true);
        let text_batch = TextBatch::new(
            &device,
            &pipelines.text_bind_group_layout,
            &atlas.view,
            &atlas.sampler,
        );
        let quad_batch = QuadBatch::new(&device, &pipelines.gradient_bind_group_layout);

        let svg_pool = SvgRasterPool::new(Arc::clone(&window));

        Self {
            _instance: instance,
            window,
            surface,
            device,
            queue,
            config,
            size,
            surface_format,
            pipelines,
            atlas,
            blur,
            content_blur,
            scene,
            scene_signature: None,
            text_batch,
            quad_batch,
            textures: Textures::default(),
            image_gpu_cache: HashMap::new(),
            timings: Default::default(),
            gpu_timer: None,
            measuring: false,
            svg_raster_cache: HashMap::new(),
            svg_pool,
            svg_generations: HashMap::new(),
            svg_requested_sizes: HashMap::new(),
            next_svg_gen: 0,
            next_resource_rev: 1,
            no_cache: crate::windowing::frame_stats::no_cache_enabled(),
            supports_view_formats,
            scratch: Scratch::default(),
            last_uploaded_quads: Vec::with_capacity(1024),
            retained: RetainedScene::default(),
            damage: DamageTracker::default(),
            resource_topology_rev: 1,
            wake_at: None,
        }
    }

    pub fn resize(&mut self, size: winit::dpi::PhysicalSize<u32>) {
        if size.width > 0 && size.height > 0 {
            if self.config.width == size.width && self.config.height == size.height {
                return;
            }
            self.size = size;
            self.config.width = size.width;
            self.config.height = size.height;
            self.configure_surface();
        }
    }

    /// Returns `true` if any visual state changed since the last rendered frame.
    pub fn has_visual_changes(&self, context: &crate::Context) -> bool {
        if self.no_cache
            || !self.retained.valid
            || self.retained.render_list_gen != context.layout.render_list_generation
            || !context.dirty_effects.is_empty()
            || !context.dirty_text.is_empty()
            || self.retained.focused_node != context.focused_node()
            || self.retained.highlight_node != context.highlight_node
            || (context.scale_factor - self.retained.scale_factor).abs() > 1e-6
            || self.retained.morph_suppressed_count != context.morph_suppressed_nodes.len()
            || self.svg_pool.has_pending_responses()
            || self
                .text_batch
                .zooms
                .settle_at()
                .is_some_and(|at| at <= std::time::Instant::now())
        {
            return true;
        }
        let canvases = context.canvases.borrow();
        let visible_canvas_count = canvases
            .keys()
            .filter(|&&n| !is_node_invisible(context, n))
            .count();
        if visible_canvas_count != self.textures.canvases.len()
            || canvases.iter().any(|(n, c)| {
                !is_node_invisible(context, *n)
                    && (c.dirty || !c.initialized || !self.textures.canvases.contains_key(n))
            })
        {
            return true;
        }
        let images = context.images.borrow();
        if images.len() != self.textures.images.len()
            || images.iter().any(|(n, (img, _))| {
                self.textures
                    .images
                    .get(n)
                    .is_none_or(|r| r.image_id != img.id)
            })
        {
            return true;
        }
        let svgs = context.svgs.borrow();
        svgs.len() != self.textures.svgs.len()
            || svgs.iter().any(|(n, (svg, fit))| {
                self.textures
                    .svgs
                    .get(n)
                    .is_none_or(|r| r.svg_id != svg.id || r.fit != *fit)
            })
    }

    /// When to draw a frame though nothing asks for one.
    pub fn wake_at(&self) -> Option<std::time::Instant> {
        self.wake_at
    }

    /// Forgets [`Self::wake_at`], once that frame is asked for.
    pub fn clear_wake(&mut self) {
        self.wake_at = None;
    }

    fn configure_surface(&self) {
        self.surface.configure(&self.device, &self.config);
    }

    /// Starts or stops timing the GPU, which it can only do if it was made
    /// with `can_measure`.
    pub fn set_measuring(&mut self, on: bool) {
        if self.measuring != on {
            self.measuring = on;
            self.gpu_timer = on
                .then(|| crate::windowing::frame_stats::GpuTimer::new(&self.device, &self.queue))
                .flatten();
        }
    }

    pub fn render(&mut self, context: &crate::Context) -> Option<[f32; 4]> {
        self.timings = crate::windowing::frame_stats::RenderTimings::default();
        self.atlas.rasterized = 0;
        let t_acquire = std::time::Instant::now();
        let acquired = self.surface.get_current_texture();
        self.timings.acquire = t_acquire.elapsed();
        let surface_texture = match acquired {
            wgpu::CurrentSurfaceTexture::Success(texture) => texture,
            wgpu::CurrentSurfaceTexture::Suboptimal(texture) => {
                drop(texture);
                self.configure_surface();
                return None;
            }
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.configure_surface();
                return None;
            }
            _ => {
                return None;
            }
        };

        // 1. Prepare text batch and extract focused caret
        let t_text = std::time::Instant::now();
        let text_out = self.text_batch.prepare(
            &self.device,
            &self.queue,
            &mut self.atlas,
            &self.pipelines.text_bind_group_layout,
            context,
            self.no_cache,
        );
        let focused_caret = text_out.focused_caret;
        self.wake_at = self.text_batch.zooms.settle_at();

        self.timings.text = t_text.elapsed();
        self.timings.glyphs = self.atlas.rasterized;

        let view = surface_texture
            .texture
            .create_view(&wgpu::TextureViewDescriptor {
                format: Some(self.surface_format),
                ..Default::default()
            });

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Render Encoder"),
            });
        if let Some(timer) = &mut self.gpu_timer {
            timer.begin(&mut encoder);
        }

        // 2. Update and paint active canvas, image, and svg widgets
        let t_uploads = std::time::Instant::now();
        let prev_res_rev = self.next_resource_rev;
        let dirty_res_nodes = self.update_all_textures_tracking(context, &mut encoder);
        if self.next_resource_rev != prev_res_rev {
            self.resource_topology_rev = self.resource_topology_rev.wrapping_add(1);
        }
        self.timings.uploads = t_uploads.elapsed();
        let t_encode = std::time::Instant::now();

        let cmds: Vec<crate::render::RenderCommand<'_>> = context.render_list().collect();

        // Before the retained scene is patched or rebuilt: it holds the opacities
        // of the last frame, which tell what faded.
        let mut dirty_nodes = dirty_res_nodes;
        collect_dirty_damage_nodes(context, &self.retained, &text_out, &cmds, &mut dirty_nodes);

        let frame = Frame {
            context,
            cmds: &cmds,
            view: &view,
            dirty_nodes: &dirty_nodes,
        };
        let mut scratch = std::mem::take(&mut self.scratch);
        if !self.draw_patched(&frame, &text_out, &mut scratch, &mut encoder) {
            self.draw_rebuilt(&frame, &mut scratch, &mut encoder);
        }
        self.scratch = scratch;

        self.timings.encode = t_encode.elapsed();
        let t_submit = std::time::Instant::now();
        if let Some(timer) = &mut self.gpu_timer {
            timer.end(&mut encoder);
        }
        self.queue.submit(std::iter::once(encoder.finish()));
        if let Some(timer) = &mut self.gpu_timer {
            timer.after_submit(&self.device);
            self.timings.gpu = timer.last;
            let n = timer
                .last_breakdown
                .len()
                .min(self.timings.gpu_breakdown.len());
            self.timings.gpu_breakdown[..n].copy_from_slice(&timer.last_breakdown[..n]);
            self.timings.gpu_breakdown_len = n;
        }
        self.window.pre_present_notify();
        self.queue.present(surface_texture);
        self.timings.submit = t_submit.elapsed();

        focused_caret
    }
}

/// The ways of drawing a frame.
impl Renderer {
    /// Draws the last frame's scene again, patched with what changed. Returns
    /// `false`, having drawn nothing, when the scene must be rebuilt.
    fn draw_patched(
        &mut self,
        frame: &Frame<'_>,
        text_out: &text_batch::TextPrepareOutput,
        scratch: &mut Scratch,
        encoder: &mut wgpu::CommandEncoder,
    ) -> bool {
        let Some(patched) = try_retain_and_patch_scene(
            &mut self.retained,
            frame.context,
            frame.cmds,
            text_out,
            &self.text_batch.retained_ranges,
            self.size,
            self.resource_topology_rev,
            self.no_cache,
            &self.textures,
            &mut scratch.quads,
            &mut scratch.batches,
            &mut scratch.batch_bounds,
            &mut self.quad_batch,
            &mut self.last_uploaded_quads,
            &self.queue,
        ) else {
            return false;
        };
        self.timings.blur_groups_cached += patched.blur_cached;
        self.count_quads(&scratch.quads);
        let group_rects = collect_group_rects(self.retained.blur_plan.as_ref(), None);
        self.draw_damaged(frame, scratch, &group_rects, encoder);
        // The damage pass drew the frame over the frosted glass backdrop.
        if self.scene.width == self.size.width && self.scene.height == self.size.height {
            self.scene_signature = None;
        }
        true
    }

    /// Builds the scene again from the render commands, then draws it.
    fn draw_rebuilt(
        &mut self,
        frame: &Frame<'_>,
        scratch: &mut Scratch,
        encoder: &mut wgpu::CommandEncoder,
    ) {
        // Blurred groups, when a node is blurred (`Style::blur`): each is
        // drawn into its own texture.
        let plan = content_blur::plan(frame.context, frame.cmds, self.size.width, self.size.height);
        scratch.quads.clear();
        if self.quad_batch.gradients.begin_build() {
            self.scene_signature = None;
        }
        scratch.items.clear();
        for batches in &mut scratch.group_batches {
            batches.clear();
        }
        match &plan {
            Some(plan) => self.prepare_blur_groups(frame, plan, scratch),
            None => {
                self.content_blur.release_unused(&[]);
                scratch.items.extend((0..frame.cmds.len()).map(Item::Cmd));
            }
        }

        let first_glass = top_items(plan.as_ref(), &scratch.items)
            .iter()
            .position(|item| match *item {
                Item::Cmd(i) => has_backdrop_blur(frame.context, &frame.cmds[i]),
                Item::Group(_) => false,
            });
        match first_glass {
            Some(first) => self.draw_frosted_glass(frame, plan.as_ref(), first, scratch, encoder),
            None => self.draw_single_pass(frame, plan, scratch, encoder),
        }
    }

    /// Prepares the batches of the blurred groups whose texture is out of date.
    fn prepare_blur_groups(&mut self, frame: &Frame<'_>, plan: &BlurPlan, scratch: &mut Scratch) {
        self.content_blur.prepare(
            &self.device,
            &self.pipelines.texture_bind_group_layout,
            &self.pipelines.texture_sampler,
            self.size.width,
            self.size.height,
            &plan.groups,
        );
        evaluate_blur_group_caches(
            plan,
            frame.cmds,
            frame.context,
            self.atlas.generation,
            self.no_cache,
            &self.textures,
            &self.text_batch.retained_ranges,
            &mut self.content_blur,
        );
        if scratch.group_batches.len() < plan.groups.len() {
            scratch
                .group_batches
                .resize_with(plan.groups.len(), Vec::new);
        }
        for (g, group) in plan.groups.iter().enumerate() {
            if group.is_visible() && self.content_blur.is_group_dirty(g) {
                prepare_items(
                    &group.items,
                    group.unclip,
                    frame.cmds,
                    Some(plan),
                    &self.content_blur,
                    self.size,
                    &self.text_batch.retained_ranges,
                    &self.textures,
                    frame.context,
                    &mut self.quad_batch.gradients,
                    &mut scratch.quads,
                    &mut scratch.group_batches[g],
                );
            }
        }
    }

    /// Draws a scene without frosted glass straight to the window, only where
    /// it changed.
    fn draw_single_pass(
        &mut self,
        frame: &Frame<'_>,
        plan: Option<BlurPlan>,
        scratch: &mut Scratch,
        encoder: &mut wgpu::CommandEncoder,
    ) {
        scratch.batches.clear();
        prepare_items_retained(
            top_items(plan.as_ref(), &scratch.items),
            None,
            frame.cmds,
            plan.as_ref(),
            &self.content_blur,
            self.size,
            &self.text_batch.retained_ranges,
            &self.textures,
            frame.context,
            &mut self.quad_batch.gradients,
            &mut scratch.quads,
            &mut scratch.batches,
            (!self.no_cache).then_some(&mut self.retained),
        );
        prepare_debug_highlight(frame.context, &mut scratch.quads, &mut scratch.batches);
        self.upload_quads(&scratch.quads);
        self.draw_blur_groups(encoder, plan.as_ref(), &scratch.group_batches);

        let group_rects = collect_group_rects(plan.as_ref(), Some(&self.content_blur));
        if self.no_cache {
            self.retained.valid = false;
        } else {
            self.retained
                .finish_build(frame.context, plan, self.size, self.resource_topology_rev);
        }
        self.draw_damaged(frame, scratch, &group_rects, encoder);
        self.scene_signature = None;
    }

    /// Draws a scene with frosted glass: what is behind the first glass box
    /// (the draw list's item `first_glass`) goes to a texture, which is
    /// blurred, then the window gets that texture and the rest over it. The
    /// texture is kept while nothing behind the glass changes.
    fn draw_frosted_glass(
        &mut self,
        frame: &Frame<'_>,
        plan: Option<&BlurPlan>,
        first_glass: usize,
        scratch: &mut Scratch,
        encoder: &mut wgpu::CommandEncoder,
    ) {
        self.retained.valid = false;
        self.damage.invalidate();

        scratch.backdrop_batches.clear();
        scratch.batches.clear();
        let (behind, front) = top_items(plan, &scratch.items).split_at(first_glass);
        for (items, batches) in [
            (behind, &mut scratch.backdrop_batches),
            (front, &mut scratch.batches),
        ] {
            prepare_items(
                items,
                None,
                frame.cmds,
                plan,
                &self.content_blur,
                self.size,
                &self.text_batch.retained_ranges,
                &self.textures,
                frame.context,
                &mut self.quad_batch.gradients,
                &mut scratch.quads,
                batches,
            );
        }
        prepare_debug_highlight(frame.context, &mut scratch.quads, &mut scratch.batches);
        self.upload_quads(&scratch.quads);
        self.draw_blur_groups(encoder, plan, &scratch.group_batches);

        self.resize_backdrop();
        let signature = batches_signature(
            (self.size.width as u64) << 32 | self.size.height as u64,
            &scratch.backdrop_batches,
            &scratch.quads,
            &self.text_batch.scratch_instances,
            self.atlas.generation,
            &self.textures,
            &self.content_blur.slots,
        );
        if !self.no_cache && self.scene_signature == Some(signature) {
            self.timings.backdrop_cached = true;
        } else {
            self.draw_backdrop(&scratch.backdrop_batches, encoder);
            self.scene_signature = Some(signature);
        }
        self.draw_over_backdrop(frame.view, &scratch.batches, encoder);
    }

    /// Makes the backdrop's texture and its blurred copies as large as the
    /// window.
    fn resize_backdrop(&mut self) {
        let scene_resized = self.scene.resize(
            &self.device,
            &self.pipelines.texture_bind_group_layout,
            &self.pipelines.texture_sampler,
            self.size.width,
            self.size.height,
        );
        let blur_resized = self.blur.resize(
            &self.device,
            &self.pipelines.solid_bind_group_layout,
            &self.pipelines.texture_sampler,
            self.size.width,
            self.size.height,
        );
        let resized = scene_resized || blur_resized;
        if resized {
            self.scene_signature = None;
        }
        self.blur
            .ensure_pass0_bind_group(&self.device, &self.scene.view, resized);
    }

    /// Draws `batches` into the backdrop's texture, then blurs it.
    fn draw_backdrop(&mut self, batches: &[DrawBatch], encoder: &mut wgpu::CommandEncoder) {
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Scene Background Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.scene.view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: self.gpu_timer.as_mut().map(|t| t.pass("scene pass")),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            execute_draw_batches(
                &mut pass,
                batches,
                self.size,
                None,
                &self.pipelines,
                &self.pipelines.dummy_solid_bind_group,
                &self.text_batch.bind_group,
                &self.quad_batch,
                &self.textures,
                &self.content_blur.slots,
                self.gpu_timer.as_mut(),
            );
        }
        // 5-pass dual Kawase blur, in compute.
        self.blur
            .execute(encoder, self.size.width, self.size.height);
    }

    /// Draws the sharp backdrop to the window, then `batches` over it.
    fn draw_over_backdrop(
        &mut self,
        view: &wgpu::TextureView,
        batches: &[DrawBatch],
        encoder: &mut wgpu::CommandEncoder,
    ) {
        let blurred_backdrop = self
            .blur
            .solid_bind_group()
            .unwrap_or(&self.pipelines.dummy_solid_bind_group);
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Surface Foreground Pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                resolve_target: None,
                ops: wgpu::Operations {
                    // The backdrop covers the whole window.
                    load: wgpu::LoadOp::DontCare(unsafe { wgpu::LoadOpDontCare::enabled() }),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: self.gpu_timer.as_mut().map(|t| t.pass("foreground pass")),
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_scissor_rect(0, 0, self.size.width.max(1), self.size.height.max(1));
        pass.set_pipeline(&self.pipelines.blit);
        pass.set_bind_group(0, &self.scene.blit_bind_group, &[]);
        pass.draw(0..3, 0..1);
        if let Some(timer) = self.gpu_timer.as_mut() {
            timer.mark(&mut pass, "scene blit");
        }
        execute_draw_batches(
            &mut pass,
            batches,
            self.size,
            None,
            &self.pipelines,
            blurred_backdrop,
            &self.text_batch.bind_group,
            &self.quad_batch,
            &self.textures,
            &self.content_blur.slots,
            self.gpu_timer.as_mut(),
        );
    }

    /// Draws the frame's batches where the window changed.
    fn draw_damaged(
        &mut self,
        frame: &Frame<'_>,
        scratch: &mut Scratch,
        group_rects: &[(crate::Node, [f32; 4], bool)],
        encoder: &mut wgpu::CommandEncoder,
    ) {
        compute_batch_bounds(
            &scratch.batches,
            &scratch.quads,
            &self.text_batch.scratch_instances,
            self.size,
            &mut scratch.batch_bounds,
        );
        (self.timings.damage_pct, self.timings.damage_rects) = execute_single_pass_with_damage(
            encoder,
            &self.device,
            &self.pipelines,
            &mut self.scene,
            &mut self.damage,
            frame.view,
            &scratch.batches,
            &scratch.batch_bounds,
            self.size,
            self.atlas.generation,
            self.no_cache,
            frame.context,
            frame.cmds,
            frame.dirty_nodes,
            group_rects,
            &self.text_batch.bind_group,
            &self.quad_batch,
            &self.textures,
            &self.content_blur.slots,
            self.gpu_timer.as_mut(),
        );
        self.timings.draw_batches = scratch.batches.len() as u32;
    }

    /// Sends the quads that changed since the last frame to the GPU.
    fn upload_quads(&mut self, quads: &[QuadInstance]) {
        upload_quads_diff(
            &mut self.quad_batch,
            &self.device,
            &self.queue,
            quads,
            &mut self.last_uploaded_quads,
            self.no_cache,
        );
        self.count_quads(quads);
    }

    /// Frame stats: how many box quads this frame draws and how much of the
    /// window they cover, counting the margin a shadow adds around a box.
    fn count_quads(&mut self, quads: &[QuadInstance]) {
        if !self.measuring {
            return;
        }
        let window = (self.size.width.max(1) * self.size.height.max(1)) as f32;
        let area: f32 = quads
            .iter()
            .map(|q| {
                let shadow = if q.shadow_color[3] > 0.0 {
                    let [ox, oy, blur, spread] = q.shadow_offset;
                    blur * 1.5 + 1.0 + spread.max(0.0) + ox.abs().max(oy.abs())
                } else {
                    0.0
                };
                let grow = shadow.max(2.0) * 2.0;
                (q.quad_size[0] + grow) * (q.quad_size[1] + grow)
            })
            .sum();
        self.timings.quads = quads.len() as u32;
        self.timings.quad_area = area / window;
    }
}

/// The window's draw list: the blur plan's, or `items` without blurred groups.
fn top_items<'a>(plan: Option<&'a BlurPlan>, items: &'a [Item]) -> &'a [Item] {
    plan.map_or(items, |plan| &plan.top)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod content_blur_tests;

#[cfg(test)]
mod dirty_caching_tests;
