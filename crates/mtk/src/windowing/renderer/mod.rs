pub(crate) mod atlas;
pub(crate) mod blur;
mod blur_groups;
mod clip;
mod commands;
pub(crate) mod content_blur;
pub(crate) mod damage;
mod damage_pass;
mod execute;
pub(crate) mod pipelines;
pub(crate) mod quad_batch;
mod retained;
pub(crate) mod scene;
mod signature;
pub(crate) mod svg_cache;
pub(crate) mod text_batch;
mod textures;
mod visibility;

use self::atlas::Atlas;
use self::blur::BlurPipeline;
use self::blur_groups::evaluate_blur_group_caches;
use self::commands::{DrawBatch, prepare_debug_highlight, prepare_items};
use self::content_blur::{ContentBlur, Item};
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
use self::textures::{
    CanvasGpuResource, ImageGpuResource, ImageSharedTexture, SvgGpuResource, SvgSharedTexture,
};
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
use self::textures::{canvas_premultiplied_mode, sync_canvas_textures};
#[cfg(test)]
use crate::render::RenderCommandKind;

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

#[cfg(test)]
mod tests;

#[cfg(test)]
mod content_blur_tests;

#[cfg(test)]
mod dirty_caching_tests;
