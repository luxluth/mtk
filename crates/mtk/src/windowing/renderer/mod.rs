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
mod tests;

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
mod content_blur_tests;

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
mod dirty_caching_tests;
