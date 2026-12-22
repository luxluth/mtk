pub(crate) mod atlas;
pub(crate) mod blur;
pub(crate) mod content_blur;
pub(crate) mod damage;
pub(crate) mod pipelines;
pub(crate) mod quad_batch;
pub(crate) mod scene;
pub(crate) mod svg_cache;
pub(crate) mod text_batch;

use self::atlas::Atlas;
use self::blur::BlurPipeline;
use self::content_blur::{BlurPlan, ContentBlur, Item};
use self::damage::{DamageDecision, DamageRect, DamageTracker};
use self::pipelines::{ImmediateData, Pipelines};
use self::quad_batch::{QuadBatch, QuadInstance, SolidPushConstants};
use self::scene::SceneTarget;
use self::svg_cache::{SvgRasterPool, SvgRasterRequest};
use self::text_batch::{RenderTextData, TextBatch};
use crate::effects::Filter;
use crate::render::RenderCommandKind;
use crate::style::ScrollbarVisibility;
use std::collections::HashMap;
use std::sync::Arc;
use winit::event_loop::OwnedDisplayHandle;
use winit::window::Window;

pub struct CanvasGpuResource {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub bind_group: wgpu::BindGroup,
    pub width: u32,
    pub height: u32,
    pub format: wgpu::TextureFormat,
    pub revision: u64,
}

pub struct ImageSharedTexture {
    pub texture: wgpu::Texture,
    pub _view: wgpu::TextureView,
    pub bind_group: wgpu::BindGroup,
    pub _width: u32,
    pub _height: u32,
}

impl Drop for ImageSharedTexture {
    fn drop(&mut self) {
        self.texture.destroy();
    }
}

pub struct ImageGpuResource {
    pub shared: Arc<ImageSharedTexture>,
    pub image_id: u64,
}

pub struct SvgSharedTexture {
    pub texture: wgpu::Texture,
    pub _view: wgpu::TextureView,
    pub bind_group: wgpu::BindGroup,
    pub revision: u64,
}

pub struct SvgGpuResource {
    pub shared: Arc<SvgSharedTexture>,
    pub svg_id: u64,
    pub width: u32,
    pub height: u32,
    pub fit: crate::image::ObjectFit,
}

impl SvgGpuResource {
    #[inline]
    pub fn bind_group(&self) -> &wgpu::BindGroup {
        &self.shared.bind_group
    }

    #[inline]
    pub fn revision(&self) -> u64 {
        self.shared.revision
    }
}

pub struct Renderer {
    /// What the last `render` call spent its time on (frame stats).
    pub(crate) timings: crate::windowing::frame_stats::RenderTimings,
    gpu_timer: Option<crate::windowing::frame_stats::GpuTimer>,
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
    pub canvas_textures: HashMap<crate::Node, CanvasGpuResource>,
    pub image_textures: HashMap<crate::Node, ImageGpuResource>,
    pub image_gpu_cache: HashMap<u64, Arc<ImageSharedTexture>>,
    pub svg_textures: HashMap<crate::Node, SvgGpuResource>,
    pub svg_raster_cache: HashMap<(u64, u32, u32, crate::image::ObjectFit), Arc<SvgSharedTexture>>,
    pub(crate) svg_pool: SvgRasterPool,
    pub(crate) svg_generations: HashMap<crate::Node, u64>,
    pub(crate) svg_requested_sizes: HashMap<crate::Node, (u64, u32, u32, crate::image::ObjectFit)>,
    pub(crate) next_svg_gen: u64,
    next_resource_rev: u64,
    no_cache: bool,
    supports_view_formats: bool,
    pub(crate) scratch_quad_instances: Vec<QuadInstance>,
    last_uploaded_quads: Vec<QuadInstance>,
    scratch_items: Vec<Item>,
    scratch_group_batches: Vec<Vec<DrawBatch>>,
    scratch_batches_pass1: Vec<DrawBatch>,
    scratch_batches_pass3: Vec<DrawBatch>,
    scratch_batches: Vec<DrawBatch>,
    scratch_batch_bounds: Vec<[f32; 4]>,
    retained: RetainedScene,
    damage: DamageTracker,
    resource_topology_rev: u64,
}

#[derive(Default)]
struct RetainedScene {
    valid: bool,
    render_list_gen: u64,
    width: u32,
    height: u32,
    scale_factor: f32,
    focused_node: Option<crate::Node>,
    highlight_node: Option<crate::Node>,
    morph_suppressed_count: usize,
    has_backdrop_blur: bool,
    resource_topology_rev: u64,
    blur_plan: Option<BlurPlan>,
    /// `node -> (cmd_index, quad_start, quad_count, batch_idx)` for `DrawQuad` in `top`.
    quad_slots: HashMap<crate::Node, (usize, usize, usize, usize)>,
    /// `node -> (cmd_index, batch_idx)` for textured `DrawQuad` in `top`.
    tex_slots: HashMap<crate::Node, (usize, usize)>,
    /// Cached effective opacity per node, to detect ancestor opacity changes.
    node_opacity: HashMap<crate::Node, f32>,
    /// Cached `BackgroundClip::Text` flag per node.
    node_clip_text: HashMap<crate::Node, bool>,
    /// Nodes with `blur > 0.0` at the time `blur_plan` was built.
    blur_roots: std::collections::HashSet<crate::Node>,
    /// Nodes inside any `ContentBlur` group.
    blurred_members: std::collections::HashSet<crate::Node>,
    /// Nodes that emitted `ScrollbarV` or `ScrollbarH` in `top`.
    scrollbar_nodes: std::collections::HashSet<crate::Node>,
}

struct RetainPatchResult {
    blur_cached: u32,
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

impl Renderer {
    pub async fn new(
        display: OwnedDisplayHandle,
        window: Arc<dyn Window>,
        transparent: bool,
    ) -> Self {
        let size = window.surface_size();

        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_with_display_handle(
            Box::new(display),
        ));

