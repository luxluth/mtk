pub(crate) mod atlas;
pub(crate) mod blur;
mod clip;
mod commands;
pub(crate) mod content_blur;
pub(crate) mod damage;
pub(crate) mod pipelines;
pub(crate) mod quad_batch;
pub(crate) mod scene;
pub(crate) mod svg_cache;
pub(crate) mod text_batch;
mod textures;
mod visibility;

use self::atlas::Atlas;
use self::blur::BlurPipeline;
use self::clip::{compute_scissor_rect, intersect_scissor, rounded_clip_radii};
use self::commands::{DrawBatch, prepare_commands, prepare_debug_highlight, prepare_items};
use self::content_blur::{BlurPlan, ContentBlur, Item};
use self::damage::{DamageDecision, DamageRect, DamageTracker};
use self::pipelines::{ImmediateData, Pipelines};
use self::quad_batch::{QuadBatch, QuadInstance, SolidPushConstants};
use self::scene::SceneTarget;
use self::svg_cache::SvgRasterPool;
use self::text_batch::{RenderTextData, TextBatch};
use self::textures::{
    CanvasGpuResource, ImageGpuResource, ImageSharedTexture, SvgGpuResource, SvgSharedTexture,
    canvas_premultiplied_mode,
};
use self::visibility::{
    compute_draw_opacity, compute_effective_opacity, focus_ring_visible, has_backdrop_blur,
    is_node_invisible,
};
use crate::effects::Filter;
use crate::render::RenderCommandKind;
use std::collections::HashMap;
use std::sync::Arc;
use winit::event_loop::OwnedDisplayHandle;
use winit::window::Window;

#[cfg(test)]
use self::clip::{css_corner_radii, transform_node_point};
#[cfg(test)]
use self::commands::prepare_command_slice;
#[cfg(test)]
use self::textures::sync_canvas_textures;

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

#[cfg(test)]
mod content_blur_tests;

#[cfg(test)]
mod dirty_caching_tests;