        let surface = instance.create_surface(Arc::clone(&window)).unwrap();

        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::default(),
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
                apply_limit_buckets: false,
            })
            .await
            .unwrap();

        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("Primary GPU Device"),
                required_features: wgpu::Features::IMMEDIATES
                    // GPU frame timing, only when asked for.
                    | crate::windowing::frame_stats::GpuTimer::wanted_features(&adapter),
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
        let quad_batch = QuadBatch::new(&device);

        let svg_pool = SvgRasterPool::new(Arc::clone(&window));

        let gpu_timer = crate::windowing::frame_stats::GpuTimer::new(&device, &queue);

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
            canvas_textures: HashMap::new(),
            image_textures: HashMap::new(),
            image_gpu_cache: HashMap::new(),
            timings: Default::default(),
            gpu_timer,
            svg_textures: HashMap::new(),
            svg_raster_cache: HashMap::new(),
            svg_pool,
            svg_generations: HashMap::new(),
            svg_requested_sizes: HashMap::new(),
            next_svg_gen: 0,
            next_resource_rev: 1,
            no_cache: crate::windowing::frame_stats::no_cache_enabled(),
            supports_view_formats,
            scratch_quad_instances: Vec::with_capacity(1024),
            last_uploaded_quads: Vec::with_capacity(1024),
            scratch_items: Vec::with_capacity(256),
            scratch_group_batches: Vec::new(),
            scratch_batches_pass1: Vec::with_capacity(64),
            scratch_batches_pass3: Vec::with_capacity(64),
            scratch_batches: Vec::with_capacity(64),
            scratch_batch_bounds: Vec::with_capacity(64),
            retained: RetainedScene::default(),
            damage: DamageTracker::default(),
            resource_topology_rev: 1,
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
        {
            return true;
        }
        let canvases = context.canvases.borrow();
        let visible_canvas_count = canvases
            .keys()
            .filter(|&&n| !is_node_invisible(context, n))
            .count();
        if visible_canvas_count != self.canvas_textures.len()
            || canvases.iter().any(|(n, c)| {
                !is_node_invisible(context, *n)
                    && (c.dirty || !c.initialized || !self.canvas_textures.contains_key(n))
            })
        {
            return true;
        }
        let images = context.images.borrow();
        if images.len() != self.image_textures.len()
            || images.iter().any(|(n, (img, _))| {
                self.image_textures
                    .get(n)
                    .is_none_or(|r| r.image_id != img.id)
            })
        {
            return true;
        }
        let svgs = context.svgs.borrow();
        svgs.len() != self.svg_textures.len()
            || svgs.iter().any(|(n, (svg, fit))| {
                self.svg_textures
                    .get(n)
                    .is_none_or(|r| r.svg_id != svg.id || r.fit != *fit)
            })
    }

    fn configure_surface(&self) {
        self.surface.configure(&self.device, &self.config);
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

        let mut quad_instances = std::mem::take(&mut self.scratch_quad_instances);
        let mut batches = std::mem::take(&mut self.scratch_batches);
        let mut batch_bounds = std::mem::take(&mut self.scratch_batch_bounds);

        if let Some(patch_res) = try_retain_and_patch_scene(
            &mut self.retained,
            context,
            &cmds,
            &text_out,
            &self.text_batch.retained_ranges,
            self.size.width,
            self.size.height,
            self.resource_topology_rev,
            self.no_cache,
            &self.canvas_textures,
            &self.image_textures,
            &self.svg_textures,
            &mut quad_instances,
            &mut batches,
            &mut batch_bounds,
            &self.quad_batch,
            &mut self.last_uploaded_quads,
            &self.queue,
        ) {
            self.timings.blur_groups_cached += patch_res.blur_cached;
            self.count_quads(&quad_instances);
            compute_batch_bounds(
                &batches,
                &quad_instances,
                &self.text_batch.scratch_instances,
                self.size.width,
                self.size.height,
                &mut batch_bounds,
            );
            let group_rects = collect_group_rects(self.retained.blur_plan.as_ref(), None);
            let (dmg_pct, dmg_rects) = execute_single_pass_with_damage(
                &mut encoder,
                &self.device,
                &self.pipelines,
                &mut self.scene,
                &mut self.damage,
                &view,
                &batches,
                &batch_bounds,
                self.size.width,
                self.size.height,
                context.scale_factor.max(0.1),
                self.atlas.generation,
                self.no_cache,
                context,
                &cmds,
                &dirty_nodes,
                &group_rects,
                &self.text_batch.bind_group,
                &self.quad_batch.buffer,
                &self.canvas_textures,
                &self.image_textures,
                &self.svg_textures,
                &self.content_blur.slots,
                self.gpu_timer.as_mut(),
            );
            if self.scene.width == self.size.width && self.scene.height == self.size.height {
                self.scene_signature = None;
            }
            self.timings.damage_pct = dmg_pct;
            self.timings.damage_rects = dmg_rects;
            self.timings.draw_batches = batches.len() as u32;

            self.scratch_quad_instances = quad_instances;
            self.scratch_batches = batches;
            self.scratch_batch_bounds = batch_bounds;
        } else {
            // 3. Sort the render list into blurred groups, when a node is
            // blurred (`Style::blur`), and draw each group into its texture.
            let plan = content_blur::plan(context, &cmds, self.size.width, self.size.height);
            let mut all_items = std::mem::take(&mut self.scratch_items);
            all_items.clear();
            let top: &[Item] = match &plan {
                Some(plan) => &plan.top,
                None => {
                    all_items.extend((0..cmds.len()).map(Item::Cmd));
                    &all_items
                }
            };

            // 4. Determine if multi-pass background blur is required
            let first_vibrancy_index = top.iter().position(|item| match *item {
                Item::Cmd(i) => has_backdrop_blur(context, &cmds[i]),
                Item::Group(_) => false,
            });

            quad_instances.clear();
            let mut group_batches = std::mem::take(&mut self.scratch_group_batches);
            for b in &mut group_batches {
                b.clear();
            }
            if let Some(plan) = &plan {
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
                    &cmds,
                    context,
                    self.atlas.generation,
                    self.no_cache,
                    &self.canvas_textures,
                    &self.image_textures,
                    &self.svg_textures,
                    &mut self.content_blur,
                );
                if group_batches.len() < plan.groups.len() {
                    group_batches.resize_with(plan.groups.len(), Vec::new);
                }
                for (g, group) in plan.groups.iter().enumerate() {
                    if group.is_visible() && self.content_blur.is_group_dirty(g) {
                        prepare_items(
                            &group.items,
                            group.unclip,
                            &cmds,
                            Some(plan),
                            &self.content_blur,
                            self.size.width,
                            self.size.height,
                            &self.text_batch.retained_ranges,
                            &self.canvas_textures,
                            &self.image_textures,
                            &self.svg_textures,
                            context,
                            &mut quad_instances,
                            &mut group_batches[g],
                        );
                    }
                }
            }

            if let Some(split_idx) = first_vibrancy_index {
                self.retained.valid = false;
                self.damage.invalidate();
                let mut batches_pass1 = std::mem::take(&mut self.scratch_batches_pass1);
                batches_pass1.clear();
                let mut batches_pass3 = std::mem::take(&mut self.scratch_batches_pass3);
                batches_pass3.clear();

                for (items, b) in [
                    (&top[..split_idx], &mut batches_pass1),
                    (&top[split_idx..], &mut batches_pass3),
                ] {
                    prepare_items(
                        items,
                        None,
                        &cmds,
                        plan.as_ref(),
                        &self.content_blur,
                        self.size.width,
                        self.size.height,
                        &self.text_batch.retained_ranges,
                        &self.canvas_textures,
                        &self.image_textures,
                        &self.svg_textures,
                        context,
                        &mut quad_instances,
                        b,
                    );
                }

                prepare_debug_highlight(context, &mut quad_instances, &mut batches_pass3);

                upload_quads_diff(
                    &mut self.quad_batch,
                    &self.device,
                    &self.queue,
                    &quad_instances,
                    &mut self.last_uploaded_quads,
                    self.no_cache,
                );
                self.count_quads(&quad_instances);
                self.draw_blur_groups(&mut encoder, plan.as_ref(), &group_batches);

                // Ensure offscreen scene target and blur pyramid match window size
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
                if scene_resized || blur_resized {
                    self.scene_signature = None;
                }
                self.blur.ensure_pass0_bind_group(
                    &self.device,
                    &self.scene.view,
                    scene_resized || blur_resized,
                );

                // MULTI-PASS FROSTED GLASS PIPELINE //
                let bg_sig = batches_signature(
                    (self.size.width as u64) << 32 | self.size.height as u64,
                    &batches_pass1,
                    &quad_instances,
                    &self.text_batch.scratch_instances,
                    self.atlas.generation,
                    &self.canvas_textures,
                    &self.image_textures,
                    &self.svg_textures,
                    &self.content_blur.slots,
                );

                if !self.no_cache && self.scene_signature == Some(bg_sig) {
                    self.timings.backdrop_cached = true;
                } else {
                    // Pass 1: Render background scene into offscreen scene target
                    {
                        let mut scene_pass =
                            encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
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
                                timestamp_writes: self
                                    .gpu_timer
                                    .as_mut()
                                    .map(|t| t.pass("scene pass")),
                                occlusion_query_set: None,
                                multiview_mask: None,
                            });

                        execute_draw_batches(
                            &mut scene_pass,
                            &batches_pass1,
                            self.size.width,
                            self.size.height,
                            None,
                            &self.pipelines,
                            &self.pipelines.dummy_solid_bind_group,
                            &self.text_batch.bind_group,
                            &self.quad_batch.buffer,
                            &self.canvas_textures,
                            &self.image_textures,
                            &self.svg_textures,
                            &self.content_blur.slots,
                            self.gpu_timer.as_mut(),
                        );
                    }

                    // Pass 2: 5-pass Dual Kawase compute blur on background scene
                    self.blur
                        .execute(&mut encoder, self.size.width, self.size.height);
                    self.scene_signature = Some(bg_sig);
                }

                let blurred_solid_bind_group = self
                    .blur
                    .solid_bind_group()
                    .unwrap_or(&self.pipelines.dummy_solid_bind_group);

                // Pass 3: Blit sharp scene, render frosted glass quads and foreground onto surface
                {
                    let mut surface_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("Surface Foreground Pass"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &view,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::DontCare(unsafe {
                                    wgpu::LoadOpDontCare::enabled()
                                }),
                                store: wgpu::StoreOp::Store,
                            },
                            depth_slice: None,
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: self
                            .gpu_timer
                            .as_mut()
                            .map(|t| t.pass("foreground pass")),
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });

                    // Blit unblurred background scene onto surface
                    surface_pass.set_scissor_rect(
                        0,
                        0,
                        self.size.width.max(1),
                        self.size.height.max(1),
                    );
                    surface_pass.set_pipeline(&self.pipelines.blit);
                    surface_pass.set_bind_group(0, &self.scene.blit_bind_group, &[]);
                    surface_pass.draw(0..3, 0..1);
                    if let Some(timer) = self.gpu_timer.as_mut() {
                        timer.mark(&mut surface_pass, "scene blit");
                    }

                    execute_draw_batches(
                        &mut surface_pass,
                        &batches_pass3,
                        self.size.width,
                        self.size.height,
                        None,
                        &self.pipelines,
                        blurred_solid_bind_group,
                        &self.text_batch.bind_group,
                        &self.quad_batch.buffer,
                        &self.canvas_textures,
                        &self.image_textures,
                        &self.svg_textures,
                        &self.content_blur.slots,
                        self.gpu_timer.as_mut(),
                    );
                }

                self.scratch_quad_instances = quad_instances;
                self.scratch_items = all_items;
                self.scratch_group_batches = group_batches;
                self.scratch_batches_pass1 = batches_pass1;
                self.scratch_batches_pass3 = batches_pass3;
                self.scratch_batches = batches;
                self.scratch_batch_bounds = batch_bounds;
            } else {
                // SINGLE-PASS FAST PATH FOR NON-BLURRED SCENES //
                batches.clear();

                prepare_items_retained(
                    top,
                    None,
                    &cmds,
                    plan.as_ref(),
                    &self.content_blur,
                    self.size.width,
                    self.size.height,
                    &self.text_batch.retained_ranges,
                    &self.canvas_textures,
                    &self.image_textures,
                    &self.svg_textures,
                    context,
                    &mut quad_instances,
                    &mut batches,
                    (!self.no_cache).then_some(&mut self.retained),
                );

                prepare_debug_highlight(context, &mut quad_instances, &mut batches);

                upload_quads_diff(
                    &mut self.quad_batch,
                    &self.device,
                    &self.queue,
                    &quad_instances,
                    &mut self.last_uploaded_quads,
                    self.no_cache,
                );
                self.count_quads(&quad_instances);
                self.draw_blur_groups(&mut encoder, plan.as_ref(), &group_batches);

                let group_rects = collect_group_rects(plan.as_ref(), Some(&self.content_blur));
                if !self.no_cache {
                    self.retained.finish_build(
                        context,
                        plan,
                        self.size.width,
                        self.size.height,
                        self.resource_topology_rev,
                    );
                } else {
                    self.retained.valid = false;
                }
                compute_batch_bounds(
                    &batches,
                    &quad_instances,
                    &self.text_batch.scratch_instances,
                    self.size.width,
                    self.size.height,
                    &mut batch_bounds,
                );
                let (dmg_pct, dmg_rects) = execute_single_pass_with_damage(
                    &mut encoder,
                    &self.device,
                    &self.pipelines,
                    &mut self.scene,
                    &mut self.damage,
                    &view,
                    &batches,
                    &batch_bounds,
                    self.size.width,
                    self.size.height,
                    context.scale_factor.max(0.1),
                    self.atlas.generation,
                    self.no_cache,
                    context,
                    &cmds,
                    &dirty_nodes,
                    &group_rects,
                    &self.text_batch.bind_group,
                    &self.quad_batch.buffer,
                    &self.canvas_textures,
                    &self.image_textures,
                    &self.svg_textures,
                    &self.content_blur.slots,
                    self.gpu_timer.as_mut(),
                );
                self.scene_signature = None;
                self.timings.damage_pct = dmg_pct;
                self.timings.damage_rects = dmg_rects;
                self.timings.draw_batches = batches.len() as u32;

                self.scratch_quad_instances = quad_instances;
                self.scratch_items = all_items;
                self.scratch_group_batches = group_batches;
                self.scratch_batches = batches;
                self.scratch_batch_bounds = batch_bounds;
            }
        }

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

    fn update_all_textures_tracking(
        &mut self,
        context: &crate::Context,
        encoder: &mut wgpu::CommandEncoder,
    ) -> std::collections::HashSet<crate::Node> {
        let mut dirty = std::collections::HashSet::new();
        let prev_canvas: HashMap<crate::Node, u64> = self
            .canvas_textures
            .iter()
            .map(|(&n, r)| (n, r.revision))
            .collect();
        let prev_image: HashMap<crate::Node, u64> = self
            .image_textures
            .iter()
            .map(|(&n, r)| (n, r.image_id))
            .collect();
        let prev_svg: HashMap<crate::Node, (u64, u32, u32, u64)> = self
            .svg_textures
            .iter()
            .map(|(&n, r)| (n, (r.svg_id, r.width, r.height, r.revision())))
            .collect();

        self.update_canvas_textures(context, encoder);
        self.update_image_textures(context);
        self.update_svg_textures(context);

        for (&n, r) in &self.canvas_textures {
            if prev_canvas.get(&n) != Some(&r.revision) {
                dirty.insert(n);
            }
        }
        for (&n, r) in &self.image_textures {
            if prev_image.get(&n) != Some(&r.image_id) {
                dirty.insert(n);
            }
        }
        for (&n, r) in &self.svg_textures {
            if prev_svg.get(&n) != Some(&(r.svg_id, r.width, r.height, r.revision())) {
                dirty.insert(n);
            }
        }
        dirty
    }

    fn update_canvas_textures(
        &mut self,
        context: &crate::Context,
        encoder: &mut wgpu::CommandEncoder,
    ) {
        let (painted, any_requested_frame) = sync_canvas_textures(
            &self.device,
            &self.queue,
            &self.pipelines.texture_bind_group_layout,
            &self.pipelines.texture_sampler,
            &mut self.canvas_textures,
            &mut self.next_resource_rev,
            self.no_cache,
            self.supports_view_formats,
            context,
            encoder,
        );
        self.timings.canvases += painted;
        if any_requested_frame {
            self.window.request_redraw();
        }
    }

    fn update_image_textures(&mut self, context: &crate::Context) {
        self.upload_image_texture(context);
        self.image_textures
            .retain(|node, _| context.images.borrow().contains_key(node));
        if self.no_cache {
            self.image_gpu_cache.clear();
        } else {
            self.image_gpu_cache
                .retain(|_, shared| Arc::strong_count(shared) > 1);
        }
    }

    fn upload_image_texture(&mut self, context: &crate::Context) {
        let images = context.images.borrow();
        for (node, (image_data, _fit)) in images.iter() {
            let needs_upload = match self.image_textures.get(node) {
                Some(res) => res.image_id != image_data.id,
                None => true,
            };

            if needs_upload {
                if !self.no_cache
                    && let Some(shared) = self.image_gpu_cache.get(&image_data.id).cloned()
                {
                    self.image_textures.insert(
                        *node,
                        ImageGpuResource {
                            shared,
                            image_id: image_data.id,
                        },
                    );
                    continue;
                }

                self.timings.images += 1;
                let w = image_data.width.max(1);
                let h = image_data.height.max(1);
                let mipmaps = image_data.mipmaps();
                let mip_level_count = 1 + mipmaps.len() as u32;

                let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("Image Offscreen Texture"),
                    size: wgpu::Extent3d {
                        width: w,
                        height: h,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                });

                self.queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    &image_data.pixels,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(4 * w),
                        rows_per_image: Some(h),
                    },
                    wgpu::Extent3d {
                        width: w,
                        height: h,
                        depth_or_array_layers: 1,
                    },
                );

                for (idx, (mip_w, mip_h, mip_data)) in mipmaps.iter().enumerate() {
                    self.queue.write_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &texture,
                            mip_level: (idx + 1) as u32,
                            origin: wgpu::Origin3d::ZERO,
                            aspect: wgpu::TextureAspect::All,
                        },
                        mip_data,
                        wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(4 * mip_w),
                            rows_per_image: Some(*mip_h),
                        },
                        wgpu::Extent3d {
                            width: *mip_w,
                            height: *mip_h,
                            depth_or_array_layers: 1,
                        },
                    );
                }

                let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
                let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Image Bind Group"),
                    layout: &self.pipelines.texture_bind_group_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(&view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Sampler(
                                &self.pipelines.texture_sampler,
                            ),
                        },
                    ],
                });

                let shared = Arc::new(ImageSharedTexture {
                    texture,
                    _view: view,
                    bind_group,
                    _width: w,
                    _height: h,
                });
                if !self.no_cache {
                    self.image_gpu_cache
                        .insert(image_data.id, Arc::clone(&shared));
                }
                self.image_textures.insert(
                    *node,
                    ImageGpuResource {
                        shared,
                        image_id: image_data.id,
                    },
                );
            }
        }
    }

    fn upload_svg_texture(
        &mut self,
        node: crate::Node,
        svg_id: u64,
        width: u32,
        height: u32,
        fit: crate::image::ObjectFit,
        pixmap: resvg::tiny_skia::Pixmap,
    ) {
        self.next_resource_rev = self.next_resource_rev.wrapping_add(1);
        let revision = self.next_resource_rev;
        if let Some(existing) = self.svg_textures.get_mut(&node)
            && existing.width == width
            && existing.height == height
            && Arc::strong_count(&existing.shared) == 1
        {
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &existing.shared.texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                pixmap.data(),
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(4 * width),
                    rows_per_image: Some(height),
                },
                wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
            );
            let old_key = (
                existing.svg_id,
                existing.width,
                existing.height,
                existing.fit,
            );
            self.svg_raster_cache.remove(&old_key);
            if let Some(shared) = Arc::get_mut(&mut existing.shared) {
                shared.revision = revision;
            }
            existing.svg_id = svg_id;
            existing.fit = fit;
            if !self.no_cache {
                self.svg_raster_cache
                    .insert((svg_id, width, height, fit), Arc::clone(&existing.shared));
            }
            return;
        }

        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("SVG Rendered Texture"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });

        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            pixmap.data(),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4 * width),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );

        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("SVG Bind Group"),
            layout: &self.pipelines.texture_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.pipelines.texture_sampler),
                },
            ],
        });

        let shared = Arc::new(SvgSharedTexture {
            texture,
            _view: view,
            bind_group,
            revision,
        });
        if !self.no_cache {
            self.svg_raster_cache
                .insert((svg_id, width, height, fit), Arc::clone(&shared));
        }
        self.svg_textures.insert(
            node,
            SvgGpuResource {
                shared,
                svg_id,
                width,
                height,
                fit,
            },
        );
    }

    fn update_svg_textures(&mut self, context: &crate::Context) {
        self.svg_textures
            .retain(|node, _| context.svgs.borrow().contains_key(node));
        if self.no_cache {
            self.svg_raster_cache.clear();
        } else {
            self.svg_raster_cache
                .retain(|_, shared| Arc::strong_count(shared) > 1);
        }
        self.svg_generations
            .retain(|node, _| context.svgs.borrow().contains_key(node));
        self.svg_requested_sizes
            .retain(|node, _| context.svgs.borrow().contains_key(node));

        while let Some(res) = self.svg_pool.try_recv() {
            if let Some(&expected_gen) = self.svg_generations.get(&res.node)
                && expected_gen == res.generation
                && let Some(pixmap) = res.pixmap
            {
                self.upload_svg_texture(
                    res.node,
                    res.svg_id,
                    res.target_w,
                    res.target_h,
                    res.fit,
                    pixmap,
                );
            }
        }

        let scale_factor = context.scale_factor.max(0.1);
        let svgs = context.svgs.borrow();
        for (node, (svg_data, fit)) in svgs.iter() {
            if let Some(computed) = node.get_computed(context) {
                let target_w = ((computed.w * scale_factor).round() as u32).max(1);
                let target_h = ((computed.h * scale_factor).round() as u32).max(1);

                match self.svg_textures.get(node) {
                    None => {
                        if !self.no_cache
                            && let Some(shared) = self
                                .svg_raster_cache
                                .get(&(svg_data.id, target_w, target_h, *fit))
                                .cloned()
                        {
                            self.svg_textures.insert(
                                *node,
                                SvgGpuResource {
                                    shared,
                                    svg_id: svg_data.id,
                                    width: target_w,
                                    height: target_h,
                                    fit: *fit,
                                },
                            );
                            self.svg_requested_sizes
                                .insert(*node, (svg_data.id, target_w, target_h, *fit));
                        } else {
                            self.timings.svgs_sync += 1;
                            if let Some(pixmap) =
                                svg_data.render_to_pixmap(target_w, target_h, *fit)
                            {
                                self.upload_svg_texture(
                                    *node,
                                    svg_data.id,
                                    target_w,
                                    target_h,
                                    *fit,
                                    pixmap,
                                );
                                self.svg_requested_sizes
                                    .insert(*node, (svg_data.id, target_w, target_h, *fit));
                            }
                        }
                    }
                    Some(res) => {
                        let needs_update = res.svg_id != svg_data.id
                            || res.fit != *fit
                            || res.width != target_w
                            || res.height != target_h;

                        if needs_update {
                            if !self.no_cache
                                && let Some(shared) = self
                                    .svg_raster_cache
                                    .get(&(svg_data.id, target_w, target_h, *fit))
                                    .cloned()
                            {
                                self.svg_textures.insert(
                                    *node,
                                    SvgGpuResource {
                                        shared,
                                        svg_id: svg_data.id,
                                        width: target_w,
                                        height: target_h,
                                        fit: *fit,
                                    },
                                );
                                self.svg_requested_sizes
                                    .insert(*node, (svg_data.id, target_w, target_h, *fit));
                                continue;
                            }
                            let requested = self.svg_requested_sizes.get(node).copied();
                            if requested != Some((svg_data.id, target_w, target_h, *fit)) {
                                self.next_svg_gen += 1;
                                let generation = self.next_svg_gen;
                                self.svg_generations.insert(*node, generation);
                                self.svg_requested_sizes
                                    .insert(*node, (svg_data.id, target_w, target_h, *fit));

                                self.timings.svgs_async += 1;
                                self.svg_pool.schedule(SvgRasterRequest {
                                    node: *node,
                                    svg_data: svg_data.clone(),
                                    target_w,
                                    target_h,
                                    fit: *fit,
                                    generation,
                                });
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The pixels a clip lets through, as `[x0, y0, x1, y1]`: those whose centre is
/// in it, as the box shader decides. Text and textures, clipped by a scissor,
/// then end on the same pixel as the boxes under and over them.
fn clip_pixels(clip: crate::style::Rect) -> [f32; 4] {
    [
        (clip.x - 0.5).ceil(),
        (clip.y - 0.5).ceil(),
        (clip.x + clip.w + 0.5).floor(),
        (clip.y + clip.h + 0.5).floor(),
    ]
}

fn compute_scissor_rect(
    clip: crate::style::Rect,
    screen_width: u32,
    screen_height: u32,
) -> Option<(u32, u32, u32, u32)> {
    let max_w = screen_width as f32;
    let max_h = screen_height as f32;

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

#[inline]
pub(crate) fn compute_draw_opacity(context: &crate::Context, mut node: crate::Node) -> (f32, f32) {
    let mut local_alpha = 1.0;
    let mut full_alpha = 1.0;
    let mut inside_blur = false;
    loop {
        if let Some(eff) = context.effects.get(&node) {
            if eff.blur > 0.0 {
                inside_blur = true;
            }
            full_alpha *= eff.opacity;
            if !inside_blur {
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

#[inline]
/// Where `node` draws the layout-space point `pt` (logical pixels), from the
/// render list's world transform.
#[cfg(test)]
pub(crate) fn transform_node_point(
    context: &mut crate::Context,
    node: crate::Node,
    pt: (f32, f32),
) -> (f32, f32) {
    context.build_render_list(crate::style::Rect {
        x: 0.0,
        y: 0.0,
        w: 10_000.0,
        h: 10_000.0,
    });
    context.layout.world_transform(node.0).apply(pt.0, pt.1)
}

enum DrawBatch {
    SolidQuads {
        start: u32,
        count: u32,
    },
    TextGlyphs {
        start: u32,
        count: u32,
        clip: Option<crate::style::Rect>,
    },
    CanvasTexture {
        node: crate::Node,
        immediate: ImmediateData,
        clip: Option<crate::style::Rect>,
    },
    ImageTexture {
        node: crate::Node,
        immediate: ImmediateData,
        clip: Option<crate::style::Rect>,
    },
    SvgTexture {
        node: crate::Node,
        immediate: ImmediateData,
        clip: Option<crate::style::Rect>,
    },
    /// A blurred group's texture (see [`content_blur`]), by its slot.
    BlurredGroup {
        slot: usize,
        immediate: ImmediateData,
        clip: Option<crate::style::Rect>,
    },
}

#[inline]
fn push_solid_quad(
    quad_instances: &mut Vec<QuadInstance>,
    draw_batches: &mut Vec<DrawBatch>,
    instance: QuadInstance,
) {
    let instance_idx = quad_instances.len() as u32;
    quad_instances.push(instance);
    if let Some(DrawBatch::SolidQuads { count, .. }) = draw_batches.last_mut() {
        *count += 1;
    } else {
        draw_batches.push(DrawBatch::SolidQuads {
            start: instance_idx,
            count: 1,
        });
    }
}

/// Whether `node` gets the focus ring: it holds focus and no modal or
/// blocking layer that leaves it out is showing.
fn focus_ring_visible(context: &crate::Context, node: crate::Node) -> bool {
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

/// The corner radii (tl, tr, br, bl, logical pixels) of the rounded clip a
/// command is drawn through: `clip` (logical, screen space) rounded at each
/// corner it shares with the padding box of a rounded `overflow: hidden`
/// ancestor of `clip_node`. Every clipping ancestor up to an unclipped one
/// counts, and a corner keeps the largest radius among them, since the clips
/// intersect. Corners match within half a device pixel, as pixel snapping
/// moves box edges but not borders; the radius shrinks by the offset. A
/// corner an outer clip cuts off stays square, as does one under a rotated
/// or skewed clip.
fn rounded_clip_radii(
    context: &crate::Context,
    clip_node: crate::Node,
    clip: crate::style::Rect,
) -> [f32; 4] {
    let eps = 0.5 / context.scale_factor.max(0.1) + 0.01;
    let corners = [
        (clip.x, clip.y),
        (clip.x + clip.w, clip.y),
        (clip.x + clip.w, clip.y + clip.h),
        (clip.x, clip.y + clip.h),
    ];
    let mut radii = [0.0f32; 4];
    let mut current = Some(clip_node);
    while let Some(node) = current {
        // Borrowed, not cloned: this runs for every clipped command.
        let cons = context.layout.get_constraints(node.0);
        if cons.is_some_and(|c| {
            matches!(
                c.overflow,
                crate::style::Overflow::Hidden | crate::style::Overflow::Scroll
            )
        }) && let Some(comp) = node.get_computed(context)
            && let Some(eff) = context.effects.get(&node)
        {
            let r = eff.border.radius.resolve(comp.w, comp.h, &context.units());
            if r.tl > 0.0 || r.tr > 0.0 || r.br > 0.0 || r.bl > 0.0 {
                let world = context.layout.world_transform(node.0);
                // Only axis-aligned clips under a uniform scale keep round corners.
                let scale = world.a;
                let uniform = world.b == 0.0 && world.c == 0.0 && (world.a - world.d).abs() < 1e-4;
                if uniform && scale > 0.0 {
                    let outer = css_corner_radii([r.tl, r.tr, r.br, r.bl], comp.w, comp.h);
                    let bd = comp.border;
                    // `overflow-clip-margin` grows the clip, and a round corner
                    // with it, the way a shadow's spread does.
                    let m = cons
                        .filter(|c| c.overflow == crate::style::Overflow::Hidden)
                        .map_or(0.0, |c| c.overflow_clip_margin.max(0.0));
                    let grow = |v: f32| if v > 0.0 { v + m } else { 0.0 };
                    let inner_radii = [
                        grow((outer[0] - bd.top.max(bd.left)).max(0.0)),
                        grow((outer[1] - bd.top.max(bd.right)).max(0.0)),
                        grow((outer[2] - bd.bottom.max(bd.right)).max(0.0)),
                        grow((outer[3] - bd.bottom.max(bd.left)).max(0.0)),
                    ];
                    let inner = world.bounds(crate::style::Rect {
                        x: comp.x + bd.left - m,
                        y: comp.y + bd.top - m,
                        w: comp.w - bd.left - bd.right + 2.0 * m,
                        h: comp.h - bd.top - bd.bottom + 2.0 * m,
                    });
                    let inner_corners = [
                        (inner.x, inner.y),
                        (inner.x + inner.w, inner.y),
                        (inner.x + inner.w, inner.y + inner.h),
                        (inner.x, inner.y + inner.h),
                    ];
                    for k in 0..4 {
                        if inner_radii[k] <= 0.0
                            || (inner_corners[k].0 - corners[k].0).abs() > eps
                            || (inner_corners[k].1 - corners[k].1).abs() > eps
                        {
                            continue;
                        }
                        let (dx, dy) = match k {
                            0 => (
                                corners[0].0 - inner_corners[0].0,
                                corners[0].1 - inner_corners[0].1,
                            ),
                            1 => (
                                inner_corners[1].0 - corners[1].0,
                                corners[1].1 - inner_corners[1].1,
                            ),
                            2 => (
                                inner_corners[2].0 - corners[2].0,
                                inner_corners[2].1 - corners[2].1,
                            ),
                            _ => (
                                corners[3].0 - inner_corners[3].0,
                                inner_corners[3].1 - corners[3].1,
                            ),
                        };
                        let inset = dx.max(0.0).max(dy.max(0.0));
                        let rad = (inner_radii[k] * scale - inset).max(0.0);
                        radii[k] = radii[k].max(rad);
                    }
                }
            }
        }
        if cons.is_some_and(|c| c.unclipped) {
            break;
        }
        current = node.parent(context);
    }
    radii
}

/// Scales corner radii (tl, tr, br, bl) the CSS way: when two adjacent radii
/// add up to more than their side, all four shrink by the same factor.
fn css_corner_radii(r: [f32; 4], w: f32, h: f32) -> [f32; 4] {
    let ratio = |side: f32, a: f32, b: f32| if a + b > 0.0 { side / (a + b) } else { 1.0 };
    let f = 1.0f32
        .min(ratio(w, r[0], r[1]))
        .min(ratio(w, r[3], r[2]))
        .min(ratio(h, r[0], r[3]))
        .min(ratio(h, r[1], r[2]))
        .max(0.0);
    r.map(|v| v.max(0.0) * f)
}

/// Packs clip radii (tl, tr, br, bl, physical pixels) two per float, in
/// quarter pixels up to 1023.75: integers below 2^24, so floats carry them
/// exactly. The solid shader unpacks them from `effects.yz`.
fn pack_clip_radii(r: [f32; 4]) -> [f32; 2] {
    let q = |v: f32| (v * 4.0).round().clamp(0.0, 4095.0) as u32;
    [
        (q(r[0]) + q(r[1]) * 4096) as f32,
        (q(r[2]) + q(r[3]) * 4096) as f32,
    ]
}

/// The texture shader's `premultiplied` mode for a canvas: 0 for straight
/// alpha; 1 for a premultiplied pixel buffer (or non-sRGB GPU canvas), whose
/// bytes are sRGB-encoded and premultiplied as they are; 2 for a premultiplied
/// GPU painter on an sRGB target, which premultiplied linear colors before
/// encoding.
fn canvas_premultiplied_mode(
    context: &crate::Context,
    node: crate::Node,
    canvas_textures: &HashMap<crate::Node, CanvasGpuResource>,
) -> f32 {
    use crate::ui::widgets::CanvasPainterKind;
    match context.canvases.borrow().get(&node) {
        Some(data) if data.premultiplied => match data.painter {
            CanvasPainterKind::Pixel(_) => 1.0,
            CanvasPainterKind::Wgpu(_) => {
                if canvas_textures
                    .get(&node)
                    .is_some_and(|r| r.format.has_srgb_suffix())
                {
                    2.0
                } else {
                    1.0
                }
            }
        },
        _ => 0.0,
    }
}

/// [`prepare_commands`] for a whole page: nothing drawn unclipped.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn prepare_command_slice<'a, I>(
    commands: I,
    screen_width: u32,
    screen_height: u32,
    text_ranges: &HashMap<usize, RenderTextData>,
    canvas_textures: &HashMap<crate::Node, CanvasGpuResource>,
    image_textures: &HashMap<crate::Node, ImageGpuResource>,
    svg_textures: &HashMap<crate::Node, SvgGpuResource>,
    context: &crate::Context,
    quad_instances: &mut Vec<QuadInstance>,
    draw_batches: &mut Vec<DrawBatch>,
) where
    I: Iterator<Item = (usize, crate::render::RenderCommand<'a>)>,
{
    prepare_commands(
        commands,
        None,
        screen_width,
        screen_height,
        text_ranges,
        canvas_textures,
        image_textures,
        svg_textures,
        context,
        quad_instances,
        draw_batches,
    );
}

/// Turns render commands into quads and draw batches. A command clipped by
/// `unclip` (the clipping node a blurred group is shown through) is drawn
/// unclipped: the group's composite takes that clip.
#[allow(clippy::too_many_arguments)]
fn prepare_commands<'a, I>(
    commands: I,
    unclip: Option<crate::Node>,
    screen_width: u32,
    screen_height: u32,
    text_ranges: &HashMap<usize, RenderTextData>,
    canvas_textures: &HashMap<crate::Node, CanvasGpuResource>,
    image_textures: &HashMap<crate::Node, ImageGpuResource>,
    svg_textures: &HashMap<crate::Node, SvgGpuResource>,
    context: &crate::Context,
    quad_instances: &mut Vec<QuadInstance>,
    draw_batches: &mut Vec<DrawBatch>,
) where
    I: Iterator<Item = (usize, crate::render::RenderCommand<'a>)>,
{
    let screen_w_f32 = screen_width as f32;
    let screen_h_f32 = screen_height as f32;
    let scale_factor = context.scale_factor.max(0.1);

    // Rounded clips, by clipping node: one walk up the tree per node.
    let mut rounded_clips: HashMap<crate::Node, [f32; 4]> = HashMap::new();
    // The quads the previous command pushed, from this index on, are drawn
    // through these packed clip radii.
    let mut pending_clip_radii: Option<(usize, [f32; 2])> = None;
    let apply_clip_radii = |quads: &mut Vec<QuadInstance>, pending: Option<(usize, [f32; 2])>| {
        if let Some((from, packed)) = pending {
            for q in &mut quads[from..] {
                q.effects[1] = packed[0];
                q.effects[2] = packed[1];
            }
        }
    };

    for (cmd_index, cmd) in commands {
        apply_clip_radii(quad_instances, pending_clip_radii.take());
        let has_clip = cmd.has_clip() && (unclip.is_none() || cmd.clip_node() != unclip);
        let clip_rect = if has_clip {
            let c = cmd.clip();
            let cx = c.x * scale_factor;
            let cy = c.y * scale_factor;
            let cw = c.w * scale_factor;
            let ch = c.h * scale_factor;
            if cw <= 0.0
                || ch <= 0.0
                || cx >= screen_w_f32
                || cy >= screen_h_f32
                || cx + cw <= 0.0
                || cy + ch <= 0.0
            {
                continue;
            }
            [cx, cy, cw, ch]
        } else {
            [-1.0, -1.0, -1.0, -1.0]
        };
        // Physical clip radii (tl, tr, br, bl); zero when the clip is square.
        let clip_radii = match cmd.clip_node() {
            Some(clip_node) if has_clip => rounded_clips
                .entry(clip_node)
                .or_insert_with(|| rounded_clip_radii(context, clip_node, cmd.clip()))
                .map(|r| r * scale_factor),
            _ => [0.0; 4],
        };
        if clip_radii.iter().any(|r| *r > 0.0) {
            pending_clip_radii = Some((quad_instances.len(), pack_clip_radii(clip_radii)));
        }

        if cmd.kind() == RenderCommandKind::DrawQuad {
            let node = cmd.node();
            let (effective_alpha, full_alpha) = compute_draw_opacity(context, node);
            if full_alpha <= 0.0 || effective_alpha <= 0.0 {
                continue;
            }
            let computed = cmd.computed();
            // Borrowed: a copy is only needed when a morph hides the box.
            let stored = context.effects.get(&node);
            let effects: std::borrow::Cow<'_, crate::effects::Effects> =
                if context.morph_suppressed_nodes.contains(&node) {
                    let mut e = stored.cloned().unwrap_or_default();
                    e.background = crate::Background::Color(crate::Color::transparent);
                    e.box_shadow = crate::BoxShadow::default();
                    e.additional_shadows.clear();
                    e.border.color = crate::Color::transparent;
                    std::borrow::Cow::Owned(e)
                } else {
                    match stored {
                        Some(e) => std::borrow::Cow::Borrowed(e),
                        None => std::borrow::Cow::Owned(Default::default()),
                    }
                };
            // Geometry stays in (physical) layout space; the node's world
            // transform maps it to the screen on the GPU.
            let world = cmd.transform().scaled_space(scale_factor);
            let scaled_w = computed.w * scale_factor;
            let scaled_h = computed.h * scale_factor;
            let scaled_x = computed.x * scale_factor;
            let scaled_y = computed.y * scale_factor;

            let border_widths = [
                computed.border.top * scale_factor,
                computed.border.right * scale_factor,
                computed.border.bottom * scale_factor,
                computed.border.left * scale_factor,
            ];

            let padding_widths = [
                computed.padding.top * scale_factor,
                computed.padding.right * scale_factor,
                computed.padding.bottom * scale_factor,
                computed.padding.left * scale_factor,
            ];

            let bg_clip_val = match effects.background_clip {
                crate::effects::BackgroundClip::BorderBox => 0.0,
                crate::effects::BackgroundClip::PaddingBox => 1.0,
                crate::effects::BackgroundClip::ContentBox => 2.0,
                crate::effects::BackgroundClip::Text => 3.0,
            };

            let mut vibrancy = 0.0;
            let mut passes = 0.0;
            for f in &effects.filters {
                match *f {
                    Filter::Blur {
                        vibrancy: v,
                        passes: p,
                        ..
                    } => {
                        vibrancy = v;
                        passes = p;
                    }
                }
            }

            // Resolved against the box: a percentage of its shorter side.
            let r = effects
                .border
                .radius
                .resolve(computed.w, computed.h, &context.units())
                .scaled(scale_factor);
            let border_radii = [r.tl, r.tr, r.br, r.bl];

            let shadow_scale = scale_factor;
            let units = context.units();
            let make_shadow_data = |s: &crate::effects::BoxShadow| {
                // Resolved against the box, then to physical pixels.
                let g = s.resolve(computed.w, computed.h, &units);
                let offset = [
                    g.offset[0] * shadow_scale,
                    g.offset[1] * shadow_scale,
                    g.blur_radius * shadow_scale,
                    g.spread_radius * shadow_scale,
                ];
                let params = [if s.inset { 1.0 } else { 0.0 }, 0.0, 0.0, effective_alpha];
                let color: [f32; 4] = s.color.into();
                (offset, params, color)
            };

            for s in effects.additional_shadows.iter().rev() {
                let (s_offset, s_params, s_color) = make_shadow_data(s);
                let shadow_quad = QuadInstance::solid(
                    [scaled_x, scaled_y],
                    [scaled_w, scaled_h],
                    [0.0; 4],
                    border_radii,
                    [0.0; 4],
                    [0.0; 4],
                    s_color,
                    s_offset,
                    s_params,
                    [0.0; 4],
                    clip_rect,
                );
                push_solid_quad(
                    quad_instances,
                    draw_batches,
                    shadow_quad.with_transform(&world),
                );
            }

            let (prim_offset, prim_params, prim_color) = make_shadow_data(&effects.box_shadow);

            if canvas_textures.contains_key(&node) {
                let premultiplied = canvas_premultiplied_mode(context, node, canvas_textures);
                let immediate = ImmediateData {
                    color: [1.0, 1.0, 1.0, 1.0],
                    pos: [scaled_x, scaled_y],
                    screen_size: [screen_w_f32, screen_h_f32],
                    quad_size: [scaled_w, scaled_h],
                    alpha: effective_alpha,
                    premultiplied,
                    border_radii,
                    border_color: effects.border.color.into(),
                    shadow_color: prim_color,
                    border_widths,
                    shadow_offset: [prim_offset[0], prim_offset[1]],
                    shadow_blur: prim_offset[2],
                    shadow_spread: prim_offset[3],
                    shadow_inset: prim_params[0],
                    vibrancy,
                    vibrancy_darkness: 0.0,
                    passes,
                    image_rect: [0.0; 4],
                    transform: [1.0, 0.0, 0.0, 1.0],
                    translate: [0.0; 2],
                    _pad1: [0.0; 2],
                    clip_rect,
                    clip_radii,
                };
                let immediate = immediate.with_transform(&world);
                draw_batches.push(DrawBatch::CanvasTexture {
                    node,
                    immediate,
                    clip: if has_clip {
                        let c = cmd.clip();
                        Some(crate::style::Rect {
                            x: c.x * scale_factor,
                            y: c.y * scale_factor,
                            w: c.w * scale_factor,
                            h: c.h * scale_factor,
                        })
                    } else {
                        None
                    },
                });
            } else if image_textures.contains_key(&node) {
                let image_rect = context
                    .images
                    .borrow()
                    .get(&node)
                    .map(|(data, fit)| {
                        object_fit_rect(
                            *fit,
                            data.width as f32,
                            data.height as f32,
                            scaled_w,
                            scaled_h,
                        )
                    })
                    .unwrap_or([0.0; 4]);
                let immediate = ImmediateData {
                    color: [1.0, 1.0, 1.0, 1.0],
                    pos: [scaled_x, scaled_y],
                    screen_size: [screen_w_f32, screen_h_f32],
                    quad_size: [scaled_w, scaled_h],
                    alpha: effective_alpha,
                    premultiplied: 0.0,
                    border_radii,
                    border_color: effects.border.color.into(),
                    shadow_color: prim_color,
                    border_widths,
                    shadow_offset: [prim_offset[0], prim_offset[1]],
                    shadow_blur: prim_offset[2],
                    shadow_spread: prim_offset[3],
                    shadow_inset: prim_params[0],
                    vibrancy,
                    vibrancy_darkness: 0.0,
                    passes,
                    image_rect,
                    transform: [1.0, 0.0, 0.0, 1.0],
                    translate: [0.0; 2],
                    _pad1: [0.0; 2],
                    clip_rect,
                    clip_radii,
                };
                let immediate = immediate.with_transform(&world);
                draw_batches.push(DrawBatch::ImageTexture {
                    node,
                    immediate,
                    clip: if has_clip {
                        let c = cmd.clip();
                        Some(crate::style::Rect {
                            x: c.x * scale_factor,
                            y: c.y * scale_factor,
                            w: c.w * scale_factor,
                            h: c.h * scale_factor,
                        })
                    } else {
                        None
                    },
                });
            } else if svg_textures.contains_key(&node) {
                let (svg_pos, svg_size, svg_world) =
                    svg_quad(scaled_x, scaled_y, scaled_w, scaled_h, &world);
                let immediate = ImmediateData {
                    color: [1.0, 1.0, 1.0, 1.0],
                    pos: svg_pos,
                    screen_size: [screen_w_f32, screen_h_f32],
                    quad_size: svg_size,
                    alpha: effective_alpha,
                    // resvg rasterizes premultiplied.
                    premultiplied: 1.0,
                    border_radii,
                    border_color: effects.border.color.into(),
                    shadow_color: prim_color,
                    border_widths,
                    shadow_offset: [prim_offset[0], prim_offset[1]],
                    shadow_blur: prim_offset[2],
                    shadow_spread: prim_offset[3],
                    shadow_inset: prim_params[0],
                    vibrancy,
                    vibrancy_darkness: 0.0,
                    passes,
                    image_rect: [0.0; 4],
                    transform: [1.0, 0.0, 0.0, 1.0],
                    translate: [0.0; 2],
                    _pad1: [0.0; 2],
                    clip_rect,
                    clip_radii,
                };
                let immediate = immediate.with_transform(&svg_world);
                draw_batches.push(DrawBatch::SvgTexture {
                    node,
                    immediate,
                    clip: if has_clip {
                        let c = cmd.clip();
                        Some(crate::style::Rect {
                            x: c.x * scale_factor,
                            y: c.y * scale_factor,
                            w: c.w * scale_factor,
                            h: c.h * scale_factor,
                        })
                    } else {
                        None
                    },
                });
            } else {
                let (color, grad_color, grad_color2, grad_params, grad_stops) =
                    match &effects.background {
                        crate::Background::Color(c) => (
                            (*c).into(),
                            [0.0; 4],
                            [0.0; 4],
                            [0.0; 4],
                            [0.0, 1.0, 1.0, 1.0],
                        ),
                        crate::Background::Linear(lin) => {
                            let (c0, c1, c2, p0, p1, p2, num) = match lin.stops.len() {
                                0 => ([0.0; 4], [0.0; 4], [0.0; 4], 0.0, 1.0, 1.0, 0.0),
                                1 => (
                                    lin.stops[0].color.into(),
                                    [0.0; 4],
                                    [0.0; 4],
                                    0.0,
                                    1.0,
                                    1.0,
                                    1.0,
                                ),
                                2 => (
                                    lin.stops[0].color.into(),
                                    lin.stops[1].color.into(),
                                    [0.0; 4],
                                    lin.stops[0].position,
                                    lin.stops[1].position,
                                    1.0,
                                    2.0,
                                ),
                                _ => (
                                    lin.stops[0].color.into(),
                                    lin.stops[1].color.into(),
                                    lin.stops[2].color.into(),
                                    lin.stops[0].position,
                                    lin.stops[1].position,
                                    lin.stops[2].position,
                                    3.0,
                                ),
                            };
                            (c0, c1, c2, [1.0, lin.angle, 0.0, 0.0], [p0, p1, p2, num])
                        }
                        crate::Background::Radial(rad) => {
                            let (c0, c1, c2, p0, p1, p2, num) = match rad.stops.len() {
                                0 => ([0.0; 4], [0.0; 4], [0.0; 4], 0.0, 1.0, 1.0, 0.0),
                                1 => (
                                    rad.stops[0].color.into(),
                                    [0.0; 4],
                                    [0.0; 4],
                                    0.0,
                                    1.0,
                                    1.0,
                                    1.0,
                                ),
                                2 => (
                                    rad.stops[0].color.into(),
                                    rad.stops[1].color.into(),
                                    [0.0; 4],
                                    rad.stops[0].position,
                                    rad.stops[1].position,
                                    1.0,
                                    2.0,
                                ),
                                _ => (
                                    rad.stops[0].color.into(),
                                    rad.stops[1].color.into(),
                                    rad.stops[2].color.into(),
                                    rad.stops[0].position,
                                    rad.stops[1].position,
                                    rad.stops[2].position,
                                    3.0,
                                ),
                            };
                            (
                                c0,
                                c1,
                                c2,
                                [2.0, rad.center.0, rad.center.1, rad.radius],
                                [p0, p1, p2, num],
                            )
                        }
                    };
                // Most boxes are layout containers that draw nothing, yet a
                // quad would run the box shader over their whole area (and
                // pages nest several window-sized ones): skip them.
                let border_color: [f32; 4] = effects.border.color.into();
                let draws_background = bg_clip_val < 2.5
                    && (color[3] > 0.0 || grad_color[3] > 0.0 || grad_color2[3] > 0.0);
                let draws_border = border_color[3] > 0.0 && border_widths.iter().any(|w| *w > 0.0);
                let draws_shadow = prim_color[3] > 0.0;
                let draws_something =
                    draws_background || draws_border || draws_shadow || vibrancy > 0.0;
                if draws_something && effective_alpha > 0.0 {
                    let quad = QuadInstance {
                        pos: [scaled_x, scaled_y],
                        quad_size: [scaled_w, scaled_h],
                        color,
                        border_radii,
                        border_color: effects.border.color.into(),
                        border_widths,
                        shadow_color: prim_color,
                        shadow_offset: prim_offset,
                        shadow_params: prim_params,
                        effects: [vibrancy, 0.0, 0.0, bg_clip_val],
                        clip_rect,
                        gradient_color: grad_color,
                        gradient_color2: grad_color2,
                        gradient_params: grad_params,
                        gradient_stops: grad_stops,
                        padding_widths,
                        transform: [1.0, 0.0, 0.0, 1.0],
                    }
                    .with_transform(&world);
                    push_solid_quad(quad_instances, draw_batches, quad);
                }
            }

            if focus_ring_visible(context, node) {
                let ring_thickness = 2.0 * scale_factor;
                let ring_radii = [
                    border_radii[0] + ring_thickness,
                    border_radii[1] + ring_thickness,
                    border_radii[2] + ring_thickness,
                    border_radii[3] + ring_thickness,
                ];
                let ring_quad = QuadInstance::solid(
                    [scaled_x - ring_thickness, scaled_y - ring_thickness],
                    [
                        scaled_w + ring_thickness * 2.0,
                        scaled_h + ring_thickness * 2.0,
                    ],
                    [0.0; 4],
                    ring_radii,
                    [0.0, 0.47, 1.0, 1.0],
                    [ring_thickness; 4],
                    [0.0; 4],
                    [0.0; 4],
                    [0.0, 0.0, 0.0, effective_alpha],
                    [0.0; 4],
                    clip_rect,
                );
                push_solid_quad(
                    quad_instances,
                    draw_batches,
                    ring_quad.with_transform(&world),
                );
            }
        } else if cmd.kind() == RenderCommandKind::Text {
            let text_clip = if has_clip {
                let c = cmd.clip();
                Some(crate::style::Rect {
                    x: c.x * scale_factor,
                    y: c.y * scale_factor,
                    w: c.w * scale_factor,
                    h: c.h * scale_factor,
                })
            } else {
                None
            };

            if let Some(range) = text_ranges.get(&cmd_index) {
                if range.alpha <= 0.0 {
                    continue;
                }
                let text_world = range.transform.scaled_space(scale_factor);
                for s_rect in &range.selections {
                    let s_quad = QuadInstance::solid(
                        [s_rect[0] * scale_factor, s_rect[1] * scale_factor],
                        [s_rect[2] * scale_factor, s_rect[3] * scale_factor],
                        range.selection_bg,
                        [0.0; 4],
                        [0.0; 4],
                        [0.0; 4],
                        [0.0; 4],
                        [0.0; 4],
                        [0.0, 0.0, 0.0, range.alpha],
                        [0.0; 4],
                        clip_rect,
                    );
                    push_solid_quad(
                        quad_instances,
                        draw_batches,
                        s_quad.with_transform(&text_world),
                    );
                }

                let glyph_start = range.glyphs.start as u32;
                let glyph_end = range.glyphs.end as u32;
                let count = glyph_end.saturating_sub(glyph_start);
                if count > 0 {
                    let effective_clip = match (text_clip, range.glyph_bounds) {
                        (Some(clip), Some([gx0, gy0, gx1, gy1])) => {
                            let [cx0, cy0, cx1, cy1] = clip_pixels(clip);
                            if gx1 <= clip.x
                                || gy1 <= clip.y
                                || gx0 >= clip.x + clip.w
                                || gy0 >= clip.y + clip.h
                            {
                                None
                            } else if gx0 >= cx0
                                && gy0 >= cy0
                                && gx1 <= cx1
                                && gy1 <= cy1
                                && gx0 >= 0.0
                                && gy0 >= 0.0
                                && gx1 <= screen_w_f32
                                && gy1 <= screen_h_f32
                            {
                                Some(None)
                            } else {
                                Some(Some(clip))
                            }
                        }
                        _ => Some(text_clip),
                    };
                    if let Some(batch_clip) = effective_clip {
                        if let Some(DrawBatch::TextGlyphs {
                            start: prev_start,
                            count: prev_count,
                            clip: prev_clip,
                        }) = draw_batches.last_mut()
                        {
                            if *prev_clip == batch_clip && *prev_start + *prev_count == glyph_start
                            {
                                *prev_count += count;
                            } else {
                                draw_batches.push(DrawBatch::TextGlyphs {
                                    start: glyph_start,
                                    count,
                                    clip: batch_clip,
                                });
                            }
                        } else {
                            draw_batches.push(DrawBatch::TextGlyphs {
                                start: glyph_start,
                                count,
                                clip: batch_clip,
                            });
                        }
                    }
                }

                if let Some(c_rect) = range.caret {
                    let c_quad = QuadInstance::solid(
                        [c_rect[0] * scale_factor, c_rect[1] * scale_factor],
                        [c_rect[2] * scale_factor, c_rect[3] * scale_factor],
                        range.caret_color,
                        [0.0; 4],
                        [0.0; 4],
                        [0.0; 4],
                        [0.0; 4],
                        [0.0; 4],
                        [0.0, 0.0, 0.0, range.alpha],
                        [0.0; 4],
                        clip_rect,
                    );
                    push_solid_quad(
                        quad_instances,
                        draw_batches,
                        c_quad.with_transform(&text_world),
                    );
                }

                for st in &range.strikethroughs {
                    let st_quad = QuadInstance::solid(
                        [st.rect[0] * scale_factor, st.rect[1] * scale_factor],
                        [st.rect[2] * scale_factor, st.rect[3] * scale_factor],
                        st.color,
                        [0.0; 4],
                        [0.0; 4],
                        [0.0; 4],
                        [0.0; 4],
                        [0.0; 4],
                        [0.0, 0.0, 0.0, range.alpha],
                        [0.0; 4],
                        clip_rect,
                    );
                    push_solid_quad(
                        quad_instances,
                        draw_batches,
                        st_quad.with_transform(&text_world),
                    );
                }

                for un in &range.underlines {
                    let un_quad = QuadInstance::solid(
                        [un.rect[0] * scale_factor, un.rect[1] * scale_factor],
                        [un.rect[2] * scale_factor, un.rect[3] * scale_factor],
                        un.color,
                        [0.0; 4],
                        [0.0; 4],
                        [0.0; 4],
                        [0.0; 4],
                        [0.0; 4],
                        [0.0, 0.0, 0.0, range.alpha],
                        [0.0; 4],
                        clip_rect,
                    );
                    push_solid_quad(
                        quad_instances,
                        draw_batches,
                        un_quad.with_transform(&text_world),
                    );
                }
            }
        } else if cmd.kind() == RenderCommandKind::ScrollbarV {
            let world = cmd.transform().scaled_space(scale_factor);
            let node = cmd.node();
            let (effective_alpha, full_alpha) = compute_draw_opacity(context, node);
            if full_alpha <= 0.0 || effective_alpha <= 0.0 {
                continue;
            }
            let scrollbar_style = node.get_scrollbar_style(context).unwrap_or_default();
            if scrollbar_style.visibility == ScrollbarVisibility::Never {
                continue;
            }

            let computed = cmd.computed();
            let constraints = node.get_constraints(context).unwrap_or_default();
            let content_h = node.compute_content_height(context).max(computed.h) * scale_factor;
            let computed_h_scaled = computed.h * scale_factor;

            let should_render = match scrollbar_style.visibility {
                ScrollbarVisibility::Always => true,
                ScrollbarVisibility::Auto => content_h > computed_h_scaled + 0.5,
                ScrollbarVisibility::Never => false,
            };

            if should_render {
                let padding_top = (computed.padding.top + computed.border.top) * scale_factor;
                let padding_bottom =
                    (computed.padding.bottom + computed.border.bottom) * scale_factor;
                let track_h = (computed_h_scaled - padding_top - padding_bottom).max(0.0);
                if track_h > 0.0 {
                    let min_thumb_len = scrollbar_style.min_thumb_len * scale_factor;
                    let ratio = (computed_h_scaled / content_h).clamp(0.0, 1.0);
                    let thumb_h = (track_h * ratio).clamp(min_thumb_len.min(track_h), track_h);
                    let max_scroll_y = (content_h - computed_h_scaled).max(0.0);
                    let scroll_pct = if max_scroll_y > 0.0 {
                        ((constraints.scroll.y * scale_factor) / max_scroll_y).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    let thumb_w = scrollbar_style.width * scale_factor;
                    let margin = scrollbar_style.margin * scale_factor;
                    let gap = scrollbar_style.gap * scale_factor;
                    let thumb_x = (computed.x + computed.w - computed.border.right) * scale_factor
                        - thumb_w
                        - margin;
                    let track_top = computed.y * scale_factor + padding_top;
                    let track_bottom = track_top + track_h;
                    let thumb_y = track_top + scroll_pct * (track_h - thumb_h);

                    // Resolved against the thumb (a percentage of its thickness).
                    let r = scrollbar_style
                        .radius
                        .resolve(
                            thumb_w / scale_factor,
                            thumb_h / scale_factor,
                            &context.units(),
                        )
                        .scaled(scale_factor);
                    let border_radii = [r.tl, r.tr, r.br, r.bl];

                    // Material 3 segmented track quads
                    if let Some(track_color) = scrollbar_style.track_color {
                        let track_rgba: [f32; 4] = track_color.into();

                        // Top track segment: [track_top .. thumb_y - gap]
                        let top_track_h = (thumb_y - track_top - gap).max(0.0);
                        if top_track_h > 0.5 {
                            let top_track_quad = QuadInstance::solid(
                                [thumb_x, track_top],
                                [thumb_w, top_track_h],
                                track_rgba,
                                border_radii,
                                [0.0; 4],
                                [0.0; 4],
                                [0.0; 4],
                                [0.0; 4],
                                [0.0, 0.0, 0.0, effective_alpha],
                                [0.0; 4],
                                clip_rect,
                            );
                            push_solid_quad(
                                quad_instances,
                                draw_batches,
                                top_track_quad.with_transform(&world),
                            );
                        }

                        // Bottom track segment: [thumb_y + thumb_h + gap .. track_bottom]
                        let bot_track_y = thumb_y + thumb_h + gap;
                        let bot_track_h = (track_bottom - bot_track_y).max(0.0);
                        if bot_track_h > 0.5 {
                            let bot_track_quad = QuadInstance::solid(
                                [thumb_x, bot_track_y],
                                [thumb_w, bot_track_h],
                                track_rgba,
                                border_radii,
                                [0.0; 4],
                                [0.0; 4],
                                [0.0; 4],
                                [0.0; 4],
                                [0.0, 0.0, 0.0, effective_alpha],
                                [0.0; 4],
                                clip_rect,
                            );
                            push_solid_quad(
                                quad_instances,
                                draw_batches,
                                bot_track_quad.with_transform(&world),
                            );
                        }
                    }

                    // Draggable Thumb
                    let thumb_quad = QuadInstance::solid(
                        [thumb_x, thumb_y],
                        [thumb_w, thumb_h],
                        scrollbar_style.thumb_color.into(),
                        border_radii,
                        [0.0; 4],
                        [0.0; 4],
                        [0.0; 4],
                        [0.0; 4],
                        [0.0, 0.0, 0.0, effective_alpha],
                        [0.0; 4],
                        clip_rect,
                    );
                    push_solid_quad(
                        quad_instances,
                        draw_batches,
                        thumb_quad.with_transform(&world),
                    );
                }
            }
        } else if cmd.kind() == RenderCommandKind::ScrollbarH {
            let world = cmd.transform().scaled_space(scale_factor);
            let node = cmd.node();
            let (effective_alpha, full_alpha) = compute_draw_opacity(context, node);
            if full_alpha <= 0.0 || effective_alpha <= 0.0 {
                continue;
            }
            let scrollbar_style = node.get_scrollbar_style(context).unwrap_or_default();
            if scrollbar_style.visibility == ScrollbarVisibility::Never {
                continue;
            }

            let computed = cmd.computed();
            let constraints = node.get_constraints(context).unwrap_or_default();
            let content_w = computed.content_w.max(computed.w) * scale_factor;
            let computed_w_scaled = computed.w * scale_factor;

            let should_render = match scrollbar_style.visibility {
                ScrollbarVisibility::Always => true,
                ScrollbarVisibility::Auto => content_w > computed_w_scaled + 0.5,
                ScrollbarVisibility::Never => false,
            };

            if should_render {
                let padding_left = (computed.padding.left + computed.border.left) * scale_factor;
                let padding_right = (computed.padding.right + computed.border.right) * scale_factor;
                let track_w = (computed_w_scaled - padding_left - padding_right).max(0.0);
                if track_w > 0.0 {
                    let min_thumb_len = scrollbar_style.min_thumb_len * scale_factor;
                    let ratio = (computed_w_scaled / content_w).clamp(0.0, 1.0);
                    let thumb_w = (track_w * ratio).clamp(min_thumb_len.min(track_w), track_w);
                    let max_scroll_x = (content_w - computed_w_scaled).max(0.0);
                    let scroll_pct = if max_scroll_x > 0.0 {
                        ((constraints.scroll.x * scale_factor) / max_scroll_x).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    let thumb_h = scrollbar_style.width * scale_factor;
                    let margin = scrollbar_style.margin * scale_factor;
                    let gap = scrollbar_style.gap * scale_factor;
                    let track_left = computed.x * scale_factor + padding_left;
                    let track_right = track_left + track_w;
                    let thumb_x = track_left + scroll_pct * (track_w - thumb_w);
                    let thumb_y = (computed.y + computed.h - computed.border.bottom) * scale_factor
                        - thumb_h
                        - margin;

                    // Resolved against the thumb (a percentage of its thickness).
                    let r = scrollbar_style
                        .radius
                        .resolve(
                            thumb_w / scale_factor,
                            thumb_h / scale_factor,
                            &context.units(),
                        )
                        .scaled(scale_factor);
                    let border_radii = [r.tl, r.tr, r.br, r.bl];

                    // Material 3 segmented track quads
                    if let Some(track_color) = scrollbar_style.track_color {
                        let track_rgba: [f32; 4] = track_color.into();

                        // Left track segment: [track_left .. thumb_x - gap]
                        let left_track_w = (thumb_x - track_left - gap).max(0.0);
                        if left_track_w > 0.5 {
                            let left_track_quad = QuadInstance::solid(
                                [track_left, thumb_y],
                                [left_track_w, thumb_h],
                                track_rgba,
                                border_radii,
                                [0.0; 4],
                                [0.0; 4],
                                [0.0; 4],
                                [0.0; 4],
                                [0.0, 0.0, 0.0, effective_alpha],
                                [0.0; 4],
                                clip_rect,
                            );
                            push_solid_quad(
                                quad_instances,
                                draw_batches,
                                left_track_quad.with_transform(&world),
                            );
                        }

                        // Right track segment: [thumb_x + thumb_w + gap .. track_right]
                        let right_track_x = thumb_x + thumb_w + gap;
                        let right_track_w = (track_right - right_track_x).max(0.0);
                        if right_track_w > 0.5 {
                            let right_track_quad = QuadInstance::solid(
                                [right_track_x, thumb_y],
                                [right_track_w, thumb_h],
                                track_rgba,
                                border_radii,
                                [0.0; 4],
                                [0.0; 4],
                                [0.0; 4],
                                [0.0; 4],
                                [0.0, 0.0, 0.0, effective_alpha],
                                [0.0; 4],
                                clip_rect,
                            );
                            push_solid_quad(
                                quad_instances,
                                draw_batches,
                                right_track_quad.with_transform(&world),
                            );
                        }
                    }

                    // Draggable Thumb
                    let thumb_quad = QuadInstance::solid(
                        [thumb_x, thumb_y],
                        [thumb_w, thumb_h],
                        scrollbar_style.thumb_color.into(),
                        border_radii,
                        [0.0; 4],
                        [0.0; 4],
                        [0.0; 4],
                        [0.0; 4],
                        [0.0, 0.0, 0.0, effective_alpha],
                        [0.0; 4],
                        clip_rect,
                    );
                    push_solid_quad(
                        quad_instances,
                        draw_batches,
                        thumb_quad.with_transform(&world),
                    );
                }
            }
        }
    }
    apply_clip_radii(quad_instances, pending_clip_radii.take());
}

/// Whether the command draws a frosted-glass box, which blurs what is drawn
/// before it.
fn has_backdrop_blur(context: &crate::Context, cmd: &crate::render::RenderCommand<'_>) -> bool {
    cmd.kind() == RenderCommandKind::DrawQuad
        && context.effects.get(&cmd.node()).is_some_and(|e| {
            e.filters.iter().any(|f| {
                let Filter::Blur { vibrancy, .. } = *f;
                vibrancy > 0.0
            })
        })
}

/// Synchronizes offscreen GPU textures for mounted canvases, painting only
/// newly created, resized, rebuilt, or frame-requesting (`dirty`) canvases.
/// Returns `(canvases_painted, any_canvas_requested_frame)`.
#[allow(clippy::too_many_arguments)]
fn sync_canvas_textures(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture_bind_group_layout: &wgpu::BindGroupLayout,
    texture_sampler: &wgpu::Sampler,
    canvas_textures: &mut HashMap<crate::Node, CanvasGpuResource>,
    next_resource_rev: &mut u64,
    no_cache: bool,
    supports_view_formats: bool,
    context: &crate::Context,
    encoder: &mut wgpu::CommandEncoder,
) -> (u32, bool) {
    canvas_textures.retain(|node, res| {
        let keep = context.canvases.borrow().contains_key(node);
        if !keep {
            res.texture.destroy();
        }
        keep
    });

    let mut painted_count = 0u32;
    let mut any_requested_frame = false;

    let scale_factor = context.scale_factor.max(0.1);
    let mut canvases = context.canvases.borrow_mut();
    for (node, canvas_data) in canvases.iter_mut() {
        if is_node_invisible(context, *node) {
            continue;
        }
        let Some(computed) = node.get_computed(context) else {
            continue;
        };
        let w = ((computed.w * scale_factor).round() as u32).max(1);
        let h = ((computed.h * scale_factor).round() as u32).max(1);

        let needs_recreate = match canvas_textures.get(node) {
            Some(res) => res.width != w || res.height != h,
            None => true,
        };

        let canvas_format = if supports_view_formats {
            wgpu::TextureFormat::Rgba8UnormSrgb
        } else {
            wgpu::TextureFormat::Rgba8Unorm
        };
        let canvas_view_formats: &[wgpu::TextureFormat] = if supports_view_formats {
            &[wgpu::TextureFormat::Rgba8Unorm]
        } else {
            &[]
        };

        if needs_recreate {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Canvas Offscreen Texture"),
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: canvas_format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::COPY_DST,
                view_formats: canvas_view_formats,
                texture_binding_view_dimension: None,
            });

            // Painters draw linear colors into the sRGB view when view_formats
            // are supported, and the renderer samples the encoded values through
            // a plain view; on backends without VIEW_FORMATS (e.g. OpenGL ES /
            // RenderDoc), both views use Rgba8Unorm.
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            let sample_view = if supports_view_formats {
                texture.create_view(&wgpu::TextureViewDescriptor {
                    format: Some(wgpu::TextureFormat::Rgba8Unorm),
                    ..Default::default()
                })
            } else {
                texture.create_view(&wgpu::TextureViewDescriptor::default())
            };

            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Canvas Bind Group"),
                layout: texture_bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&sample_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(texture_sampler),
                    },
                ],
            });

            *next_resource_rev = next_resource_rev.wrapping_add(1);
            if let Some(old) = canvas_textures.insert(
                *node,
                CanvasGpuResource {
                    texture,
                    view,
                    bind_group,
                    width: w,
                    height: h,
                    format: canvas_format,
                    revision: *next_resource_rev,
                },
            ) {
                old.texture.destroy();
            }

            canvas_data.width = w;
            canvas_data.height = h;
            canvas_data.dirty = true;

            match &mut canvas_data.painter {
                crate::ui::widgets::CanvasPainterKind::Pixel(_) => {
                    canvas_data.cpu_buffer.resize((w * h) as usize, 0);
                }
                crate::ui::widgets::CanvasPainterKind::Wgpu(p) => {
                    if !canvas_data.initialized {
                        p.init(device, queue, canvas_format);
                        canvas_data.initialized = true;
                    }
                    p.resize(device, queue, w, h);
                }
            }
        }

        if !no_cache && !canvas_data.dirty && canvas_data.initialized {
            continue;
        }

        let this_requested_frame = std::cell::Cell::new(false);
        let gpu_res = canvas_textures.get_mut(node).unwrap();
        match &mut canvas_data.painter {
            crate::ui::widgets::CanvasPainterKind::Pixel(p) => {
                canvas_data.initialized = true;
                if canvas_data.cpu_buffer.len() != (w * h) as usize {
                    canvas_data.cpu_buffer.resize((w * h) as usize, 0);
                }
                let mut p_buf = crate::ui::widgets::PixelBuffer::new(
                    w,
                    h,
                    scale_factor,
                    &mut canvas_data.cpu_buffer,
                    &this_requested_frame,
                );
                p.paint(&mut p_buf);

                queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &gpu_res.texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    bytemuck::cast_slice(&canvas_data.cpu_buffer),
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(4 * w),
                        rows_per_image: Some(h),
                    },
                    wgpu::Extent3d {
                        width: w,
                        height: h,
                        depth_or_array_layers: 1,
                    },
                );
            }
            crate::ui::widgets::CanvasPainterKind::Wgpu(p) => {
                // A painter that replaced another one on a canvas
                // already sized: initialize it and give it the size.
                if !canvas_data.initialized {
                    p.init(device, queue, gpu_res.format);
                    canvas_data.initialized = true;
                    p.resize(device, queue, w, h);
                }
                p.prepare(device, queue);

                let mut paint_ctx = crate::ui::widgets::PaintContext {
                    device,
                    queue,
                    encoder,
                    target: &gpu_res.view,
                    width: w,
                    height: h,
                    format: gpu_res.format,
                    dt: context.dt,
                    scale_factor,
                    frame_requested: &this_requested_frame,
                };
                p.paint(&mut paint_ctx);
            }
        }

        *next_resource_rev = next_resource_rev.wrapping_add(1);
        gpu_res.revision = *next_resource_rev;
        painted_count += 1;

        let requested = this_requested_frame.get();
        canvas_data.dirty = requested;
        if requested {
            any_requested_frame = true;
        }
    }

    (painted_count, any_requested_frame)
}

/// Deterministic content hash over a prepared `DrawBatch` list and all GPU
/// data/textures it references, used to skip clean offscreen blur passes.
#[allow(clippy::too_many_arguments)]
fn batches_signature(
    seed: u64,
    batches: &[DrawBatch],
    quad_instances: &[QuadInstance],
    text_instances: &[self::text_batch::TextInstance],
    atlas_generation: u64,
    canvas_textures: &HashMap<crate::Node, CanvasGpuResource>,
    image_textures: &HashMap<crate::Node, ImageGpuResource>,
    svg_textures: &HashMap<crate::Node, SvgGpuResource>,
    blur_slots: &[content_blur::Slot],
) -> u64 {
    use std::hash::{BuildHasher, Hash, Hasher};

    let hash_clip =
        |h: &mut foldhash::fast::FoldHasher<'_>, clip: &Option<crate::style::Rect>| match clip {
            Some(r) => {
                1u8.hash(h);
                r.x.to_bits().hash(h);
                r.y.to_bits().hash(h);
                r.w.to_bits().hash(h);
                r.h.to_bits().hash(h);
            }
            None => 0u8.hash(h),
        };

    let state = foldhash::fast::FixedState::with_seed(0x4d54_4b5f_424c_5552);
    let mut h = state.build_hasher();
    seed.hash(&mut h);
    batches.len().hash(&mut h);

    for batch in batches {
        match batch {
            DrawBatch::SolidQuads { start, count } => {
                0u8.hash(&mut h);
                let s = *start as usize;
                let e = s + *count as usize;
                h.write(bytemuck::cast_slice(&quad_instances[s..e]));
            }
            DrawBatch::TextGlyphs { start, count, clip } => {
                1u8.hash(&mut h);
                atlas_generation.hash(&mut h);
                hash_clip(&mut h, clip);
                let s = *start as usize;
                let e = s + *count as usize;
                h.write(bytemuck::cast_slice(&text_instances[s..e]));
            }
            DrawBatch::CanvasTexture {
                node,
                immediate,
                clip,
            } => {
                2u8.hash(&mut h);
                canvas_textures.get(node).map(|r| r.revision).hash(&mut h);
                hash_clip(&mut h, clip);
                h.write(bytemuck::bytes_of(immediate));
            }
            DrawBatch::ImageTexture {
                node,
                immediate,
                clip,
            } => {
                3u8.hash(&mut h);
                image_textures.get(node).map(|r| r.image_id).hash(&mut h);
                hash_clip(&mut h, clip);
                h.write(bytemuck::bytes_of(immediate));
            }
            DrawBatch::SvgTexture {
                node,
                immediate,
                clip,
            } => {
                4u8.hash(&mut h);
                svg_textures.get(node).map(|r| r.revision()).hash(&mut h);
                hash_clip(&mut h, clip);
                h.write(bytemuck::bytes_of(immediate));
            }
            DrawBatch::BlurredGroup {
                slot,
                immediate,
                clip,
            } => {
                5u8.hash(&mut h);
                blur_slots.get(*slot).and_then(|s| s.signature).hash(&mut h);
                hash_clip(&mut h, clip);
                h.write(bytemuck::bytes_of(immediate));
            }
        }
    }

    h.finish()
}

/// Prepares a draw list (see [`content_blur::Item`]): its commands, in runs,
/// and a blurred group's texture where the group stands.
fn prepare_items(
    items: &[Item],
    unclip: Option<crate::Node>,
    cmds: &[crate::render::RenderCommand<'_>],
    plan: Option<&BlurPlan>,
    content_blur: &ContentBlur,
    screen_width: u32,
    screen_height: u32,
    text_ranges: &HashMap<usize, RenderTextData>,
    canvas_textures: &HashMap<crate::Node, CanvasGpuResource>,
    image_textures: &HashMap<crate::Node, ImageGpuResource>,
    svg_textures: &HashMap<crate::Node, SvgGpuResource>,
    context: &crate::Context,
    quad_instances: &mut Vec<QuadInstance>,
    draw_batches: &mut Vec<DrawBatch>,
) {
    // Prepares `items` into `quad_instances` and `draw_batches`, optionally
    // recording per-node quad/texture slots for Tier 2 incremental patching.
    prepare_items_retained(
        items,
        unclip,
        cmds,
        plan,
        content_blur,
        screen_width,
        screen_height,
        text_ranges,
        canvas_textures,
        image_textures,
        svg_textures,
        context,
        quad_instances,
        draw_batches,
        None,
    );
}

fn prepare_items_retained(
    items: &[Item],
    unclip: Option<crate::Node>,
    cmds: &[crate::render::RenderCommand<'_>],
    plan: Option<&BlurPlan>,
    content_blur: &ContentBlur,
    screen_width: u32,
    screen_height: u32,
    text_ranges: &HashMap<usize, RenderTextData>,
    canvas_textures: &HashMap<crate::Node, CanvasGpuResource>,
    image_textures: &HashMap<crate::Node, ImageGpuResource>,
    svg_textures: &HashMap<crate::Node, SvgGpuResource>,
    context: &crate::Context,
    quad_instances: &mut Vec<QuadInstance>,
    draw_batches: &mut Vec<DrawBatch>,
    mut retained: Option<&mut RetainedScene>,
) {
    if let Some(ret) = retained.as_deref_mut() {
        ret.quad_slots.clear();
        ret.tex_slots.clear();
        ret.node_opacity.clear();
        ret.node_clip_text.clear();
        ret.blur_roots.clear();
        ret.blurred_members.clear();
        ret.scrollbar_nodes.clear();
    }

    let mut k = 0;
    while k < items.len() {
        let start = k;
        while k < items.len() && matches!(items[k], Item::Cmd(_)) {
            k += 1;
        }
        if k > start {
            if let Some(ret) = retained.as_deref_mut() {
                for item in &items[start..k] {
                    let Item::Cmd(i) = *item else { continue };
                    let cmd = cmds[i].clone();
                    let node = cmd.node();
                    let eff_alpha = compute_effective_opacity(context, node);
                    ret.node_opacity.insert(node, eff_alpha);
                    let is_clip_text = context
                        .effects
                        .get(&node)
                        .is_some_and(|e| e.background_clip == crate::effects::BackgroundClip::Text);
                    ret.node_clip_text.insert(node, is_clip_text);

                    let q_start = quad_instances.len();
                    let b_start = draw_batches.len();
                    prepare_commands(
                        std::iter::once((i, cmd)),
                        unclip,
                        screen_width,
                        screen_height,
                        text_ranges,
                        canvas_textures,
                        image_textures,
                        svg_textures,
                        context,
                        quad_instances,
                        draw_batches,
                    );
                    let q_end = quad_instances.len();
                    let b_end = draw_batches.len();
                    if cmds[i].kind() == RenderCommandKind::DrawQuad {
                        if q_end > q_start {
                            ret.quad_slots
                                .insert(node, (i, q_start, q_end - q_start, b_start));
                        } else if b_end > b_start
                            && matches!(
                                draw_batches[b_start],
                                DrawBatch::CanvasTexture { .. }
                                    | DrawBatch::ImageTexture { .. }
                                    | DrawBatch::SvgTexture { .. }
                            )
                        {
                            ret.tex_slots.insert(node, (i, b_start));
                        } else {
                            // Empty DrawQuad (e.g. transparent container): still track it.
                            ret.quad_slots.insert(node, (i, q_start, 0, b_start));
                        }
                    } else if matches!(
                        cmds[i].kind(),
                        RenderCommandKind::ScrollbarV | RenderCommandKind::ScrollbarH
                    ) {
                        ret.scrollbar_nodes.insert(node);
                    }
                }
            } else {
                let run = items[start..k].iter().filter_map(|item| match *item {
                    Item::Cmd(i) => Some((i, cmds[i].clone())),
                    Item::Group(_) => None,
                });
                prepare_commands(
                    run,
                    unclip,
                    screen_width,
                    screen_height,
                    text_ranges,
                    canvas_textures,
                    image_textures,
                    svg_textures,
                    context,
                    quad_instances,
                    draw_batches,
                );
            }
        }
        if let Some(Item::Group(g)) = items.get(k).copied() {
            if let Some(group) = plan.map(|p| &p.groups[g])
                && group.is_visible()
                && let Some((slot_idx, slot)) = content_blur.group_slot(g)
            {
                draw_batches.push(DrawBatch::BlurredGroup {
                    slot: slot_idx,
                    immediate: content_blur::composite_immediate(
                        group,
                        slot,
                        screen_width,
                        screen_height,
                    ),
                    clip: group.clip,
                });
            }
            k += 1;
        }
    }
}

impl RetainedScene {
    fn finish_build(
        &mut self,
        context: &crate::Context,
        plan: Option<BlurPlan>,
        width: u32,
        height: u32,
        resource_topology_rev: u64,
    ) {
        self.valid = true;
        self.render_list_gen = context.layout.render_list_generation;
        self.width = width;
        self.height = height;
        self.scale_factor = context.scale_factor.max(0.1);
        self.focused_node = context.focused_node();
        self.highlight_node = context.highlight_node;
        self.morph_suppressed_count = context.morph_suppressed_nodes.len();
        self.has_backdrop_blur = false;
        self.resource_topology_rev = resource_topology_rev;
        if let Some(ref p) = plan {
            for g in &p.groups {
                self.blur_roots.insert(g.root);
                for item in &g.items {
                    if let Item::Cmd(ci) = *item
                        && let Some(cmd) = context.render_command(ci)
                    {
                        self.blurred_members.insert(cmd.node());
                    }
                }
            }
        }
        self.blur_plan = plan;
    }
}

fn collect_descendants(context: &crate::Context, root: crate::Node, out: &mut Vec<crate::Node>) {
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        out.push(n);
        let mut child = n.first_child(context);
        while let Some(c) = child {
            stack.push(c);
            child = c.next_sibling(context);
        }
    }
}

fn upload_quads_diff(
    quad_batch: &mut QuadBatch,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    quads: &[QuadInstance],
    prev: &mut Vec<QuadInstance>,
    no_cache: bool,
) -> usize {
    if quads.len() > quad_batch.capacity {
        quad_batch.ensure_capacity(device, quads.len());
        prev.clear();
    }
    if !no_cache && quads.len() == prev.len() {
        let mut first = None;
        let mut last = 0usize;
        for (i, (a, b)) in quads.iter().zip(prev.iter()).enumerate() {
            if bytemuck::bytes_of(a) != bytemuck::bytes_of(b) {
                if first.is_none() {
                    first = Some(i);
                }
                last = i;
            }
        }
        let Some(lo) = first else {
            return 0;
        };
        quad_batch.upload_range(queue, lo, &quads[lo..=last]);
        prev[lo..=last].copy_from_slice(&quads[lo..=last]);
        (last - lo + 1) * std::mem::size_of::<QuadInstance>()
    } else {
        quad_batch.upload(queue, quads);
        prev.clear();
        prev.extend_from_slice(quads);
        std::mem::size_of_val(quads)
    }
}

/// Whether a change of `node`'s effects shows on its descendants: its opacity or
/// its `BackgroundClip::Text` changed since the retained scene. A node that draws
/// nothing itself is not in that scene, so its old opacity is unknown: it counts
/// as changed.
fn subtree_looks_changed(
    retained: &RetainedScene,
    context: &crate::Context,
    node: crate::Node,
) -> bool {
    let (Some(&opacity), Some(&clip_text)) = (
        retained.node_opacity.get(&node),
        retained.node_clip_text.get(&node),
    ) else {
        return true;
    };
    (opacity - compute_effective_opacity(context, node)).abs() > 1e-6
        || clip_text
            != context
                .effects
                .get(&node)
                .is_some_and(|e| e.background_clip == crate::effects::BackgroundClip::Text)
}

#[allow(clippy::too_many_arguments)]
fn try_retain_and_patch_scene(
    retained: &mut RetainedScene,
    context: &crate::Context,
    cmds: &[crate::render::RenderCommand<'_>],
    text_out: &self::text_batch::TextPrepareOutput,
    text_ranges: &HashMap<usize, RenderTextData>,
    screen_w: u32,
    screen_h: u32,
    resource_topology_rev: u64,
    no_cache: bool,
    canvas_textures: &HashMap<crate::Node, CanvasGpuResource>,
    image_textures: &HashMap<crate::Node, ImageGpuResource>,
    svg_textures: &HashMap<crate::Node, SvgGpuResource>,
    quad_instances: &mut [QuadInstance],
    batches: &mut [DrawBatch],
    _batch_bounds: &mut [[f32; 4]],
    quad_batch: &QuadBatch,
    last_uploaded_quads: &mut [QuadInstance],
    queue: &wgpu::Queue,
) -> Option<RetainPatchResult> {
    let scale = context.scale_factor.max(0.1);
    if no_cache
        || !retained.valid
        || retained.render_list_gen != context.layout.render_list_generation
        || retained.width != screen_w
        || retained.height != screen_h
        || (retained.scale_factor - scale).abs() > 1e-6
        || retained.focused_node != context.focused_node()
        || retained.highlight_node != context.highlight_node
        || retained.morph_suppressed_count != context.morph_suppressed_nodes.len()
        || retained.has_backdrop_blur
        || retained.resource_topology_rev != resource_topology_rev
        || text_out.decorations_changed
        || text_out.full_rebuild
    {
        return None;
    }

    // If any node in dirty_effects has blur or backdrop_blur (vibrancy), fall back to full rebuild.
    for &n in &context.dirty_effects {
        let eff = context.effects.get(&n);
        let has_blur = eff.is_some_and(|e| e.blur > 0.0);
        let has_vibrancy = eff.is_some_and(|e| {
            e.filters.iter().any(|f| {
                let Filter::Blur { vibrancy, .. } = *f;
                vibrancy > 0.0
            })
        });
        if has_blur || has_vibrancy || retained.blur_roots.contains(&n) {
            return None;
        }
    }

    // Expand dirty_effects to descendants if opacity or BackgroundClip::Text changed.
    let mut affected: std::collections::HashSet<crate::Node> =
        std::collections::HashSet::with_capacity(context.dirty_effects.len());
    let mut desc = Vec::new();
    for &n in &context.dirty_effects {
        affected.insert(n);
        if subtree_looks_changed(retained, context, n) {
            desc.clear();
            collect_descendants(context, n, &mut desc);
            affected.extend(desc.iter().copied());
        }
    }

    // If any affected node or dirty text command is inside a ContentBlur group,
    // or has scrollbar quads (whose quad slots are not tracked per-node), fall back.
    if affected
        .iter()
        .any(|n| retained.blurred_members.contains(n) || retained.scrollbar_nodes.contains(n))
        || text_out.dirty_cmds.iter().any(|&ci| {
            cmds.get(ci)
                .is_some_and(|c| retained.blurred_members.contains(&c.node()))
        })
    {
        return None;
    }

    let mut patch_quads = Vec::new();
    let mut patch_batches = Vec::new();
    let mut dirty_quad_ranges: Vec<(usize, usize)> = Vec::new();

    for &node in &affected {
        if let Some(&(cmd_idx, q_start, q_count, _b_idx)) = retained.quad_slots.get(&node) {
            let cmd = cmds.get(cmd_idx)?;
            patch_quads.clear();
            patch_batches.clear();
            prepare_commands(
                std::iter::once((cmd_idx, cmd.clone())),
                None,
                screen_w,
                screen_h,
                text_ranges,
                canvas_textures,
                image_textures,
                svg_textures,
                context,
                &mut patch_quads,
                &mut patch_batches,
            );
            if patch_quads.len() != q_count {
                return None;
            }
            if q_count > 0 {
                quad_instances[q_start..q_start + q_count].copy_from_slice(&patch_quads);
                dirty_quad_ranges.push((q_start, q_count));
            }
            retained
                .node_opacity
                .insert(node, compute_effective_opacity(context, node));
            retained.node_clip_text.insert(
                node,
                context
                    .effects
                    .get(&node)
                    .is_some_and(|e| e.background_clip == crate::effects::BackgroundClip::Text),
            );
        } else if let Some(&(cmd_idx, b_idx)) = retained.tex_slots.get(&node) {
            let cmd = cmds.get(cmd_idx)?;
            patch_quads.clear();
            patch_batches.clear();
            prepare_commands(
                std::iter::once((cmd_idx, cmd.clone())),
                None,
                screen_w,
                screen_h,
                text_ranges,
                canvas_textures,
                image_textures,
                svg_textures,
                context,
                &mut patch_quads,
                &mut patch_batches,
            );
            if patch_batches.len() != 1 || !patch_quads.is_empty() {
                return None;
            }
            batches[b_idx] = patch_batches.pop().unwrap();
            retained
                .node_opacity
                .insert(node, compute_effective_opacity(context, node));
        }
    }

    if !dirty_quad_ranges.is_empty() {
        let can_diff = last_uploaded_quads.len() == quad_instances.len();
        let mut upload_spans: Vec<(usize, usize)> = Vec::with_capacity(dirty_quad_ranges.len());
        for (start, count) in dirty_quad_ranges {
            let end = start + count;
            if can_diff
                && bytemuck::cast_slice::<QuadInstance, u8>(&quad_instances[start..end])
                    == bytemuck::cast_slice::<QuadInstance, u8>(&last_uploaded_quads[start..end])
            {
                continue;
            }
            upload_spans.push((start, end));
        }
        if !upload_spans.is_empty() {
            upload_spans.sort_unstable_by_key(|&(start, _)| start);
            let mut coalesced: Vec<(usize, usize)> = Vec::with_capacity(upload_spans.len());
            for (start, end) in upload_spans {
                if let Some(last) = coalesced.last_mut()
                    && start <= last.1 + 4
                {
                    last.1 = last.1.max(end);
                } else {
                    coalesced.push((start, end));
                }
            }
            for (start, end) in coalesced {
                quad_batch.upload_range(queue, start, &quad_instances[start..end]);
                if can_diff {
                    last_uploaded_quads[start..end].copy_from_slice(&quad_instances[start..end]);
                }
            }
        }
    }

    let blur_cached = retained.blur_plan.as_ref().map_or(0, |p| {
        p.groups.iter().filter(|g| g.is_visible()).count() as u32
    });
    Some(RetainPatchResult { blur_cached })
}

impl Renderer {
    /// Draws the frame's dirty blurred groups and reuses cached ones (see [`encode_blur_groups`]).
    fn draw_blur_groups(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        plan: Option<&BlurPlan>,
        group_batches: &[Vec<DrawBatch>],
    ) {
        if let Some(plan) = plan {
            let (redrawn, cached) = encode_blur_groups(
                encoder,
                plan,
                group_batches,
                self.size.width,
                self.size.height,
                &self.pipelines,
                &self.text_batch.bind_group,
                &self.quad_batch.buffer,
                &self.canvas_textures,
                &self.image_textures,
                &self.svg_textures,
                &mut self.content_blur,
                self.gpu_timer.as_mut(),
            );
            self.timings.blur_groups += redrawn;
            self.timings.blur_groups_cached += cached;
        }
    }
}

/// Evaluates local-space content signatures for each blurred group (innermost
/// first) so groups that only moved by pure translation reuse their cached
/// `out` texture at the shifted screen offset without re-preparing batches or
/// re-running Gaussian passes.
#[allow(clippy::too_many_arguments)]
fn evaluate_blur_group_caches(
    plan: &BlurPlan,
    cmds: &[crate::render::RenderCommand<'_>],
    context: &crate::Context,
    atlas_generation: u64,
    no_cache: bool,
    canvas_textures: &HashMap<crate::Node, CanvasGpuResource>,
    image_textures: &HashMap<crate::Node, ImageGpuResource>,
    svg_textures: &HashMap<crate::Node, SvgGpuResource>,
    content_blur: &mut ContentBlur,
) {
    for g in (0..plan.groups.len()).rev() {
        let group = &plan.groups[g];
        let Some(&slot_idx) = content_blur.group_slots.get(g) else {
            continue;
        };
        if !group.is_visible() {
            content_blur.slots[slot_idx].dirty = false;
            continue;
        }

        let sig = group_local_signature(
            g,
            plan,
            cmds,
            context,
            atlas_generation,
            canvas_textures,
            image_textures,
            svg_textures,
            content_blur,
        );

        let slot = &mut content_blur.slots[slot_idx];
        if !no_cache && slot.signature == Some(sig) {
            slot.dirty = false;
            let dx = group.origin_phys[0] - slot.captured_origin[0];
            let dy = group.origin_phys[1] - slot.captured_origin[1];
            slot.draw_pos = [
                slot.captured_bounds[0] as f32 + dx,
                slot.captured_bounds[1] as f32 + dy,
            ];
        } else {
            slot.dirty = true;
            slot.pending_sig = sig;
            slot.captured_origin = group.origin_phys;
            slot.captured_bounds = group.bounds;
            slot.draw_pos = [group.bounds[0] as f32, group.bounds[1] as f32];
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn group_local_signature(
    g: usize,
    plan: &BlurPlan,
    cmds: &[crate::render::RenderCommand<'_>],
    context: &crate::Context,
    atlas_generation: u64,
    canvas_textures: &HashMap<crate::Node, CanvasGpuResource>,
    image_textures: &HashMap<crate::Node, ImageGpuResource>,
    svg_textures: &HashMap<crate::Node, SvgGpuResource>,
    content_blur: &ContentBlur,
) -> u64 {
    use std::hash::{BuildHasher, Hash, Hasher};

    #[inline]
    fn q64(v: f32) -> i64 {
        (v as f64 * 64.0).round() as i64
    }

    fn hash_color(h: &mut impl Hasher, c: crate::Color) {
        c.r.to_bits().hash(h);
        c.g.to_bits().hash(h);
        c.b.to_bits().hash(h);
        c.a.to_bits().hash(h);
    }

    fn hash_radius(
        h: &mut impl Hasher,
        r: &crate::effects::Radius,
        w: f32,
        bh: f32,
        units: &crate::style::UnitContext,
    ) {
        let c = r.resolve(w, bh, units);
        c.tl.to_bits().hash(h);
        c.tr.to_bits().hash(h);
        c.br.to_bits().hash(h);
        c.bl.to_bits().hash(h);
    }

    fn hash_shadow(
        h: &mut impl Hasher,
        s: &crate::effects::BoxShadow,
        w: f32,
        bh: f32,
        units: &crate::style::UnitContext,
    ) {
        hash_color(h, s.color);
        s.offset[0].resolve(w, units).to_bits().hash(h);
        s.offset[1].resolve(bh, units).to_bits().hash(h);
        let basis = w.min(bh);
        s.blur_radius.resolve(basis, units).to_bits().hash(h);
        s.spread_radius.resolve(basis, units).to_bits().hash(h);
        s.inset.hash(h);
    }

    fn hash_effects(
        h: &mut impl Hasher,
        eff: Option<&crate::effects::Effects>,
        w: f32,
        bh: f32,
        units: &crate::style::UnitContext,
    ) {
        let Some(e) = eff else {
            0u8.hash(h);
            return;
        };
        1u8.hash(h);
        match &e.background {
            crate::colors::Background::Color(c) => {
                0u8.hash(h);
                hash_color(h, *c);
            }
            crate::colors::Background::Linear(l) => {
                1u8.hash(h);
                l.angle.to_bits().hash(h);
                l.stops.len().hash(h);
                for st in &l.stops {
                    st.position.to_bits().hash(h);
                    hash_color(h, st.color);
                }
            }
            crate::colors::Background::Radial(r) => {
                2u8.hash(h);
                r.center.0.to_bits().hash(h);
                r.center.1.to_bits().hash(h);
                r.radius.to_bits().hash(h);
                r.stops.len().hash(h);
                for st in &r.stops {
                    st.position.to_bits().hash(h);
                    hash_color(h, st.color);
                }
            }
        }
        (e.background_clip as u8).hash(h);
        hash_color(h, e.border.color);
        hash_radius(h, &e.border.radius, w, bh, units);
        hash_shadow(h, &e.box_shadow, w, bh, units);
        e.additional_shadows.len().hash(h);
        for s in &e.additional_shadows {
            hash_shadow(h, s, w, bh, units);
        }
    }

    fn hash_text_style(
        h: &mut impl Hasher,
        ts: &crate::style::TextStyle,
        units: &crate::style::UnitContext,
    ) {
        ts.font_px(units).to_bits().hash(h);
        ts.line_height.resolve().to_bits().hash(h);
        hash_color(h, ts.color);
        ts.font_family.hash(h);
        ts.font_weight.value().to_bits().hash(h);
        std::mem::discriminant(&ts.font_style).hash(h);
        std::mem::discriminant(&ts.alignment).hash(h);
        std::mem::discriminant(&ts.vertical_alignment).hash(h);
        ts.wrap.hash(h);
        std::mem::discriminant(&ts.overflow_wrap).hash(h);
        hash_color(h, ts.selection_color);
        hash_color(h, ts.selection_bg);
        match ts.caret_color {
            Some(c) => {
                1u8.hash(h);
                hash_color(h, c);
            }
            None => 0u8.hash(h),
        }
        ts.strikethrough.hash(h);
        ts.underline.hash(h);
    }

    let group = &plan.groups[g];
    let scale = context.scale_factor.max(0.1);
    let units = context.units();
    let [ox, oy] = group.origin_phys;

    let state = foldhash::fast::FixedState::with_seed(0x4c4f_4341_4c5f_424c);
    let mut h = state.build_hasher();

    scale.to_bits().hash(&mut h);
    for v in group.linear_transform {
        v.to_bits().hash(&mut h);
    }
    group.sigma.to_bits().hash(&mut h);
    group.downscale.hash(&mut h);
    group.truncation.hash(&mut h);
    group.items.len().hash(&mut h);

    for item in &group.items {
        match *item {
            Item::Group(cg) => {
                0u8.hash(&mut h);
                let child = &plan.groups[cg];
                let child_sig = content_blur.group_slot(cg).and_then(|(_, s)| {
                    if s.dirty {
                        Some(s.pending_sig)
                    } else {
                        s.signature
                    }
                });
                child_sig.hash(&mut h);
                child.composite_opacity.to_bits().hash(&mut h);
                q64(child.origin_phys[0] - ox).hash(&mut h);
                q64(child.origin_phys[1] - oy).hash(&mut h);
                child.downscale.hash(&mut h);
                if child.unclip != group.unclip
                    && let Some(cl) = child.clip
                {
                    1u8.hash(&mut h);
                    q64(cl.x - ox).hash(&mut h);
                    q64(cl.y - oy).hash(&mut h);
                    q64(cl.w).hash(&mut h);
                    q64(cl.h).hash(&mut h);
                    for r in child.clip_radii {
                        r.to_bits().hash(&mut h);
                    }
                } else {
                    0u8.hash(&mut h);
                }
            }
            Item::Cmd(i) => {
                1u8.hash(&mut h);
                let cmd = &cmds[i];
                let node = cmd.node();
                std::mem::discriminant(&cmd.kind()).hash(&mut h);

                let w = cmd.transform();
                w.a.to_bits().hash(&mut h);
                w.b.to_bits().hash(&mut h);
                w.c.to_bits().hash(&mut h);
                w.d.to_bits().hash(&mut h);

                let c = cmd.computed();
                let (sx, sy) = w.apply(c.x, c.y);
                q64(sx * scale - ox).hash(&mut h);
                q64(sy * scale - oy).hash(&mut h);
                c.w.to_bits().hash(&mut h);
                c.h.to_bits().hash(&mut h);
                c.padding.top.to_bits().hash(&mut h);
                c.padding.right.to_bits().hash(&mut h);
                c.padding.bottom.to_bits().hash(&mut h);
                c.padding.left.to_bits().hash(&mut h);
                c.border.top.to_bits().hash(&mut h);
                c.border.right.to_bits().hash(&mut h);
                c.border.bottom.to_bits().hash(&mut h);
                c.border.left.to_bits().hash(&mut h);

                if cmd.has_clip() && cmd.clip_node() != group.unclip {
                    1u8.hash(&mut h);
                    let cl = cmd.clip();
                    q64(cl.x * scale - ox).hash(&mut h);
                    q64(cl.y * scale - oy).hash(&mut h);
                    q64(cl.w * scale).hash(&mut h);
                    q64(cl.h * scale).hash(&mut h);
                    if let Some(cn) = cmd.clip_node() {
                        for r in rounded_clip_radii(context, cn, cl) {
                            r.to_bits().hash(&mut h);
                        }
                    }
                } else {
                    0u8.hash(&mut h);
                }

                compute_draw_opacity(context, node).0.to_bits().hash(&mut h);
                (context.highlight_node == Some(node)).hash(&mut h);

                match cmd.kind() {
                    RenderCommandKind::DrawQuad => {
                        let effects = context.effects.get(&node);
                        let suppressed = context.morph_suppressed_nodes.contains(&node);
                        suppressed.hash(&mut h);
                        if !suppressed {
                            hash_effects(&mut h, effects, c.w, c.h, &units);
                        }
                        if let Some(e) = effects {
                            e.filters.len().hash(&mut h);
                            for f in &e.filters {
                                match *f {
                                    Filter::Blur {
                                        vibrancy,
                                        vibrancy_darkness,
                                        passes,
                                    } => {
                                        vibrancy.to_bits().hash(&mut h);
                                        vibrancy_darkness.to_bits().hash(&mut h);
                                        passes.to_bits().hash(&mut h);
                                    }
                                }
                            }
                        }
                        focus_ring_visible(context, node).hash(&mut h);
                        if let Some(r) = canvas_textures.get(&node) {
                            1u8.hash(&mut h);
                            (r.revision, r.width, r.height).hash(&mut h);
                            canvas_premultiplied_mode(context, node, canvas_textures)
                                .to_bits()
                                .hash(&mut h);
                        } else if let Some(r) = image_textures.get(&node) {
                            2u8.hash(&mut h);
                            r.image_id.hash(&mut h);
                            context
                                .images
                                .borrow()
                                .get(&node)
                                .map(|(data, fit)| {
                                    (data.width, data.height, std::mem::discriminant(fit))
                                })
                                .hash(&mut h);
                        } else if let Some(r) = svg_textures.get(&node) {
                            3u8.hash(&mut h);
                            r.revision().hash(&mut h);
                        } else {
                            0u8.hash(&mut h);
                        }
                    }
                    RenderCommandKind::Text => {
                        atlas_generation.hash(&mut h);
                        node.get_text(context).hash(&mut h);
                        (Some(node) == context.focused_node()).hash(&mut h);
                        if let Some(cs) = node.get_constraints(context) {
                            cs.scroll.x.to_bits().hash(&mut h);
                            cs.scroll.y.to_bits().hash(&mut h);
                        }
                        if let Some(info) = node.get_text_userdata::<crate::TextRenderInfo>(context)
                        {
                            1u8.hash(&mut h);
                            hash_text_style(&mut h, &info.style, &units);
                            info.cursor.hash(&mut h);
                            info.selection.hash(&mut h);
                            info.preedit_range.hash(&mut h);
                            info.spans.len().hash(&mut h);
                            for sp in &info.spans {
                                sp.range.hash(&mut h);
                                match sp.style.color {
                                    Some(col) => {
                                        1u8.hash(&mut h);
                                        hash_color(&mut h, col);
                                    }
                                    None => 0u8.hash(&mut h),
                                }
                                sp.style
                                    .font_weight
                                    .map(|fw| fw.value().to_bits())
                                    .hash(&mut h);
                                sp.style
                                    .font_style
                                    .map(|fs| std::mem::discriminant(&fs))
                                    .hash(&mut h);
                                sp.style.font_size.map(f32::to_bits).hash(&mut h);
                                sp.style.underline.hash(&mut h);
                                sp.style.strikethrough.hash(&mut h);
                            }
                        } else if let Some(ts) =
                            node.get_text_userdata::<crate::style::TextStyle>(context)
                        {
                            2u8.hash(&mut h);
                            hash_text_style(&mut h, ts, &units);
                        } else {
                            0u8.hash(&mut h);
                        }
                        let rs = self::text_batch::node_render_state(context, node);
                        hash_effects(&mut h, rs.clip_text, c.w, c.h, &units);
                    }
                    RenderCommandKind::ScrollbarV | RenderCommandKind::ScrollbarH => {
                        c.content_w.to_bits().hash(&mut h);
                        c.content_h.to_bits().hash(&mut h);
                        if let Some(cs) = node.get_constraints(context) {
                            cs.scroll.x.to_bits().hash(&mut h);
                            cs.scroll.y.to_bits().hash(&mut h);
                        }
                        if let Some(sb) = context.scrollbars.get(&node) {
                            sb.width.to_bits().hash(&mut h);
                            sb.margin.to_bits().hash(&mut h);
                            sb.gap.to_bits().hash(&mut h);
                            hash_color(&mut h, sb.thumb_color);
                            if let Some(tc) = sb.track_color {
                                hash_color(&mut h, tc);
                            }
                        }
                    }
                }
            }
        }
    }

    h.finish()
}

/// Draws each dirty blurred group into the scratch texture and blurs it into its
/// slot, innermost first; clean groups keep their cached `out` texture.
/// Returns `(redrawn_groups, cached_groups)`.
#[allow(clippy::too_many_arguments)]
fn encode_blur_groups(
    encoder: &mut wgpu::CommandEncoder,
    plan: &BlurPlan,
    group_batches: &[Vec<DrawBatch>],
    screen_width: u32,
    screen_height: u32,
    pipelines: &Pipelines,
    text_bind_group: &wgpu::BindGroup,
    quad_buffer: &wgpu::Buffer,
    canvas_textures: &HashMap<crate::Node, CanvasGpuResource>,
    image_textures: &HashMap<crate::Node, ImageGpuResource>,
    svg_textures: &HashMap<crate::Node, SvgGpuResource>,
    content_blur: &mut ContentBlur,
    mut timer: Option<&mut crate::windowing::frame_stats::GpuTimer>,
) -> (u32, u32) {
    let mut redrawn = 0u32;
    let mut cached = 0u32;

    for g in (0..plan.groups.len()).rev() {
        let group = &plan.groups[g];
        if !group.is_visible() {
            continue;
        }
        let Some(&slot_idx) = content_blur.group_slots.get(g) else {
            continue;
        };

        if !content_blur.slots[slot_idx].dirty {
            cached += 1;
            continue;
        }

        {
            let needs_full_clear = content_blur.take_scratch_needs_clear();
            let [bx, by, bw, bh] = group.bounds;
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Content Blur Group Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: content_blur.scratch_view(),
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: if needs_full_clear {
                            wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
                        } else {
                            wgpu::LoadOp::Load
                        },
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: timer.as_deref_mut().map(|t| t.pass("blur draw")),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            if !needs_full_clear {
                pass.set_scissor_rect(bx, by, bw, bh);
                pass.set_pipeline(&pipelines.clear_rect);
                pass.draw(0..3, 0..1);
            }
            // No frosted glass inside a blurred group: there is no backdrop
            // to blur there.
            execute_draw_batches(
                &mut pass,
                &group_batches[g],
                screen_width,
                screen_height,
                Some((bx, by, bw, bh)),
                pipelines,
                &pipelines.dummy_solid_bind_group,
                text_bind_group,
                quad_buffer,
                canvas_textures,
                image_textures,
                svg_textures,
                &content_blur.slots,
                None,
            );
        }
        content_blur.blur(encoder, slot_idx, group, timer.as_deref_mut());
        content_blur.slots[slot_idx].signature = Some(content_blur.slots[slot_idx].pending_sig);
        content_blur.slots[slot_idx].dirty = false;
        redrawn += 1;
    }

    (redrawn, cached)
}

fn prepare_debug_highlight(
    context: &crate::Context,
    quad_instances: &mut Vec<QuadInstance>,
    draw_batches: &mut Vec<DrawBatch>,
) {
    let Some(highlighted) = context.highlight_node else {
        return;
    };

    let scale_factor = context.scale_factor.max(0.1);
    if let Some(computed) = highlighted.get_computed(context) {
        let effects = highlighted.get_effects(context).unwrap_or_default();
        let outline_thickness = 2.0 * scale_factor;
        let highlight_quad = QuadInstance::solid(
            [computed.x * scale_factor, computed.y * scale_factor],
            [computed.w * scale_factor, computed.h * scale_factor],
            [0.06, 0.72, 0.95, 0.15],
            {
                let r = effects
                    .border
                    .radius
                    .resolve(computed.w, computed.h, &context.units())
                    .scaled(scale_factor);
                [r.tl, r.tr, r.br, r.bl]
            },
            [0.06, 0.72, 0.95, 0.9],
            [outline_thickness; 4],
            [0.0; 4],
            [0.0; 4],
            [0.0; 4],
            [0.0; 4],
            [-1.0, -1.0, -1.0, -1.0],
        );
        let world = context
            .layout
            .world_transform(highlighted.0)
            .scaled_space(scale_factor);
        push_solid_quad(
            quad_instances,
            draw_batches,
            highlight_quad.with_transform(&world),
        );
    }
}

impl Renderer {
    /// Frame stats: how many box quads this frame draws and how much of the
    /// window they cover, counting the margin a shadow adds around a box.
    fn count_quads(&mut self, quads: &[QuadInstance]) {
        if !crate::windowing::frame_stats::stats_enabled() {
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum ActivePipeline {
    Solid,
    Text,
    Texture,
}

#[inline]
fn intersect_scissor(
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

fn execute_draw_batches<'a>(
    render_pass: &mut wgpu::RenderPass<'a>,
    batches: &[DrawBatch],
    screen_width: u32,
    screen_height: u32,
    damage_scissor: Option<(u32, u32, u32, u32)>,
    pipelines: &'a Pipelines,
    solid_bind_group: &'a wgpu::BindGroup,
    text_bind_group: &'a wgpu::BindGroup,
    quad_buffer: &'a wgpu::Buffer,
    canvas_textures: &'a HashMap<crate::Node, CanvasGpuResource>,
    image_textures: &'a HashMap<crate::Node, ImageGpuResource>,
    svg_textures: &'a HashMap<crate::Node, SvgGpuResource>,
    blur_slots: &'a [content_blur::Slot],
    timer: Option<&mut crate::windowing::frame_stats::GpuTimer>,
) {
    execute_draw_batches_inner(
        render_pass,
        batches,
        None,
        screen_width,
        screen_height,
        damage_scissor,
        pipelines,
        solid_bind_group,
        text_bind_group,
        quad_buffer,
        canvas_textures,
        image_textures,
        svg_textures,
        blur_slots,
        timer,
    );
}

fn execute_draw_batches_inner<'a>(
    render_pass: &mut wgpu::RenderPass<'a>,
    batches: &[DrawBatch],
    cull_bounds: Option<&[[f32; 4]]>,
    screen_width: u32,
    screen_height: u32,
    damage_scissor: Option<(u32, u32, u32, u32)>,
    pipelines: &'a Pipelines,
    solid_bind_group: &'a wgpu::BindGroup,
    text_bind_group: &'a wgpu::BindGroup,
    quad_buffer: &'a wgpu::Buffer,
    canvas_textures: &'a HashMap<crate::Node, CanvasGpuResource>,
    image_textures: &'a HashMap<crate::Node, ImageGpuResource>,
    svg_textures: &'a HashMap<crate::Node, SvgGpuResource>,
    blur_slots: &'a [content_blur::Slot],
    mut timer: Option<&mut crate::windowing::frame_stats::GpuTimer>,
) {
    let default_rect = damage_scissor.unwrap_or((0, 0, screen_width.max(1), screen_height.max(1)));
    let damage_rect = DamageRect {
        x: default_rect.0,
        y: default_rect.1,
        w: default_rect.2,
        h: default_rect.3,
    };
    render_pass.set_scissor_rect(
        default_rect.0,
        default_rect.1,
        default_rect.2,
        default_rect.3,
    );
    let mut current_scissor = default_rect;
    let mut active_pipeline: Option<ActivePipeline> = None;

    for (batch_idx, batch) in batches.iter().enumerate() {
        if let Some(bounds) = cull_bounds
            && let Some(&b) = bounds.get(batch_idx)
            && !damage_rect.intersects_f32(b)
        {
            continue;
        }
        let kind = match batch {
            DrawBatch::SolidQuads { .. } => "quads",
            DrawBatch::TextGlyphs { .. } => "text",
            DrawBatch::CanvasTexture { .. } => "canvas",
            DrawBatch::ImageTexture { .. } => "image",
            DrawBatch::SvgTexture { .. } => "svg",
            DrawBatch::BlurredGroup { .. } => "blurred group",
        };
        let batch_clip = match batch {
            DrawBatch::SolidQuads { .. } => None,
            DrawBatch::TextGlyphs { clip, .. }
            | DrawBatch::CanvasTexture { clip, .. }
            | DrawBatch::ImageTexture { clip, .. }
            | DrawBatch::SvgTexture { clip, .. }
            | DrawBatch::BlurredGroup { clip, .. } => *clip,
        };
        let target_scissor = if let Some(c) = batch_clip {
            let Some(clipped) = compute_scissor_rect(c, screen_width, screen_height) else {
                continue;
            };
            let Some(intersected) = intersect_scissor(clipped, default_rect) else {
                continue;
            };
            intersected
        } else {
            default_rect
        };
        if target_scissor != current_scissor {
            render_pass.set_scissor_rect(
                target_scissor.0,
                target_scissor.1,
                target_scissor.2,
                target_scissor.3,
            );
            current_scissor = target_scissor;
        }

        match batch {
            DrawBatch::SolidQuads { start, count } => {
                if active_pipeline != Some(ActivePipeline::Solid) {
                    render_pass.set_pipeline(&pipelines.solid);
                    render_pass.set_bind_group(0, solid_bind_group, &[]);
                    render_pass.set_vertex_buffer(0, quad_buffer.slice(..));
                    let push_constants = SolidPushConstants {
                        screen_size: [screen_width as f32, screen_height as f32],
                    };
                    render_pass.set_immediates(0, bytemuck::bytes_of(&push_constants));
                    active_pipeline = Some(ActivePipeline::Solid);
                }
                render_pass.draw(0..6, *start..(*start + *count));
            }
            DrawBatch::TextGlyphs { start, count, .. } => {
                if active_pipeline != Some(ActivePipeline::Text) {
                    render_pass.set_pipeline(&pipelines.text);
                    render_pass.set_bind_group(0, text_bind_group, &[]);
                    let screen_size = [screen_width as f32, screen_height as f32];
                    render_pass.set_immediates(0, bytemuck::bytes_of(&screen_size));
                    active_pipeline = Some(ActivePipeline::Text);
                }
                render_pass.draw(0..6, *start..(*start + *count));
            }
            DrawBatch::CanvasTexture {
                node, immediate, ..
            } => {
                if let Some(canvas_res) = canvas_textures.get(node) {
                    if active_pipeline != Some(ActivePipeline::Texture) {
                        render_pass.set_pipeline(&pipelines.texture);
                        active_pipeline = Some(ActivePipeline::Texture);
                    }
                    render_pass.set_bind_group(0, &canvas_res.bind_group, &[]);
                    render_pass.set_immediates(0, bytemuck::bytes_of(immediate));
                    render_pass.draw(0..6, 0..1);
                }
            }
            DrawBatch::ImageTexture {
                node, immediate, ..
            } => {
                if let Some(image_res) = image_textures.get(node) {
                    if active_pipeline != Some(ActivePipeline::Texture) {
                        render_pass.set_pipeline(&pipelines.texture);
                        active_pipeline = Some(ActivePipeline::Texture);
                    }
                    render_pass.set_bind_group(0, &image_res.shared.bind_group, &[]);
                    render_pass.set_immediates(0, bytemuck::bytes_of(immediate));
                    render_pass.draw(0..6, 0..1);
                }
            }
            DrawBatch::SvgTexture {
                node, immediate, ..
            } => {
                if let Some(svg_res) = svg_textures.get(node) {
                    if active_pipeline != Some(ActivePipeline::Texture) {
                        render_pass.set_pipeline(&pipelines.texture);
                        active_pipeline = Some(ActivePipeline::Texture);
                    }
                    render_pass.set_bind_group(0, svg_res.bind_group(), &[]);
                    render_pass.set_immediates(0, bytemuck::bytes_of(immediate));
                    render_pass.draw(0..6, 0..1);
                }
            }
            DrawBatch::BlurredGroup {
                slot, immediate, ..
            } => {
                if let Some(slot) = blur_slots.get(*slot) {
                    if active_pipeline != Some(ActivePipeline::Texture) {
                        render_pass.set_pipeline(&pipelines.texture);
                        active_pipeline = Some(ActivePipeline::Texture);
                    }
                    render_pass.set_bind_group(0, &slot.out().bind_group, &[]);
                    render_pass.set_immediates(0, bytemuck::bytes_of(immediate));
                    render_pass.draw(0..6, 0..1);
                }
            }
        }
        if let Some(timer) = timer.as_deref_mut() {
            timer.mark(render_pass, kind);
        }
    }
}

#[inline]
fn quad_screen_bounds(q: &QuadInstance) -> [f32; 4] {
    let lin = mtk_layout::Affine {
        a: q.transform[0],
        b: q.transform[1],
        c: q.transform[2],
        d: q.transform[3],
        e: q.shadow_params[1],
        f: q.shadow_params[2],
    };
    let det = (lin.a * lin.d - lin.b * lin.c).abs().max(1e-6);
    let aa = 1.0 / det.sqrt();
    let pad = 2.0 * aa.max(1.0);
    let mut el = pad;
    let mut er = pad;
    let mut et = pad;
    let mut eb = pad;
    let is_inset = q.shadow_params[0] > 0.5;
    let [ox, oy, blur, spread] = q.shadow_offset;
    if q.shadow_color[3] > 0.0
        && !is_inset
        && (blur > 0.0 || spread != 0.0 || ox != 0.0 || oy != 0.0)
    {
        let blur_ext = blur * 1.5 + 1.0;
        let spread_ext = spread.max(0.0);
        el = el.max((-ox).max(0.0) + spread_ext + blur_ext);
        er = er.max(ox.max(0.0) + spread_ext + blur_ext);
        et = et.max((-oy).max(0.0) + spread_ext + blur_ext);
        eb = eb.max(oy.max(0.0) + spread_ext + blur_ext);
    }
    let b = lin.bounds(crate::style::Rect {
        x: q.pos[0] - el,
        y: q.pos[1] - et,
        w: q.quad_size[0] + el + er,
        h: q.quad_size[1] + et + eb,
    });
    let mut x0 = b.x;
    let mut y0 = b.y;
    let mut x1 = b.x + b.w;
    let mut y1 = b.y + b.h;
    if q.clip_rect[2] > 0.0 && q.clip_rect[3] > 0.0 {
        x0 = x0.max(q.clip_rect[0]);
        y0 = y0.max(q.clip_rect[1]);
        x1 = x1.min(q.clip_rect[0] + q.clip_rect[2]);
        y1 = y1.min(q.clip_rect[1] + q.clip_rect[3]);
    }
    [x0, y0, x1, y1]
}

#[inline]
fn immediate_screen_bounds(imm: &ImmediateData, clip: Option<crate::style::Rect>) -> [f32; 4] {
    let lin = mtk_layout::Affine {
        a: imm.transform[0],
        b: imm.transform[1],
        c: imm.transform[2],
        d: imm.transform[3],
        e: imm.translate[0],
        f: imm.translate[1],
    };
    let det = (lin.a * lin.d - lin.b * lin.c).abs().max(1e-6);
    let aa = 1.0 / det.sqrt();
    let pad = 2.0 * aa.max(1.0);
    let mut el = pad;
    let mut er = pad;
    let mut et = pad;
    let mut eb = pad;
    let is_inset = imm.shadow_inset > 0.5;
    if imm.shadow_color[3] > 0.0
        && !is_inset
        && (imm.shadow_blur > 0.0
            || imm.shadow_spread != 0.0
            || imm.shadow_offset[0] != 0.0
            || imm.shadow_offset[1] != 0.0)
    {
        let blur_ext = imm.shadow_blur * 1.5 + 1.0;
        let spread_ext = imm.shadow_spread.max(0.0);
        el = el.max((-imm.shadow_offset[0]).max(0.0) + spread_ext + blur_ext);
        er = er.max(imm.shadow_offset[0].max(0.0) + spread_ext + blur_ext);
        et = et.max((-imm.shadow_offset[1]).max(0.0) + spread_ext + blur_ext);
        eb = eb.max(imm.shadow_offset[1].max(0.0) + spread_ext + blur_ext);
    }
    let b = lin.bounds(crate::style::Rect {
        x: imm.pos[0] - el,
        y: imm.pos[1] - et,
        w: imm.quad_size[0] + el + er,
        h: imm.quad_size[1] + et + eb,
    });
    let mut x0 = b.x;
    let mut y0 = b.y;
    let mut x1 = b.x + b.w;
    let mut y1 = b.y + b.h;
    if let Some(c) = clip {
        x0 = x0.max(c.x);
        y0 = y0.max(c.y);
        x1 = x1.min(c.x + c.w);
        y1 = y1.min(c.y + c.h);
    }
    [x0, y0, x1, y1]
}

fn compute_batch_bounds(
    batches: &[DrawBatch],
    quads: &[QuadInstance],
    text_instances: &[self::text_batch::TextInstance],
    screen_w: u32,
    screen_h: u32,
    out: &mut Vec<[f32; 4]>,
) {
    out.clear();
    out.reserve(batches.len());
    let sw = screen_w as f32;
    let sh = screen_h as f32;

    for batch in batches {
        let mut rect = match batch {
            DrawBatch::SolidQuads { start, count } => {
                let s = *start as usize;
                let e = (s + *count as usize).min(quads.len());
                let mut r = [
                    f32::INFINITY,
                    f32::INFINITY,
                    f32::NEG_INFINITY,
                    f32::NEG_INFINITY,
                ];
                for q in &quads[s..e] {
                    let qb = quad_screen_bounds(q);
                    if qb[2] > qb[0] && qb[3] > qb[1] {
                        r[0] = r[0].min(qb[0]);
                        r[1] = r[1].min(qb[1]);
                        r[2] = r[2].max(qb[2]);
                        r[3] = r[3].max(qb[3]);
                    }
                }
                r
            }
            DrawBatch::TextGlyphs { start, count, clip } => {
                let s = *start as usize;
                let e = (s + *count as usize).min(text_instances.len());
                let mut r = [
                    f32::INFINITY,
                    f32::INFINITY,
                    f32::NEG_INFINITY,
                    f32::NEG_INFINITY,
                ];
                for t in &text_instances[s..e] {
                    let lin = mtk_layout::Affine {
                        a: t.transform[0],
                        b: t.transform[1],
                        c: t.transform[2],
                        d: t.transform[3],
                        e: t.translate[0],
                        f: t.translate[1],
                    };
                    let tb = lin.bounds(crate::style::Rect {
                        x: t.pos[0],
                        y: t.pos[1],
                        w: t.size[0],
                        h: t.size[1],
                    });
                    r[0] = r[0].min(tb.x);
                    r[1] = r[1].min(tb.y);
                    r[2] = r[2].max(tb.x + tb.w);
                    r[3] = r[3].max(tb.y + tb.h);
                }
                if let Some(c) = clip {
                    r[0] = r[0].max(c.x);
                    r[1] = r[1].max(c.y);
                    r[2] = r[2].min(c.x + c.w);
                    r[3] = r[3].min(c.y + c.h);
                }
                r
            }
            DrawBatch::CanvasTexture {
                immediate, clip, ..
            }
            | DrawBatch::ImageTexture {
                immediate, clip, ..
            }
            | DrawBatch::SvgTexture {
                immediate, clip, ..
            }
            | DrawBatch::BlurredGroup {
                immediate, clip, ..
            } => immediate_screen_bounds(immediate, *clip),
        };
        if rect[0].is_finite() {
            rect[0] = rect[0].clamp(0.0, sw);
            rect[1] = rect[1].clamp(0.0, sh);
            rect[2] = rect[2].clamp(0.0, sw);
            rect[3] = rect[3].clamp(0.0, sh);
        } else {
            rect = [0.0, 0.0, 0.0, 0.0];
        }
        out.push(rect);
    }
}

fn collect_dirty_damage_nodes(
    context: &crate::Context,
    retained: &RetainedScene,
    text_out: &self::text_batch::TextPrepareOutput,
    cmds: &[crate::render::RenderCommand<'_>],
    out: &mut std::collections::HashSet<crate::Node>,
) {
    let mut desc = Vec::new();
    for &n in &context.dirty_effects {
        out.insert(n);
        if subtree_looks_changed(retained, context, n) {
            desc.clear();
            collect_descendants(context, n, &mut desc);
            out.extend(desc.iter().copied());
        }
    }
    for &n in &context.dirty_text {
        out.insert(n);
    }
    if !text_out.full_rebuild {
        for &ci in &text_out.dirty_cmds {
            if let Some(cmd) = cmds.get(ci) {
                out.insert(cmd.node());
            }
        }
    }
}

fn collect_group_rects(
    plan: Option<&BlurPlan>,
    content_blur: Option<&ContentBlur>,
) -> Vec<(crate::Node, [f32; 4], bool)> {
    let Some(plan) = plan else {
        return Vec::new();
    };
    plan.groups
        .iter()
        .enumerate()
        .filter(|(_, g)| g.is_visible())
        .map(|(gi, g)| {
            let dirty = content_blur.is_some_and(|cb| cb.is_group_dirty(gi));
            let rect = [
                g.bounds[0] as f32,
                g.bounds[1] as f32,
                (g.bounds[0] + g.bounds[2]) as f32,
                (g.bounds[1] + g.bounds[3]) as f32,
            ];
            (g.root, rect, dirty)
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn execute_single_pass_with_damage<'a>(
    encoder: &mut wgpu::CommandEncoder,
    device: &wgpu::Device,
    pipelines: &'a Pipelines,
    scene: &'a mut SceneTarget,
    damage: &mut DamageTracker,
    surface_view: &wgpu::TextureView,
    batches: &[DrawBatch],
    batch_bounds: &[[f32; 4]],
    screen_w: u32,
    screen_h: u32,
    scale_factor: f32,
    atlas_gen: u64,
    no_cache: bool,
    context: &crate::Context,
    cmds: &[crate::render::RenderCommand<'_>],
    dirty_nodes: &std::collections::HashSet<crate::Node>,
    group_rects: &[(crate::Node, [f32; 4], bool)],
    text_bind_group: &'a wgpu::BindGroup,
    quad_buffer: &'a wgpu::Buffer,
    canvas_textures: &'a HashMap<crate::Node, CanvasGpuResource>,
    image_textures: &'a HashMap<crate::Node, ImageGpuResource>,
    svg_textures: &'a HashMap<crate::Node, SvgGpuResource>,
    blur_slots: &'a [content_blur::Slot],
    mut timer: Option<&mut crate::windowing::frame_stats::GpuTimer>,
) -> (f32, u32) {
    let decision = damage.compute_damage(
        context,
        cmds,
        dirty_nodes,
        group_rects,
        screen_w,
        screen_h,
        scale_factor,
        atlas_gen,
        no_cache,
    );

    let w = screen_w.max(1);
    let h = screen_h.max(1);

    match decision {
        DamageDecision::FullDirect => {
            let mut surface_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Surface Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: surface_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: timer.as_deref_mut().map(|t| t.pass("surface pass")),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            execute_draw_batches_inner(
                &mut surface_pass,
                batches,
                None,
                screen_w,
                screen_h,
                None,
                pipelines,
                &pipelines.dummy_solid_bind_group,
                text_bind_group,
                quad_buffer,
                canvas_textures,
                image_textures,
                svg_textures,
                blur_slots,
                timer,
            );
            (100.0, 1)
        }
        DamageDecision::WarmScene => {
            scene.resize(
                device,
                &pipelines.texture_bind_group_layout,
                &pipelines.texture_sampler,
                w,
                h,
            );
            {
                let mut scene_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Scene Warm Pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &scene.view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                        depth_slice: None,
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: timer.as_deref_mut().map(|t| t.pass("scene warm")),
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                execute_draw_batches_inner(
                    &mut scene_pass,
                    batches,
                    None,
                    screen_w,
                    screen_h,
                    None,
                    pipelines,
                    &pipelines.dummy_solid_bind_group,
                    text_bind_group,
                    quad_buffer,
                    canvas_textures,
                    image_textures,
                    svg_textures,
                    blur_slots,
                    timer.as_deref_mut(),
                );
            }
            let mut blit_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Surface Blit Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: surface_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::DontCare(unsafe { wgpu::LoadOpDontCare::enabled() }),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: timer.map(|t| t.pass("surface blit")),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            blit_pass.set_scissor_rect(0, 0, w, h);
            blit_pass.set_pipeline(&pipelines.blit);
            blit_pass.set_bind_group(0, &scene.blit_bind_group, &[]);
            blit_pass.draw(0..3, 0..1);
            (100.0, 1)
        }
        DamageDecision::Partial(rects) => {
            scene.resize(
                device,
                &pipelines.texture_bind_group_layout,
                &pipelines.texture_sampler,
                w,
                h,
            );
            let total_area: u64 = rects.iter().map(|r| r.area()).sum();
            let pct = (total_area as f32 / (w as f32 * h as f32)) * 100.0;
            let num_rects = rects.len() as u32;

            {
                let mut scene_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("Scene Damage Pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &scene.view,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                        depth_slice: None,
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: timer.as_deref_mut().map(|t| t.pass("scene damage")),
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                for dr in &rects {
                    scene_pass.set_scissor_rect(dr.x, dr.y, dr.w, dr.h);
                    scene_pass.set_pipeline(&pipelines.clear_rect);
                    scene_pass.draw(0..3, 0..1);

                    execute_draw_batches_inner(
                        &mut scene_pass,
                        batches,
                        Some(batch_bounds),
                        screen_w,
                        screen_h,
                        Some((dr.x, dr.y, dr.w, dr.h)),
                        pipelines,
                        &pipelines.dummy_solid_bind_group,
                        text_bind_group,
                        quad_buffer,
                        canvas_textures,
                        image_textures,
                        svg_textures,
                        blur_slots,
                        timer.as_deref_mut(),
                    );
                }
            }

            let mut blit_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Surface Blit Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: surface_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::DontCare(unsafe { wgpu::LoadOpDontCare::enabled() }),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: timer.map(|t| t.pass("surface blit")),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            blit_pass.set_scissor_rect(0, 0, w, h);
            blit_pass.set_pipeline(&pipelines.blit);
            blit_pass.set_bind_group(0, &scene.blit_bind_group, &[]);
            blit_pass.draw(0..3, 0..1);
            (pct, num_rects)
        }
        DamageDecision::Unchanged => {
            let mut blit_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Surface Blit Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: surface_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::DontCare(unsafe { wgpu::LoadOpDontCare::enabled() }),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: timer.map(|t| t.pass("surface blit")),
                occlusion_query_set: None,
                multiview_mask: None,
            });
            blit_pass.set_scissor_rect(0, 0, w, h);
            blit_pass.set_pipeline(&pipelines.blit);
            blit_pass.set_bind_group(0, &scene.blit_bind_group, &[]);
            blit_pass.draw(0..3, 0..1);
            (0.0, 0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Context;
    use crate::style::Size;

    fn collect_quads(ctx: &mut Context, w: u32, h: u32) -> Vec<QuadInstance> {
        ctx.compute_layout(w as f32, h as f32);
        ctx.build_render_list(crate::style::Rect {
            x: 0.0,
            y: 0.0,
            w: w as f32,
            h: h as f32,
        });
        let mut quads = Vec::new();
        let mut batches = Vec::new();
        prepare_command_slice(
            ctx.render_list().enumerate(),
            w,
            h,
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
            ctx,
            &mut quads,
            &mut batches,
        );
        quads
    }

    /// Unpacks `effects.yz` the way solid.wgsl's `clipRadii` does.
    fn unpack_clip_radii(q: &QuadInstance) -> [f32; 4] {
        let (a, b) = (q.effects[1] as u32, q.effects[2] as u32);
        [a & 4095, a >> 12, b & 4095, b >> 12].map(|v| v as f32 / 4.0)
    }

    /// A capsule track (`overflow: hidden`, 7 px radius) holding a square
    /// fill: the fill is drawn through the track's rounded shape.
    fn progress_track(ctx: &mut Context, track_style: crate::Style) -> crate::Node {
        use crate::style::{Overflow, PositionStrategy};
        let track = ctx.create_node();
        track_style
            .width(Size::px(300.0))
            .height(Size::px(14.0))
            .corner_radius(7.)
            .overflow(Overflow::Hidden)
            .bg_color(crate::Color::from_rgba8(128, 128, 128, 255))
            .apply_to_node(ctx, track);
        let fill = ctx.create_node();
        crate::Style::new()
            .position(PositionStrategy::absolute().top(0.).left(0.))
            .width(Size::px(296.0))
            .height(Size::px(14.0))
            .bg_color(crate::Color::from_rgba8(255, 255, 255, 255))
            .apply_to_node(ctx, fill);
        track.append(ctx, fill);
        track
    }

    fn fill_quad(quads: &[QuadInstance]) -> QuadInstance {
        *quads
            .iter()
            .find(|q| q.color == [1.0, 1.0, 1.0, 1.0])
            .expect("fill quad")
    }

    #[test]
    fn test_overflow_hidden_clips_to_rounded_corners() {
        let mut ctx = Context::new();
        let track = progress_track(&mut ctx, crate::Style::new());
        ctx.root_attach(track);
        let quads = collect_quads(&mut ctx, 400, 100);

        let fill = fill_quad(&quads);
        assert_eq!(fill.clip_rect, [0.0, 0.0, 300.0, 14.0]);
        assert_eq!(unpack_clip_radii(&fill), [7.0; 4]);
        // The track itself is not clipped by its own corners.
        let track_quad = quads
            .iter()
            .find(|q| q.color != [1.0, 1.0, 1.0, 1.0])
            .expect("track quad");
        assert_eq!(unpack_clip_radii(track_quad), [0.0; 4]);
    }

    /// The clip follows the padding box: radii shrink by the border width.
    #[test]
    fn test_rounded_clip_insets_radii_by_border() {
        let mut ctx = Context::new();
        let track = progress_track(
            &mut ctx,
            crate::Style::new().border(2.0, crate::Color::from_rgba8(0, 0, 0, 255)),
        );
        ctx.root_attach(track);
        let fill = fill_quad(&collect_quads(&mut ctx, 400, 100));
        assert_eq!(fill.clip_rect, [2.0, 2.0, 296.0, 10.0]);
        assert_eq!(unpack_clip_radii(&fill), [5.0; 4]);
    }

    /// `overflow_clip_margin` grows the clip past the padding box on every
    /// side, and its round corners with it.
    #[test]
    fn test_overflow_clip_margin_grows_clip_and_radii() {
        let mut ctx = Context::new();
        let outer = ctx.create_node();
        crate::Style::new()
            .padding(crate::Edges::all(20.0))
            .apply_to_node(&mut ctx, outer);
        let track = progress_track(&mut ctx, crate::Style::new().overflow_clip_margin(4.0));
        outer.append(&mut ctx, track);
        ctx.root_attach(outer);
        let fill = fill_quad(&collect_quads(&mut ctx, 400, 100));
        assert_eq!(fill.clip_rect, [16.0, 16.0, 308.0, 22.0]);
        assert_eq!(unpack_clip_radii(&fill), [11.0; 4]);
    }

    /// A scroll container ignores `overflow_clip_margin`: its content must
    /// not show past its edge.
    #[test]
    fn test_overflow_clip_margin_ignored_by_scroll() {
        use crate::style::Overflow;
        let mut ctx = Context::new();
        let outer = ctx.create_node();
        crate::Style::new()
            .padding(crate::Edges::all(20.0))
            .apply_to_node(&mut ctx, outer);
        let track = progress_track(&mut ctx, crate::Style::new().overflow_clip_margin(4.0));
        track.update_constraints(&mut ctx, |c| c.overflow = Overflow::Scroll);
        outer.append(&mut ctx, track);
        ctx.root_attach(outer);
        let fill = fill_quad(&collect_quads(&mut ctx, 400, 100));
        assert_eq!(fill.clip_rect, [20.0, 20.0, 300.0, 14.0]);
    }

    /// Corners an outer square clip cuts off stay square; the others keep
    /// the rounded clip's radii. Scale factor 2: radii are physical.
    #[test]
    fn test_rounded_clip_cut_by_outer_clip() {
        use crate::style::Overflow;
        let mut ctx = Context::new();
        ctx.scale_factor = 2.0;
        let outer = ctx.create_node();
        crate::Style::new()
            .width(Size::px(400.0))
            .height(Size::px(10.0))
            .overflow(Overflow::Hidden)
            .apply_to_node(&mut ctx, outer);
        let track = progress_track(&mut ctx, crate::Style::new());
        outer.append(&mut ctx, track);
        ctx.root_attach(outer);
        let fill = fill_quad(&collect_quads(&mut ctx, 800, 200));
        assert_eq!(fill.clip_rect, [0.0, 0.0, 600.0, 20.0]);
        assert_eq!(unpack_clip_radii(&fill), [14.0, 14.0, 0.0, 0.0]);
    }

    #[test]
    fn test_nested_square_clip_inherits_outer_rounded_clip_across_scales() {
        use crate::style::Overflow;
        for scale in [1.0_f32, 1.25, 1.5, 1.75, 2.0] {
            let mut ctx = Context::new();
            ctx.scale_factor = scale;

            let frame = ctx.create_node();
            crate::Style::new()
                .width(Size::percent(1.0))
                .height(Size::percent(1.0))
                .border(1.0, crate::Color::from_rgba8(0, 0, 0, 255))
                .corner_radius(12.0)
                .overflow(Overflow::Hidden)
                .bg_color(crate::Color::from_rgba8(15, 23, 42, 255))
                .apply_to_node(&mut ctx, frame);

            let router = ctx.create_node();
            crate::Style::new()
                .width(Size::percent(1.0))
                .height(Size::percent(1.0))
                .overflow(Overflow::Hidden)
                .apply_to_node(&mut ctx, router);

            let fill = ctx.create_node();
            crate::Style::new()
                .width(Size::percent(1.0))
                .height(Size::percent(1.0))
                .bg_color(crate::Color::from_rgba8(255, 255, 255, 255))
                .apply_to_node(&mut ctx, fill);

            router.append(&mut ctx, fill);
            frame.append(&mut ctx, router);
            ctx.root_attach(frame);

            let (phys_w, phys_h) = (600_u32, 400_u32);
            let (logical_w, logical_h) = (phys_w as f32 / scale, phys_h as f32 / scale);
            ctx.compute_layout(logical_w, logical_h);
            ctx.build_render_list(crate::style::Rect {
                x: 0.0,
                y: 0.0,
                w: logical_w,
                h: logical_h,
            });
            let mut quads = Vec::new();
            let mut batches = Vec::new();
            prepare_command_slice(
                ctx.render_list().enumerate(),
                phys_w,
                phys_h,
                &HashMap::new(),
                &HashMap::new(),
                &HashMap::new(),
                &HashMap::new(),
                &ctx,
                &mut quads,
                &mut batches,
            );

            let radii = unpack_clip_radii(&fill_quad(&quads));
            if (scale - 1.0).abs() < f32::EPSILON {
                assert_eq!(radii, [11.0; 4]);
            }
            for r in radii {
                assert!(
                    r >= 11.0 * scale - 0.75 && r <= 11.0 * scale + 0.25,
                    "scale {scale}: unexpected clip radius {r} (radii = {radii:?})"
                );
            }
        }
    }

    #[test]
    fn test_nested_rounded_clips_keep_tightest_corner_radius() {
        use crate::style::Overflow;
        let mut ctx = Context::new();

        let outer = ctx.create_node();
        crate::Style::new()
            .width(Size::px(200.0))
            .height(Size::px(100.0))
            .corner_radius(16.0)
            .overflow(Overflow::Hidden)
            .apply_to_node(&mut ctx, outer);

        let inner = ctx.create_node();
        crate::Style::new()
            .width(Size::px(200.0))
            .height(Size::px(100.0))
            .corner_radius(6.0)
            .overflow(Overflow::Hidden)
            .apply_to_node(&mut ctx, inner);

        let fill = ctx.create_node();
        crate::Style::new()
            .width(Size::px(200.0))
            .height(Size::px(100.0))
            .bg_color(crate::Color::from_rgba8(255, 255, 255, 255))
            .apply_to_node(&mut ctx, fill);

        inner.append(&mut ctx, fill);
        outer.append(&mut ctx, inner);
        ctx.root_attach(outer);

        let quads = collect_quads(&mut ctx, 400, 200);
        assert_eq!(unpack_clip_radii(&fill_quad(&quads)), [16.0; 4]);
    }

    #[test]
    fn test_css_corner_radii() {
        // A round start on a 4 px wide box spans its whole width.
        assert_eq!(
            css_corner_radii([7.0, 0.0, 0.0, 7.0], 4.0, 14.0),
            [4.0, 0.0, 0.0, 4.0]
        );
        // A huge radius makes a capsule.
        assert_eq!(
            css_corner_radii([9999.0; 4], 300.0, 14.0).map(|r| (r * 1e3).round()),
            [7000.0; 4]
        );
        // Radii that fit are left alone.
        assert_eq!(
            css_corner_radii([3.0, 0.0, 5.0, 1.0], 20.0, 20.0),
            [3.0, 0.0, 5.0, 1.0]
        );
    }

    #[test]
    fn test_nested_scales_compose_about_each_centre() {
        // Each scale pivots on its own node's centre, and children inherit
        // their ancestors' transforms: the world transform must match scaling
        // about every centre in turn, innermost first.
        let mut ctx = Context::new();
        let outer = ctx.create_node();
        outer.update_constraints(&mut ctx, |c| {
            c.width = Size::px(400.0);
            c.height = Size::px(300.0);
            c.padding = crate::style::Edges::all(30.0).into();
        });
        let mid = ctx.create_node();
        mid.update_constraints(&mut ctx, |c| {
            c.width = Size::px(200.0);
            c.height = Size::px(120.0);
            c.padding = crate::style::Edges::all(12.0).into();
        });
        let label = ctx.create_node();
        label.update_constraints(&mut ctx, |c| {
            c.width = Size::px(80.0);
            c.height = Size::px(20.0);
        });
        outer.append(&mut ctx, mid);
        mid.append(&mut ctx, label);
        ctx.root_attach(outer);
        let scales = [(outer, 0.9), (mid, 1.07), (label, 0.95)];
        for (n, k) in scales {
            n.update_effects(&mut ctx, |e| e.transform.scale = [k, k]);
        }
        ctx.compute_layout(400.0, 300.0);

        for p in [(0.0, 0.0), (55.0, 20.0), (61.25, 33.5), (300.0, -4.0)] {
            let mut expected = p;
            for (n, k) in scales.iter().rev() {
                let c = n.get_computed(&ctx).unwrap();
                let (cx, cy) = (c.x + c.w / 2.0, c.y + c.h / 2.0);
                expected = (cx + (expected.0 - cx) * k, cy + (expected.1 - cy) * k);
            }
            let drawn = transform_node_point(&mut ctx, label, p);
            assert!(
                (drawn.0 - expected.0).abs() < 1e-3 && (drawn.1 - expected.1).abs() < 1e-3,
                "{drawn:?} vs {expected:?}"
            );
        }
        let world = ctx.layout.world_transform(label.0);
        assert!((world.a - 0.9 * 1.07 * 0.95).abs() < 1e-5);
    }

    #[test]
    fn test_rotated_box_quad_carries_its_transform() {
        let mut ctx = Context::new();
        ctx.scale_factor = 2.0;
        let root = ctx.create_node();
        root.update_constraints(&mut ctx, |c| {
            c.width = Size::px(400.0);
            c.height = Size::px(300.0);
        });
        let card = ctx.create_node();
        card.update_constraints(&mut ctx, |c| {
            c.width = Size::px(100.0);
            c.height = Size::px(50.0);
        });
        card.update_effects(&mut ctx, |e| {
            e.background = crate::Color::red.into();
            e.transform.rotate = 90.0;
        });
        root.append(&mut ctx, card);
        ctx.root_attach(root);

        let quads = collect_quads(&mut ctx, 800, 600);
        assert_eq!(quads.len(), 1);
        let q = quads[0];
        // Geometry stays in physical layout space, unrotated.
        assert_eq!((q.pos, q.quad_size), ([0.0, 0.0], [200.0, 100.0]));
        // A quarter turn: (a, b, c, d) = (0, 1, -1, 0), about the centre
        // (100, 50) in physical pixels, so the translation is (150, -50).
        let [a, b, c, d] = q.transform;
        assert!(a.abs() < 1e-5 && (b - 1.0).abs() < 1e-5);
        assert!((c + 1.0).abs() < 1e-5 && d.abs() < 1e-5);
        assert!((q.shadow_params[1] - 150.0).abs() < 1e-3);
        assert!((q.shadow_params[2] + 50.0).abs() < 1e-3);
    }

    #[test]
    fn test_untransformed_quads_use_the_identity() {
        let mut ctx = Context::new();
        let node = ctx.create_node();
        node.update_constraints(&mut ctx, |c| {
            c.width = Size::px(50.0);
            c.height = Size::px(50.0);
        });
        node.update_effects(&mut ctx, |e| e.background = crate::Color::red.into());
        ctx.root_attach(node);
        let q = collect_quads(&mut ctx, 100, 100)[0];
        assert_eq!(q.transform, [1.0, 0.0, 0.0, 1.0]);
        assert_eq!((q.shadow_params[1], q.shadow_params[2]), (0.0, 0.0));
    }

    #[test]
    fn test_invisible_boxes_emit_no_quads() {
        let mut ctx = Context::new();
        let root = ctx.create_node();
        root.update_constraints(&mut ctx, |c| {
            c.width = Size::px(800.0);
            c.height = Size::px(600.0);
        });
        // Nothing to draw: no background, border colour without width,
        // border width with a transparent colour, a transparent shadow.
        let plain = ctx.create_node();
        let colour_only = ctx.create_node();
        colour_only.update_effects(&mut ctx, |e| e.border.color = crate::Color::red);
        let width_only = ctx.create_node();
        width_only.update_constraints(&mut ctx, |c| {
            c.border = crate::style::Edges::all(2.0).into()
        });
        let clear_shadow = ctx.create_node();
        clear_shadow.update_effects(&mut ctx, |e| e.box_shadow.blur_radius = 8.0.into());
        // Visible: a background, a border, a shadow.
        let filled = ctx.create_node();
        filled.update_effects(&mut ctx, |e| e.background = crate::Color::red.into());
        let bordered = ctx.create_node();
        bordered.update_constraints(&mut ctx, |c| {
            c.border = crate::style::Edges::all(1.0).into()
        });
        bordered.update_effects(&mut ctx, |e| e.border.color = crate::Color::blue);
        let shadowed = ctx.create_node();
        shadowed.update_effects(&mut ctx, |e| {
            e.box_shadow.color = crate::Color::black;
            e.box_shadow.blur_radius = 8.0.into();
        });
        for n in [
            plain,
            colour_only,
            width_only,
            clear_shadow,
            filled,
            bordered,
            shadowed,
        ] {
            n.update_constraints(&mut ctx, |c| {
                c.width = Size::px(50.0);
                c.height = Size::px(50.0);
            });
            root.append(&mut ctx, n);
        }
        ctx.root_attach(root);

        assert_eq!(collect_quads(&mut ctx, 800, 600).len(), 3);
    }

    #[test]
    fn test_hierarchical_scale_cascading() {
        let mut ctx = Context::new();

        let parent = ctx.create_node();
        parent.update_constraints(&mut ctx, |c| {
            c.width = Size::px(100.0);
            c.height = Size::px(100.0);
        });
        parent.update_effects(&mut ctx, |e| e.transform.scale = [0.5, 0.5]);

        let child = ctx.create_node();
        child.update_constraints(&mut ctx, |c| {
            c.width = Size::px(20.0);
            c.height = Size::px(20.0);
        });
        child.update_effects(&mut ctx, |e| e.transform.scale = [0.8, 0.8]);

        parent.append(&mut ctx, child);
        ctx.root_attach(parent);
        ctx.compute_layout(100.0, 100.0);

        // The child's centre (10, 10) stays put under its own scale, then
        // moves with the parent's about (50, 50): (10 - 50) * 0.5 + 50 = 30.
        let centre = transform_node_point(&mut ctx, child, (10.0, 10.0));
        assert!((centre.0 - 30.0).abs() < 1e-4);
        assert!((centre.1 - 30.0).abs() < 1e-4);
        // Effective scale compounds: 0.5 * 0.8 = 0.4.
        assert!((ctx.layout.world_transform(child.0).a - 0.4).abs() < 1e-5);
        assert!((ctx.layout.world_transform(parent.0).a - 0.5).abs() < 1e-5);
    }

    #[test]
    fn test_batched_quad_collection_and_analytical_scissoring() {
        let mut ctx = Context::new();

        let root = ctx.create_node();
        root.update_constraints(&mut ctx, |c| {
            c.width = Size::px(800.0);
            c.height = Size::px(600.0);
            c.flex_direction = crate::FlexDirection::Column;
        });
        root.update_effects(&mut ctx, |e| e.background = crate::Color::white.into());

        for i in 0..10 {
            let child = ctx.create_node();
            child.update_constraints(&mut ctx, |c| {
                c.width = Size::px(100.0);
                c.height = Size::px(40.0);
            });
            child.update_effects(&mut ctx, |e| {
                e.background = if i % 2 == 0 {
                    crate::colors::Color::red
                } else {
                    crate::colors::Color::blue
                }
                .into();
            });
            root.append(&mut ctx, child);
        }

        ctx.root_attach(root);
        ctx.compute_layout(800.0, 600.0);
        ctx.build_render_list(crate::style::Rect {
            x: 0.0,
            y: 0.0,
            w: 800.0,
            h: 600.0,
        });

        let mut quad_instances = Vec::new();
        let mut draw_batches = Vec::new();
        let dummy_text_ranges = HashMap::new();
        let dummy_canvas = HashMap::new();
        let dummy_images = HashMap::new();
        let dummy_svgs = HashMap::new();

        prepare_command_slice(
            ctx.render_list().enumerate(),
            800,
            600,
            &dummy_text_ranges,
            &dummy_canvas,
            &dummy_images,
            &dummy_svgs,
            &ctx,
            &mut quad_instances,
            &mut draw_batches,
        );

        // 1 root + 10 children = 11 quads
        assert_eq!(quad_instances.len(), 11);
        // All 11 consecutive solid quads MUST be coalesced into a single draw batch!
        assert_eq!(draw_batches.len(), 1);
        match &draw_batches[0] {
            DrawBatch::SolidQuads { start, count } => {
                assert_eq!(*start, 0);
                assert_eq!(*count, 11);
            }
            _ => panic!("Expected DrawBatch::SolidQuads"),
        }
    }

    #[test]
    fn test_analytical_scissoring_preserves_single_batch() {
        let mut ctx = Context::new();

        let scroll_container = ctx.create_node();
        scroll_container.update_constraints(&mut ctx, |c| {
            c.width = Size::px(300.0);
            c.height = Size::px(200.0);
            c.overflow = crate::Overflow::Scroll;
        });
        scroll_container.update_effects(&mut ctx, |e| e.background = crate::Color::red.into());

        for _ in 0..5 {
            let item = ctx.create_node();
            item.update_constraints(&mut ctx, |c| {
                c.width = Size::px(100.0);
                c.height = Size::px(50.0);
            });
            item.update_effects(&mut ctx, |e| e.background = crate::Color::blue.into());
            scroll_container.append(&mut ctx, item);
        }

        ctx.root_attach(scroll_container);
        ctx.compute_layout(800.0, 600.0);
        ctx.build_render_list(crate::style::Rect {
            x: 0.0,
            y: 0.0,
            w: 800.0,
            h: 600.0,
        });

        let mut quad_instances = Vec::new();
        let mut draw_batches = Vec::new();
        let dummy_text_ranges = HashMap::new();
        let dummy_canvas = HashMap::new();
        let dummy_images = HashMap::new();
        let dummy_svgs = HashMap::new();

        prepare_command_slice(
            ctx.render_list().enumerate(),
            800,
            600,
            &dummy_text_ranges,
            &dummy_canvas,
            &dummy_images,
            &dummy_svgs,
            &ctx,
            &mut quad_instances,
            &mut draw_batches,
        );

        // All quads (scroll container + 5 clipped items) must be in ONE single draw batch!
        assert_eq!(draw_batches.len(), 1);
        match &draw_batches[0] {
            DrawBatch::SolidQuads { count, .. } => {
                assert_eq!(*count, 6);
            }
            _ => panic!("Expected DrawBatch::SolidQuads"),
        }

        // Children must have non-negative clip_rect matching the scroll container clip
        for instance in &quad_instances[1..] {
            assert!(instance.clip_rect[2] > 0.0);
            assert!(instance.clip_rect[3] > 0.0);
            assert_eq!(instance.clip_rect[2], 300.0);
            assert_eq!(instance.clip_rect[3], 200.0);
        }
    }

    #[test]
    fn test_text_batch_receives_scroll_container_clip() {
        let mut ctx = Context::new();

        let scroll_container = ctx.create_node();
        scroll_container.update_constraints(&mut ctx, |c| {
            c.width = Size::px(300.0);
            c.height = Size::px(200.0);
            c.overflow = crate::Overflow::Scroll;
        });

        let text_node = ctx.create_node();
        text_node.update_constraints(&mut ctx, |c| {
            c.width = Size::px(150.0);
            c.height = Size::px(30.0);
        });
        text_node.set_text(&mut ctx, "Hello Scroll");
        scroll_container.append(&mut ctx, text_node);

        ctx.root_attach(scroll_container);
        ctx.compute_layout(800.0, 600.0);
        ctx.build_render_list(crate::style::Rect {
            x: 0.0,
            y: 0.0,
            w: 800.0,
            h: 600.0,
        });

        // Verify that the text RenderCommand has clip assigned from its parent scrollview
        let text_cmd = ctx
            .render_list()
            .enumerate()
            .find(|(_, cmd)| cmd.kind() == RenderCommandKind::Text);
        assert!(text_cmd.is_some());
        let (cmd_idx, cmd) = text_cmd.unwrap();
        assert!(cmd.has_clip());
        assert_eq!(cmd.clip().w, 300.0);
        assert_eq!(cmd.clip().h, 200.0);

        let mut quad_instances = Vec::new();
        let mut draw_batches = Vec::new();
        let mut text_ranges = HashMap::new();
        text_ranges.insert(
            cmd_idx,
            RenderTextData {
                glyphs: 0..12,
                glyph_bounds: None,
                selections: Vec::new(),
                strikethroughs: Vec::new(),
                underlines: Vec::new(),
                caret: None,
                selection_bg: [0.0; 4],
                caret_color: [0.0; 4],
                alpha: 1.0,
                had_clip_text: false,
                transform: crate::layout::Affine::IDENTITY,
            },
        );
        let dummy_canvas = HashMap::new();
        let dummy_images = HashMap::new();
        let dummy_svgs = HashMap::new();

        prepare_command_slice(
            ctx.render_list().enumerate(),
            800,
            600,
            &text_ranges,
            &dummy_canvas,
            &dummy_images,
            &dummy_svgs,
            &ctx,
            &mut quad_instances,
            &mut draw_batches,
        );

        // Find the TextGlyphs batch and ensure clip matches the scroll container
        let text_batch = draw_batches
            .iter()
            .find(|b| matches!(b, DrawBatch::TextGlyphs { .. }));
        assert!(text_batch.is_some());
        match text_batch.unwrap() {
            DrawBatch::TextGlyphs { clip, count, .. } => {
                assert_eq!(*count, 12);
                assert!(clip.is_some());
                let clip_rect = clip.unwrap();
                assert_eq!(clip_rect.w, 300.0);
                assert_eq!(clip_rect.h, 200.0);
            }
            _ => unreachable!(),
        }
    }

    #[test]
    fn test_underline_decoration_quad_rendered_with_custom_color() {
        use super::text_batch::DecorationLine;
        let mut ctx = Context::new();
        let text_node = ctx.create_node();
        text_node.update_constraints(&mut ctx, |c| {
            c.width = Size::px(150.0);
            c.height = Size::px(30.0);
        });
        text_node.set_text(&mut ctx, "Underline Test");
        ctx.root_attach(text_node);
        ctx.compute_layout(800.0, 600.0);
        ctx.build_render_list(crate::style::Rect {
            x: 0.0,
            y: 0.0,
            w: 800.0,
            h: 600.0,
        });

        let (cmd_idx, _) = ctx
            .render_list()
            .enumerate()
            .find(|(_, cmd)| cmd.kind() == RenderCommandKind::Text)
            .expect("Must have Text command");

        let mut quad_instances = Vec::new();
        let mut draw_batches = Vec::new();
        let mut text_ranges = HashMap::new();

        let expected_color = [0.2, 0.4, 0.8, 1.0];
        text_ranges.insert(
            cmd_idx,
            RenderTextData {
                glyphs: 0..14,
                glyph_bounds: None,
                selections: Vec::new(),
                strikethroughs: Vec::new(),
                underlines: vec![DecorationLine {
                    rect: [10.0, 20.0, 60.0, 2.0],
                    color: expected_color,
                }],
                caret: None,
                selection_bg: [0.0; 4],
                caret_color: [0.0; 4],
                alpha: 1.0,
                had_clip_text: false,
                transform: crate::layout::Affine::IDENTITY,
            },
        );

        let dummy_canvas = HashMap::new();
        let dummy_images = HashMap::new();
        let dummy_svgs = HashMap::new();

        prepare_command_slice(
            ctx.render_list().enumerate(),
            800,
            600,
            &text_ranges,
            &dummy_canvas,
            &dummy_images,
            &dummy_svgs,
            &ctx,
            &mut quad_instances,
            &mut draw_batches,
        );

        // Verify that a quad was emitted for the underline with the expected custom color
        let un_quad = quad_instances.iter().find(|q| q.color == expected_color);
        assert!(
            un_quad.is_some(),
            "Must produce quad instance with decoration underline color"
        );
    }

    #[test]
    fn test_scale_factor_scaling_quads_and_clips() {
        let mut ctx = Context::new();
        ctx.scale_factor = 1.25;

        let container = ctx.create_node();
        container.update_constraints(&mut ctx, |c| {
            c.width = Size::px(200.0);
            c.height = Size::px(100.0);
            c.border = crate::style::LengthEdges::all(2.0);
            c.overflow = crate::Overflow::Scroll;
        });
        container.update_effects(&mut ctx, |e| e.background = crate::Color::red.into());

        let text_node = ctx.create_node();
        text_node.update_constraints(&mut ctx, |c| {
            c.width = Size::px(100.0);
            c.height = Size::px(20.0);
        });
        text_node.set_text(&mut ctx, "Scaled Text");
        container.append(&mut ctx, text_node);

        ctx.root_attach(container);
        ctx.compute_layout(800.0, 600.0);
        ctx.build_render_list(crate::style::Rect {
            x: 0.0,
            y: 0.0,
            w: 800.0,
            h: 600.0,
        });

        let text_cmd = ctx
            .render_list()
            .enumerate()
            .find(|(_, cmd)| cmd.kind() == RenderCommandKind::Text);
        assert!(text_cmd.is_some());
        let (cmd_idx, _) = text_cmd.unwrap();

        let mut quad_instances = Vec::new();
        let mut draw_batches = Vec::new();
        let mut text_ranges = HashMap::new();
        text_ranges.insert(
            cmd_idx,
            RenderTextData {
                glyphs: 0..11,
                glyph_bounds: None,
                selections: vec![[10.0, 5.0, 50.0, 15.0]],
                strikethroughs: Vec::new(),
                underlines: Vec::new(),
                caret: Some([20.0, 5.0, 2.0, 15.0]),
                selection_bg: [0.0; 4],
                caret_color: [0.0; 4],
                alpha: 1.0,
                had_clip_text: false,
                transform: crate::layout::Affine::IDENTITY,
            },
        );
        let dummy_canvas = HashMap::new();
        let dummy_images = HashMap::new();
        let dummy_svgs = HashMap::new();

        prepare_command_slice(
            ctx.render_list().enumerate(),
            1000,
            750,
            &text_ranges,
            &dummy_canvas,
            &dummy_images,
            &dummy_svgs,
            &ctx,
            &mut quad_instances,
            &mut draw_batches,
        );

        assert!(!quad_instances.is_empty());
        let container_quad = quad_instances[0];
        assert_eq!(container_quad.quad_size, [250.0, 125.0]);
        assert_eq!(container_quad.border_widths, [2.5, 2.5, 2.5, 2.5]);

        let text_batch = draw_batches
            .iter()
            .find(|b| matches!(b, DrawBatch::TextGlyphs { .. }));
        assert!(text_batch.is_some());
        if let DrawBatch::TextGlyphs { clip, .. } = text_batch.unwrap() {
            let clip_rect = clip.unwrap();
            assert_eq!(clip_rect.w, 245.0); // (200 - 2*2) * 1.25
            assert_eq!(clip_rect.h, 120.0); // (100 - 2*2) * 1.25
        }

        let selection_quad = quad_instances
            .iter()
            .find(|q| q.quad_size == [50.0 * 1.25, 15.0 * 1.25]);
        assert!(selection_quad.is_some());
        assert_eq!(selection_quad.unwrap().pos, [12.5, 6.25]);

        let caret_quad = quad_instances
            .iter()
            .find(|q| q.quad_size == [2.0 * 1.25, 15.0 * 1.25]);
        assert!(caret_quad.is_some());
        assert_eq!(caret_quad.unwrap().pos, [25.0, 6.25]);
    }

    #[test]
    fn test_morph_suppressed_nodes_in_renderer() {
        let mut ctx = Context::new();
        let node = ctx.create_node();
        node.set_constraints(
            &mut ctx,
            crate::style::Constraints {
                width: crate::style::Size::px(200.0),
                height: crate::style::Size::px(100.0),
                ..Default::default()
            },
        );
        node.set_effects(
            &mut ctx,
            crate::effects::Effects {
                background: crate::rgb!(255, 0, 0).into(),
                box_shadow: crate::BoxShadow::drop(crate::rgba!(0, 0, 0, 100)).blur(10.0),
                ..Default::default()
            },
        );
        ctx.root_attach(node);
        ctx.compute_layout(800.0, 600.0);
        ctx.build_render_list(crate::style::Rect {
            x: 0.0,
            y: 0.0,
            w: 800.0,
            h: 600.0,
        });

        let mut quad_instances = Vec::new();
        let mut draw_batches = Vec::new();
        let dummy_text = HashMap::new();
        let dummy_canvas = HashMap::new();
        let dummy_images = HashMap::new();
        let dummy_svgs = HashMap::new();

        prepare_command_slice(
            ctx.render_list().enumerate(),
            800,
            600,
            &dummy_text,
            &dummy_canvas,
            &dummy_images,
            &dummy_svgs,
            &ctx,
            &mut quad_instances,
            &mut draw_batches,
        );
        assert!(!quad_instances.is_empty());
        let q = quad_instances[0];
        assert_eq!(q.color, [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(q.shadow_offset[2], 10.0);

        ctx.morph_suppressed_nodes.insert(node);
        quad_instances.clear();
        draw_batches.clear();
        prepare_command_slice(
            ctx.render_list().enumerate(),
            800,
            600,
            &dummy_text,
            &dummy_canvas,
            &dummy_images,
            &dummy_svgs,
            &ctx,
            &mut quad_instances,
            &mut draw_batches,
        );
        // Suppressed: background and shadow are hidden, so nothing is drawn.
        assert!(quad_instances.is_empty());
    }

    #[test]
    fn test_text_glyph_scaling_kerning_invariance() {
        let mut ctx = Context::new();
        let btn = ctx.create_node();
        btn.set_constraints(
            &mut ctx,
            crate::style::Constraints {
                width: crate::style::Size::px(120.0),
                height: crate::style::Size::px(40.0),
                ..Default::default()
            },
        );
        ctx.root_attach(btn);
        ctx.compute_layout(800.0, 600.0);

        // Simulated glyph local offsets in a text run ("AB")
        let glyph_a_local = 10.0f32;
        let glyph_b_local = 28.5f32;
        let original_distance = glyph_b_local - glyph_a_local;

        // At scale 1.05 (e.g. hover zoom):
        let scale = 1.05f32;
        btn.update_effects(&mut ctx, |e| e.transform.scale = [scale, scale]);

        let pt_a = transform_node_point(&mut ctx, btn, (glyph_a_local, 20.0));
        let pt_b = transform_node_point(&mut ctx, btn, (glyph_b_local, 20.0));
        let scaled_distance = pt_b.0 - pt_a.0;

        // Mathematical kerning invariance: distance must scale by exactly `scale`
        let expected_distance = original_distance * scale;
        assert!(
            (scaled_distance - expected_distance).abs() < 1e-5,
            "Scaled distance {} != expected {}",
            scaled_distance,
            expected_distance
        );

        // At scale 0.95 (e.g. press):
        let scale_press = 0.95f32;
        btn.update_effects(&mut ctx, |e| e.transform.scale = [scale_press, scale_press]);
        let pt_a_press = transform_node_point(&mut ctx, btn, (glyph_a_local, 20.0));
        let pt_b_press = transform_node_point(&mut ctx, btn, (glyph_b_local, 20.0));
        let pressed_distance = pt_b_press.0 - pt_a_press.0;
        let expected_press_distance = original_distance * scale_press;
        assert!(
            (pressed_distance - expected_press_distance).abs() < 1e-5,
            "Pressed distance {} != expected {}",
            pressed_distance,
            expected_press_distance
        );
    }

    #[test]
    fn test_text_glyph_translation_kerning_invariance() {
        let mut ctx = Context::new();
        let card = ctx.create_node();
        card.set_constraints(
            &mut ctx,
            crate::style::Constraints {
                width: crate::style::Size::px(200.0),
                height: crate::style::Size::px(50.0),
                ..Default::default()
            },
        );
        ctx.root_attach(card);

        let glyph_a = 12.3f32;
        let glyph_b = 31.8f32;
        let original_distance = glyph_b - glyph_a;

        let mut prev_a_pos = -1.0f32;

        // Continuous fractional translation steps (simulating a smooth 60fps/120fps transition)
        for step in 0..100 {
            let offset_x = 10.0 + (step as f32) * 0.05;
            card.update_constraints(&mut ctx, |c| {
                c.positioning = crate::style::PositionStrategy::Absolute {
                    left: crate::style::Length::Px(offset_x),
                    top: crate::style::Length::Px(20.0),
                    right: crate::style::Length::Auto,
                    bottom: crate::style::Length::Auto,
                };
            });
            ctx.compute_layout(800.0, 600.0);

            let local_a = offset_x + glyph_a;
            let total_quarters_a = (local_a * 4.0).round() as i32;
            let subpx_a = total_quarters_a.rem_euclid(4) as u8;
            let anchor_a = local_a - (subpx_a as f32) * 0.25;

            let local_b = offset_x + glyph_b;
            let total_quarters_b = (local_b * 4.0).round() as i32;
            let subpx_b = total_quarters_b.rem_euclid(4) as u8;
            let anchor_b = local_b - (subpx_b as f32) * 0.25;

            let pt_a = transform_node_point(&mut ctx, card, (anchor_a, 10.0));
            let pt_b = transform_node_point(&mut ctx, card, (anchor_b, 10.0));

            // Continuous subpixel positioning restores the fractional subpx offset:
            let visual_a = pt_a.0 + (subpx_a as f32) * 0.25;
            let visual_b = pt_b.0 + (subpx_b as f32) * 0.25;

            let distance = visual_b - visual_a;
            assert!(
                (distance - original_distance).abs() < 1e-5,
                "Inter-glyph distance {} wobbled at step {} (expected {})",
                distance,
                step,
                original_distance
            );

            if prev_a_pos >= 0.0 {
                assert!(
                    visual_a >= prev_a_pos,
                    "Backward position snap detected: previous {}, current {}",
                    prev_a_pos,
                    visual_a
                );
            }
            prev_a_pos = visual_a;
        }
    }

    #[test]
    fn test_gradient_quad_generation() {
        use crate::colors::{Color, LinearGradient, RadialGradient};
        use crate::style::{Size, Style};

        let mut ctx = crate::Context::new();
        let root = ctx.create_node();
        ctx.root_attach(root);

        let linear_node = ctx.create_node();
        let radial_node = ctx.create_node();
        root.append(&mut ctx, linear_node);
        root.append(&mut ctx, radial_node);

        let red = Color::from_rgba8(255, 0, 0, 255);
        let blue = Color::from_rgba8(0, 0, 255, 255);

        Style::new()
            .width(Size::px(100.0))
            .height(Size::px(100.0))
            .bg_gradient(LinearGradient::vertical(red, blue))
            .apply_to_node(&mut ctx, linear_node);

        Style::new()
            .width(Size::px(100.0))
            .height(Size::px(100.0))
            .bg_gradient(RadialGradient::circle(red, blue))
            .apply_to_node(&mut ctx, radial_node);

        ctx.compute_layout(800.0, 600.0);
        ctx.build_render_list(crate::style::Rect {
            x: 0.0,
            y: 0.0,
            w: 800.0,
            h: 600.0,
        });

        let mut quad_instances = Vec::new();
        let mut draw_batches = Vec::new();
        let dummy_text = HashMap::new();
        let dummy_canvas = HashMap::new();
        let dummy_images = HashMap::new();
        let dummy_svgs = HashMap::new();

        prepare_command_slice(
            ctx.render_list().enumerate(),
            800,
            600,
            &dummy_text,
            &dummy_canvas,
            &dummy_images,
            &dummy_svgs,
            &ctx,
            &mut quad_instances,
            &mut draw_batches,
        );

        // Find the quads for linear and radial nodes
        let lin_quad = quad_instances.iter().find(|q| q.gradient_params[0] == 1.0);
        assert!(lin_quad.is_some(), "Linear gradient quad must be generated");
        let lq = lin_quad.unwrap();
        assert_eq!(lq.gradient_params[1], 180.0); // 180 deg (vertical)
        assert_eq!(lq.color, [1.0, 0.0, 0.0, 1.0]); // red
        assert_eq!(lq.gradient_color, [0.0, 0.0, 1.0, 1.0]); // blue
        assert_eq!(lq.gradient_stops[3], 2.0); // 2 stops

        let rad_quad = quad_instances.iter().find(|q| q.gradient_params[0] == 2.0);
        assert!(rad_quad.is_some(), "Radial gradient quad must be generated");
        let rq = rad_quad.unwrap();
        assert_eq!(rq.gradient_params[1], 0.5); // center.x
        assert_eq!(rq.gradient_params[2], 0.5); // center.y
        assert_eq!(rq.gradient_params[3], 0.5); // radius
        assert_eq!(rq.color, [1.0, 0.0, 0.0, 1.0]); // red
        assert_eq!(rq.gradient_color, [0.0, 0.0, 1.0, 1.0]); // blue
        assert_eq!(rq.gradient_stops[3], 2.0); // 2 stops
    }

    #[test]
    fn test_background_clip_quad_generation() {
        use crate::colors::Color;
        use crate::effects::BackgroundClip;
        use crate::style::{Edges, Size, Style};

        let mut ctx = crate::Context::new();
        let root = ctx.create_node();
        ctx.root_attach(root);

        let border_box_node = ctx.create_node();
        let padding_box_node = ctx.create_node();
        let content_box_node = ctx.create_node();
        let text_box_node = ctx.create_node();

        root.append(&mut ctx, border_box_node);
        root.append(&mut ctx, padding_box_node);
        root.append(&mut ctx, content_box_node);
        root.append(&mut ctx, text_box_node);

        Style::new()
            .width(Size::px(100.0))
            .height(Size::px(100.0))
            .padding(Edges::all(8.0))
            .border(2.0, Color::from_rgba8(255, 255, 255, 128))
            .bg_color(Color::from_rgba8(255, 0, 0, 255))
            .bg_clip(BackgroundClip::BorderBox)
            .apply_to_node(&mut ctx, border_box_node);

        Style::new()
            .width(Size::px(100.0))
            .height(Size::px(100.0))
            .padding(Edges::all(8.0))
            .border(2.0, Color::from_rgba8(255, 255, 255, 128))
            .bg_color(Color::from_rgba8(0, 255, 0, 255))
            .bg_clip(BackgroundClip::PaddingBox)
            .apply_to_node(&mut ctx, padding_box_node);

        Style::new()
            .width(Size::px(100.0))
            .height(Size::px(100.0))
            .padding(Edges::symmetric(12.0, 16.0))
            .border(4.0, Color::from_rgba8(255, 255, 255, 128))
            .bg_color(Color::from_rgba8(0, 0, 255, 255))
            .bg_clip(BackgroundClip::ContentBox)
            .apply_to_node(&mut ctx, content_box_node);

        Style::new()
            .width(Size::px(100.0))
            .height(Size::px(100.0))
            .bg_gradient(crate::colors::LinearGradient::horizontal(
                Color::from_rgba8(30, 144, 255, 255),
                Color::from_rgba8(0, 128, 0, 255),
            ))
            .bg_clip(BackgroundClip::Text)
            .apply_to_node(&mut ctx, text_box_node);

        ctx.compute_layout(800.0, 600.0);
        ctx.build_render_list(crate::style::Rect {
            x: 0.0,
            y: 0.0,
            w: 800.0,
            h: 600.0,
        });

        let mut quad_instances = Vec::new();
        let mut draw_batches = Vec::new();
        let dummy_text = HashMap::new();
        let dummy_canvas = HashMap::new();
        let dummy_images = HashMap::new();
        let dummy_svgs = HashMap::new();

        prepare_command_slice(
            ctx.render_list().enumerate(),
            800,
            600,
            &dummy_text,
            &dummy_canvas,
            &dummy_images,
            &dummy_svgs,
            &ctx,
            &mut quad_instances,
            &mut draw_batches,
        );

        let bb_quad = quad_instances
            .iter()
            .find(|q| q.color == [1.0, 0.0, 0.0, 1.0])
            .expect("BorderBox quad");
        assert_eq!(bb_quad.effects[3], 0.0); // 0.0 = BorderBox
        assert_eq!(bb_quad.padding_widths, [8.0, 8.0, 8.0, 8.0]);

        let pb_quad = quad_instances
            .iter()
            .find(|q| q.color == [0.0, 1.0, 0.0, 1.0])
            .expect("PaddingBox quad");
        assert_eq!(pb_quad.effects[3], 1.0); // 1.0 = PaddingBox

        let cb_quad = quad_instances
            .iter()
            .find(|q| q.color == [0.0, 0.0, 1.0, 1.0])
            .expect("ContentBox quad");
        assert_eq!(cb_quad.effects[3], 2.0); // 2.0 = ContentBox
        assert_eq!(cb_quad.padding_widths, [16.0, 12.0, 16.0, 12.0]);

        // Text clip: the gradient is drawn by the text pipeline and the box
        // has no border or shadow, so it emits no quad.
        assert!(!quad_instances.iter().any(|q| q.effects[3] == 3.0));
    }
}

/// Where an SVG's quad goes, as its position, its size and the transform it
/// is drawn through, from its box in physical layout space (`x`, `y`, `w`,
/// `h`) and the node's world transform. The SVG is rasterized at its box's
/// size rounded to device pixels (`update_svg_textures`). A node that is
/// only moved is drawn at that size, its move folded into its position and
/// rounded to a whole device pixel, so each texel covers one pixel: the
/// texture pipeline's linear sampler would blur it anywhere in between.
/// A scaled or turned SVG is resampled anyway and keeps its exact box.
fn svg_quad(
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    world: &mtk_layout::Affine,
) -> ([f32; 2], [f32; 2], mtk_layout::Affine) {
    if world.is_translation() {
        (
            [(x + world.e).round(), (y + world.f).round()],
            [w.round().max(1.0), h.round().max(1.0)],
            mtk_layout::Affine::IDENTITY,
        )
    } else {
        ([x, y], [w, h], *world)
    }
}

/// Where an image of `img_w` x `img_h` lands inside a `box_w` x `box_h` box
/// for `fit`, as `[x, y, w, h]` from the box's top-left, like CSS
/// `object-fit` (centred). May extend past the box (`Cover`, `None`).
fn object_fit_rect(
    fit: crate::image::ObjectFit,
    img_w: f32,
    img_h: f32,
    box_w: f32,
    box_h: f32,
) -> [f32; 4] {
    use crate::image::ObjectFit;
    if img_w <= 0.0 || img_h <= 0.0 || box_w <= 0.0 || box_h <= 0.0 {
        return [0.0; 4];
    }
    let (sx, sy) = (box_w / img_w, box_h / img_h);
    let scale = match fit {
        ObjectFit::Fill => return [0.0, 0.0, box_w, box_h],
        ObjectFit::Contain => sx.min(sy),
        ObjectFit::Cover => sx.max(sy),
        ObjectFit::None => 1.0,
        ObjectFit::ScaleDown => sx.min(sy).min(1.0),
    };
    let (w, h) = (img_w * scale, img_h * scale);
    [(box_w - w) * 0.5, (box_h - h) * 0.5, w, h]
}

#[cfg(test)]
mod content_blur_tests {
    use super::*;
    use crate::style::{Overflow, PositionStrategy, Size};
    use crate::{Context, Style};

    /// Draws `ctx`'s page as the renderer does, blurred groups included,
    /// into a transparent `w` × `h` target, and reads back every pixel
    /// (premultiplied, as source-over onto transparent leaves it). Fails on
    /// a validation error. `None` without a GPU.
    pub(super) fn render_page(ctx: &mut Context, w: u32, h: u32) -> Option<Vec<[u8; 4]>> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_features: wgpu::Features::IMMEDIATES,
            required_limits: adapter.limits(),
            ..Default::default()
        }))
        .ok()?;
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: w,
            height: h,
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: 2,
            alpha_mode: wgpu::CompositeAlphaMode::Auto,
            view_formats: vec![],
            color_space: Default::default(),
        };
        let pipelines = Pipelines::new(&device, &config);
        let atlas = Atlas::new(&device);
        let text_batch = TextBatch::new(
            &device,
            &pipelines.text_bind_group_layout,
            &atlas.view,
            &atlas.sampler,
        );
        let mut quad_batch = QuadBatch::new(&device);
        let mut content_blur =
            ContentBlur::new(&device, &pipelines.texture_bind_group_layout, format);

        ctx.compute_layout(w as f32, h as f32);
        ctx.build_render_list(crate::style::Rect {
            x: 0.0,
            y: 0.0,
            w: w as f32,
            h: h as f32,
        });
        let cmds: Vec<_> = ctx.render_list().collect();
        let plan = content_blur::plan(ctx, &cmds, w, h);
        let all_items: Vec<Item>;
        let top: &[Item] = match &plan {
            Some(plan) => &plan.top,
            None => {
                all_items = (0..cmds.len()).map(Item::Cmd).collect();
                &all_items
            }
        };
        let (texts, canvases, images, svgs) = (
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
            HashMap::new(),
        );
        let mut quads = Vec::new();
        let mut group_batches = Vec::new();
        if let Some(plan) = &plan {
            content_blur.prepare(
                &device,
                &pipelines.texture_bind_group_layout,
                &pipelines.texture_sampler,
                w,
                h,
                &plan.groups,
            );
            evaluate_blur_group_caches(
                plan,
                &cmds,
                ctx,
                atlas.generation,
                true,
                &canvases,
                &images,
                &svgs,
                &mut content_blur,
            );
            for group in &plan.groups {
                let mut batches = Vec::new();
                prepare_items(
                    &group.items,
                    group.unclip,
                    &cmds,
                    Some(plan),
                    &content_blur,
                    w,
                    h,
                    &texts,
                    &canvases,
                    &images,
                    &svgs,
                    ctx,
                    &mut quads,
                    &mut batches,
                );
                group_batches.push(batches);
            }
        }
        let mut batches = Vec::new();
        prepare_items(
            top,
            None,
            &cmds,
            plan.as_ref(),
            &content_blur,
            w,
            h,
            &texts,
            &canvases,
            &images,
            &svgs,
            ctx,
            &mut quads,
            &mut batches,
        );
        quad_batch.ensure_capacity(&device, quads.len());
        quad_batch.upload(&queue, &quads);

        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = target.create_view(&Default::default());
        let mut encoder = device.create_command_encoder(&Default::default());
        if let Some(plan) = &plan {
            encode_blur_groups(
                &mut encoder,
                plan,
                &group_batches,
                w,
                h,
                &pipelines,
                &text_batch.bind_group,
                &quad_batch.buffer,
                &canvases,
                &images,
                &svgs,
                &mut content_blur,
                None,
            );
        }
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            execute_draw_batches(
                &mut pass,
                &batches,
                w,
                h,
                None,
                &pipelines,
                &pipelines.dummy_solid_bind_group,
                &text_batch.bind_group,
                &quad_batch.buffer,
                &canvases,
                &images,
                &svgs,
                &content_blur.slots,
                None,
            );
        }
        let bytes_per_row = (w * 4).div_ceil(256) * 256;
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: (bytes_per_row * h) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        encoder.copy_texture_to_buffer(
            target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(bytes_per_row),
                    rows_per_image: None,
                },
            },
            wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([encoder.finish()]);
        let error = pollster::block_on(scope.pop());
        assert!(error.is_none(), "{error:?}");
        readback.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        device.poll(wgpu::PollType::wait_indefinitely()).ok()?;
        let data = readback.slice(..).get_mapped_range().ok()?;
        let mut pixels = Vec::with_capacity((w * h) as usize);
        for y in 0..h {
            let row = &data[(y * bytes_per_row) as usize..];
            pixels.extend((0..w).map(|x| {
                let i = (x * 4) as usize;
                [row[i], row[i + 1], row[i + 2], row[i + 3]]
            }));
        }
        Some(pixels)
    }

    /// A white `w` × `h` box at (`x`, `y`) in its parent, blurred by `blur`.
    fn white(ctx: &mut Context, x: f32, y: f32, w: f32, h: f32, blur: f32) -> crate::Node {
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

    fn page(ctx: &mut Context, w: f32, h: f32) -> crate::Node {
        let n = ctx.create_node();
        Style::new()
            .width(Size::px(w))
            .height(Size::px(h))
            .apply_to_node(ctx, n);
        ctx.root_attach(n);
        n
    }

    /// A box blurred by 4 px spreads like a Gaussian of sigma 4: half its
    /// coverage at its edge, about 3 % two sigma out, nothing past three,
    /// and the same total. Its colour stays white wherever it shows (no
    /// dark fringe: the blur runs on premultiplied colours).
    #[test]
    fn test_content_blur_spreads_like_a_gaussian() {
        let mut ctx = Context::new();
        let root = page(&mut ctx, 100.0, 100.0);
        let b = white(&mut ctx, 40.0, 40.0, 20.0, 20.0, 4.0);
        root.append(&mut ctx, b);
        let Some(px) = render_page(&mut ctx, 100, 100) else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let at = |x: u32, y: u32| px[(y * 100 + x) as usize];
        let alpha = |x: u32| at(x, 50)[3] as i32;

        // Φ(2.375)·… ≈ 0.987 along each axis.
        assert!((243..=253).contains(&alpha(50)), "centre {}", alpha(50));
        // The edge: 0.55 (the texel's own weight halves) × 0.987.
        assert!((128..=148).contains(&alpha(40)), "edge {}", alpha(40));
        assert!((128..=148).contains(&alpha(59)), "far edge {}", alpha(59));
        // Two sigma out: about 3 %.
        assert!((3..=14).contains(&alpha(32)), "2 sigma {}", alpha(32));
        // Past three sigma: nothing.
        assert_eq!(alpha(26), 0);
        assert_eq!(alpha(74), 0);
        // The row holds the box's coverage: 20 px × 0.987.
        let total: i32 = (0..100).map(alpha).sum();
        assert!((4900..=5150).contains(&total), "total {total}");
        // White: premultiplied, so each channel equals alpha.
        for x in [32, 40, 50] {
            let [r, g, b, a] = at(x, 50);
            assert!(
                r.abs_diff(a) <= 2 && g == r && b == r,
                "{x}: {:?}",
                at(x, 50)
            );
        }
        // An unblurred page around it stays as it was: nothing above.
        assert_eq!(at(50, 20)[3], 0);
    }

    /// The normal distribution's CDF (Abramowitz and Stegun 7.1.26 for erf,
    /// to 1.5e-7).
    fn phi(x: f64) -> f64 {
        let z = x.abs() / std::f64::consts::SQRT_2;
        let t = 1.0 / (1.0 + 0.3275911 * z);
        let poly = t
            * (0.254829592
                + t * (-0.284496736 + t * (1.421413741 + t * (-1.453152027 + t * 1.061405429))));
        let erf = 1.0 - poly * (-z * z).exp();
        0.5 * (1.0 + erf.copysign(x))
    }

    /// Across every reduced resolution (none at sigma 2, 1/4 at 8, 1/16 at
    /// 24, and with strided samples at 60), a blurred box's profile stays
    /// within a few levels of the exact Gaussian, and keeps its total.
    #[test]
    fn test_content_blur_matches_the_gaussian_at_every_scale() {
        for sigma in [2.0f32, 8.0, 24.0, 60.0] {
            let size = (5.0 * sigma).round();
            let side = (size + 16.0 * sigma).round() as u32;
            let origin = ((side as f32 - size) / 2.0).round();
            let mut ctx = Context::new();
            let root = page(&mut ctx, side as f32, side as f32);
            let b = white(&mut ctx, origin, origin, size, size, sigma);
            root.append(&mut ctx, b);
            let Some(px) = render_page(&mut ctx, side, side) else {
                eprintln!("no GPU adapter: skipped");
                return;
            };
            let s = sigma as f64;
            let (x0, x1) = (origin as f64, (origin + size) as f64);
            let cover = |c: f64| phi((x1 - c) / s) - phi((x0 - c) / s);
            let row = (origin + size / 2.0) as u32;
            let across = cover(row as f64 + 0.5);
            let mut total = 0.0;
            let mut expected_total = 0.0;
            for x in 0..side {
                let got = px[(row * side + x) as usize][3] as f64;
                let want = 255.0 * cover(x as f64 + 0.5) * across;
                assert!(
                    (got - want).abs() <= 6.0,
                    "sigma {sigma}, x {x}: {got} for {want:.1}"
                );
                total += got;
                expected_total += want;
            }
            let ratio = total / expected_total;
            assert!(
                (0.98..=1.02).contains(&ratio),
                "sigma {sigma}: total off by {ratio}"
            );
        }
    }

    /// Each blur is reduced by the largest power of two that leaves it 1.5
    /// pixels of sigma, up to 16.
    #[test]
    fn test_downscale_for() {
        let k = content_blur::downscale_for;
        assert_eq!(
            [k(1.0), k(2.9), k(3.0), k(8.0), k(24.0), k(60.0), k(500.0)],
            [1, 1, 2, 4, 16, 16, 16]
        );
    }

    #[test]
    fn test_quantize_sigma() {
        let q = content_blur::quantize_sigma;
        for s in [1.0, 2.0, 4.0, 8.0, 16.0, 24.0, 60.0] {
            assert_eq!(q(s), s);
        }
        assert_eq!(q(2.04), q(1.96));
        assert_eq!(q(2.04), 2.0);
    }

    #[test]
    fn test_content_blur_ancestor_opacity_fade_hits_cache_and_scales_alpha() {
        let Some((device, queue)) = dirty_caching_tests::test_gpu() else {
            return;
        };
        let (w, h) = (100u32, 100u32);
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: w,
            height: h,
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: 2,
            alpha_mode: wgpu::CompositeAlphaMode::Auto,
            view_formats: vec![],
            color_space: Default::default(),
        };
        let pipelines = Pipelines::new(&device, &config);
        let atlas = Atlas::new(&device);
        let text_batch = TextBatch::new(
            &device,
            &pipelines.text_bind_group_layout,
            &atlas.view,
            &atlas.sampler,
        );
        let mut quad_batch = QuadBatch::new(&device);
        let mut content_blur =
            ContentBlur::new(&device, &pipelines.texture_bind_group_layout, format);

        let mut ctx = Context::new();
        let root = page(&mut ctx, w as f32, h as f32);
        let parent = ctx.create_node();
        Style::new()
            .position(PositionStrategy::absolute().left(0.0).top(0.0))
            .width(Size::px(w as f32))
            .height(Size::px(h as f32))
            .opacity(1.0)
            .apply_to_node(&mut ctx, parent);
        let blurred = white(&mut ctx, 20.0, 20.0, 60.0, 60.0, 4.0);
        root.append(&mut ctx, parent);
        parent.append(&mut ctx, blurred);

        let mut render_frame = |ctx: &mut Context| -> ((u32, u32), Vec<[u8; 4]>) {
            ctx.compute_layout(w as f32, h as f32);
            ctx.build_render_list(crate::style::Rect {
                x: 0.0,
                y: 0.0,
                w: w as f32,
                h: h as f32,
            });
            let cmds: Vec<_> = ctx.render_list().collect();
            let plan = content_blur::plan(ctx, &cmds, w, h).expect("blur plan");
            let (texts, canvases, images, svgs) = (
                HashMap::new(),
                HashMap::new(),
                HashMap::new(),
                HashMap::new(),
            );
            let mut quads = Vec::new();
            let mut group_batches = Vec::new();
            content_blur.prepare(
                &device,
                &pipelines.texture_bind_group_layout,
                &pipelines.texture_sampler,
                w,
                h,
                &plan.groups,
            );
            evaluate_blur_group_caches(
                &plan,
                &cmds,
                ctx,
                atlas.generation,
                false,
                &canvases,
                &images,
                &svgs,
                &mut content_blur,
            );
            for (g, group) in plan.groups.iter().enumerate() {
                let mut batches = Vec::new();
                if group.is_visible() && content_blur.is_group_dirty(g) {
                    prepare_items(
                        &group.items,
                        group.unclip,
                        &cmds,
                        Some(&plan),
                        &content_blur,
                        w,
                        h,
                        &texts,
                        &canvases,
                        &images,
                        &svgs,
                        ctx,
                        &mut quads,
                        &mut batches,
                    );
                }
                group_batches.push(batches);
            }
            let mut batches = Vec::new();
            prepare_items(
                &plan.top,
                None,
                &cmds,
                Some(&plan),
                &content_blur,
                w,
                h,
                &texts,
                &canvases,
                &images,
                &svgs,
                ctx,
                &mut quads,
                &mut batches,
            );
            quad_batch.ensure_capacity(&device, quads.len());
            quad_batch.upload(&queue, &quads);

            let target = device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
                texture_binding_view_dimension: None,
            });
            let view = target.create_view(&Default::default());
            let mut encoder = device.create_command_encoder(&Default::default());
            let stats = encode_blur_groups(
                &mut encoder,
                &plan,
                &group_batches,
                w,
                h,
                &pipelines,
                &text_batch.bind_group,
                &quad_batch.buffer,
                &canvases,
                &images,
                &svgs,
                &mut content_blur,
                None,
            );
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
                execute_draw_batches(
                    &mut pass,
                    &batches,
                    w,
                    h,
                    None,
                    &pipelines,
                    &pipelines.dummy_solid_bind_group,
                    &text_batch.bind_group,
                    &quad_batch.buffer,
                    &canvases,
                    &images,
                    &svgs,
                    &content_blur.slots,
                    None,
                );
            }
            let bytes_per_row = (w * 4).div_ceil(256) * 256;
            let readback = device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: (bytes_per_row * h) as u64,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            encoder.copy_texture_to_buffer(
                target.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &readback,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(bytes_per_row),
                        rows_per_image: None,
                    },
                },
                wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
            );
            queue.submit([encoder.finish()]);
            readback.slice(..).map_async(wgpu::MapMode::Read, |_| {});
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            let data = readback.slice(..).get_mapped_range().unwrap();
            let mut pixels = Vec::with_capacity((w * h) as usize);
            for y in 0..h {
                let row = &data[(y * bytes_per_row) as usize..(y * bytes_per_row + w * 4) as usize];
                pixels.extend_from_slice(row.as_chunks::<4>().0);
            }
            (stats, pixels)
        };

        let (stats1, px1) = render_frame(&mut ctx);
        assert_eq!(stats1, (1, 0));
        let center1 = px1[(50 * w + 50) as usize];
        assert!(center1[3] >= 245, "center1 alpha: {}", center1[3]);

        parent.update_effects(&mut ctx, |e| e.opacity = 0.5);
        let (stats2, px2) = render_frame(&mut ctx);
        assert_eq!(stats2, (0, 1));
        let center2 = px2[(50 * w + 50) as usize];
        assert!(
            (115..=140).contains(&center2[3]),
            "expected ~50% alpha on cached composite, got {}",
            center2[3]
        );
    }

    /// A blurred box half out of an `overflow: hidden` parent blurs in what
    /// the clip hides (as CSS does), then is cut by the clip.
    #[test]
    fn test_content_blur_blurs_past_the_clip_then_clips() {
        let mut ctx = Context::new();
        let root = page(&mut ctx, 100.0, 60.0);
        let clip = ctx.create_node();
        Style::new()
            .position(PositionStrategy::absolute().top(0.0).left(0.0))
            .width(Size::px(50.0))
            .height(Size::px(60.0))
            .overflow(Overflow::Hidden)
            .apply_to_node(&mut ctx, clip);
        let b = white(&mut ctx, 40.0, 10.0, 40.0, 40.0, 4.0);
        root.append(&mut ctx, clip);
        clip.append(&mut ctx, b);
        let Some(px) = render_page(&mut ctx, 100, 60) else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let alpha = |x: u32| px[(30 * 100 + x) as usize][3];
        // 5 px inside the box: 1 − Φ(−1.375) ≈ 0.915 with the hidden part,
        // 0.785 (200) were it cut off before the blur.
        assert!(alpha(45) >= 222, "inside the clip {}", alpha(45));
        // Past the clip: nothing.
        assert_eq!(alpha(50), 0);
        assert_eq!(alpha(60), 0);
    }

    /// Groups nest: a blurred box inside a blurred box is blurred twice, and
    /// an unblurred sibling stays sharp.
    #[test]
    fn test_nested_content_blurs() {
        let mut ctx = Context::new();
        let root = page(&mut ctx, 100.0, 100.0);
        let outer = ctx.create_node();
        Style::new()
            .position(PositionStrategy::absolute().top(0.0).left(0.0))
            .width(Size::px(60.0))
            .height(Size::px(100.0))
            .blur(2.0)
            .apply_to_node(&mut ctx, outer);
        let inner = white(&mut ctx, 20.0, 40.0, 20.0, 20.0, 2.0);
        let sharp = white(&mut ctx, 70.0, 40.0, 20.0, 20.0, 0.0);
        root.append(&mut ctx, outer);
        outer.append(&mut ctx, inner);
        root.append(&mut ctx, sharp);
        let Some(px) = render_page(&mut ctx, 100, 100) else {
            eprintln!("no GPU adapter: skipped");
            return;
        };
        let alpha = |x: u32| px[(50 * 100 + x) as usize][3] as i32;
        // Two blurs of sigma 2 make one of sigma 2√2 ≈ 2.83: at 4 px out,
        // 1 − Φ(1.59) ≈ 0.056 (and 0.0013 for sigma 2 alone).
        assert!((8..=22).contains(&alpha(15)), "4 px out {}", alpha(15));
        // The sibling's edge is crisp: its own anti-aliasing only, under a
        // pixel wide.
        assert_eq!(alpha(68), 0);
        assert_eq!(alpha(71), 255);
    }
}

#[cfg(test)]
mod svg_quad_tests {
    use super::svg_quad;
    use mtk_layout::Affine;

    /// A 14 px icon centred in a 25 px box starts at 5.5 px, and a scroll
    /// or a `translate` can move it by a fraction too: its quad lands on a
    /// whole pixel, at the size it was rasterized at, so it is not blurred.
    #[test]
    fn test_moved_svg_quads_land_on_whole_pixels() {
        for (x, e) in [(5.5, 0.0), (5.0, 0.3), (6.0, -12.7), (5.5, 100.25)] {
            let (pos, size, world) = svg_quad(x, 5.5, 14.0, 14.4, &Affine::translate(e, 0.4));
            assert_eq!(pos, [(x + e).round(), 6.0], "x {x}, moved by {e}");
            assert_eq!(size, [14.0, 14.0]);
            assert_eq!(world, Affine::IDENTITY);
        }
        // At a fractional scale factor (1.2), the raster's size in device
        // pixels: `update_svg_textures` rounds the same product.
        let w = 14.0_f32 * 1.2;
        let (_, size, _) = svg_quad(0.0, 0.0, w, w, &Affine::IDENTITY);
        assert_eq!(size[0], ((w.round() as u32).max(1)) as f32);
    }

    /// A scaled SVG is resampled anyway: it keeps its exact box and its
    /// transform, so it scales smoothly.
    #[test]
    fn test_transformed_svg_quads_keep_their_box() {
        let world = Affine {
            a: 1.5,
            d: 1.5,
            e: 3.3,
            ..Affine::IDENTITY
        };
        let (pos, size, w) = svg_quad(5.5, 5.5, 14.4, 14.4, &world);
        assert_eq!((pos, size), ([5.5, 5.5], [14.4, 14.4]));
        assert_eq!(w, world);
    }
}

#[cfg(test)]
mod object_fit_tests {
    use super::object_fit_rect;
    use crate::image::ObjectFit;

    #[test]
    fn test_object_fit_rects() {
        // A square image in a 300 x 150 box.
        assert_eq!(
            object_fit_rect(ObjectFit::Cover, 100.0, 100.0, 300.0, 150.0),
            [0.0, -75.0, 300.0, 300.0]
        );
        assert_eq!(
            object_fit_rect(ObjectFit::Contain, 100.0, 100.0, 300.0, 150.0),
            [75.0, 0.0, 150.0, 150.0]
        );
        assert_eq!(
            object_fit_rect(ObjectFit::Fill, 100.0, 100.0, 300.0, 150.0),
            [0.0, 0.0, 300.0, 150.0]
        );
        assert_eq!(
            object_fit_rect(ObjectFit::None, 100.0, 100.0, 300.0, 150.0),
            [100.0, 25.0, 100.0, 100.0]
        );
        assert_eq!(
            object_fit_rect(ObjectFit::ScaleDown, 100.0, 100.0, 300.0, 150.0),
            [100.0, 25.0, 100.0, 100.0]
        );
    }
}

#[cfg(test)]
mod dirty_caching_tests {
    use super::*;
    use crate::style::{PositionStrategy, Size, Style};
    use crate::ui::View;
    use crate::ui::style::ViewStyleExt;
    use crate::ui::widgets::{PixelBuffer, column, pixel_canvas};
    use crate::{Color, Context, Node};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    pub(super) fn test_gpu() -> Option<(wgpu::Device, wgpu::Queue)> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_features: wgpu::Features::IMMEDIATES,
            required_limits: adapter.limits(),
            ..Default::default()
        }))
        .ok()
    }

    #[test]
    fn test_choose_alpha_mode_prefers_opaque_unless_transparent() {
        let all = [
            wgpu::CompositeAlphaMode::PreMultiplied,
            wgpu::CompositeAlphaMode::PostMultiplied,
            wgpu::CompositeAlphaMode::Opaque,
            wgpu::CompositeAlphaMode::Auto,
        ];
        assert_eq!(
            choose_alpha_mode(&all, false),
            wgpu::CompositeAlphaMode::Opaque
        );
        assert_eq!(
            choose_alpha_mode(&all, true),
            wgpu::CompositeAlphaMode::PreMultiplied
        );
        assert_eq!(
            choose_alpha_mode(&[wgpu::CompositeAlphaMode::Opaque], true),
            wgpu::CompositeAlphaMode::Opaque
        );
    }

    #[test]
    fn test_canvas_dirty_gating_skips_clean_and_repaints_on_rebuild_or_request_frame() {
        let Some((device, queue)) = test_gpu() else {
            return;
        };
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: wgpu::TextureFormat::Rgba8Unorm,
            width: 200,
            height: 200,
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: 2,
            alpha_mode: wgpu::CompositeAlphaMode::Opaque,
            view_formats: vec![],
            color_space: Default::default(),
        };
        let pipelines = Pipelines::new(&device, &config);

        let static_paints = Arc::new(AtomicUsize::new(0));
        let anim_paints = Arc::new(AtomicUsize::new(0));

        let build_view = |w: f32| {
            let sp = Arc::clone(&static_paints);
            let ap = Arc::clone(&anim_paints);
            column((
                pixel_canvas::<_, (), ()>(move |buf: &mut PixelBuffer| {
                    sp.fetch_add(1, Ordering::Relaxed);
                    buf.fill(0xFF00_FF00);
                })
                .style(Style::new().width(Size::px(w)).height(Size::px(40.))),
                pixel_canvas::<_, (), ()>(move |buf: &mut PixelBuffer| {
                    ap.fetch_add(1, Ordering::Relaxed);
                    buf.fill(0xFFFF_0000);
                    buf.request_frame();
                })
                .style(Style::new().width(Size::px(60.)).height(Size::px(40.))),
            ))
        };

        let mut ctx = Context::new();
        let v1 = build_view(60.0);
        let mut el = v1.build(&mut ctx);
        ctx.root_attach(v1.get_node(&el));
        ctx.compute_layout(200.0, 200.0);

        let mut canvas_textures = HashMap::new();
        let mut next_rev = 1u64;
        let mut sync_once = |ctx: &Context| {
            let mut encoder = device.create_command_encoder(&Default::default());
            let res = sync_canvas_textures(
                &device,
                &queue,
                &pipelines.texture_bind_group_layout,
                &pipelines.texture_sampler,
                &mut canvas_textures,
                &mut next_rev,
                false,
                true,
                ctx,
                &mut encoder,
            );
            queue.submit([encoder.finish()]);
            res
        };

        // Frame 1: both canvases paint once.
        let (painted1, req1) = sync_once(&ctx);
        assert_eq!((painted1, req1), (2, true));
        assert_eq!(static_paints.load(Ordering::Relaxed), 1);
        assert_eq!(anim_paints.load(Ordering::Relaxed), 1);

        // Frame 2 (no rebuild): static canvas is skipped, animated canvas repaints.
        let (painted2, req2) = sync_once(&ctx);
        assert_eq!((painted2, req2), (1, true));
        assert_eq!(static_paints.load(Ordering::Relaxed), 1);
        assert_eq!(anim_paints.load(Ordering::Relaxed), 2);

        // Frame 3 (after rebuild): static canvas is marked dirty and repaints.
        let v2 = build_view(60.0);
        v2.rebuild(&v1, &mut ctx, &mut el);
        let (painted3, _) = sync_once(&ctx);
        assert_eq!(painted3, 2);
        assert_eq!(static_paints.load(Ordering::Relaxed), 2);
        assert_eq!(anim_paints.load(Ordering::Relaxed), 3);

        // Frame 4 (layout resize without rebuild): resized texture forces repaint.
        let static_node = v2.get_node(&el).children(&ctx)[0];
        Style::new()
            .width(Size::px(80.))
            .height(Size::px(40.))
            .apply_to_node(&mut ctx, static_node);
        ctx.compute_layout(200.0, 200.0);
        let (painted4, _) = sync_once(&ctx);
        assert_eq!(painted4, 2);
        assert_eq!(static_paints.load(Ordering::Relaxed), 3);

        v2.teardown(&mut ctx, &mut el);
        let error = pollster::block_on(scope.pop());
        assert!(error.is_none(), "{error:?}");
    }

    #[test]
    fn test_content_blur_reuses_clean_group_slots_and_invalidates_changed_group() {
        let Some((device, queue)) = test_gpu() else {
            return;
        };
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let (w, h) = (160u32, 120u32);
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: w,
            height: h,
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: 2,
            alpha_mode: wgpu::CompositeAlphaMode::Auto,
            view_formats: vec![],
            color_space: Default::default(),
        };
        let pipelines = Pipelines::new(&device, &config);
        let atlas = Atlas::new(&device);
        let text_batch = TextBatch::new(
            &device,
            &pipelines.text_bind_group_layout,
            &atlas.view,
            &atlas.sampler,
        );
        let mut quad_batch = QuadBatch::new(&device);
        let mut content_blur =
            ContentBlur::new(&device, &pipelines.texture_bind_group_layout, format);

        let mut ctx = Context::new();
        let root = ctx.create_node();
        Style::new()
            .width(Size::px(w as f32))
            .height(Size::px(h as f32))
            .apply_to_node(&mut ctx, root);
        ctx.root_attach(root);

        let make_box = |ctx: &mut Context, x: f32, y: f32, color: Color, blur: f32| -> Node {
            let n = ctx.create_node();
            let mut s = Style::new()
                .position(PositionStrategy::absolute().left(x).top(y))
                .width(Size::px(30.))
                .height(Size::px(30.))
                .bg_color(color);
            if blur > 0.0 {
                s = s.blur(blur);
            }
            s.apply_to_node(ctx, n);
            n
        };

        let group_a = make_box(
            &mut ctx,
            15.0,
            20.0,
            Color::from_rgba8(240, 40, 40, 255),
            4.0,
        );
        let group_b = make_box(
            &mut ctx,
            95.0,
            20.0,
            Color::from_rgba8(40, 120, 240, 255),
            4.0,
        );
        let unblurred_c = make_box(
            &mut ctx,
            55.0,
            75.0,
            Color::from_rgba8(40, 220, 90, 255),
            0.0,
        );
        root.append(&mut ctx, group_a);
        root.append(&mut ctx, group_b);
        root.append(&mut ctx, unblurred_c);

        let mut render_frame = |ctx: &mut Context| -> ((u32, u32), Vec<[u8; 4]>) {
            ctx.compute_layout(w as f32, h as f32);
            ctx.build_render_list(crate::style::Rect {
                x: 0.0,
                y: 0.0,
                w: w as f32,
                h: h as f32,
            });
            let cmds: Vec<_> = ctx.render_list().collect();
            let plan = content_blur::plan(ctx, &cmds, w, h).expect("two blurred groups");
            let (texts, canvases, images, svgs) = (
                HashMap::new(),
                HashMap::new(),
                HashMap::new(),
                HashMap::new(),
            );
            let mut quads = Vec::new();
            let mut group_batches = Vec::new();
            content_blur.prepare(
                &device,
                &pipelines.texture_bind_group_layout,
                &pipelines.texture_sampler,
                w,
                h,
                &plan.groups,
            );
            evaluate_blur_group_caches(
                &plan,
                &cmds,
                ctx,
                atlas.generation,
                false,
                &canvases,
                &images,
                &svgs,
                &mut content_blur,
            );
            for (g, group) in plan.groups.iter().enumerate() {
                let mut batches = Vec::new();
                if group.is_visible() && content_blur.is_group_dirty(g) {
                    prepare_items(
                        &group.items,
                        group.unclip,
                        &cmds,
                        Some(&plan),
                        &content_blur,
                        w,
                        h,
                        &texts,
                        &canvases,
                        &images,
                        &svgs,
                        ctx,
                        &mut quads,
                        &mut batches,
                    );
                }
                group_batches.push(batches);
            }
            let mut batches = Vec::new();
            prepare_items(
                &plan.top,
                None,
                &cmds,
                Some(&plan),
                &content_blur,
                w,
                h,
                &texts,
                &canvases,
                &images,
                &svgs,
                ctx,
                &mut quads,
                &mut batches,
            );
            quad_batch.ensure_capacity(&device, quads.len());
            quad_batch.upload(&queue, &quads);

            let target = device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
                texture_binding_view_dimension: None,
            });
            let view = target.create_view(&Default::default());
            let mut encoder = device.create_command_encoder(&Default::default());
            let stats = encode_blur_groups(
                &mut encoder,
                &plan,
                &group_batches,
                w,
                h,
                &pipelines,
                &text_batch.bind_group,
                &quad_batch.buffer,
                &canvases,
                &images,
                &svgs,
                &mut content_blur,
                None,
            );
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
                execute_draw_batches(
                    &mut pass,
                    &batches,
                    w,
                    h,
                    None,
                    &pipelines,
                    &pipelines.dummy_solid_bind_group,
                    &text_batch.bind_group,
                    &quad_batch.buffer,
                    &canvases,
                    &images,
                    &svgs,
                    &content_blur.slots,
                    None,
                );
            }
            let bytes_per_row = (w * 4).div_ceil(256) * 256;
            let readback = device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: (bytes_per_row * h) as u64,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            encoder.copy_texture_to_buffer(
                target.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &readback,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(bytes_per_row),
                        rows_per_image: None,
                    },
                },
                wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
            );
            queue.submit([encoder.finish()]);
            readback.slice(..).map_async(wgpu::MapMode::Read, |_| {});
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            let data = readback.slice(..).get_mapped_range().unwrap();
            let mut pixels = Vec::with_capacity((w * h) as usize);
            for y in 0..h {
                let row = &data[(y * bytes_per_row) as usize..];
                pixels.extend((0..w).map(|x| {
                    let i = (x * 4) as usize;
                    [row[i], row[i + 1], row[i + 2], row[i + 3]]
                }));
            }
            drop(data);
            readback.unmap();
            (stats, pixels)
        };

        // Frame 1: both blurred groups render fresh.
        let (stats1, _) = render_frame(&mut ctx);
        assert_eq!(stats1, (2, 0));

        // Frame 2: unblurred node changes color; both blurred groups reuse cache!
        unblurred_c.update_effects(&mut ctx, |e| {
            e.background = Color::from_rgba8(250, 210, 20, 255).into();
        });
        let (stats2, cached_pixels2) = render_frame(&mut ctx);
        assert_eq!(stats2, (0, 2));
        let fresh_pixels2 = content_blur_tests_fresh_render(&mut ctx, w, h);
        assert_eq!(cached_pixels2, fresh_pixels2);

        // Frame 3: group A changes color; only group A redraws, group B stays cached!
        group_a.update_effects(&mut ctx, |e| {
            e.background = Color::from_rgba8(180, 40, 240, 255).into();
        });
        let (stats3, cached_pixels3) = render_frame(&mut ctx);
        assert_eq!(stats3, (1, 1));
        let fresh_pixels3 = content_blur_tests_fresh_render(&mut ctx, w, h);
        assert_eq!(cached_pixels3, fresh_pixels3);

        // Frame 4: a new blurred node is inserted before group_a, shifting group indices;
        // group_a and group_b keep their node-keyed slots and hit cache!
        let group_d = make_box(
            &mut ctx,
            55.0,
            20.0,
            Color::from_rgba8(255, 255, 255, 255),
            3.0,
        );
        group_d.put_before(&mut ctx, group_a);
        let (stats4, cached_pixels4) = render_frame(&mut ctx);
        assert_eq!(stats4, (1, 2));
        let fresh_pixels4 = content_blur_tests_fresh_render(&mut ctx, w, h);
        assert_eq!(cached_pixels4, fresh_pixels4);

        let error = pollster::block_on(scope.pop());
        assert!(error.is_none(), "{error:?}");
    }

    fn content_blur_tests_fresh_render(ctx: &mut Context, w: u32, h: u32) -> Vec<[u8; 4]> {
        super::content_blur_tests::render_page(ctx, w, h).expect("GPU available")
    }

    #[test]
    fn test_backdrop_blur_pipeline_reuses_cached_bind_groups_across_frames() {
        let Some((device, queue)) = test_gpu() else {
            return;
        };
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: 128,
            height: 128,
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: 2,
            alpha_mode: wgpu::CompositeAlphaMode::Opaque,
            view_formats: vec![],
            color_space: Default::default(),
        };
        let pipelines = Pipelines::new(&device, &config);
        let mut scene = SceneTarget::new(
            &device,
            &pipelines.texture_bind_group_layout,
            &pipelines.texture_sampler,
            format,
            128,
            128,
        );
        let mut blur = BlurPipeline::new(
            &device,
            &pipelines.solid_bind_group_layout,
            &pipelines.texture_sampler,
            128,
            128,
        );
        blur.ensure_pass0_bind_group(&device, &scene.view, true);
        assert!(blur.solid_bind_group().is_some());

        for (w, h) in [(128, 128), (128, 128), (200, 160), (200, 160)] {
            let sr = scene.resize(
                &device,
                &pipelines.texture_bind_group_layout,
                &pipelines.texture_sampler,
                w,
                h,
            );
            let br = blur.resize(
                &device,
                &pipelines.solid_bind_group_layout,
                &pipelines.texture_sampler,
                w,
                h,
            );
            blur.ensure_pass0_bind_group(&device, &scene.view, sr || br);
            let mut encoder = device.create_command_encoder(&Default::default());
            blur.execute(&mut encoder, w, h);
            queue.submit([encoder.finish()]);
        }

        let error = pollster::block_on(scope.pop());
        assert!(error.is_none(), "{error:?}");
    }

    struct OffscreenReferencePipe {
        device: wgpu::Device,
        queue: wgpu::Queue,
        w: u32,
        h: u32,
        pipelines: Pipelines,
        atlas: Atlas,
        text_batch: TextBatch,
        quad_batch: QuadBatch,
        content_blur: ContentBlur,
        scene: SceneTarget,
        blur: BlurPipeline,
        scene_signature: Option<u64>,
        canvas_textures: HashMap<Node, CanvasGpuResource>,
        image_textures: HashMap<Node, ImageGpuResource>,
        svg_textures: HashMap<Node, SvgGpuResource>,
        svg_raster_cache: HashMap<(u64, u32, u32, crate::image::ObjectFit), Arc<SvgSharedTexture>>,
        retained: RetainedScene,
        damage: DamageTracker,
        scratch_quads: Vec<QuadInstance>,
        last_uploaded_quads: Vec<QuadInstance>,
        scratch_batches: Vec<DrawBatch>,
        scratch_batch_bounds: Vec<[f32; 4]>,
        next_rev: u64,
        resource_topology_rev: u64,
        last_damage_pct: f32,
        last_batches: usize,
        last_quad_uploaded_bytes: usize,
        svgs_uploaded: u32,
        no_cache: bool,
        target: wgpu::Texture,
    }

    impl OffscreenReferencePipe {
        fn new(device: wgpu::Device, queue: wgpu::Queue, w: u32, h: u32, no_cache: bool) -> Self {
            let format = wgpu::TextureFormat::Rgba8Unorm;
            let config = wgpu::SurfaceConfiguration {
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                format,
                width: w,
                height: h,
                present_mode: wgpu::PresentMode::Fifo,
                desired_maximum_frame_latency: 2,
                alpha_mode: wgpu::CompositeAlphaMode::Opaque,
                view_formats: vec![],
                color_space: Default::default(),
            };
            let pipelines = Pipelines::new(&device, &config);
            let atlas = Atlas::new(&device);
            let text_batch = TextBatch::new(
                &device,
                &pipelines.text_bind_group_layout,
                &atlas.view,
                &atlas.sampler,
            );
            let quad_batch = QuadBatch::new(&device);
            let content_blur =
                ContentBlur::new(&device, &pipelines.texture_bind_group_layout, format);
            let scene = SceneTarget::new(
                &device,
                &pipelines.texture_bind_group_layout,
                &pipelines.texture_sampler,
                format,
                w,
                h,
            );
            let mut blur = BlurPipeline::new(
                &device,
                &pipelines.solid_bind_group_layout,
                &pipelines.texture_sampler,
                w,
                h,
            );
            blur.ensure_pass0_bind_group(&device, &scene.view, true);
            let target = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Reference Target"),
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
                texture_binding_view_dimension: None,
            });
            Self {
                device,
                queue,
                w,
                h,
                pipelines,
                atlas,
                text_batch,
                quad_batch,
                content_blur,
                scene,
                blur,
                scene_signature: None,
                canvas_textures: HashMap::new(),
                image_textures: HashMap::new(),
                svg_textures: HashMap::new(),
                svg_raster_cache: HashMap::new(),
                retained: RetainedScene::default(),
                damage: DamageTracker::default(),
                scratch_quads: Vec::new(),
                last_uploaded_quads: Vec::new(),
                scratch_batches: Vec::new(),
                scratch_batch_bounds: Vec::new(),
                next_rev: 1,
                resource_topology_rev: 1,
                last_damage_pct: 100.0,
                last_batches: 0,
                last_quad_uploaded_bytes: 0,
                svgs_uploaded: 0,
                no_cache,
                target,
            }
        }

        fn sync_svgs(&mut self, ctx: &Context, dirty_res: &mut std::collections::HashSet<Node>) {
            self.svg_textures
                .retain(|node, _| ctx.svgs.borrow().contains_key(node));
            if self.no_cache {
                self.svg_raster_cache.clear();
            } else {
                self.svg_raster_cache
                    .retain(|_, s| Arc::strong_count(s) > 1);
            }
            let scale = ctx.scale_factor.max(0.1);
            for (node, (svg_data, fit)) in ctx.svgs.borrow().iter() {
                let Some(computed) = node.get_computed(ctx) else {
                    continue;
                };
                let tw = ((computed.w * scale).round() as u32).max(1);
                let th = ((computed.h * scale).round() as u32).max(1);
                let needs = self.svg_textures.get(node).is_none_or(|r| {
                    r.svg_id != svg_data.id || r.fit != *fit || r.width != tw || r.height != th
                });
                if !needs {
                    continue;
                }
                if !self.no_cache
                    && let Some(shared) = self
                        .svg_raster_cache
                        .get(&(svg_data.id, tw, th, *fit))
                        .cloned()
                {
                    self.svg_textures.insert(
                        *node,
                        SvgGpuResource {
                            shared,
                            svg_id: svg_data.id,
                            width: tw,
                            height: th,
                            fit: *fit,
                        },
                    );
                    dirty_res.insert(*node);
                    continue;
                }
                if let Some(pixmap) = svg_data.render_to_pixmap(tw, th, *fit) {
                    self.svgs_uploaded += 1;
                    self.next_rev = self.next_rev.wrapping_add(1);
                    let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                        label: Some("SVG Rendered Texture"),
                        size: wgpu::Extent3d {
                            width: tw,
                            height: th,
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                        view_formats: &[],
                        texture_binding_view_dimension: None,
                    });
                    self.queue.write_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &texture,
                            mip_level: 0,
                            origin: wgpu::Origin3d::ZERO,
                            aspect: wgpu::TextureAspect::All,
                        },
                        pixmap.data(),
                        wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(4 * tw),
                            rows_per_image: Some(th),
                        },
                        wgpu::Extent3d {
                            width: tw,
                            height: th,
                            depth_or_array_layers: 1,
                        },
                    );
                    let view = texture.create_view(&Default::default());
                    let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("SVG Bind Group"),
                        layout: &self.pipelines.texture_bind_group_layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: wgpu::BindingResource::TextureView(&view),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::Sampler(
                                    &self.pipelines.texture_sampler,
                                ),
                            },
                        ],
                    });
                    let shared = Arc::new(SvgSharedTexture {
                        texture,
                        _view: view,
                        bind_group,
                        revision: self.next_rev,
                    });
                    if !self.no_cache {
                        self.svg_raster_cache
                            .insert((svg_data.id, tw, th, *fit), Arc::clone(&shared));
                    }
                    self.svg_textures.insert(
                        *node,
                        SvgGpuResource {
                            shared,
                            svg_id: svg_data.id,
                            width: tw,
                            height: th,
                            fit: *fit,
                        },
                    );
                    dirty_res.insert(*node);
                }
            }
        }

        fn render(&mut self, ctx: &mut Context) -> (Vec<[u8; 4]>, (u32, u32, u32, bool)) {
            let (px, stats) = self.render_inner(ctx, true);
            (px.unwrap(), stats)
        }

        fn render_no_readback(&mut self, ctx: &mut Context) -> (u32, u32, u32, bool) {
            self.render_inner(ctx, false).1
        }

        fn render_inner(
            &mut self,
            ctx: &mut Context,
            readback_pixels: bool,
        ) -> (Option<Vec<[u8; 4]>>, (u32, u32, u32, bool)) {
            let (w, h) = (self.w, self.h);
            ctx.compute_layout(w as f32, h as f32);
            ctx.build_render_list(crate::style::Rect {
                x: 0.0,
                y: 0.0,
                w: w as f32,
                h: h as f32,
            });

            let text_out = self.text_batch.prepare(
                &self.device,
                &self.queue,
                &mut self.atlas,
                &self.pipelines.text_bind_group_layout,
                ctx,
                self.no_cache,
            );

            let view = self.target.create_view(&Default::default());
            let mut encoder = self.device.create_command_encoder(&Default::default());

            let prev_rev = self.next_rev;
            let prev_canvas: HashMap<Node, u64> = self
                .canvas_textures
                .iter()
                .map(|(&n, r)| (n, r.revision))
                .collect();
            let (canvases_painted, _) = sync_canvas_textures(
                &self.device,
                &self.queue,
                &self.pipelines.texture_bind_group_layout,
                &self.pipelines.texture_sampler,
                &mut self.canvas_textures,
                &mut self.next_rev,
                self.no_cache,
                true,
                ctx,
                &mut encoder,
            );
            let mut dirty_res = std::collections::HashSet::new();
            for (&n, r) in &self.canvas_textures {
                if prev_canvas.get(&n) != Some(&r.revision) {
                    dirty_res.insert(n);
                }
            }
            self.sync_svgs(ctx, &mut dirty_res);
            if self.next_rev != prev_rev {
                self.resource_topology_rev = self.resource_topology_rev.wrapping_add(1);
            }

            let cmds: Vec<_> = ctx.render_list().collect();
            let mut blur_redrawn = 0;
            let mut blur_cached = 0;
            let mut backdrop_cached = false;

            let mut quads = std::mem::take(&mut self.scratch_quads);
            let mut batches = std::mem::take(&mut self.scratch_batches);
            let mut batch_bounds = std::mem::take(&mut self.scratch_batch_bounds);

            let mut dirty_nodes = dirty_res;
            collect_dirty_damage_nodes(ctx, &self.retained, &text_out, &cmds, &mut dirty_nodes);
            if let Some(patch_res) = try_retain_and_patch_scene(
                &mut self.retained,
                ctx,
                &cmds,
                &text_out,
                &self.text_batch.retained_ranges,
                w,
                h,
                self.resource_topology_rev,
                self.no_cache,
                &self.canvas_textures,
                &self.image_textures,
                &self.svg_textures,
                &mut quads,
                &mut batches,
                &mut batch_bounds,
                &self.quad_batch,
                &mut self.last_uploaded_quads,
                &self.queue,
            ) {
                self.last_quad_uploaded_bytes = 0;
                blur_cached = patch_res.blur_cached;
                compute_batch_bounds(
                    &batches,
                    &quads,
                    &self.text_batch.scratch_instances,
                    w,
                    h,
                    &mut batch_bounds,
                );
                let group_rects = collect_group_rects(self.retained.blur_plan.as_ref(), None);
                let (dmg_pct, _) = execute_single_pass_with_damage(
                    &mut encoder,
                    &self.device,
                    &self.pipelines,
                    &mut self.scene,
                    &mut self.damage,
                    &view,
                    &batches,
                    &batch_bounds,
                    w,
                    h,
                    ctx.scale_factor.max(0.1),
                    self.atlas.generation,
                    self.no_cache,
                    ctx,
                    &cmds,
                    &dirty_nodes,
                    &group_rects,
                    &self.text_batch.bind_group,
                    &self.quad_batch.buffer,
                    &self.canvas_textures,
                    &self.image_textures,
                    &self.svg_textures,
                    &self.content_blur.slots,
                    None,
                );
                self.last_damage_pct = dmg_pct;
                self.last_batches = batches.len();
            } else {
                let plan = content_blur::plan(ctx, &cmds, w, h);
                let all_items: Vec<Item>;
                let top: &[Item] = match &plan {
                    Some(plan) => &plan.top,
                    None => {
                        all_items = (0..cmds.len()).map(Item::Cmd).collect();
                        &all_items
                    }
                };
                let first_vibrancy = top.iter().position(|item| match *item {
                    Item::Cmd(i) => has_backdrop_blur(ctx, &cmds[i]),
                    Item::Group(_) => false,
                });

                quads.clear();
                let mut group_batches = Vec::new();
                if let Some(plan) = &plan {
                    self.content_blur.prepare(
                        &self.device,
                        &self.pipelines.texture_bind_group_layout,
                        &self.pipelines.texture_sampler,
                        w,
                        h,
                        &plan.groups,
                    );
                    evaluate_blur_group_caches(
                        plan,
                        &cmds,
                        ctx,
                        self.atlas.generation,
                        self.no_cache,
                        &self.canvas_textures,
                        &self.image_textures,
                        &self.svg_textures,
                        &mut self.content_blur,
                    );
                    for (g, group) in plan.groups.iter().enumerate() {
                        let mut b = Vec::new();
                        if group.is_visible() && self.content_blur.is_group_dirty(g) {
                            prepare_items(
                                &group.items,
                                group.unclip,
                                &cmds,
                                Some(plan),
                                &self.content_blur,
                                w,
                                h,
                                &self.text_batch.retained_ranges,
                                &self.canvas_textures,
                                &self.image_textures,
                                &self.svg_textures,
                                ctx,
                                &mut quads,
                                &mut b,
                            );
                        }
                        group_batches.push(b);
                    }
                }

                if let Some(split_idx) = first_vibrancy {
                    self.retained.valid = false;
                    self.damage.invalidate();
                    let mut pass1 = Vec::new();
                    let mut pass3 = Vec::new();
                    for (items, b) in [
                        (&top[..split_idx], &mut pass1),
                        (&top[split_idx..], &mut pass3),
                    ] {
                        prepare_items(
                            items,
                            None,
                            &cmds,
                            plan.as_ref(),
                            &self.content_blur,
                            w,
                            h,
                            &self.text_batch.retained_ranges,
                            &self.canvas_textures,
                            &self.image_textures,
                            &self.svg_textures,
                            ctx,
                            &mut quads,
                            b,
                        );
                    }
                    self.last_quad_uploaded_bytes = upload_quads_diff(
                        &mut self.quad_batch,
                        &self.device,
                        &self.queue,
                        &quads,
                        &mut self.last_uploaded_quads,
                        self.no_cache,
                    );
                    if let Some(plan) = &plan {
                        (blur_redrawn, blur_cached) = encode_blur_groups(
                            &mut encoder,
                            plan,
                            &group_batches,
                            w,
                            h,
                            &self.pipelines,
                            &self.text_batch.bind_group,
                            &self.quad_batch.buffer,
                            &self.canvas_textures,
                            &self.image_textures,
                            &self.svg_textures,
                            &mut self.content_blur,
                            None,
                        );
                    }

                    let bg_sig = batches_signature(
                        (w as u64) << 32 | h as u64,
                        &pass1,
                        &quads,
                        &self.text_batch.scratch_instances,
                        self.atlas.generation,
                        &self.canvas_textures,
                        &self.image_textures,
                        &self.svg_textures,
                        &self.content_blur.slots,
                    );
                    if !self.no_cache && self.scene_signature == Some(bg_sig) {
                        backdrop_cached = true;
                    } else {
                        {
                            let mut sp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                    view: &self.scene.view,
                                    depth_slice: None,
                                    resolve_target: None,
                                    ops: wgpu::Operations {
                                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                                        store: wgpu::StoreOp::Store,
                                    },
                                })],
                                ..Default::default()
                            });
                            execute_draw_batches(
                                &mut sp,
                                &pass1,
                                w,
                                h,
                                None,
                                &self.pipelines,
                                &self.pipelines.dummy_solid_bind_group,
                                &self.text_batch.bind_group,
                                &self.quad_batch.buffer,
                                &self.canvas_textures,
                                &self.image_textures,
                                &self.svg_textures,
                                &self.content_blur.slots,
                                None,
                            );
                        }
                        self.blur.execute(&mut encoder, w, h);
                        self.scene_signature = Some(bg_sig);
                    }

                    let blurred_bg = self
                        .blur
                        .solid_bind_group()
                        .unwrap_or(&self.pipelines.dummy_solid_bind_group);
                    let mut fp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::DontCare(unsafe {
                                    wgpu::LoadOpDontCare::enabled()
                                }),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        ..Default::default()
                    });
                    fp.set_scissor_rect(0, 0, w, h);
                    fp.set_pipeline(&self.pipelines.blit);
                    fp.set_bind_group(0, &self.scene.blit_bind_group, &[]);
                    fp.draw(0..3, 0..1);
                    execute_draw_batches(
                        &mut fp,
                        &pass3,
                        w,
                        h,
                        None,
                        &self.pipelines,
                        blurred_bg,
                        &self.text_batch.bind_group,
                        &self.quad_batch.buffer,
                        &self.canvas_textures,
                        &self.image_textures,
                        &self.svg_textures,
                        &self.content_blur.slots,
                        None,
                    );
                    self.last_damage_pct = 100.0;
                    self.last_batches = pass1.len() + pass3.len();
                } else {
                    batches.clear();
                    prepare_items_retained(
                        top,
                        None,
                        &cmds,
                        plan.as_ref(),
                        &self.content_blur,
                        w,
                        h,
                        &self.text_batch.retained_ranges,
                        &self.canvas_textures,
                        &self.image_textures,
                        &self.svg_textures,
                        ctx,
                        &mut quads,
                        &mut batches,
                        (!self.no_cache).then_some(&mut self.retained),
                    );
                    self.last_quad_uploaded_bytes = upload_quads_diff(
                        &mut self.quad_batch,
                        &self.device,
                        &self.queue,
                        &quads,
                        &mut self.last_uploaded_quads,
                        self.no_cache,
                    );
                    if let Some(plan) = &plan {
                        (blur_redrawn, blur_cached) = encode_blur_groups(
                            &mut encoder,
                            plan,
                            &group_batches,
                            w,
                            h,
                            &self.pipelines,
                            &self.text_batch.bind_group,
                            &self.quad_batch.buffer,
                            &self.canvas_textures,
                            &self.image_textures,
                            &self.svg_textures,
                            &mut self.content_blur,
                            None,
                        );
                    }
                    let group_rects = collect_group_rects(plan.as_ref(), Some(&self.content_blur));
                    if !self.no_cache {
                        self.retained
                            .finish_build(ctx, plan, w, h, self.resource_topology_rev);
                    } else {
                        self.retained.valid = false;
                    }
                    compute_batch_bounds(
                        &batches,
                        &quads,
                        &self.text_batch.scratch_instances,
                        w,
                        h,
                        &mut batch_bounds,
                    );
                    let (dmg_pct, _) = execute_single_pass_with_damage(
                        &mut encoder,
                        &self.device,
                        &self.pipelines,
                        &mut self.scene,
                        &mut self.damage,
                        &view,
                        &batches,
                        &batch_bounds,
                        w,
                        h,
                        ctx.scale_factor.max(0.1),
                        self.atlas.generation,
                        self.no_cache,
                        ctx,
                        &cmds,
                        &dirty_nodes,
                        &group_rects,
                        &self.text_batch.bind_group,
                        &self.quad_batch.buffer,
                        &self.canvas_textures,
                        &self.image_textures,
                        &self.svg_textures,
                        &self.content_blur.slots,
                        None,
                    );
                    self.scene_signature = None;
                    self.last_damage_pct = dmg_pct;
                    self.last_batches = batches.len();
                }
            }

            self.scratch_quads = quads;
            self.scratch_batches = batches;
            self.scratch_batch_bounds = batch_bounds;

            ctx.dirty_effects.clear();
            ctx.dirty_text.clear();

            let stats = (canvases_painted, blur_redrawn, blur_cached, backdrop_cached);
            if !readback_pixels {
                self.queue.submit([encoder.finish()]);
                self.device
                    .poll(wgpu::PollType::wait_indefinitely())
                    .unwrap();
                return (None, stats);
            }

            let bytes_per_row = (w * 4).div_ceil(256) * 256;
            let readback = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: (bytes_per_row * h) as u64,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            encoder.copy_texture_to_buffer(
                self.target.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &readback,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(bytes_per_row),
                        rows_per_image: None,
                    },
                },
                wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
            );
            self.queue.submit([encoder.finish()]);
            readback.slice(..).map_async(wgpu::MapMode::Read, |_| {});
            self.device
                .poll(wgpu::PollType::wait_indefinitely())
                .unwrap();
            let data = readback.slice(..).get_mapped_range().unwrap();
            let mut pixels = Vec::with_capacity((w * h) as usize);
            for y in 0..h {
                let row = &data[(y * bytes_per_row) as usize..];
                pixels.extend((0..w).map(|x| {
                    let i = (x * 4) as usize;
                    [row[i], row[i + 1], row[i + 2], row[i + 3]]
                }));
            }
            drop(data);
            readback.unmap();
            (Some(pixels), stats)
        }
    }

    /// A clip ends on the same pixel for text and for boxes: a box laid over
    /// text covers all that shows of it. On a scaled display, an edge snapped to
    /// a pixel comes out a hair beside it.
    #[test]
    fn test_text_and_boxes_are_clipped_to_the_same_pixels() {
        let Some((device, queue)) = test_gpu() else {
            return;
        };
        let (w, h) = (120u32, 90u32);
        let mut pipe = OffscreenReferencePipe::new(device, queue, w, h, true);
        let mut render = |scale: f32, edge: f32, with_text: bool, covered: bool| {
            let mut ctx = Context::new();
            ctx.scale_factor = scale;
            let root = ctx.create_node();
            Style::new()
                .width(Size::px(w as f32))
                .height(Size::px(h as f32))
                .bg_color(Color::from_rgba8(255, 255, 255, 255))
                .apply_to_node(&mut ctx, root);
            let clip = ctx.create_node();
            Style::new()
                .position(PositionStrategy::absolute().left(0.0).top(10.0 + edge))
                .width(Size::px(100.0))
                .height(Size::px(30.0))
                .overflow(crate::style::Overflow::Hidden)
                .apply_to_node(&mut ctx, clip);
            root.append(&mut ctx, clip);
            if with_text {
                let label = ctx.create_node();
                Style::new()
                    .position(PositionStrategy::absolute().left(0.0).top(-20.0))
                    .apply_to_node(&mut ctx, label);
                label.set_text_with_userdata(
                    &mut ctx,
                    "HHHH",
                    crate::style::TextStyle {
                        font_size: crate::style::Length::Px(80.0),
                        color: Color::from_rgba8(0, 0, 0, 255),
                        ..Default::default()
                    },
                );
                clip.append(&mut ctx, label);
            }
            if covered {
                let cover = ctx.create_node();
                Style::new()
                    .position(PositionStrategy::absolute().left(-2.0).top(-2.0))
                    .width(Size::px(104.0))
                    .height(Size::px(34.0))
                    .bg_color(Color::from_rgba8(255, 255, 255, 255))
                    .apply_to_node(&mut ctx, cover);
                clip.append(&mut ctx, cover);
            }
            ctx.root_attach(root);
            pipe.render(&mut ctx).0
        };
        for scale in [1.0, 1.2] {
            for edge in (0..5).map(|i| i as f32 * 0.9) {
                let mut render = |text, cover| render(scale, edge, text, cover);
                assert!(render(true, false) != render(false, false), "no text");
                assert!(
                    render(true, true) == render(false, true),
                    "text shows around its cover at {edge}, scale {scale}"
                );
            }
        }
    }

    /// Fading a node repaints its subtree, also what lies outside its own ink:
    /// it may draw nothing itself, as a button that only holds an icon.
    #[test]
    fn test_parent_fade_repaints_children_outside_its_ink() {
        let (Some((dev_c, q_c)), Some((dev_u, q_u))) = (test_gpu(), test_gpu()) else {
            return;
        };
        let (w, h) = (240u32, 180u32);
        let mut cached = OffscreenReferencePipe::new(dev_c, q_c, w, h, false);
        let mut uncached = OffscreenReferencePipe::new(dev_u, q_u, w, h, true);

        // A 40px parent, with or without a background, whose child is drawn
        // 60px to its right.
        let scene = || {
            let mut ctx = Context::new();
            let root = ctx.create_node();
            Style::new()
                .width(Size::px(w as f32))
                .height(Size::px(h as f32))
                .bg_color(Color::from_rgba8(255, 255, 255, 255))
                .apply_to_node(&mut ctx, root);
            let parents = [None, Some(Color::from_rgba8(40, 90, 200, 255))].map(|bg| {
                let top = if bg.is_some() { 80.0 } else { 10.0 };
                let mut style = Style::new()
                    .position(PositionStrategy::absolute().left(10.0).top(top))
                    .width(Size::px(40.0))
                    .height(Size::px(40.0))
                    .opacity(0.45);
                if let Some(bg) = bg {
                    style = style.bg_color(bg);
                }
                let parent = ctx.create_node();
                style.apply_to_node(&mut ctx, parent);
                root.append(&mut ctx, parent);
                let child = ctx.create_node();
                Style::new()
                    .position(PositionStrategy::absolute().left(60.0).top(0.0))
                    .width(Size::px(20.0))
                    .height(Size::px(20.0))
                    .bg_color(Color::from_rgba8(0, 0, 0, 255))
                    .apply_to_node(&mut ctx, child);
                parent.append(&mut ctx, child);
                parent
            });
            ctx.root_attach(root);
            (ctx, parents)
        };
        let (mut a, mut b) = (scene(), scene());
        for step in 0..6 {
            // The first frames warm the retained scene; then each parent fades.
            if step >= 2 {
                for (ctx, parents) in [&mut a, &mut b] {
                    parents[step % 2].update_effects(ctx, |e| e.opacity = 0.5 + step as f32 * 0.09);
                }
            }
            let (px_c, _) = cached.render(&mut a.0);
            let (px_u, _) = uncached.render(&mut b.0);
            assert!(px_c == px_u, "stale pixels at step {step}");
        }
    }

    /// Reference test (§6 of `RENDERING-ROADMAP.md`): drives an identical scene
    /// through move, fade, blur, text edit, scroll, resize, canvas repaint,
    /// foreground-over-frosted-glass update, and node removal with caches ON
    /// (`no_cache = false`) vs OFF (`MTK_NO_CACHE=1`), comparing every pixel.
    #[test]
    fn test_reference_scene_cached_matches_uncached_across_mutations() {
        use crate::style::{Overflow, TextStyle};

        let Some((dev_c, q_c)) = test_gpu() else {
            return;
        };
        let Some((dev_u, q_u)) = test_gpu() else {
            return;
        };
        let (w, h) = (240u32, 180u32);
        let mut pipe_cached = OffscreenReferencePipe::new(dev_c, q_c, w, h, false);
        let mut pipe_uncached = OffscreenReferencePipe::new(dev_u, q_u, w, h, true);

        struct SceneHandles {
            ctx: Context,
            scroll_box: Node,
            blurred_a: Node,
            blurred_b: Node,
            label_node: Node,
            canvas_node: Node,
            fg_pill: Node,
        }

        let setup_scene = || -> SceneHandles {
            let mut ctx = Context::new();
            let root = ctx.create_node();
            Style::new()
                .width(Size::px(w as f32))
                .height(Size::px(h as f32))
                .bg_color(Color::from_rgba8(18, 20, 28, 255))
                .apply_to_node(&mut ctx, root);
            ctx.root_attach(root);

            let scroll_box = ctx.create_node();
            Style::new()
                .position(PositionStrategy::absolute().left(10.0).top(10.0))
                .width(Size::px(140.0))
                .height(Size::px(120.0))
                .overflow(Overflow::Scroll)
                .bg_color(Color::from_rgba8(30, 34, 48, 255))
                .apply_to_node(&mut ctx, scroll_box);
            root.append(&mut ctx, scroll_box);

            let blurred_a = ctx.create_node();
            Style::new()
                .width(Size::px(110.0))
                .height(Size::px(36.0))
                .bg_color(Color::from_rgba8(220, 70, 90, 255))
                .blur(3.5)
                .apply_to_node(&mut ctx, blurred_a);
            scroll_box.append(&mut ctx, blurred_a);

            let label_node = ctx.create_node();
            label_node.set_text_with_userdata(
                &mut ctx,
                "Chorus Line",
                TextStyle {
                    font_size: crate::style::Length::Px(14.0),
                    color: Color::white,
                    ..Default::default()
                },
            );
            Style::new()
                .width(Size::px(120.0))
                .height(Size::px(24.0))
                .apply_to_node(&mut ctx, label_node);
            scroll_box.append(&mut ctx, label_node);

            let blurred_b = ctx.create_node();
            Style::new()
                .width(Size::px(110.0))
                .height(Size::px(44.0))
                .bg_color(Color::from_rgba8(60, 150, 240, 255))
                .blur(5.0)
                .apply_to_node(&mut ctx, blurred_b);
            scroll_box.append(&mut ctx, blurred_b);

            let canvas_view = pixel_canvas::<_, (), ()>(|buf: &mut PixelBuffer| {
                buf.fill(0xFF40_C080);
            })
            .style(
                Style::new()
                    .position(PositionStrategy::absolute().left(160.0).top(14.0))
                    .width(Size::px(64.0))
                    .height(Size::px(48.0)),
            );
            let canvas_el = canvas_view.build(&mut ctx);
            let canvas_node = canvas_view.get_node(&canvas_el);
            root.append(&mut ctx, canvas_node);

            // Frosted-glass bar over the bottom half
            let glass = ctx.create_node();
            Style::new()
                .position(PositionStrategy::absolute().left(8.0).top(100.0))
                .width(Size::px(220.0))
                .height(Size::px(68.0))
                .bg_color(Color::from_rgba8(255, 255, 255, 35))
                .backdrop_blur(0.8)
                .apply_to_node(&mut ctx, glass);
            root.append(&mut ctx, glass);

            // Foreground pill above the frosted glass
            let fg_pill = ctx.create_node();
            Style::new()
                .position(PositionStrategy::absolute().left(20.0).top(120.0))
                .width(Size::px(50.0))
                .height(Size::px(22.0))
                .bg_color(Color::from_rgba8(250, 200, 60, 255))
                .apply_to_node(&mut ctx, fg_pill);
            root.append(&mut ctx, fg_pill);

            SceneHandles {
                ctx,
                scroll_box,
                blurred_a,
                blurred_b,
                label_node,
                canvas_node,
                fg_pill,
            }
        };

        let mut s_cached = setup_scene();
        let mut s_uncached = setup_scene();

        type Mutator = Box<dyn Fn(&mut SceneHandles)>;
        let steps: Vec<(&str, Mutator)> = vec![
            ("initial", Box::new(|_| {})),
            (
                "foreground move over frosted glass",
                Box::new(|s| {
                    s.fg_pill.update_effects(&mut s.ctx, |e| {
                        e.transform.translate = [
                            crate::style::Length::Px(40.0),
                            crate::style::Length::Px(0.0),
                        ];
                    });
                }),
            ),
            (
                "fade blurred group",
                Box::new(|s| {
                    s.blurred_a.update_effects(&mut s.ctx, |e| {
                        e.opacity = 0.45;
                    });
                }),
            ),
            (
                "change blur radius",
                Box::new(|s| {
                    s.blurred_b.update_effects(&mut s.ctx, |e| {
                        e.blur = 2.0;
                    });
                    let ink = s.blurred_b.get_effects(&s.ctx).unwrap();
                    s.blurred_b.set_effects(&mut s.ctx, ink);
                }),
            ),
            (
                "text edit",
                Box::new(|s| {
                    s.label_node.set_text_with_userdata(
                        &mut s.ctx,
                        "Next Verse!",
                        TextStyle {
                            font_size: crate::style::Length::Px(15.0),
                            color: Color::from_rgba8(140, 230, 255, 255),
                            ..Default::default()
                        },
                    );
                }),
            ),
            (
                "scroll container",
                Box::new(|s| {
                    s.scroll_box.update_constraints(&mut s.ctx, |c| {
                        c.scroll.y = 18.0;
                    });
                }),
            ),
            (
                "resize node",
                Box::new(|s| {
                    s.blurred_a.update_constraints(&mut s.ctx, |c| {
                        c.width = Size::px(90.0);
                    });
                }),
            ),
            (
                "canvas repaint",
                Box::new(|s| {
                    let mut canvases = s.ctx.canvases.borrow_mut();
                    let cd = canvases.get_mut(&s.canvas_node).unwrap();
                    cd.painter = crate::ui::widgets::CanvasPainterKind::Pixel(Box::new(
                        |buf: &mut PixelBuffer| {
                            buf.fill(0xFFE0_5090);
                        },
                    ));
                    cd.dirty = true;
                }),
            ),
            (
                "remove blurred node",
                Box::new(|s| {
                    s.blurred_a.remove(&mut s.ctx);
                    s.ctx.destroy_node(s.blurred_a);
                }),
            ),
        ];

        for (name, mutate) in &steps {
            mutate(&mut s_cached);
            mutate(&mut s_uncached);

            let (px_c, stats_c) = pipe_cached.render(&mut s_cached.ctx);
            let (px_u, _stats_u) = pipe_uncached.render(&mut s_uncached.ctx);
            assert_eq!(
                px_c, px_u,
                "cached vs MTK_NO_CACHE pixel mismatch at step `{name}`"
            );

            if *name == "foreground move over frosted glass" {
                // Canvas skipped (0), 0 blur groups redrawn, 2 cached, backdrop cached (true)!
                assert_eq!(
                    stats_c,
                    (0, 0, 2, true),
                    "expected full cache hit on `{name}`"
                );
            }
        }

        // Measure 20 foreground-animation frames: cached vs MTK_NO_CACHE=1.
        let mut t_cached = std::time::Duration::ZERO;
        let mut t_uncached = std::time::Duration::ZERO;
        for f in 0..20 {
            let dx = (f as f32) * 3.0;
            for s in [&mut s_cached, &mut s_uncached] {
                s.fg_pill.update_effects(&mut s.ctx, |e| {
                    e.transform.translate =
                        [crate::style::Length::Px(dx), crate::style::Length::Px(0.0)];
                });
            }
            let t0 = std::time::Instant::now();
            let (px_c, _) = pipe_cached.render(&mut s_cached.ctx);
            t_cached += t0.elapsed();

            let t1 = std::time::Instant::now();
            let (px_u, _) = pipe_uncached.render(&mut s_uncached.ctx);
            t_uncached += t1.elapsed();
            assert_eq!(px_c, px_u);
        }
        eprintln!(
            "[bench reference 20 frames] MTK_NO_CACHE=1 avg {:.2}ms/frame vs cached avg {:.2}ms/frame",
            t_uncached.as_secs_f64() * 1000.0 / 20.0,
            t_cached.as_secs_f64() * 1000.0 / 20.0,
        );
    }

    #[test]
    fn test_content_blur_scrolling_hits_cache_on_moved_groups() {
        use crate::style::TextStyle;

        let Some((dev_c, q_c)) = test_gpu() else {
            return;
        };
        let Some((dev_u, q_u)) = test_gpu() else {
            return;
        };
        let (w, h) = (360u32, 420u32);
        let mut pipe_cached = OffscreenReferencePipe::new(dev_c, q_c, w, h, false);
        let mut pipe_uncached = OffscreenReferencePipe::new(dev_u, q_u, w, h, true);

        let setup_lyrics = || -> (Context, Node, Vec<Node>) {
            let mut ctx = Context::new();
            let root = ctx.create_node();
            Style::new()
                .width(Size::px(w as f32))
                .height(Size::px(h as f32))
                .bg_color(Color::from_rgba8(15, 18, 28, 255))
                .apply_to_node(&mut ctx, root);
            ctx.root_attach(root);

            let col = ctx.create_node();
            Style::new()
                .position(PositionStrategy::absolute().left(30.0).top(60.0))
                .width(Size::px(300.0))
                .height(Size::px(300.0))
                .gap(4.0)
                .apply_to_node(&mut ctx, col);
            root.append(&mut ctx, col);

            let mut lines = Vec::new();
            for i in 0..12 {
                let line = ctx.create_node();
                line.set_text_with_userdata(
                    &mut ctx,
                    &format!("Out-of-focus lyric line {i}"),
                    TextStyle {
                        font_size: crate::style::Length::Px(14.0),
                        color: Color::from_rgba8(230, 236, 248, 255),
                        ..Default::default()
                    },
                );
                Style::new()
                    .width(Size::px(240.0))
                    .height(Size::px(18.0))
                    .bg_color(Color::from_rgba8(40, 50, 80, 120))
                    .blur(2.5 + (i % 3) as f32)
                    .apply_to_node(&mut ctx, line);
                col.append(&mut ctx, line);
                lines.push(line);
            }
            (ctx, col, lines)
        };

        let (mut ctx_c, col_c, lines_c) = setup_lyrics();
        let (mut ctx_u, col_u, lines_u) = setup_lyrics();

        // Frame 0: initial blur populates all 12 slots.
        let (px0_c, (_, redrawn0, cached0, _)) = pipe_cached.render(&mut ctx_c);
        let (px0_u, _) = pipe_uncached.render(&mut ctx_u);
        assert_eq!((redrawn0, cached0), (12, 0));
        assert_eq!(px0_c, px0_u);

        // Integer translation: 0 redrawn, 12 cached, bit-exact pixel parity!
        for col in [(col_c, &mut ctx_c), (col_u, &mut ctx_u)] {
            col.0.update_effects(col.1, |e| {
                e.transform.translate = [
                    crate::style::Length::Px(0.0),
                    crate::style::Length::Px(-14.0),
                ];
            });
        }
        let (px_int_c, (_, redrawn_int, cached_int, _)) = pipe_cached.render(&mut ctx_c);
        let (px_int_u, _) = pipe_uncached.render(&mut ctx_u);
        assert_eq!((redrawn_int, cached_int), (0, 12));
        assert_eq!(px_int_c, px_int_u);

        // 20 frames of fractional spring-like scrolling: 0 redrawn, 12 cached every frame!
        let mut t_cached = std::time::Duration::ZERO;
        let mut t_uncached = std::time::Duration::ZERO;
        for f in 1..=20 {
            let shift = -30.0 + (f as f32) * 2.35;
            for (col, ctx) in [(col_c, &mut ctx_c), (col_u, &mut ctx_u)] {
                col.update_effects(ctx, |e| {
                    e.transform.translate = [
                        crate::style::Length::Px(0.0),
                        crate::style::Length::Px(shift),
                    ];
                });
            }
            let t0 = std::time::Instant::now();
            let (px_c, (_, redrawn, cached, _)) = pipe_cached.render(&mut ctx_c);
            t_cached += t0.elapsed();
            assert_eq!(
                (redrawn, cached),
                (0, 12),
                "scroll frame {f} (shift={shift}) must hit cache on all 12 groups"
            );

            let t1 = std::time::Instant::now();
            let (px_u, _) = pipe_uncached.render(&mut ctx_u);
            t_uncached += t1.elapsed();

            // Sub-pixel shift of an already-blurred Gaussian stays visually indistinguishable.
            let max_diff = px_c
                .iter()
                .zip(&px_u)
                .flat_map(|(a, b)| (0..4).map(move |k| a[k].abs_diff(b[k])))
                .max()
                .unwrap_or(0);
            assert!(
                max_diff <= 12,
                "sub-pixel scroll frame {f} differed by {max_diff}/255"
            );
        }
        eprintln!(
            "[bench 12 blurred lyric lines scrolling 20 frames] MTK_NO_CACHE=1 avg {:.2}ms/frame vs cached avg {:.2}ms/frame",
            t_uncached.as_secs_f64() * 1000.0 / 20.0,
            t_cached.as_secs_f64() * 1000.0 / 20.0,
        );

        // Non-translation changes (scale, sigma, text) invalidate only the affected group(s).
        for (line, ctx) in [(lines_c[0], &mut ctx_c), (lines_u[0], &mut ctx_u)] {
            line.update_effects(ctx, |e| {
                e.transform.scale = [1.15, 1.15];
            });
        }
        let (_, (_, redrawn_scale, cached_scale, _)) = pipe_cached.render(&mut ctx_c);
        let _ = pipe_uncached.render(&mut ctx_u);
        assert_eq!((redrawn_scale, cached_scale), (1, 11));
    }

    #[test]
    fn test_tier2_and_tier3_damage_matches_uncached_pixel_for_pixel() {
        use crate::effects::{BackgroundClip, BoxShadow};
        use crate::image::{ObjectFit, SvgData};
        use crate::style::{Overflow, TextStyle};

        let Some((dev_c, q_c)) = test_gpu() else {
            return;
        };
        let Some((dev_u, q_u)) = test_gpu() else {
            return;
        };
        let (w, h) = (320u32, 240u32);
        let mut pipe_cached = OffscreenReferencePipe::new(dev_c, q_c, w, h, false);
        let mut pipe_uncached = OffscreenReferencePipe::new(dev_u, q_u, w, h, true);

        let heart_svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><circle cx="8" cy="8" r="6" fill="currentColor"/></svg>"#;

        struct Handles {
            ctx: Context,
            csd_card: Node,
            fade_group: Node,
            fade_child: Node,
            karaoke_word: Node,
            svg_a: Node,
            svg_b: Node,
            big_overlay: Node,
        }

        let setup = || -> Handles {
            let mut ctx = Context::new();
            let root = ctx.create_node();
            Style::new()
                .width(Size::px(w as f32))
                .height(Size::px(h as f32))
                .apply_to_node(&mut ctx, root);
            ctx.root_attach(root);

            // Transparent CSD-like rounded card with outer drop shadow
            let csd_card = ctx.create_node();
            Style::new()
                .position(PositionStrategy::absolute().left(12.0).top(12.0))
                .width(Size::px(296.0))
                .height(Size::px(216.0))
                .corner_radius(14.0)
                .bg_color(Color::from_rgba8(24, 26, 36, 255))
                .box_shadow(
                    BoxShadow::new(Color::from_rgba8(0, 0, 0, 140))
                        .offset(0.0, 4.0)
                        .blur(8.0),
                )
                .overflow(Overflow::Hidden)
                .apply_to_node(&mut ctx, csd_card);
            root.append(&mut ctx, csd_card);

            // Clipped text that fits strictly inside clip (coalesced) and one that clips
            let fit_text = ctx.create_node();
            fit_text.set_text_with_userdata(
                &mut ctx,
                "Fits",
                TextStyle {
                    font_size: crate::style::Length::Px(13.0),
                    color: Color::from_rgba8(230, 230, 240, 255),
                    ..Default::default()
                },
            );
            Style::new()
                .position(PositionStrategy::absolute().left(20.0).top(16.0))
                .width(Size::px(120.0))
                .height(Size::px(24.0))
                .overflow(Overflow::Hidden)
                .apply_to_node(&mut ctx, fit_text);
            csd_card.append(&mut ctx, fit_text);

            let clip_text = ctx.create_node();
            clip_text.set_text_with_userdata(
                &mut ctx,
                "OverflowingTextClippedHere",
                TextStyle {
                    font_size: crate::style::Length::Px(13.0),
                    color: Color::from_rgba8(200, 210, 230, 255),
                    ..Default::default()
                },
            );
            Style::new()
                .position(PositionStrategy::absolute().left(20.0).top(44.0))
                .width(Size::px(60.0))
                .height(Size::px(20.0))
                .overflow(Overflow::Hidden)
                .apply_to_node(&mut ctx, clip_text);
            csd_card.append(&mut ctx, clip_text);

            // Duplicate SVGs sharing texture
            let svg_a = ctx.create_node();
            let svg_b = ctx.create_node();
            let data =
                SvgData::from_str_with_color(heart_svg, Color::from_rgba8(240, 90, 120, 255))
                    .unwrap();
            ctx.svgs
                .borrow_mut()
                .insert(svg_a, (data.clone(), ObjectFit::Contain));
            ctx.svgs
                .borrow_mut()
                .insert(svg_b, (data, ObjectFit::Contain));
            Style::new()
                .position(PositionStrategy::absolute().left(200.0).top(16.0))
                .width(Size::px(16.0))
                .height(Size::px(16.0))
                .apply_to_node(&mut ctx, svg_a);
            Style::new()
                .position(PositionStrategy::absolute().left(224.0).top(16.0))
                .width(Size::px(16.0))
                .height(Size::px(16.0))
                .apply_to_node(&mut ctx, svg_b);
            csd_card.append(&mut ctx, svg_a);
            csd_card.append(&mut ctx, svg_b);

            // Ancestor opacity fade group
            let fade_group = ctx.create_node();
            Style::new()
                .position(PositionStrategy::absolute().left(20.0).top(80.0))
                .width(Size::px(140.0))
                .height(Size::px(40.0))
                .bg_color(Color::from_rgba8(60, 90, 160, 255))
                .apply_to_node(&mut ctx, fade_group);
            let fade_child = ctx.create_node();
            fade_child.set_text_with_userdata(
                &mut ctx,
                "Child",
                TextStyle {
                    font_size: crate::style::Length::Px(14.0),
                    color: Color::from_rgba8(255, 255, 255, 255),
                    ..Default::default()
                },
            );
            Style::new()
                .width(Size::px(80.0))
                .height(Size::px(24.0))
                .bg_color(Color::from_rgba8(90, 140, 220, 255))
                .apply_to_node(&mut ctx, fade_child);
            fade_group.append(&mut ctx, fade_child);
            csd_card.append(&mut ctx, fade_group);

            // Karaoke BackgroundClip::Text word
            let karaoke_word = ctx.create_node();
            karaoke_word.set_text_with_userdata(
                &mut ctx,
                "Jesus",
                TextStyle {
                    font_size: crate::style::Length::Px(20.0),
                    color: Color::from_rgba8(255, 255, 255, 255),
                    ..Default::default()
                },
            );
            Style::new()
                .position(PositionStrategy::absolute().left(20.0).top(140.0))
                .width(Size::px(80.0))
                .height(Size::px(28.0))
                .bg_clip(BackgroundClip::Text)
                .bg_gradient(crate::LinearGradient::new(
                    90.0,
                    [
                        crate::ColorStop::new(0.0, Color::from_rgba8(255, 255, 255, 255)),
                        crate::ColorStop::new(0.3, Color::from_rgba8(120, 120, 140, 255)),
                    ],
                ))
                .apply_to_node(&mut ctx, karaoke_word);
            csd_card.append(&mut ctx, karaoke_word);

            // Large overlay (>50% area) to trigger FullDirect fallback
            let big_overlay = ctx.create_node();
            Style::new()
                .position(PositionStrategy::absolute().left(0.0).top(0.0))
                .width(Size::px(260.0))
                .height(Size::px(200.0))
                .bg_color(Color::from_rgba8(40, 120, 100, 0))
                .apply_to_node(&mut ctx, big_overlay);
            root.append(&mut ctx, big_overlay);

            Handles {
                ctx,
                csd_card,
                fade_group,
                fade_child,
                karaoke_word,
                svg_a,
                svg_b,
                big_overlay,
            }
        };

        let mut sc = setup();
        let mut su = setup();

        // 1. WarmScene
        let (px0_c, _) = pipe_cached.render(&mut sc.ctx);
        let (px0_u, _) = pipe_uncached.render(&mut su.ctx);
        assert_eq!(px0_c, px0_u, "WarmScene pixel mismatch");
        assert!(pipe_cached.damage.scene_valid);
        assert_eq!(
            pipe_cached.svgs_uploaded, 1,
            "2 identical SVGs must share 1 GPU upload"
        );

        // 2. Unchanged frame
        let (px1_c, _) = pipe_cached.render(&mut sc.ctx);
        let (px1_u, _) = pipe_uncached.render(&mut su.ctx);
        assert_eq!(px1_c, px1_u, "Unchanged pixel mismatch");
        assert_eq!(pipe_cached.last_damage_pct, 0.0);

        // 3. Karaoke BackgroundClip::Text sweep -> Partial damage + Tier 2 text patch
        for s in [&mut sc, &mut su] {
            s.karaoke_word.update_effects(&mut s.ctx, |e| {
                e.background = crate::Background::Linear(crate::LinearGradient::new(
                    90.0,
                    [
                        crate::ColorStop::new(0.0, Color::from_rgba8(255, 255, 255, 255)),
                        crate::ColorStop::new(0.8, Color::from_rgba8(120, 120, 140, 255)),
                    ],
                ));
            });
        }
        let (px2_c, _) = pipe_cached.render(&mut sc.ctx);
        let (px2_u, _) = pipe_uncached.render(&mut su.ctx);
        assert_eq!(px2_c, px2_u, "Karaoke partial damage pixel mismatch");
        assert!(pipe_cached.last_damage_pct > 0.0 && pipe_cached.last_damage_pct < 25.0);

        // 4. Ancestor opacity fade -> propagates to fade_child
        for s in [&mut sc, &mut su] {
            s.fade_group.update_effects(&mut s.ctx, |e| {
                e.opacity = 0.4;
            });
        }
        let (px3_c, _) = pipe_cached.render(&mut sc.ctx);
        let (px3_u, _) = pipe_uncached.render(&mut su.ctx);
        assert_eq!(px3_c, px3_u, "Ancestor opacity fade pixel mismatch");
        let _ = (sc.fade_child, sc.csd_card);

        // 5. SVG color update on svg_a only
        for s in [&mut sc, &mut su] {
            let new_data =
                SvgData::from_str_with_color(heart_svg, Color::from_rgba8(80, 220, 140, 255))
                    .unwrap();
            s.ctx
                .svgs
                .borrow_mut()
                .insert(s.svg_a, (new_data, ObjectFit::Contain));
        }
        let (px4_c, _) = pipe_cached.render(&mut sc.ctx);
        let (px4_u, _) = pipe_uncached.render(&mut su.ctx);
        assert_eq!(px4_c, px4_u, "SVG update pixel mismatch");
        let _ = sc.svg_b;

        // 6. >50% damage -> FullDirect fallback
        for s in [&mut sc, &mut su] {
            s.big_overlay.update_effects(&mut s.ctx, |e| {
                e.background = Color::from_rgba8(40, 120, 100, 180).into();
            });
        }
        let (px5_c, _) = pipe_cached.render(&mut sc.ctx);
        let (px5_u, _) = pipe_uncached.render(&mut su.ctx);
        assert_eq!(px5_c, px5_u, "FullDirect >50% damage pixel mismatch");
        assert_eq!(pipe_cached.last_damage_pct, 100.0);
        assert!(!pipe_cached.damage.scene_valid);
    }

    #[test]
    fn test_orchestre_scale_benchmark() {
        use crate::effects::BackgroundClip;
        use crate::image::{ObjectFit, SvgData};
        use crate::style::{Overflow, TextStyle};

        let Some((dev_c, q_c)) = test_gpu() else {
            return;
        };
        let Some((dev_u, q_u)) = test_gpu() else {
            return;
        };
        let (w, h) = (1500u32, 975u32);
        let mut pipe_cached = OffscreenReferencePipe::new(dev_c, q_c, w, h, false);
        let mut pipe_uncached = OffscreenReferencePipe::new(dev_u, q_u, w, h, true);

        let heart_svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="14" height="14"><circle cx="7" cy="7" r="5" fill="currentColor"/></svg>"#;

        let setup = || -> (Context, Node, Node) {
            let mut ctx = Context::new();
            let root = ctx.create_node();
            Style::new()
                .width(Size::px(w as f32))
                .height(Size::px(h as f32))
                .bg_color(Color::from_rgba8(16, 16, 20, 255))
                .apply_to_node(&mut ctx, root);
            ctx.root_attach(root);

            // 4 cards like Orchestre
            for (x, y, cw, ch) in [
                (21.0, 76.0, 845.0, 283.0),
                (21.0, 374.0, 845.0, 581.0),
                (880.0, 76.0, 600.0, 432.0),
                (880.0, 523.0, 600.0, 432.0),
            ] {
                let card = ctx.create_node();
                Style::new()
                    .position(PositionStrategy::absolute().left(x).top(y))
                    .width(Size::px(cw))
                    .height(Size::px(ch))
                    .corner_radius(12.0)
                    .bg_color(Color::from_rgba8(24, 24, 30, 255))
                    .overflow(Overflow::Hidden)
                    .apply_to_node(&mut ctx, card);
                root.append(&mut ctx, card);
            }

            // 28 SVGs (many identical hearts)
            let svg_data =
                SvgData::from_str_with_color(heart_svg, Color::from_rgba8(220, 220, 230, 255))
                    .unwrap();
            for i in 0..28 {
                let icon = ctx.create_node();
                ctx.svgs
                    .borrow_mut()
                    .insert(icon, (svg_data.clone(), ObjectFit::Contain));
                Style::new()
                    .position(
                        PositionStrategy::absolute()
                            .left(30.0 + (i % 14) as f32 * 24.0)
                            .top(400.0 + (i / 14) as f32 * 40.0),
                    )
                    .width(Size::px(14.0))
                    .height(Size::px(14.0))
                    .apply_to_node(&mut ctx, icon);
                root.append(&mut ctx, icon);
            }

            // 70 clipped text cells fitting in their boxes
            for i in 0..70 {
                let cell = ctx.create_node();
                cell.set_text_with_userdata(
                    &mut ctx,
                    "Track Title",
                    TextStyle {
                        font_size: crate::style::Length::Px(13.0),
                        color: Color::from_rgba8(220, 220, 230, 255),
                        ..Default::default()
                    },
                );
                Style::new()
                    .position(
                        PositionStrategy::absolute()
                            .left(49.0 + (i % 4) as f32 * 200.0)
                            .top(420.0 + (i / 4) as f32 * 28.0),
                    )
                    .width(Size::px(180.0))
                    .height(Size::px(20.0))
                    .overflow(Overflow::Hidden)
                    .apply_to_node(&mut ctx, cell);
                root.append(&mut ctx, cell);
            }

            // 2 blurred lyric lines
            for i in 0..2 {
                let l = ctx.create_node();
                l.set_text_with_userdata(
                    &mut ctx,
                    "What's the basis?",
                    TextStyle {
                        font_size: crate::style::Length::Px(22.0),
                        color: Color::from_rgba8(180, 180, 190, 255),
                        ..Default::default()
                    },
                );
                Style::new()
                    .position(
                        PositionStrategy::absolute()
                            .left(900.0)
                            .top(120.0 + i as f32 * 60.0),
                    )
                    .width(Size::px(400.0))
                    .height(Size::px(36.0))
                    .blur(2.4)
                    .apply_to_node(&mut ctx, l);
                root.append(&mut ctx, l);
            }

            // Animating progress bar + karaoke word
            let progress = ctx.create_node();
            Style::new()
                .position(PositionStrategy::absolute().left(280.0).top(245.0))
                .width(Size::px(120.0))
                .height(Size::px(4.0))
                .bg_color(Color::from_rgba8(245, 245, 250, 255))
                .apply_to_node(&mut ctx, progress);
            root.append(&mut ctx, progress);

            let karaoke = ctx.create_node();
            karaoke.set_text_with_userdata(
                &mut ctx,
                "going",
                TextStyle {
                    font_size: crate::style::Length::Px(24.0),
                    color: Color::from_rgba8(255, 255, 255, 255),
                    ..Default::default()
                },
            );
            Style::new()
                .position(PositionStrategy::absolute().left(900.0).top(260.0))
                .width(Size::px(120.0))
                .height(Size::px(32.0))
                .bg_clip(BackgroundClip::Text)
                .bg_gradient(crate::LinearGradient::new(
                    90.0,
                    [
                        crate::ColorStop::new(0.0, Color::from_rgba8(255, 255, 255, 255)),
                        crate::ColorStop::new(0.5, Color::from_rgba8(130, 130, 140, 255)),
                    ],
                ))
                .apply_to_node(&mut ctx, karaoke);
            root.append(&mut ctx, karaoke);

            (ctx, progress, karaoke)
        };

        let (mut ctx_c, prog_c, kar_c) = setup();
        let (mut ctx_u, prog_u, kar_u) = setup();

        // Warmup frame
        let _ = pipe_cached.render(&mut ctx_c);
        let _ = pipe_uncached.render(&mut ctx_u);
        assert_eq!(
            pipe_cached.svgs_uploaded, 1,
            "28 identical SVGs must share 1 upload"
        );
        let uploads_after_warmup = pipe_cached.svgs_uploaded;

        let mut t_cached = std::time::Duration::ZERO;
        let mut t_uncached = std::time::Duration::ZERO;
        for f in 0..20 {
            let stop = (f as f32) / 20.0;
            for (prog, kar, ctx) in [(prog_c, kar_c, &mut ctx_c), (prog_u, kar_u, &mut ctx_u)] {
                prog.update_effects(ctx, |e| {
                    e.transform.scale = [0.5 + stop * 0.5, 1.0];
                });
                kar.update_effects(ctx, |e| {
                    e.background = crate::Background::Linear(crate::LinearGradient::new(
                        90.0,
                        [
                            crate::ColorStop::new(0.0, Color::from_rgba8(255, 255, 255, 255)),
                            crate::ColorStop::new(stop, Color::from_rgba8(130, 130, 140, 255)),
                        ],
                    ));
                });
            }
            let t0 = std::time::Instant::now();
            if f == 0 || f == 19 {
                let (px_c, _) = pipe_cached.render(&mut ctx_c);
                t_cached += t0.elapsed();
                let t1 = std::time::Instant::now();
                let (px_u, _) = pipe_uncached.render(&mut ctx_u);
                t_uncached += t1.elapsed();
                assert_eq!(px_c, px_u, "Orchestre-scale frame {f} mismatch");
            } else {
                let _ = pipe_cached.render_no_readback(&mut ctx_c);
                t_cached += t0.elapsed();
                let t1 = std::time::Instant::now();
                let _ = pipe_uncached.render_no_readback(&mut ctx_u);
                t_uncached += t1.elapsed();
            }
        }
        assert_eq!(pipe_cached.svgs_uploaded, uploads_after_warmup);
        assert!(
            pipe_cached.last_batches < 45,
            "expected text scissor coalescing (<45 batches), got {}",
            pipe_cached.last_batches
        );
        assert!(
            pipe_cached.last_damage_pct < 5.0,
            "expected localized damage (<5%), got {:.2}%",
            pipe_cached.last_damage_pct
        );
        assert!(
            pipe_cached.text_batch.last_uploaded_bytes < 2048,
            "expected partial text upload (<2048B), got {}B",
            pipe_cached.text_batch.last_uploaded_bytes
        );
        assert!(
            pipe_cached.last_quad_uploaded_bytes <= 512,
            "expected partial quad upload (<=512B), got {}B",
            pipe_cached.last_quad_uploaded_bytes
        );
        eprintln!(
            "[bench Orchestre-scale 1500x975 20 frames] batches={} damage={:.2}% svgs_uploaded={} text_upload={}B quad_upload={}B | MTK_NO_CACHE=1 avg {:.2}ms/frame vs cached avg {:.2}ms/frame",
            pipe_cached.last_batches,
            pipe_cached.last_damage_pct,
            pipe_cached.svgs_uploaded,
            pipe_cached.text_batch.last_uploaded_bytes,
            pipe_cached.last_quad_uploaded_bytes,
            t_uncached.as_secs_f64() * 1000.0 / 20.0,
            t_cached.as_secs_f64() * 1000.0 / 20.0,
        );
    }

    #[test]
    fn test_wgpu_canvas_without_view_formats_no_validation_error() {
        use crate::ui::widgets::{PaintContext, WgpuPainter, wgpu_canvas};

        #[derive(Clone)]
        struct DummyWgpuPainter;
        impl WgpuPainter for DummyWgpuPainter {
            fn init(
                &mut self,
                _device: &wgpu::Device,
                _queue: &wgpu::Queue,
                format: wgpu::TextureFormat,
            ) {
                assert_eq!(format, wgpu::TextureFormat::Rgba8Unorm);
            }
            fn paint(&mut self, ctx: &mut PaintContext) {
                let _pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: ctx.target,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::RED),
                            store: wgpu::StoreOp::Store,
                        },
                        depth_slice: None,
                    })],
                    ..Default::default()
                });
            }
        }

        let Some((device, queue)) = test_gpu() else {
            return;
        };
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: wgpu::TextureFormat::Rgba8Unorm,
            width: 64,
            height: 64,
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: 2,
            alpha_mode: wgpu::CompositeAlphaMode::Opaque,
            view_formats: vec![],
            color_space: Default::default(),
        };
        let pipelines = Pipelines::new(&device, &config);
        let mut ctx = Context::new();
        let view = wgpu_canvas::<_, (), ()>(DummyWgpuPainter)
            .premultiplied(true)
            .style(Style::new().width(Size::px(64.)).height(Size::px(64.)));
        let el = view.build(&mut ctx);
        let node = view.get_node(&el);
        ctx.root_attach(node);
        ctx.compute_layout(64.0, 64.0);

        let mut canvas_textures = HashMap::new();
        let mut next_rev = 1u64;
        let mut encoder = device.create_command_encoder(&Default::default());
        let (painted, _) = sync_canvas_textures(
            &device,
            &queue,
            &pipelines.texture_bind_group_layout,
            &pipelines.texture_sampler,
            &mut canvas_textures,
            &mut next_rev,
            false,
            false, // supports_view_formats = false (OpenGL ES / RenderDoc)
            &ctx,
            &mut encoder,
        );
        assert_eq!(painted, 1);
        assert_eq!(canvas_premultiplied_mode(&ctx, node, &canvas_textures), 1.0);
        queue.submit([encoder.finish()]);
        let err = pollster::block_on(scope.pop());
        assert!(err.is_none(), "unexpected validation error: {err:?}");
    }

    #[test]
    fn test_parent_bg_skips_text_upload_and_child_add_remove_stays_partial() {
        let Some((dev_c, q_c)) = test_gpu() else {
            return;
        };
        let Some((dev_u, q_u)) = test_gpu() else {
            return;
        };
        let mut pipe_cached = OffscreenReferencePipe::new(dev_c, q_c, 400, 400, false);
        let mut pipe_uncached = OffscreenReferencePipe::new(dev_u, q_u, 400, 400, true);

        let setup = || {
            let mut ctx = Context::new();
            let root = ctx.create_node();
            Style::new()
                .width(Size::px(400.0))
                .height(Size::px(400.0))
                .bg_color(Color::from_rgba8(24, 24, 28, 255))
                .apply_to_node(&mut ctx, root);
            ctx.root_attach(root);

            let card = ctx.create_node();
            Style::new()
                .position(PositionStrategy::absolute().left(20.0).top(20.0))
                .width(Size::px(160.0))
                .height(Size::px(120.0))
                .bg_color(Color::from_rgba8(40, 40, 48, 255))
                .border(1.0, Color::from_rgba8(80, 80, 90, 255))
                .apply_to_node(&mut ctx, card);
            root.append(&mut ctx, card);

            let mut texts = Vec::new();
            for i in 0..3 {
                let t = ctx.create_node();
                t.set_text(&mut ctx, &format!("Line {i}"));
                t.set_text_with_userdata(
                    &mut ctx,
                    &format!("Line {i}"),
                    crate::style::TextStyle {
                        font_size: crate::style::Length::Px(14.0),
                        color: Color::from_rgba8(240, 240, 245, 255),
                        ..Default::default()
                    },
                );
                Style::new()
                    .position(
                        PositionStrategy::absolute()
                            .left(10.0)
                            .top(10.0 + i as f32 * 26.0),
                    )
                    .width(Size::px(120.0))
                    .height(Size::px(20.0))
                    .apply_to_node(&mut ctx, t);
                card.append(&mut ctx, t);
                texts.push(t);
            }

            let list = ctx.create_node();
            Style::new()
                .position(PositionStrategy::absolute().left(20.0).top(170.0))
                .width(Size::px(180.0))
                .height(Size::px(180.0))
                .bg_color(Color::from_rgba8(32, 32, 38, 255))
                .overflow(crate::style::Overflow::Hidden)
                .apply_to_node(&mut ctx, list);
            root.append(&mut ctx, list);

            let row_a = ctx.create_node();
            Style::new()
                .position(PositionStrategy::absolute().left(10.0).top(10.0))
                .width(Size::px(100.0))
                .height(Size::px(30.0))
                .bg_color(Color::from_rgba8(90, 130, 200, 255))
                .apply_to_node(&mut ctx, row_a);
            list.append(&mut ctx, row_a);

            (ctx, card, texts, list)
        };

        let (mut ctx_c, card_c, texts_c, list_c) = setup();
        let (mut ctx_u, card_u, texts_u, list_u) = setup();

        // Warmup
        let (px_c, _) = pipe_cached.render(&mut ctx_c);
        let (px_u, _) = pipe_uncached.render(&mut ctx_u);
        assert_eq!(px_c, px_u);

        // 1. Changing parent card bg_color / border_color must NOT upload text.
        for (card, ctx) in [(card_c, &mut ctx_c), (card_u, &mut ctx_u)] {
            card.update_effects(ctx, |e| {
                e.background = crate::Background::Color(Color::from_rgba8(55, 55, 65, 255));
                e.border.color = Color::from_rgba8(120, 140, 180, 255);
            });
        }
        let (px_c, _) = pipe_cached.render(&mut ctx_c);
        let (px_u, _) = pipe_uncached.render(&mut ctx_u);
        assert_eq!(px_c, px_u, "parent bg change pixel mismatch");
        assert_eq!(
            pipe_cached.text_batch.last_uploaded_bytes, 0,
            "parent bg/border change must not trigger text uploads"
        );

        // 2. Updating multiple adjacent text nodes coalesces uploads and matches pixel-for-pixel.
        for (texts, ctx) in [(&texts_c, &mut ctx_c), (&texts_u, &mut ctx_u)] {
            for (i, &t) in texts.iter().enumerate() {
                t.set_text(ctx, &format!("Edit {i}"));
            }
        }
        let (px_c, _) = pipe_cached.render(&mut ctx_c);
        let (px_u, _) = pipe_uncached.render(&mut ctx_u);
        assert_eq!(px_c, px_u, "multi-text update pixel mismatch");
        assert!(pipe_cached.text_batch.last_uploaded_bytes > 0);

        // 3. Adding a clipped child inside list stays on Partial damage (<50%) and matches pixel-for-pixel.
        let mut added_c = None;
        for (i, (list, ctx)) in [(list_c, &mut ctx_c), (list_u, &mut ctx_u)]
            .into_iter()
            .enumerate()
        {
            let row_b = ctx.create_node();
            Style::new()
                .position(PositionStrategy::absolute().left(10.0).top(50.0))
                .width(Size::px(100.0))
                .height(Size::px(30.0))
                .bg_color(Color::from_rgba8(200, 110, 90, 255))
                .apply_to_node(ctx, row_b);
            list.append(ctx, row_b);
            if i == 0 {
                added_c = Some(row_b);
            }
        }
        let (px_c, _) = pipe_cached.render(&mut ctx_c);
        let (px_u, _) = pipe_uncached.render(&mut ctx_u);
        assert_eq!(px_c, px_u, "child add pixel mismatch");
        assert!(
            pipe_cached.last_damage_pct > 0.0 && pipe_cached.last_damage_pct < 50.0,
            "child add should use Partial damage, got {:.2}%",
            pipe_cached.last_damage_pct
        );

        // 4. Removing the added child also stays on Partial damage and matches pixel-for-pixel.
        added_c.unwrap().remove(&mut ctx_c);
        let last_u = list_u.last_child(&ctx_u).unwrap();
        last_u.remove(&mut ctx_u);
        let (px_c, _) = pipe_cached.render(&mut ctx_c);
        let (px_u, _) = pipe_uncached.render(&mut ctx_u);
        assert_eq!(px_c, px_u, "child remove pixel mismatch");
        assert!(
            pipe_cached.last_damage_pct > 0.0 && pipe_cached.last_damage_pct < 50.0,
            "child remove should use Partial damage, got {:.2}%",
            pipe_cached.last_damage_pct
        );
    }

    #[test]
    fn test_scrollbar_scroll_and_style_change_match_uncached_pixel_for_pixel() {
        let Some((dev_c, q_c)) = test_gpu() else {
            return;
        };
        let Some((dev_u, q_u)) = test_gpu() else {
            return;
        };
        let mut pipe_cached = OffscreenReferencePipe::new(dev_c, q_c, 400, 400, false);
        let mut pipe_uncached = OffscreenReferencePipe::new(dev_u, q_u, 400, 400, true);

        let setup = || {
            let mut ctx = Context::new();
            let root = ctx.create_node();
            Style::new()
                .width(Size::px(400.0))
                .height(Size::px(400.0))
                .bg_color(Color::from_rgba8(245, 245, 248, 255))
                .apply_to_node(&mut ctx, root);
            ctx.root_attach(root);

            let scroll_box = ctx.create_node();
            Style::new()
                .position(PositionStrategy::absolute().left(20.0).top(20.0))
                .width(Size::px(200.0))
                .height(Size::px(200.0))
                .bg_color(Color::from_rgba8(255, 255, 255, 255))
                .overflow(crate::style::Overflow::Scroll)
                .apply_to_node(&mut ctx, scroll_box);
            scroll_box.set_scrollbar_style(
                &mut ctx,
                crate::ScrollbarStyle {
                    width: 6.0,
                    margin: 4.0,
                    gap: 3.0,
                    thumb_color: Color::from_rgba8(140, 140, 150, 255),
                    track_color: Some(Color::from_rgba8(230, 230, 235, 255)),
                    visibility: crate::style::ScrollbarVisibility::Auto,
                    ..Default::default()
                },
            );
            root.append(&mut ctx, scroll_box);

            // Child content leaves a right gap before the scrollbar strip (matching Artist card).
            for i in 0..8 {
                let row = ctx.create_node();
                Style::new()
                    .position(
                        PositionStrategy::absolute()
                            .left(10.0)
                            .top(10.0 + i as f32 * 60.0),
                    )
                    .width(Size::px(150.0))
                    .height(Size::px(45.0))
                    .bg_color(Color::from_rgba8(
                        40 + i as u8 * 20,
                        100,
                        200 - i as u8 * 15,
                        255,
                    ))
                    .apply_to_node(&mut ctx, row);
                scroll_box.append(&mut ctx, row);
            }

            (ctx, scroll_box)
        };

        let (mut ctx_c, sb_c) = setup();
        let (mut ctx_u, sb_u) = setup();

        // Warmup at top
        let (px_c, _) = pipe_cached.render(&mut ctx_c);
        let (px_u, _) = pipe_uncached.render(&mut ctx_u);
        assert_eq!(px_c, px_u);

        // Scroll to middle, bottom, and back to top
        for y in [100.0f32, 250.0, 0.0] {
            sb_c.update_constraints(&mut ctx_c, |c| c.scroll.y = y);
            sb_u.update_constraints(&mut ctx_u, |c| c.scroll.y = y);
            let (px_c, _) = pipe_cached.render(&mut ctx_c);
            let (px_u, _) = pipe_uncached.render(&mut ctx_u);
            assert_eq!(px_c, px_u, "scrollbar mismatch at scroll.y={y}");
            assert!(
                pipe_cached.last_damage_pct > 0.0 && pipe_cached.last_damage_pct < 50.0,
                "scroll.y={y} should use Partial damage, got {:.2}%",
                pipe_cached.last_damage_pct
            );
        }

        // Scrollbar style change must also match uncached pixel-for-pixel
        for (sb, ctx) in [(sb_c, &mut ctx_c), (sb_u, &mut ctx_u)] {
            sb.update_scrollbar_style(ctx, |s| {
                s.thumb_color = Color::from_rgba8(30, 120, 230, 255);
            });
        }
        let (px_c, _) = pipe_cached.render(&mut ctx_c);
        let (px_u, _) = pipe_uncached.render(&mut ctx_u);
        assert_eq!(px_c, px_u, "scrollbar style change pixel mismatch");
        assert!(
            pipe_cached.last_damage_pct > 0.0 && pipe_cached.last_damage_pct < 50.0,
            "scrollbar style change should use Partial damage, got {:.2}%",
            pipe_cached.last_damage_pct
        );
    }

    #[test]
    fn test_zero_opacity_culls_hidden_draws_blur_canvas_text_and_scrollbars() {
        use crate::image::{ObjectFit, SvgData};
        use crate::ui::widgets::{PixelBuffer, PixelPainter, pixel_canvas};
        use std::sync::atomic::{AtomicUsize, Ordering};

        #[derive(Clone)]
        struct CountingPainter(Arc<AtomicUsize>);
        impl PixelPainter for CountingPainter {
            fn paint(&mut self, buf: &mut PixelBuffer) {
                self.0.fetch_add(1, Ordering::Relaxed);
                buf.fill(0xff78_b414);
                buf.request_frame();
            }
        }

        let Some((dev_c, q_c)) = test_gpu() else {
            return;
        };
        let Some((dev_u, q_u)) = test_gpu() else {
            return;
        };
        let mut pipe_cached = OffscreenReferencePipe::new(dev_c, q_c, 400, 400, false);
        let mut pipe_uncached = OffscreenReferencePipe::new(dev_u, q_u, 400, 400, true);

        let heart_svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="14" height="14"><circle cx="7" cy="7" r="5" fill="currentColor"/></svg>"#;

        let setup = |paints: Arc<AtomicUsize>| {
            let mut ctx = Context::new();
            let root = ctx.create_node();
            Style::new()
                .width(Size::px(400.0))
                .height(Size::px(400.0))
                .bg_color(Color::from_rgba8(245, 245, 248, 255))
                .apply_to_node(&mut ctx, root);
            ctx.root_attach(root);

            let visible_card = ctx.create_node();
            Style::new()
                .position(PositionStrategy::absolute().left(20.0).top(20.0))
                .width(Size::px(120.0))
                .height(Size::px(80.0))
                .bg_color(Color::from_rgba8(30, 80, 160, 255))
                .apply_to_node(&mut ctx, visible_card);
            root.append(&mut ctx, visible_card);

            let hidden_isle = ctx.create_node();
            Style::new()
                .position(PositionStrategy::absolute().left(160.0).top(20.0))
                .width(Size::px(200.0))
                .height(Size::px(260.0))
                .bg_color(Color::from_rgba8(220, 40, 40, 255))
                .overflow(crate::style::Overflow::Scroll)
                .apply_to_node(&mut ctx, hidden_isle);
            hidden_isle.set_scrollbar_style(
                &mut ctx,
                crate::ScrollbarStyle {
                    width: 8.0,
                    margin: 4.0,
                    thumb_color: Color::from_rgba8(100, 100, 110, 255),
                    track_color: Some(Color::from_rgba8(210, 210, 220, 255)),
                    visibility: crate::style::ScrollbarVisibility::Always,
                    ..Default::default()
                },
            );
            root.append(&mut ctx, hidden_isle);

            let blurred = ctx.create_node();
            Style::new()
                .position(PositionStrategy::absolute().left(10.0).top(10.0))
                .width(Size::px(150.0))
                .height(Size::px(40.0))
                .bg_color(Color::from_rgba8(50, 50, 60, 255))
                .blur(4.0)
                .apply_to_node(&mut ctx, blurred);
            hidden_isle.append(&mut ctx, blurred);

            let hidden_text = ctx.create_node();
            hidden_text.set_text(&mut ctx, "Hidden text");
            Style::new()
                .position(PositionStrategy::absolute().left(10.0).top(60.0))
                .width(Size::px(140.0))
                .height(Size::px(24.0))
                .apply_to_node(&mut ctx, hidden_text);
            hidden_isle.append(&mut ctx, hidden_text);

            let svg_node = ctx.create_node();
            Style::new()
                .position(PositionStrategy::absolute().left(10.0).top(95.0))
                .width(Size::px(20.0))
                .height(Size::px(20.0))
                .apply_to_node(&mut ctx, svg_node);
            ctx.svgs.borrow_mut().insert(
                svg_node,
                (
                    SvgData::from_str_with_color(heart_svg, Color::black).unwrap(),
                    ObjectFit::Contain,
                ),
            );
            hidden_isle.append(&mut ctx, svg_node);

            let canvas_view = pixel_canvas::<_, (), ()>(CountingPainter(paints)).style(
                Style::new()
                    .position(PositionStrategy::absolute().left(10.0).top(130.0))
                    .width(Size::px(60.0))
                    .height(Size::px(60.0)),
            );
            let canvas_el = canvas_view.build(&mut ctx);
            let canvas_node = canvas_view.get_node(&canvas_el);
            hidden_isle.append(&mut ctx, canvas_node);

            let tall = ctx.create_node();
            Style::new()
                .position(PositionStrategy::absolute().left(10.0).top(200.0))
                .width(Size::px(120.0))
                .height(Size::px(300.0))
                .bg_color(Color::from_rgba8(60, 140, 200, 255))
                .apply_to_node(&mut ctx, tall);
            hidden_isle.append(&mut ctx, tall);

            (ctx, hidden_isle, hidden_text)
        };

        let paints_c = Arc::new(AtomicUsize::new(0));
        let paints_u = Arc::new(AtomicUsize::new(0));
        let (mut ctx_c, isle_c, text_c) = setup(Arc::clone(&paints_c));
        let (mut ctx_u, isle_u, text_u) = setup(Arc::clone(&paints_u));

        // 1. Visible (opacity 1.0)
        let (px_c, _) = pipe_cached.render(&mut ctx_c);
        let (px_u, _) = pipe_uncached.render(&mut ctx_u);
        assert_eq!(px_c, px_u, "opacity 1.0 mismatch");

        // 2. Half opacity (scrollbar & children fade smoothly)
        for (isle, ctx) in [(isle_c, &mut ctx_c), (isle_u, &mut ctx_u)] {
            isle.update_effects(ctx, |e| e.opacity = 0.5);
        }
        let (px_c, _) = pipe_cached.render(&mut ctx_c);
        let (px_u, _) = pipe_uncached.render(&mut ctx_u);
        assert_eq!(px_c, px_u, "opacity 0.5 mismatch");

        // 3. Hidden (opacity 0.0)
        for (isle, ctx) in [(isle_c, &mut ctx_c), (isle_u, &mut ctx_u)] {
            isle.update_effects(ctx, |e| e.opacity = 0.0);
        }
        let (px_c, _) = pipe_cached.render(&mut ctx_c);
        let (px_u, _) = pipe_uncached.render(&mut ctx_u);
        assert_eq!(px_c, px_u, "opacity 0.0 mismatch");

        // Mutate hidden text and scroll while hidden -> 0 canvas paints, 0 text upload, 0% damage
        let paints_before = paints_c.load(Ordering::Relaxed);
        for (isle, txt, ctx) in [(isle_c, text_c, &mut ctx_c), (isle_u, text_u, &mut ctx_u)] {
            txt.set_text(ctx, "Mutated hidden");
            isle.update_constraints(ctx, |c| c.scroll.y = 80.0);
        }
        let (px_c, _) = pipe_cached.render(&mut ctx_c);
        let (px_u, _) = pipe_uncached.render(&mut ctx_u);
        assert_eq!(px_c, px_u, "hidden mutation mismatch");
        assert_eq!(paints_c.load(Ordering::Relaxed), paints_before);
        assert_eq!(pipe_cached.text_batch.last_uploaded_bytes, 0);
        assert_eq!(pipe_cached.last_damage_pct, 0.0);

        // 4. Restore visibility (opacity 1.0) -> reappears cleanly pixel-for-pixel
        for (isle, ctx) in [(isle_c, &mut ctx_c), (isle_u, &mut ctx_u)] {
            isle.update_effects(ctx, |e| e.opacity = 1.0);
        }
        let (px_c, _) = pipe_cached.render(&mut ctx_c);
        let (px_u, _) = pipe_uncached.render(&mut ctx_u);
        assert_eq!(px_c, px_u, "restored opacity 1.0 mismatch");
    }
}
