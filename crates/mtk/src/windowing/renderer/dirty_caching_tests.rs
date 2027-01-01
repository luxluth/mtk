use super::*;
use crate::style::{Edges, PositionStrategy, Size, Style};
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
    let mut quad_batch = QuadBatch::new(&device, &pipelines.scene_data_layout);
    let mut content_blur = ContentBlur::new(&device, &pipelines.texture_bind_group_layout, format);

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
        let texts = HashMap::new();
        let textures = Textures::default();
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
            &textures,
            &text_batch.retained_ranges,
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
                    PhysicalSize::new(w, h),
                    &texts,
                    &textures,
                    ctx,
                    &mut quad_batch.scene_data,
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
            PhysicalSize::new(w, h),
            &texts,
            &textures,
            ctx,
            &mut quad_batch.scene_data,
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
            PhysicalSize::new(w, h),
            &pipelines,
            &text_batch.bind_group,
            &quad_batch,
            &textures,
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
                PhysicalSize::new(w, h),
                None,
                &pipelines,
                pipelines.no_backdrop(),
                &text_batch.bind_group,
                &quad_batch,
                &textures,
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
    glass: super::glass::Glass,
    /// How many backdrops the last frame had.
    last_layers: usize,
    textures: Textures,
    svg_rasters: super::svg_textures::SvgRasters,
    /// Whether SVGs made in the background take until the next frame.
    svgs_come_late: bool,
    late_svgs: Vec<super::svg_cache::SvgRasterResponse>,
    retained: RetainedScene,
    damage: DamageTracker,
    scratch_quads: Vec<QuadInstance>,
    last_uploaded_quads: Vec<QuadInstance>,
    scratch_layers: Layers,
    scratch_batches: Vec<Vec<DrawBatch>>,
    scratch_batch_bounds: Vec<Vec<[f32; 4]>>,
    /// Whether the last frame kept its boxes from the one before.
    last_patched: bool,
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
        let mut text_batch = TextBatch::new(
            &device,
            &pipelines.text_bind_group_layout,
            &atlas.view,
            &atlas.sampler,
        );
        // Not the time a test takes: the next frame.
        text_batch.zooms.settle_delay = std::time::Duration::ZERO;
        let mut svg_rasters = super::svg_textures::SvgRasters::new(no_cache);
        svg_rasters.zooms.settle_delay = std::time::Duration::ZERO;
        let quad_batch = QuadBatch::new(&device, &pipelines.scene_data_layout);
        let content_blur = ContentBlur::new(&device, &pipelines.texture_bind_group_layout, format);
        let scene = SceneTarget::new(
            &device,
            &pipelines.texture_bind_group_layout,
            &pipelines.texture_sampler,
            format,
            w,
            h,
        );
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
            glass: Default::default(),
            last_layers: 0,
            textures: Textures::default(),
            svg_rasters,
            svgs_come_late: false,
            late_svgs: Vec::new(),
            retained: RetainedScene::default(),
            damage: DamageTracker::default(),
            scratch_quads: Vec::new(),
            last_uploaded_quads: Vec::new(),
            scratch_layers: Layers::default(),
            last_patched: false,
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
        let gpu = super::svg_textures::Gpu {
            device: &self.device,
            queue: &self.queue,
            layout: &self.pipelines.texture_bind_group_layout,
            sampler: &self.pipelines.texture_sampler,
        };
        let (textures, rev) = (&mut self.textures, &mut self.next_rev);
        for late in self.late_svgs.drain(..) {
            self.svg_rasters.receive(late, &gpu, textures, rev);
        }
        self.svg_rasters.rasterized = 0;
        self.svg_rasters.sync(ctx, &gpu, textures, rev);
        self.svgs_uploaded += self.svg_rasters.rasterized;
        for request in std::mem::take(&mut self.svg_rasters.requests) {
            self.svgs_uploaded += 1;
            let response = request.rasterize();
            if self.svgs_come_late {
                self.late_svgs.push(response);
            } else {
                self.svg_rasters.receive(response, &gpu, textures, rev);
            }
        }
        dirty_res.extend(self.svg_rasters.changed.drain());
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
            .textures
            .canvases
            .iter()
            .map(|(&n, r)| (n, r.revision))
            .collect();
        let (canvases_painted, _) = sync_canvas_textures(
            &self.device,
            &self.queue,
            &self.pipelines.texture_bind_group_layout,
            &self.pipelines.texture_sampler,
            &mut self.textures.canvases,
            &mut self.next_rev,
            self.no_cache,
            true,
            ctx,
            &mut encoder,
        );
        let mut dirty_res = std::collections::HashSet::new();
        for (&n, r) in &self.textures.canvases {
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
        let group_rects;
        let mut layers = std::mem::take(&mut self.scratch_layers);

        let mut quads = std::mem::take(&mut self.scratch_quads);
        let mut batches = std::mem::take(&mut self.scratch_batches);
        let mut batch_bounds = std::mem::take(&mut self.scratch_batch_bounds);

        let mut dirty_nodes = dirty_res;
        collect_dirty_damage_nodes(ctx, &self.retained, &text_out, &cmds, &mut dirty_nodes);
        self.last_patched = false;
        if let Some(patch_res) = try_retain_and_patch_scene(
            &mut self.retained,
            ctx,
            &cmds,
            &text_out,
            &self.text_batch.retained_ranges,
            PhysicalSize::new(w, h),
            self.resource_topology_rev,
            self.no_cache,
            &self.textures,
            &mut quads,
            &mut batches,
            &mut self.quad_batch,
            &mut self.last_uploaded_quads,
            &self.queue,
        ) {
            self.last_patched = true;
            self.last_quad_uploaded_bytes = 0;
            blur_cached = patch_res.blur_cached;
            group_rects = collect_group_rects(self.retained.blur_plan.as_ref(), None);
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
            layers = Layers::of(ctx, &cmds, plan.as_ref(), top, PhysicalSize::new(w, h));

            quads.clear();
            if self.quad_batch.scene_data.begin_build() {
                self.glass.invalidate();
            }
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
                    &self.textures,
                    &self.text_batch.retained_ranges,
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
                            PhysicalSize::new(w, h),
                            &self.text_batch.retained_ranges,
                            &self.textures,
                            ctx,
                            &mut self.quad_batch.scene_data,
                            &mut quads,
                            &mut b,
                        );
                    }
                    group_batches.push(b);
                }
            }

            prepare_layers(
                top,
                &layers.list,
                &cmds,
                plan.as_ref(),
                &self.content_blur,
                PhysicalSize::new(w, h),
                &self.text_batch.retained_ranges,
                &self.textures,
                ctx,
                &mut self.quad_batch.scene_data,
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
                    PhysicalSize::new(w, h),
                    &self.pipelines,
                    &self.text_batch.bind_group,
                    &self.quad_batch,
                    &self.textures,
                    &mut self.content_blur,
                    None,
                );
            }
            group_rects = collect_group_rects(plan.as_ref(), Some(&self.content_blur));
            if !self.no_cache {
                self.retained.finish_build(
                    ctx,
                    layers.list.clone(),
                    plan,
                    PhysicalSize::new(w, h),
                    self.resource_topology_rev,
                );
            } else {
                self.retained.valid = false;
            }
        }
        compute_layer_bounds(
            &batches,
            &quads,
            &self.text_batch.scratch_instances,
            PhysicalSize::new(w, h),
            &mut batch_bounds,
        );
        let sources = super::glass::Sources {
            device: &self.device,
            pipelines: &self.pipelines,
            content_blur: &self.content_blur,
            text_bind_group: &self.text_batch.bind_group,
            text_instances: &self.text_batch.scratch_instances,
            atlas_generation: self.atlas.generation,
            quad_batch: &self.quad_batch,
            quads: &quads,
            textures: &self.textures,
            screen: PhysicalSize::new(w, h),
            no_cache: self.no_cache,
        };
        let drawn = draw_page(
            &mut encoder,
            &sources,
            &layers.page(&batches, &batch_bounds),
            &Changed {
                context: ctx,
                cmds: &cmds,
                cmd_layers: &layers.of_commands,
                dirty_nodes: &dirty_nodes,
                group_rects: &group_rects,
                kept: self.last_patched,
            },
            &mut self.glass,
            &mut self.scene,
            &mut self.damage,
            &view,
            None,
        );
        let backdrop_cached = drawn.backdrops_kept;
        self.last_layers = layers.list.len();
        self.last_damage_pct = drawn.damage_pct;
        self.last_batches = batches.iter().map(Vec::len).sum();
        drop(cmds);

        self.scratch_layers = layers;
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
            .backdrop_blur(28.0)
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
            SvgData::from_str_with_color(heart_svg, Color::from_rgba8(240, 90, 120, 255)).unwrap();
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
            SvgData::from_str_with_color(heart_svg, Color::from_rgba8(80, 220, 140, 255)).unwrap();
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
            SvgData::from_str_with_color(heart_svg, Color::from_rgba8(220, 220, 230, 255)).unwrap();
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

/// The debugger's highlight shows over any node, also one that draws nothing
/// itself, and leaves nothing behind. So does a wide focus ring.
#[test]
fn test_highlight_and_focus_ring_show_and_go() {
    let (Some((dev_c, q_c)), Some((dev_u, q_u))) = (test_gpu(), test_gpu()) else {
        return;
    };
    let (w, h) = (240u32, 180u32);
    let mut cached = OffscreenReferencePipe::new(dev_c, q_c, w, h, false);
    let mut uncached = OffscreenReferencePipe::new(dev_u, q_u, w, h, true);

    let scene = || {
        let mut ctx = Context::new();
        let root = ctx.create_node();
        Style::new()
            .width(Size::px(w as f32))
            .height(Size::px(h as f32))
            .bg_color(Color::from_rgba8(255, 255, 255, 255))
            .apply_to_node(&mut ctx, root);
        let container = ctx.create_node();
        Style::new()
            .position(PositionStrategy::absolute().left(30.0).top(30.0))
            .width(Size::px(80.0))
            .height(Size::px(60.0))
            .apply_to_node(&mut ctx, container);
        root.append(&mut ctx, container);
        let child = ctx.create_node();
        Style::new()
            .position(PositionStrategy::absolute().left(20.0).top(20.0))
            .width(Size::px(30.0))
            .height(Size::px(20.0))
            .bg_color(Color::from_rgba8(200, 60, 60, 255))
            .focus_ring(8.0, Color::from_rgba8(0, 0, 0, 255))
            .apply_to_node(&mut ctx, child);
        container.append(&mut ctx, child);
        ctx.root_attach(root);
        (ctx, container, child)
    };
    let (mut a, mut b) = (scene(), scene());
    // The first frames warm the retained scene.
    let mut plain = Vec::new();
    for _ in 0..3 {
        plain = cached.render(&mut a.0).0;
        uncached.render(&mut b.0);
    }

    // Highlighted (the container, the child), then focused (the child).
    let steps = [
        (true, false, false),
        (false, true, false),
        (false, false, false),
        (false, false, true),
        (false, false, false),
    ];
    for (i, (on_container, on_child, focus)) in steps.into_iter().enumerate() {
        for (ctx, container, child) in [&mut a, &mut b] {
            ctx.highlight_node = on_container
                .then_some(*container)
                .or(on_child.then_some(*child));
            ctx.focused_node = focus.then_some(*child);
        }
        let px_c = cached.render(&mut a.0).0;
        let px_u = uncached.render(&mut b.0).0;
        assert!(px_c == px_u, "stale pixels at step {i}");
        let shows = on_container || on_child || focus;
        assert_eq!(px_c != plain, shows, "step {i}");
    }
}

/// The highlight shows each part of the box in its own color.
#[test]
fn test_highlight_tells_the_parts_of_the_box_apart() {
    let Some((device, queue)) = test_gpu() else {
        return;
    };
    let (w, h) = (200u32, 160u32);
    let mut pipe = OffscreenReferencePipe::new(device, queue, w, h, true);
    let mut ctx = Context::new();
    let root = ctx.create_node();
    Style::new()
        .width(Size::px(w as f32))
        .height(Size::px(h as f32))
        .bg_color(Color::from_rgba8(255, 255, 255, 255))
        .apply_to_node(&mut ctx, root);
    let node = ctx.create_node();
    // Other widths on each side, so that none can pass for another.
    let edges = |top, right, bottom, left| Edges {
        top,
        right,
        bottom,
        left,
    };
    Style::new()
        .width(Size::px(120.0))
        .height(Size::px(90.0))
        .margin(edges(10.0, 14.0, 18.0, 22.0))
        .border(6.0, Color::transparent)
        .padding(edges(12.0, 16.0, 20.0, 24.0))
        .apply_to_node(&mut ctx, node);
    root.append(&mut ctx, node);
    ctx.root_attach(root);
    ctx.highlight_node = Some(node);
    let pixels = pipe.render(&mut ctx).0;
    let at = |x: f32, y: f32| pixels[(y as u32 * w + x as u32) as usize];

    let c = node.get_computed(&ctx).unwrap();
    let (cx, cy) = (c.x + c.w / 2.0, c.y + c.h / 2.0);
    let (m, b, p) = (c.margin, c.border, c.padding);
    assert!(m.left > 0.0 && b.left > 0.0 && p.left > 0.0);
    // The color in the middle of each side of a frame `out` inside the box.
    let ring = |out: Edges, e: Edges| {
        [
            at(cx, c.y + out.top + e.top / 2.0),
            at(cx, c.y + c.h - out.bottom - e.bottom / 2.0),
            at(c.x + out.left + e.left / 2.0, cy),
            at(c.x + c.w - out.right - e.right / 2.0, cy),
        ]
    };
    let add = |a: Edges, b: Edges, sign: f32| Edges {
        top: a.top + b.top * sign,
        right: a.right + b.right * sign,
        bottom: a.bottom + b.bottom * sign,
        left: a.left + b.left * sign,
    };
    let none = Edges::all(0.0);
    let parts = [
        ring(add(none, m, -1.0), m),
        ring(none, b),
        ring(b, p),
        [at(cx, cy); 4],
    ];
    for part in &parts {
        assert!(part.iter().all(|pixel| *pixel == part[0]), "{parts:?}");
    }
    let white = [255; 4];
    let mut colors: Vec<_> = parts.iter().map(|part| part[0]).chain([white]).collect();
    colors.sort();
    colors.dedup();
    assert_eq!(colors.len(), 5, "{parts:?}");
}

/// The pixels of a `w`×`h` page with a `background` over all of it.
fn background_pixels(background: crate::Background, w: u32, h: u32) -> Option<Vec<[u8; 4]>> {
    let (device, queue) = test_gpu()?;
    let mut ctx = Context::new();
    let root = ctx.create_node();
    Style::new()
        .width(Size::px(w as f32))
        .height(Size::px(h as f32))
        .bg_gradient(background)
        .apply_to_node(&mut ctx, root);
    ctx.root_attach(root);
    let mut pipe = OffscreenReferencePipe::new(device, queue, w, h, true);
    Some(pipe.render(&mut ctx).0)
}

/// A linear gradient's angle is one on the screen, whatever the box's shape:
/// at 45°, going right or up by as much gives the same color.
#[test]
fn test_gradient_angle_holds_on_a_wide_box() {
    let (w, h) = (200u32, 60u32);
    let gradient = crate::LinearGradient::angled(45.0, Color::black, Color::white);
    let Some(pixels) = background_pixels(gradient.clone().into(), w, h) else {
        return;
    };
    let at = |x: u32, y: u32| pixels[(y * w + x) as usize][0] as i32;
    for d in [5, 12, 20] {
        let (right, up) = (at(100 + d, 30), at(100, 30 - d));
        assert!((right - up).abs() <= 2, "{d}: {right} vs {up}");
    }
    // CSS: the ends are the corners the angle points from and to.
    assert!(at(2, h - 3) <= 5 && at(w - 3, 2) >= 250);
}

/// Every stop of a gradient shows, whatever their number.
#[test]
fn test_gradient_shows_all_its_stops() {
    let colors: Vec<Color> = (0..12u32)
        .map(|i| {
            Color::from_rgb8(
                if i % 2 == 0 { 255 } else { 0 },
                (i * 20) as u8,
                if i % 3 == 0 { 255 } else { 40 },
            )
        })
        .collect();
    let stops = colors
        .iter()
        .enumerate()
        .map(|(i, c)| crate::ColorStop::new(i as f32 / 11.0, *c));
    let (w, h) = (331u32, 20u32);
    let gradient = crate::LinearGradient::new(90.0, stops);
    let Some(pixels) = background_pixels(gradient.into(), w, h) else {
        return;
    };
    for (i, c) in colors.iter().enumerate().take(11).skip(1) {
        let got = pixels[(10 * w + i as u32 * 30) as usize];
        let want = [c.r, c.g, c.b].map(|v| (v * 255.0) as i32);
        for k in 0..3 {
            assert!(
                (got[k] as i32 - want[k]).abs() <= 6,
                "stop {i}: {got:?} vs {want:?}"
            );
        }
    }
}

/// An animated gradient leaves stops behind until they are thrown away, which
/// moves those of every other box: the cached scene still matches a new one,
/// under frosted glass too.
#[test]
fn test_animated_gradients_match_uncached_when_old_stops_go() {
    let (w, h) = (120u32, 80u32);
    let stripes = |shift: usize| {
        let stops = (0..300).map(|i| {
            let v = ((i * 7 + shift * 13) % 256) as u8;
            crate::ColorStop::new(i as f32 / 299.0, Color::from_rgb8(v, 255 - v, 90))
        });
        crate::LinearGradient::new(120.0, stops)
    };
    for glass in [false, true] {
        let (Some((d1, q1)), Some((d2, q2))) = (test_gpu(), test_gpu()) else {
            return;
        };
        let mut cached = OffscreenReferencePipe::new(d1, q1, w, h, false);
        let mut uncached = OffscreenReferencePipe::new(d2, q2, w, h, true);
        let mut ctx = Context::new();
        let root = ctx.create_node();
        Style::new()
            .width(Size::px(w as f32))
            .height(Size::px(h as f32))
            .bg_color(Color::white)
            .apply_to_node(&mut ctx, root);
        ctx.root_attach(root);
        let mut boxed = |x: f32, style: Style| {
            let n = ctx.create_node();
            style
                .position(PositionStrategy::absolute().left(x).top(10.0))
                .width(Size::px(30.0))
                .height(Size::px(50.0))
                .apply_to_node(&mut ctx, n);
            root.append(&mut ctx, n);
            n
        };
        let moving = boxed(5.0, Style::new().bg_gradient(stripes(0)));
        boxed(
            40.0,
            Style::new().bg_gradient(crate::LinearGradient::angled(30.0, Color::red, Color::blue)),
        );
        let pane = boxed(75.0, Style::new().bg_color(Color::from_rgba8(9, 9, 9, 60)));
        if glass {
            pane.update_effects(&mut ctx, |e| {
                e.filters.push(crate::effects::Filter::classic_blur())
            });
        }
        let mut thrown_away = false;
        for frame in 1..40 {
            moving.update_effects(&mut ctx, |e| e.background = stripes(frame).into());
            let before = cached.quad_batch.scene_data.len();
            // Both draw the same change: rendering clears what is dirty.
            let (effects, texts) = (ctx.dirty_effects.clone(), ctx.dirty_text.clone());
            let a = cached.render(&mut ctx).0;
            thrown_away |= cached.quad_batch.scene_data.len() < before;
            ctx.dirty_effects = effects;
            ctx.dirty_text = texts;
            let b = uncached.render(&mut ctx).0;
            assert!(a == b, "glass {glass}, frame {frame}");
        }
        assert!(thrown_away);
    }
}

/// A fade to `transparent`, which is a transparent black, keeps its color all
/// the way, as in CSS: white over white shows nothing of it.
#[test]
fn test_gradient_fades_to_transparent_without_darkening() {
    let (w, h) = (100u32, 10u32);
    let gradient = crate::LinearGradient::horizontal(Color::white, Color::transparent);
    for t in [0.25, 0.5, 0.75] {
        let c = gradient.sample_at(t);
        assert!(c.r > 0.999 && (c.a - (1.0 - t)).abs() < 0.001, "{t}: {c:?}");
    }
    let Some(pixels) = background_pixels(gradient.into(), w, h) else {
        return;
    };
    // The target holds premultiplied colors: white has them all equal.
    for x in [25, 50, 75] {
        let [r, g, b, a] = pixels[(5 * w + x) as usize];
        assert!(r.abs_diff(a) <= 2 && g == r && b == r, "{x}: {r} {a}");
    }
}

/// A `w`×`h` white page, and a function to put absolute boxes in it.
fn white_page(ctx: &mut Context, w: u32, h: u32) -> Node {
    let root = ctx.create_node();
    Style::new()
        .width(Size::px(w as f32))
        .height(Size::px(h as f32))
        .bg_color(Color::white)
        .apply_to_node(ctx, root);
    ctx.root_attach(root);
    root
}

/// A box at (x, y, w, h) of its parent.
fn put_box(ctx: &mut Context, parent: Node, [x, y, w, h]: [f32; 4], style: Style) -> Node {
    let n = ctx.create_node();
    style
        .position(PositionStrategy::absolute().left(x).top(y))
        .width(Size::px(w))
        .height(Size::px(h))
        .apply_to_node(ctx, n);
    parent.append(ctx, n);
    n
}

/// A faded node fades as one picture: what its content hides stays hidden.
#[test]
fn test_fading_a_node_does_not_show_through_its_content() {
    let Some((device, queue)) = test_gpu() else {
        return;
    };
    let (w, h) = (100u32, 60u32);
    let mut ctx = Context::new();
    let root = white_page(&mut ctx, w, h);
    let card = put_box(
        &mut ctx,
        root,
        [10.0, 10.0, 60.0, 40.0],
        Style::new()
            .bg_color(Color::from_rgb8(255, 0, 0))
            .opacity(0.5),
    );
    put_box(
        &mut ctx,
        card,
        [10.0, 10.0, 40.0, 20.0],
        Style::new().bg_color(Color::from_rgb8(0, 0, 255)),
    );
    let mut pipe = OffscreenReferencePipe::new(device, queue, w, h, true);
    let pixels = pipe.render(&mut ctx).0;
    let near = |x: u32, y: u32, want: [i32; 3]| {
        let got = pixels[(y * w + x) as usize];
        assert!(
            (0..3).all(|k| (got[k] as i32 - want[k]).abs() <= 2),
            "({x}, {y}): {got:?} vs {want:?}"
        );
    };
    near(40, 30, [128, 128, 255]);
    near(14, 14, [255, 128, 128]);
    near(90, 30, [255, 255, 255]);
}

/// Fades drawn as one picture keep it from frame to frame: it matches a new
/// one whatever changes in it, around it, or in what makes it a group.
#[test]
fn test_faded_groups_match_uncached_across_mutations() {
    let (Some((d1, q1)), Some((d2, q2))) = (test_gpu(), test_gpu()) else {
        return;
    };
    let (w, h) = (240u32, 160u32);
    let mut cached = OffscreenReferencePipe::new(d1, q1, w, h, false);
    let mut uncached = OffscreenReferencePipe::new(d2, q2, w, h, true);
    let mut ctx = Context::new();
    let root = white_page(&mut ctx, w, h);
    let fill = |r, g, b| Style::new().bg_color(Color::from_rgb8(r, g, b));

    // A list that clips its rows, with round corners.
    let list = put_box(
        &mut ctx,
        root,
        [10.0, 10.0, 120.0, 100.0],
        fill(230, 230, 240)
            .overflow(crate::style::Overflow::Hidden)
            .corner_radius(12.0),
    );
    let row = put_box(
        &mut ctx,
        list,
        [-10.0, 60.0, 100.0, 60.0],
        fill(200, 60, 40),
    );
    let label = ctx.create_node();
    label.set_text(&mut ctx, "Faded");
    row.append(&mut ctx, label);
    let badge = put_box(&mut ctx, row, [70.0, 10.0, 50.0, 20.0], fill(20, 90, 220));
    // One that is no group: its boxes stand apart.
    let pair = put_box(&mut ctx, root, [140.0, 10.0, 90.0, 40.0], Style::new());
    put_box(&mut ctx, pair, [0.0, 0.0, 30.0, 30.0], fill(0, 160, 90));
    let apart = put_box(&mut ctx, pair, [40.0, 0.0, 30.0, 30.0], fill(160, 0, 90));
    let other = put_box(&mut ctx, root, [150.0, 80.0, 40.0, 40.0], fill(90, 90, 90));

    type Step = (&'static str, Box<dyn Fn(&mut Context)>);
    let opacity = |n: Node, o: f32| -> Box<dyn Fn(&mut Context)> {
        Box::new(move |c| n.update_effects(c, |e| e.opacity = o))
    };
    let moved = |n: Node, x: f32, y: f32| -> Box<dyn Fn(&mut Context)> {
        Box::new(move |c| {
            n.update_effects(c, |e| {
                e.transform.translate = [crate::Length::Px(x), crate::Length::Px(y)]
            })
        })
    };
    let steps: Vec<Step> = vec![
        ("at rest", Box::new(|_| {})),
        ("fade starts", opacity(row, 0.8)),
        ("fade goes on", opacity(row, 0.5)),
        ("nothing", Box::new(|_| {})),
        ("moves whole pixels", moved(row, 3.0, -20.0)),
        ("moves part of one", moved(row, 3.4, -20.3)),
        ("text", Box::new(move |c| label.set_text(c, "Changed"))),
        (
            "other box",
            Box::new(move |c| other.update_effects(c, |e| e.background = Color::red.into())),
        ),
        (
            "inside",
            Box::new(move |c| badge.update_effects(c, |e| e.background = Color::green.into())),
        ),
        ("fade inside", opacity(badge, 0.4)),
        ("list fades", opacity(list, 0.6)),
        ("list is back", opacity(list, 1.0)),
        ("pair fades", opacity(pair, 0.5)),
        ("pair overlaps", moved(apart, -20.0, 5.0)),
        ("pair apart", moved(apart, 0.0, 5.0)),
        (
            "row scaled",
            Box::new(move |c| row.update_effects(c, |e| e.transform.scale = [0.9, 0.9])),
        ),
        (
            "row blurred",
            Box::new(move |c| row.update_effects(c, |e| e.blur = 3.0)),
        ),
        (
            "row sharp",
            Box::new(move |c| row.update_effects(c, |e| e.blur = 0.0)),
        ),
        ("row gone", opacity(row, 0.0)),
        ("row back", opacity(row, 1.0)),
        ("scale factor", Box::new(|c| c.scale_factor = 1.25)),
        ("fades at it", opacity(row, 0.3)),
        ("scale factor back", Box::new(|c| c.scale_factor = 1.0)),
        ("pair out of the window", moved(pair, 60.0, 0.0)),
        ("pair out, overlapping", moved(apart, -20.0, 5.0)),
        ("pair comes in", moved(pair, 30.0, 0.0)),
        ("pair is in", moved(pair, 0.0, 0.0)),
        ("pair leaves above", moved(pair, 0.0, -25.0)),
    ];
    for (name, change) in &steps {
        change(&mut ctx);
        let (effects, texts) = (ctx.dirty_effects.clone(), ctx.dirty_text.clone());
        let a = cached.render(&mut ctx).0;
        ctx.dirty_effects = effects;
        ctx.dirty_text = texts;
        let b = uncached.render(&mut ctx).0;
        let worst = a
            .iter()
            .zip(&b)
            .flat_map(|(a, b)| (0..4).map(|k| a[k].abs_diff(b[k])))
            .max();
        assert!(worst <= Some(1), "{name}: {worst:?}");
    }

    // An opacity alone draws nothing again but the picture.
    ctx.scale_factor = 1.0;
    cached.render(&mut ctx);
    row.update_effects(&mut ctx, |e| e.opacity = 0.7);
    let (_, (_, redrawn, reused, _)) = cached.render(&mut ctx);
    assert!(redrawn == 0 && reused > 0, "{redrawn} drawn, {reused} kept");
}

fn label(ctx: &mut Context, parent: Node, at: [f32; 2], px: f32, text: &str) -> Node {
    let n = ctx.create_node();
    n.set_text(ctx, text);
    Style::new()
        .position(
            crate::style::PositionStrategy::absolute()
                .left(at[0])
                .top(at[1]),
        )
        .font_size(px)
        .apply_to_node(ctx, n);
    parent.append(ctx, n);
    n
}

fn scale_from_corner(ctx: &mut Context, node: Node, scale: f32) {
    node.update_effects(ctx, |e| {
        e.transform.scale = [scale, scale];
        e.transform.origin = [crate::Length::Px(0.0), crate::Length::Px(0.0)];
    });
}

/// Scaled text is as sharp as text of that size.
#[test]
fn test_scaled_text_is_drawn_as_text_of_that_size() {
    let (Some((d1, q1)), Some((d2, q2))) = (test_gpu(), test_gpu()) else {
        return;
    };
    let (w, h) = (200u32, 80u32);
    let draw = |pipe: &mut OffscreenReferencePipe, px: f32, scale: f32| {
        let mut ctx = Context::new();
        let root = white_page(&mut ctx, w, h);
        let text = label(&mut ctx, root, [10.0, 10.0], px, "HIE");
        scale_from_corner(&mut ctx, text, scale);
        pipe.render(&mut ctx).0
    };
    let scaled = draw(
        &mut OffscreenReferencePipe::new(d1, q1, w, h, false),
        16.0,
        2.0,
    );
    let native = draw(
        &mut OffscreenReferencePipe::new(d2, q2, w, h, false),
        32.0,
        1.0,
    );
    // Lines may be laid out a pixel apart: compare how sharp they are.
    let sharpness = |px: &[[u8; 4]]| -> u32 {
        px.windows(2)
            .map(|p| p[0][0].abs_diff(p[1][0]) as u32)
            .sum()
    };
    let (a, b) = (sharpness(&scaled) as f32, sharpness(&native) as f32);
    assert!(b > 0.0 && (a / b - 1.0).abs() < 0.02, "{a} vs {b}");
}

/// Text gets sharp once its scale settles, though nothing else changes then:
/// on the page, in a faded group, and in a blurred one.
#[test]
fn test_text_is_sharp_once_its_scale_settles() {
    let (Some((d1, q1)), Some((d2, q2))) = (test_gpu(), test_gpu()) else {
        return;
    };
    let (w, h) = (300u32, 300u32);
    let mut ctx = Context::new();
    let root = white_page(&mut ctx, w, h);
    let mut cards = Vec::new();
    for (i, style) in [
        Style::new(),
        Style::new().opacity(0.6),
        Style::new().blur(1.0),
    ]
    .into_iter()
    .enumerate()
    {
        let card = put_box(
            &mut ctx,
            root,
            [10.0, 10.0 + 70.0 * i as f32, 80.0, 30.0],
            style.bg_color(Color::from_rgb8(230, 220, 200)),
        );
        cards.push(label(&mut ctx, card, [2.0, 2.0], 14.0, "Settles"));
    }
    let mut cached = OffscreenReferencePipe::new(d1, q1, w, h, false);
    let compare = |ctx: &mut Context, cached: &mut OffscreenReferencePipe, name: &str| {
        let got = cached.render(ctx).0;
        // One that never drew the text at another size.
        let mut fresh = OffscreenReferencePipe::new(d2.clone(), q2.clone(), w, h, true);
        let want = fresh.render(ctx).0;
        let worst = got
            .iter()
            .zip(&want)
            .flat_map(|(a, b)| (0..4).map(|k| a[k].abs_diff(b[k])))
            .max();
        (worst.unwrap(), name.to_owned())
    };
    let settle = |ctx: &mut Context, cached: &mut OffscreenReferencePipe, name: &str| {
        ctx.dirty_effects.clear();
        ctx.dirty_text.clear();
        let (worst, name) = compare(ctx, cached, name);
        assert!(worst <= 1, "{name}: {worst}");
        assert_eq!(cached.text_batch.zooms.settle_at(), None, "{name}");
    };
    cached.render(&mut ctx);
    for scale in [1.3, 1.31, 0.7, 2.2, 1.0] {
        for &text in &cards {
            scale_from_corner(&mut ctx, text, scale);
        }
        cached.render(&mut ctx);
        settle(&mut ctx, &mut cached, &format!("scale {scale}"));
    }
    // Only one of them: the rest of the window is not drawn again.
    for &text in &cards {
        scale_from_corner(&mut ctx, text, 1.7);
        cached.render(&mut ctx);
        settle(&mut ctx, &mut cached, "alone");
    }
    assert!(cached.last_damage_pct < 50.0, "{}", cached.last_damage_pct);
}

fn star() -> crate::image::SvgData {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20"><path d="M10 1 L12.5 7.5 L19 8 L14 12.5 L15.5 19 L10 15.5 L4.5 19 L6 12.5 L1 8 L7.5 7.5 Z" fill="#205080"/></svg>"##;
    crate::image::SvgData::from_str(svg).unwrap()
}

fn icon(
    ctx: &mut Context,
    parent: Node,
    rect: [f32; 4],
    svg: &crate::image::SvgData,
    fit: crate::image::ObjectFit,
) -> Node {
    let node = put_box(ctx, parent, rect, Style::new());
    ctx.svgs.borrow_mut().insert(node, (svg.clone(), fit));
    node
}

fn largest_difference(a: &[[u8; 4]], b: &[[u8; 4]]) -> u8 {
    let pixels = a.iter().zip(b);
    pixels
        .flat_map(|(a, b)| (0..4).map(|k| a[k].abs_diff(b[k])))
        .max()
        .unwrap()
}

/// A scaled SVG looks like one laid out at that size.
#[test]
fn test_scaled_svg_is_drawn_as_one_of_that_size() {
    let Some((device, queue)) = test_gpu() else {
        return;
    };
    let (w, h) = (100u32, 80u32);
    let svg = star();
    let draw = |side: f32, scale: f32| {
        let mut pipe = OffscreenReferencePipe::new(device.clone(), queue.clone(), w, h, false);
        let mut ctx = Context::new();
        let root = white_page(&mut ctx, w, h);
        let fit = crate::image::ObjectFit::Contain;
        let node = icon(&mut ctx, root, [10.3, 10.0, side, side], &svg, fit);
        scale_from_corner(&mut ctx, node, scale);
        pipe.render(&mut ctx);
        pipe.render(&mut ctx).0
    };
    for (side, scale) in [(20.0, 3.0), (16.0, 1.5), (40.0, 0.25)] {
        let worst = largest_difference(&draw(side, scale), &draw(side * scale, 1.0));
        assert!(worst <= 2, "{side} x {scale}: {worst}");
    }
}

/// SVGs get sharp once their scale settles and their new texture arrives,
/// wherever they are, whatever their fit.
#[test]
fn test_svgs_are_sharp_once_their_scale_settles() {
    use crate::image::ObjectFit;
    let Some((device, queue)) = test_gpu() else {
        return;
    };
    let (w, h) = (300u32, 300u32);
    let mut ctx = Context::new();
    let root = white_page(&mut ctx, w, h);
    let svg = star();
    let mut icons = Vec::new();
    for (i, style) in [
        Style::new(),
        Style::new().opacity(0.6),
        Style::new().blur(1.0),
    ]
    .into_iter()
    .enumerate()
    {
        let card = put_box(
            &mut ctx,
            root,
            [10.0, 10.0 + 90.0 * i as f32, 120.0, 40.0],
            style.bg_color(Color::from_rgb8(230, 220, 200)),
        );
        for (k, fit) in [ObjectFit::Contain, ObjectFit::None, ObjectFit::ScaleDown]
            .into_iter()
            .enumerate()
        {
            let at = [2.0 + 38.0 * k as f32, 2.0, 30.0, 26.0];
            icons.push(icon(&mut ctx, card, at, &svg, fit));
        }
    }
    let mut cached = OffscreenReferencePipe::new(device.clone(), queue.clone(), w, h, false);
    cached.svgs_come_late = true;
    cached.render(&mut ctx);
    let mut rasters = cached.svgs_uploaded;
    for scale in [1.3, 1.301, 0.4, 2.2, 1.0] {
        for step in [0.98, 0.99, 1.0] {
            for &node in &icons {
                scale_from_corner(&mut ctx, node, scale * step);
            }
            // Frames of an animation, faster than a scale settles.
            cached.svg_rasters.zooms.settle_delay = std::time::Duration::from_secs(3600);
            cached.render(&mut ctx);
            assert_eq!(cached.svgs_uploaded, rasters, "{scale}: while it changes");
        }
        cached.svg_rasters.zooms.settle_delay = std::time::Duration::ZERO;
        cached.render(&mut ctx);
        let got = cached.render(&mut ctx).0;
        // The nine show three pictures. Their own size was kept, and 1.301 is
        // as many pixels as 1.3.
        rasters += if [1.0, 1.301].contains(&scale) { 0 } else { 3 };
        assert_eq!(cached.svgs_uploaded, rasters, "{scale}");
        assert_eq!(cached.svg_rasters.zooms.settle_at(), None, "{scale}");

        let mut fresh = OffscreenReferencePipe::new(device.clone(), queue.clone(), w, h, true);
        fresh.render(&mut ctx);
        let want = fresh.render(&mut ctx).0;
        let worst = largest_difference(&got, &want);
        assert!(worst <= 1, "{scale}: {worst}");
    }
}

/// A texture that arrives after its SVG went back to another size is dropped.
#[test]
fn test_a_late_svg_does_not_replace_a_newer_one() {
    let Some((device, queue)) = test_gpu() else {
        return;
    };
    let mut ctx = Context::new();
    let root = white_page(&mut ctx, 100, 100);
    let fit = crate::image::ObjectFit::Contain;
    let node = icon(&mut ctx, root, [10.0, 10.0, 20.0, 20.0], &star(), fit);
    let mut pipe = OffscreenReferencePipe::new(device, queue, 100, 100, false);
    pipe.svgs_come_late = true;
    let before = pipe.render(&mut ctx).0;
    scale_from_corner(&mut ctx, node, 2.0);
    pipe.render(&mut ctx);
    pipe.render(&mut ctx);
    assert_eq!(pipe.late_svgs.len(), 1);
    // Back before it arrives.
    let late = std::mem::take(&mut pipe.late_svgs);
    scale_from_corner(&mut ctx, node, 1.0);
    pipe.render(&mut ctx);
    pipe.late_svgs = late;
    assert_eq!(largest_difference(&pipe.render(&mut ctx).0, &before), 0);
    assert_eq!(pipe.textures.svgs[&node].raster.size, [20, 20]);
}

/// Whether the point (`x`, `y`) of the screen is in the rounded box `node`
/// clips to, by more than `by` pixels (or out of it, when negative).
fn in_clip(ctx: &Context, node: Node, x: f32, y: f32, radius: f32, by: f32) -> bool {
    let c = node.get_computed(ctx).unwrap();
    let world = ctx.layout.world_transform(node.0);
    let (x, y) = world.inverse().unwrap().apply(x, y);
    let (hw, hh) = (c.w * 0.5, c.h * 0.5);
    let dx = (x - c.x - hw).abs() - hw + radius;
    let dy = (y - c.y - hh).abs() - hh + radius;
    let d = dx.max(dy).min(0.0) + dx.max(0.0).hypot(dy.max(0.0)) - radius;
    d < -by
}

/// Whatever a turned clip holds stops at its edges and its round corners:
/// boxes, text, SVGs and groups, through several clips.
#[test]
fn test_turned_clips_cut_what_they_hold() {
    let Some((device, queue)) = test_gpu() else {
        return;
    };
    let (w, h) = (160u32, 160u32);
    let spin = |c: &mut Context, n: Node, degrees: f32, skew: f32, scale: f32| {
        n.update_effects(c, |e| {
            e.transform.rotate = degrees;
            e.transform.skew = [skew, 0.0];
            e.transform.scale = [scale, scale];
        })
    };
    for (degrees, skew, scale) in [
        (0.0, 0.0, 1.0),
        (30.0, 0.0, 1.0),
        (45.0, 0.0, 1.3),
        (-20.0, 25.0, 1.0),
    ] {
        for held in ["box", "text", "svg", "faded", "blurred"] {
            let mut ctx = Context::new();
            let root = white_page(&mut ctx, w, h);
            let clip = |radius: f32| {
                Style::new()
                    .overflow(crate::style::Overflow::Hidden)
                    .corner_radius(radius)
            };
            let outer = put_box(&mut ctx, root, [40.0, 40.0, 80.0, 80.0], clip(20.0));
            spin(&mut ctx, outer, degrees, skew, scale);
            let inner = put_box(&mut ctx, outer, [20.0, -10.0, 80.0, 80.0], clip(12.0));
            spin(&mut ctx, inner, 15.0, 0.0, 1.0);
            // Far past both on every side.
            let all = [-60.0, -60.0, 220.0, 220.0];
            let dark = Style::new().bg_color(Color::from_rgb8(20, 20, 90));
            match held {
                "text" => {
                    label(&mut ctx, inner, [-60.0, -160.0], 300.0, "\u{2588}\u{2588}");
                }
                "svg" => {
                    let svg = crate::image::SvgData::from_str(
                        r##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect width="10" height="10" fill="#14145a"/></svg>"##,
                    )
                    .unwrap();
                    icon(&mut ctx, inner, all, &svg, crate::image::ObjectFit::Fill);
                }
                "faded" => {
                    let group = put_box(&mut ctx, inner, all, dark.opacity(0.9));
                    put_box(
                        &mut ctx,
                        group,
                        [10.0, 10.0, 200.0, 200.0],
                        Style::new().bg_color(Color::from_rgb8(90, 20, 20)),
                    );
                }
                "blurred" => {
                    put_box(&mut ctx, inner, all, dark.blur(2.0));
                }
                _ => {
                    put_box(&mut ctx, inner, all, dark);
                }
            }
            let mut pipe = OffscreenReferencePipe::new(device.clone(), queue.clone(), w, h, false);
            let px = pipe.render(&mut ctx).0;
            let (mut shown, mut soft) = (0, 0);
            // The page itself is soft at the window's edge.
            for y in 3..h - 3 {
                for x in 3..w - 3 {
                    let at = (x as f32 + 0.5, y as f32 + 0.5);
                    let within = |by: f32| {
                        in_clip(&ctx, outer, at.0, at.1, 20.0, by)
                            && in_clip(&ctx, inner, at.0, at.1, 12.0, by)
                    };
                    let p = px[(y * w + x) as usize];
                    let case = format!("{held}, {degrees}°, at {x}, {y}: {p:?}");
                    soft += (60..230).contains(&p[1]) as u32;
                    if within(1.5) {
                        shown += 1;
                        assert!(p[1] < 60, "cut: {case}");
                    } else if !within(-1.5) {
                        assert_eq!(p, [255; 4], "past the clip: {case}");
                    }
                }
            }
            assert!(shown > 1500, "{held}, {degrees}°: {shown}");
            assert!(soft > 60, "jagged edges: {held}, {degrees}°: {soft}");
        }
    }
}

/// What is drawn through clips follows them from frame to frame.
#[test]
fn test_clips_match_uncached_across_mutations() {
    let (Some((d1, q1)), Some((d2, q2))) = (test_gpu(), test_gpu()) else {
        return;
    };
    let (w, h) = (200u32, 200u32);
    let mut cached = OffscreenReferencePipe::new(d1, q1, w, h, false);
    let mut uncached = OffscreenReferencePipe::new(d2, q2, w, h, true);
    let mut ctx = Context::new();
    let root = white_page(&mut ctx, w, h);
    // Draws nothing itself.
    let clip = put_box(
        &mut ctx,
        root,
        [30.0, 30.0, 100.0, 60.0],
        Style::new()
            .overflow(crate::style::Overflow::Hidden)
            .corner_radius(10.0),
    );
    let fill = put_box(
        &mut ctx,
        clip,
        [-5.0, -5.0, 120.0, 80.0],
        Style::new().bg_color(Color::from_rgb8(200, 60, 40)),
    );
    label(&mut ctx, clip, [0.0, 40.0], 20.0, "Clipped text");
    let group = put_box(
        &mut ctx,
        clip,
        [60.0, -10.0, 60.0, 40.0],
        Style::new()
            .bg_color(Color::from_rgb8(20, 90, 220))
            .opacity(0.5),
    );
    put_box(
        &mut ctx,
        group,
        [10.0, 5.0, 60.0, 20.0],
        Style::new().bg_color(Color::from_rgb8(20, 200, 90)),
    );
    let radius = |r: f32| -> Box<dyn Fn(&mut Context)> {
        Box::new(move |c| clip.update_effects(c, |e| e.border.radius = crate::Radius::all(r)))
    };
    let turned = |d: f32| -> Box<dyn Fn(&mut Context)> {
        Box::new(move |c| clip.update_effects(c, |e| e.transform.rotate = d))
    };
    type Step = (&'static str, Box<dyn Fn(&mut Context)>);
    let steps: Vec<Step> = vec![
        ("at rest", Box::new(|_| {})),
        ("rounder", radius(25.0)),
        ("square", radius(0.0)),
        ("round again", radius(14.0)),
        ("turned", turned(20.0)),
        ("turned more", turned(65.0)),
        ("rounder, turned", radius(28.0)),
        (
            "another colour",
            Box::new(move |c| fill.update_effects(c, |e| e.background = Color::green.into())),
        ),
        ("quarter turn", turned(90.0)),
        (
            "moved",
            Box::new(move |c| {
                clip.update_effects(c, |e| {
                    e.transform.translate = [crate::Length::Px(7.0), crate::Length::Px(9.0)]
                })
            }),
        ),
        ("square, turned", radius(0.0)),
        ("upright", turned(0.0)),
        (
            "no fade",
            Box::new(move |c| group.update_effects(c, |e| e.opacity = 1.0)),
        ),
        ("scale factor", Box::new(|c| c.scale_factor = 1.25)),
        ("round at it", radius(9.0)),
    ];
    for (name, change) in &steps {
        change(&mut ctx);
        let (effects, texts) = (ctx.dirty_effects.clone(), ctx.dirty_text.clone());
        let a = cached.render(&mut ctx).0;
        ctx.dirty_effects = effects;
        ctx.dirty_text = texts;
        let b = uncached.render(&mut ctx).0;
        let worst = largest_difference(&a, &b);
        assert!(worst <= 1, "{name}: {worst}");
    }
}

/// The pointer hits what clips show, and nothing that they hide: not a hidden
/// node, and not one that a hidden node would cover.
#[test]
fn test_pick_follows_the_shapes_of_clips() {
    let (w, h) = (160u32, 160u32);
    let hidden = || Style::new().overflow(crate::style::Overflow::Hidden);
    for scale_factor in [1.0, 1.5] {
        for degrees in [0.0, 30.0, 90.0] {
            let mut ctx = Context::new();
            ctx.scale_factor = scale_factor;
            let root = white_page(&mut ctx, w, h);
            let below = put_box(&mut ctx, root, [0.0, 0.0, 160.0, 160.0], Style::new());
            let outer = put_box(
                &mut ctx,
                root,
                [40.0, 40.0, 80.0, 80.0],
                hidden().corner_radius(20.0),
            );
            outer.update_effects(&mut ctx, |e| e.transform.rotate = degrees);
            let inner = put_box(
                &mut ctx,
                outer,
                [20.0, -10.0, 80.0, 80.0],
                hidden().corner_radius(12.0),
            );
            inner.update_effects(&mut ctx, |e| e.transform.rotate = 15.0);
            let all = [-60.0, -60.0, 220.0, 220.0];
            let held = put_box(&mut ctx, inner, all, Style::new());
            let free = put_box(&mut ctx, outer, [35.0, 90.0, 10.0, 10.0], Style::new());
            free.update_constraints(&mut ctx, |c| c.unclipped = true);
            ctx.compute_layout(w as f32, h as f32);
            ctx.build_render_list(crate::style::Rect {
                x: 0.0,
                y: 0.0,
                w: w as f32,
                h: h as f32,
            });

            let mut hits = 0;
            for y in 0..h {
                for x in 0..w {
                    let (x, y) = (x as f32 + 0.5, y as f32 + 0.5);
                    let case = format!("{degrees}°, at {x}, {y}");
                    let within = |by: f32| {
                        in_clip(&ctx, outer, x, y, 20.0, by) && in_clip(&ctx, inner, x, y, 12.0, by)
                    };
                    let (inside, outside) = (within(0.1), !within(-0.1));
                    // The whole box of `outer`, round corners included.
                    let on_card = in_clip(&ctx, outer, x, y, 0.0, 0.1);
                    let off_card = !in_clip(&ctx, outer, x, y, 0.0, -0.1);
                    let picked = ctx.pick(x, y);
                    if picked[0] == free {
                        continue;
                    }
                    if inside {
                        hits += 1;
                        assert_eq!(picked[..3], [held, inner, outer], "{case}");
                    } else if outside {
                        assert!(!picked.contains(&held), "{case}");
                        if off_card {
                            assert_eq!(picked[0], below, "{case}");
                        } else if on_card {
                            assert!(picked.contains(&outer), "{case}");
                        }
                    }
                }
            }
            assert!(hits > 1500, "{degrees}°: {hits}");
            // Out of the card, and hit all the same.
            let c = free.get_computed(&ctx).unwrap();
            let world = ctx.layout.world_transform(free.0);
            let (x, y) = world.apply(c.x + 5.0, c.y + 5.0);
            assert_eq!(ctx.pick(x, y)[0], free, "{degrees}°");
        }
    }
}

fn glass(radius: f32) -> Style {
    Style::new().backdrop_blur(radius)
}

/// A page of stripes in three colors.
fn striped_page(ctx: &mut Context, w: u32, h: u32) -> Node {
    let root = white_page(ctx, w, h);
    let colors = [(200, 40, 40), (40, 160, 60), (30, 60, 200)];
    for i in 0..w / 20 {
        let (r, g, b) = colors[i as usize % 3];
        let place = [i as f32 * 20.0, 0.0, 14.0, h as f32 - i as f32 * 6.0];
        put_box(
            ctx,
            root,
            place,
            Style::new().bg_color(Color::from_rgb8(r, g, b)),
        );
    }
    root
}

/// The pixel at (`x`, `y`) of `px` once blurred by `sigma`, from the pixels of
/// the window only.
fn blurred_at(px: &[[u8; 4]], w: u32, h: u32, x: u32, y: u32, sigma: f32) -> [f32; 3] {
    let reach = (3.0 * sigma).ceil() as i32;
    let weight = |d: i32| (-(d * d) as f32 / (2.0 * sigma * sigma)).exp();
    let (mut sum, mut weights) = ([0.0; 3], 0.0);
    for dy in -reach..=reach {
        for dx in -reach..=reach {
            let (sx, sy) = (x as i32 + dx, y as i32 + dy);
            if sx < 0 || sy < 0 || sx >= w as i32 || sy >= h as i32 {
                continue;
            }
            let k = weight(dx) * weight(dy);
            weights += k;
            for (sum, v) in sum.iter_mut().zip(px[(sy as u32 * w + sx as u32) as usize]) {
                *sum += k * v as f32;
            }
        }
    }
    sum.map(|v| v / weights)
}

/// Each glass box shows everything drawn before it, blurred by its radius as a
/// Gaussian: another glass box, what lies between the two, and the window's
/// edges.
#[test]
fn test_glass_blurs_all_that_is_behind_it() {
    let Some((device, queue)) = test_gpu() else {
        return;
    };
    let (w, h) = (200u32, 160u32);
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    for (radius, scale) in [(1.0, 1.0), (4.0, 1.0), (11.0, 1.0), (30.0, 1.0), (5.0, 2.0)] {
        let page = |with_menu: bool| {
            let mut ctx = Context::new();
            ctx.scale_factor = scale;
            let root = striped_page(&mut ctx, w, h);
            let bar = glass(6.0).bg_color(Color::from_rgba8(255, 220, 0, 120));
            put_box(&mut ctx, root, [0.0, 0.0, 200.0, 40.0], bar);
            // Drawn after the first glass.
            let between = Style::new().bg_color(Color::from_rgb8(0, 0, 0));
            put_box(&mut ctx, root, [20.0, 60.0, 40.0, 30.0], between);
            if with_menu {
                put_box(&mut ctx, root, [0.0, 20.0, 90.0, 100.0], glass(radius));
            }
            let (dw, dh) = (device.clone(), queue.clone());
            let mut pipe = OffscreenReferencePipe::new(dw, dh, w, h, false);
            let px = pipe.render(&mut ctx).0;
            (px, pipe.last_layers)
        };
        let (behind, one) = page(false);
        let (shown, two) = page(true);
        assert_eq!((one, two), (1, 2));
        let edge = |v: f32| (v * scale) as u32;
        let (right, bottom) = (edge(90.0).min(w), edge(120.0).min(h));
        for y in (edge(20.0) + 2..bottom - 2).step_by(9) {
            for x in (2..right - 2).step_by(7) {
                let want = blurred_at(&behind, w, h, x, y, radius * scale);
                let got = shown[(y * w + x) as usize];
                for (want, got) in want.into_iter().zip(got) {
                    assert!(
                        (want - got as f32).abs() <= 4.0,
                        "radius {radius} at {x}, {y}: {got} instead of {want}"
                    );
                }
            }
        }
    }
    let error = pollster::block_on(scope.pop());
    assert!(error.is_none(), "{error:?}");
}

/// Glass boxes blur the page once together, unless one covers something drawn
/// since, or has another radius.
#[test]
fn test_glass_boxes_share_a_backdrop_when_they_can() {
    let Some((device, queue)) = test_gpu() else {
        return;
    };
    let (w, h) = (400u32, 200u32);
    let mut pipe = OffscreenReferencePipe::new(device, queue, w, h, false);
    let mut ctx = Context::new();
    let root = striped_page(&mut ctx, w, h);
    pipe.render(&mut ctx);
    assert_eq!(pipe.last_layers, 0);
    let mut last = root;
    for i in 0..10 {
        last = put_box(
            &mut ctx,
            root,
            [i as f32 * 40.0, 10.0, 36.0, 50.0],
            glass(8.0),
        );
        label(&mut ctx, last, [2.0, 2.0], 12.0, "Card");
    }
    pipe.render(&mut ctx);
    assert_eq!(pipe.last_layers, 1);
    let menu = put_box(&mut ctx, root, [100.0, 100.0, 80.0, 60.0], glass(8.0));
    pipe.render(&mut ctx);
    assert_eq!(pipe.last_layers, 1, "still apart");
    menu.update_effects(&mut ctx, |e| {
        e.transform.translate = [crate::Length::Px(0.0), crate::Length::Px(-60.0)]
    });
    pipe.render(&mut ctx);
    assert_eq!(pipe.last_layers, 2, "over the cards");
    // Hidden, or another radius.
    menu.update_effects(&mut ctx, |e| e.opacity = 0.0);
    pipe.render(&mut ctx);
    assert_eq!(pipe.last_layers, 1);
    last.update_effects(&mut ctx, |e| *e.backdrop_mut().0 = 3.0);
    pipe.render(&mut ctx);
    assert_eq!(pipe.last_layers, 2);
}

/// Kept backdrops show what new ones would, whatever changes: behind them,
/// between them, above them, or the glass itself.
#[test]
fn test_glass_matches_uncached_across_mutations() {
    let (Some((d1, q1)), Some((d2, q2))) = (test_gpu(), test_gpu()) else {
        return;
    };
    let (w, h) = (220u32, 180u32);
    let mut cached = OffscreenReferencePipe::new(d1, q1, w, h, false);
    let mut uncached = OffscreenReferencePipe::new(d2, q2, w, h, true);
    let mut ctx = Context::new();
    let root = striped_page(&mut ctx, w, h);
    let red = || Style::new().bg_color(Color::from_rgb8(220, 30, 30));
    let below = put_box(&mut ctx, root, [10.0, 100.0, 40.0, 40.0], red());
    let bar = put_box(&mut ctx, root, [0.0, 0.0, 220.0, 50.0], glass(7.0));
    label(&mut ctx, bar, [5.0, 5.0], 16.0, "Toolbar");
    let between = put_box(&mut ctx, root, [60.0, 70.0, 40.0, 40.0], red());
    let menu = put_box(
        &mut ctx,
        root,
        [30.0, 30.0, 120.0, 110.0],
        glass(12.0)
            .corner_radius(10.0)
            .bg_color(Color::from_rgba8(255, 255, 255, 60)),
    );
    let item = put_box(&mut ctx, menu, [10.0, 10.0, 60.0, 20.0], red());
    type Step = (&'static str, bool, Box<dyn Fn(&mut Context)>);
    let paint = |n: Node, color: Color| -> Box<dyn Fn(&mut Context)> {
        Box::new(move |c| n.update_effects(c, |e| e.background = color.into()))
    };
    let radius = |n: Node, r: f32| -> Box<dyn Fn(&mut Context)> {
        Box::new(move |c| n.update_effects(c, |e| *e.backdrop_mut().0 = r))
    };
    let shift = |n: Node, x: f32| -> Box<dyn Fn(&mut Context)> {
        Box::new(move |c| {
            n.update_effects(c, |e| {
                e.transform.translate = [crate::Length::Px(x), crate::Length::Px(0.0)]
            })
        })
    };
    // Whether every backdrop is kept.
    let steps: Vec<Step> = vec![
        ("first", false, Box::new(|_| {})),
        ("same", true, Box::new(|_| {})),
        ("in the menu", true, paint(item, Color::blue)),
        ("between", false, paint(between, Color::green)),
        ("behind both", false, paint(below, Color::blue)),
        ("same again", true, Box::new(|_| {})),
        ("menu blurs more", false, radius(menu, 25.0)),
        ("bar blurs less", false, radius(bar, 2.0)),
        ("menu moves", false, shift(menu, 13.5)),
        ("menu half out", false, shift(menu, 120.0)),
        ("menu gone", true, shift(menu, 400.0)),
        ("menu back", false, shift(menu, 0.0)),
        (
            "vibrant",
            true,
            Box::new(move |c| menu.update_effects(c, |e| *e.backdrop_mut().1 = 0.8)),
        ),
        ("one is plain", false, radius(bar, 0.0)),
        (
            "none",
            false,
            Box::new(move |c| menu.update_effects(c, |e| e.filters.clear())),
        ),
        ("glass again", false, radius(menu, 9.0)),
        (
            "fades",
            true,
            Box::new(move |c| menu.update_effects(c, |e| e.opacity = 0.5)),
        ),
    ];
    for (name, kept, change) in &steps {
        change(&mut ctx);
        let (effects, texts) = (ctx.dirty_effects.clone(), ctx.dirty_text.clone());
        let (a, (.., was_kept)) = cached.render(&mut ctx);
        ctx.dirty_effects = effects;
        ctx.dirty_text = texts;
        let b = uncached.render(&mut ctx).0;
        let worst = largest_difference(&a, &b);
        assert!(worst <= 1, "{name}: {worst}");
        assert_eq!(was_kept, *kept, "{name}");
    }
}

/// Glass comes and goes by its radius, in a transition.
#[test]
fn test_glass_radius_is_animated() {
    use crate::animation::Animatable;
    let plain = crate::Effects::default();
    let mut frosted = plain.clone();
    (*frosted.backdrop_mut().0, *frosted.backdrop_mut().1) = (20.0, 0.4);
    assert_eq!(
        crate::Effects::interpolate(&plain, &frosted, 0.25).backdrop(),
        (5.0, 0.1)
    );
    assert!(!crate::Effects::interpolate(&frosted, &plain, 1.0).is_glass());
    assert!(!plain.is_finished(&frosted));
}

/// A small change on a page with glass redraws little, and blurs again only
/// what the glass shows of it.
#[test]
fn test_glass_keeps_damage_small() {
    let Some((device, queue)) = test_gpu() else {
        return;
    };
    let (w, h) = (600u32, 400u32);
    let mut pipe = OffscreenReferencePipe::new(device, queue, w, h, false);
    let mut ctx = Context::new();
    let root = striped_page(&mut ctx, w, h);
    let dot = |ctx: &mut Context, parent: Node, x: f32, y: f32| {
        let style = Style::new().bg_color(Color::red);
        put_box(ctx, parent, [x, y, 10.0, 10.0], style)
    };
    let behind = dot(&mut ctx, root, 50.0, 20.0);
    let far = dot(&mut ctx, root, 500.0, 350.0);
    let bar = put_box(&mut ctx, root, [0.0, 0.0, 600.0, 50.0], glass(5.0));
    let menu = put_box(&mut ctx, root, [20.0, 30.0, 100.0, 80.0], glass(5.0));
    let on_bar = dot(&mut ctx, bar, 300.0, 20.0);
    let on_menu = dot(&mut ctx, menu, 50.0, 50.0);
    // The second warms the scene texture up.
    for _ in 0..2 {
        pipe.render(&mut ctx);
    }
    for (name, node, blurs, most) in [
        ("away from the glass", far, false, 0.5),
        ("on the menu", on_menu, false, 0.5),
        ("on the bar, away from the menu", on_bar, false, 0.5),
        ("behind both", behind, true, 12.0),
    ] {
        node.update_effects(&mut ctx, |e| e.background = Color::blue.into());
        let (_, (.., kept)) = pipe.render(&mut ctx);
        assert!(pipe.last_patched, "{name}");
        assert_eq!(kept, !blurs, "{name}");
        let drawn = pipe.last_damage_pct;
        assert!(drawn > 0.0 && drawn < most, "{name}: {drawn}");
    }
    pipe.render(&mut ctx);
    assert_eq!(pipe.last_damage_pct, 0.0);
}

/// Pages with stacked glass, changed at random: what is drawn again over the
/// last frame gives what drawing everything would.
#[test]
fn test_random_changes_around_glass_match_uncached() {
    let (Some((d1, q1)), Some((d2, q2))) = (test_gpu(), test_gpu()) else {
        return;
    };
    let (w, h) = (360u32, 280u32);
    let (mut partial, mut blurred_partly) = (0, 0);
    for seed in 1..=5u32 {
        // Pages with blurred content come out a few levels off when cached,
        // with or without glass.
        let (blurs, most_off) = if seed % 2 == 0 { (2.0, 4) } else { (0.0, 1) };
        let mut state = seed.wrapping_mul(0x9e37_79b9);
        let mut random = |below: u32| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state % below
        };
        let mut cached = OffscreenReferencePipe::new(d1.clone(), q1.clone(), w, h, false);
        let mut uncached = OffscreenReferencePipe::new(d2.clone(), q2.clone(), w, h, true);
        let mut ctx = Context::new();
        let root = striped_page(&mut ctx, w, h);
        let mut nodes = Vec::new();
        for i in 0..16 {
            let is_glass = i % 4 == 2;
            let size = if is_glass { 50 } else { 12 };
            let style = if is_glass {
                glass([0.7, 2.0, 4.0, 9.0][random(4) as usize])
                    .bg_color(Color::from_rgba8(255, 255, 255, 40))
                    .corner_radius(8.0)
            } else {
                Style::new().bg_color(Color::from_rgb8(random(255) as u8, 40, 90))
            };
            // Some of them in others.
            let parent = match random(3) {
                0 if !nodes.is_empty() => nodes[random(nodes.len() as u32) as usize],
                _ => root,
            };
            let place = [random(280) as f32, random(210) as f32]
                .map(|v| if parent == root { v } else { v / 8.0 });
            let (nw, nh) = (size + random(40), size + random(30));
            let place = [place[0], place[1], nw as f32, nh as f32];
            nodes.push(put_box(&mut ctx, parent, place, style));
        }
        for step in 0..45 {
            let node = nodes[random(nodes.len() as u32) as usize];
            let what = random(12);
            match what {
                0..=4 => {
                    let color = Color::from_rgba8(random(255) as u8, 200, 30, 120);
                    node.update_effects(&mut ctx, |e| e.background = color.into());
                }
                5 | 6 => {
                    let by = [random(30) as f32 - 15.0, random(30) as f32 - 15.0];
                    node.update_effects(&mut ctx, |e| {
                        e.transform.translate = by.map(|v| crate::Length::Px(v * 0.5))
                    });
                }
                7 => {
                    let opacity = [0.0, 0.5, 1.0][random(3) as usize];
                    node.update_effects(&mut ctx, |e| e.opacity = opacity);
                }
                8 => {
                    let radius = [0.0, 1.0, 3.0, 8.0][random(4) as usize];
                    node.update_effects(&mut ctx, |e| *e.backdrop_mut().0 = radius);
                }
                9 => {
                    let blur = [0.0, blurs][random(2) as usize];
                    node.update_effects(&mut ctx, |e| e.blur = blur);
                }
                10 => {
                    // One goes, and a new one comes on top.
                    let style = glass(3.0).bg_color(Color::from_rgba8(0, 90, 255, 50));
                    let place = [random(280) as f32, random(210) as f32, 60.0, 40.0];
                    let at = nodes.iter().position(|n| *n == node).unwrap();
                    if node.first_child(&ctx).is_none() {
                        node.remove(&mut ctx);
                        nodes[at] = put_box(&mut ctx, root, place, style);
                    }
                }
                _ => {}
            }
            let (effects, texts) = (ctx.dirty_effects.clone(), ctx.dirty_text.clone());
            let (a, (.., kept)) = cached.render(&mut ctx);
            ctx.dirty_effects = effects;
            ctx.dirty_text = texts;
            let b = uncached.render(&mut ctx).0;
            let worst = largest_difference(&a, &b);
            assert!(
                worst <= most_off,
                "page {seed}, step {step}, change {what}: {worst}"
            );
            if cached.last_damage_pct > 0.0 && cached.last_damage_pct < 100.0 {
                partial += 1;
                blurred_partly += u32::from(cached.last_layers > 0 && !kept);
            }
        }
    }
    // Or this tests nothing.
    assert!(partial > 100, "{partial}");
    assert!(blurred_partly > 40, "{blurred_partly}");
}

/// Boxes that change, whether the others are kept or built again, leave nothing
/// behind; and only they are drawn again.
#[test]
fn test_kept_scene_damage_matches_uncached() {
    let (Some((d1, q1)), Some((d2, q2))) = (test_gpu(), test_gpu()) else {
        return;
    };
    let (w, h) = (300u32, 200u32);
    let mut cached = OffscreenReferencePipe::new(d1, q1, w, h, false);
    let mut uncached = OffscreenReferencePipe::new(d2, q2, w, h, true);
    let mut ctx = Context::new();
    let root = striped_page(&mut ctx, w, h);
    let card = put_box(
        &mut ctx,
        root,
        [20.0, 20.0, 60.0, 50.0],
        Style::new().bg_color(Color::green),
    );
    let caret = put_box(
        &mut ctx,
        card,
        [10.0, 10.0, 2.0, 20.0],
        Style::new().bg_color(Color::red),
    );
    let other = put_box(
        &mut ctx,
        root,
        [200.0, 120.0, 30.0, 30.0],
        Style::new().bg_color(Color::blue),
    );
    let mut check = |ctx: &mut Context, name: &str| {
        let (effects, texts) = (ctx.dirty_effects.clone(), ctx.dirty_text.clone());
        let a = cached.render(ctx).0;
        ctx.dirty_effects = effects;
        ctx.dirty_text = texts;
        let b = uncached.render(ctx).0;
        let worst = largest_difference(&a, &b);
        assert!(worst <= 1, "{name}: {worst}");
        (cached.last_patched, cached.last_damage_pct)
    };
    for _ in 0..2 {
        check(&mut ctx, "start");
    }
    let mut small = 0;
    for turn in 0..3 {
        for step in 0..12 {
            match step {
                // The boxes are kept.
                8 => caret.update_effects(&mut ctx, |e| e.background = Color::blue.into()),
                9 => card.update_effects(&mut ctx, |e| e.background = Color::red.into()),
                10 => other.update_effects(&mut ctx, |e| e.opacity = 0.5),
                11 => other.update_effects(&mut ctx, |e| e.opacity = 1.0),
                // They are built again.
                0 => caret.update_effects(&mut ctx, |e| e.background = Color::transparent.into()),
                1 => caret.update_effects(&mut ctx, |e| e.background = Color::red.into()),
                2 => other.update_effects(&mut ctx, |e| {
                    e.box_shadow.color = Color::black;
                    e.box_shadow.blur_radius = crate::Length::Px(12.0);
                }),
                3 => other.update_effects(&mut ctx, |e| e.box_shadow.color.a = 0.0),
                4 => card.update_effects(&mut ctx, |e| e.opacity = 0.0),
                5 => card.update_effects(&mut ctx, |e| e.opacity = 1.0),
                6 => {
                    ctx.request_focus(other);
                }
                _ => {
                    ctx.request_focus(card);
                }
            }
            let (patched, drawn) = check(&mut ctx, &format!("turn {turn}, step {step}"));
            small += u32::from(patched && drawn > 0.0 && drawn < 20.0);
        }
    }
    // Or this tests nothing.
    assert!(small >= 6, "{small}");
}

/// What moves inside a box or a clip that stays put is drawn again.
#[test]
fn test_content_moving_in_place_is_redrawn() {
    use crate::style::{Edges, Overflow};
    use crate::ui::widgets::{input_text, text_area};
    use crate::ui::{Event, View};

    let (Some((d1, q1)), Some((d2, q2))) = (test_gpu(), test_gpu()) else {
        return;
    };
    let (w, h) = (240u32, 160u32);
    let mut cached = OffscreenReferencePipe::new(d1, q1, w, h, false);
    let mut uncached = OffscreenReferencePipe::new(d2, q2, w, h, true);
    let mut ctx = Context::new();
    let root = white_page(&mut ctx, w, h);
    let sized = |w: f32, h: f32| Style::new().width(Size::px(w)).height(Size::px(h));

    let words = "words that do not fit in the box they are in, by far. ".repeat(6);
    let field = input_text().style(sized(120.0, 24.0));
    let mut field_element = field.build(&mut ctx);
    let input = field.get_node(&field_element);
    root.append(&mut ctx, input);
    let _ = field.handle_event(
        &mut field_element,
        &words,
        Event::Tick { dt: 0.01 },
        &mut ctx,
    );
    let field = text_area().style(sized(120.0, 40.0));
    let mut field_element = field.build(&mut ctx);
    let area = field.get_node(&field_element);
    root.append(&mut ctx, area);
    let _ = field.handle_event(
        &mut field_element,
        &words,
        Event::Tick { dt: 0.01 },
        &mut ctx,
    );
    // A gradient larger than the clip it is seen through.
    let clip = put_box(
        &mut ctx,
        root,
        [130.0, 0.0, 60.0, 60.0],
        Style::new().overflow(Overflow::Scroll).no_scrollbar(),
    );
    put_box(
        &mut ctx,
        clip,
        [0.0, 0.0, 60.0, 300.0],
        Style::new().bg_gradient(crate::LinearGradient::angled(
            180.0,
            Color::red,
            Color::blue,
        )),
    );
    let label = label(&mut ctx, root, [130.0, 80.0], 16.0, "padded");
    label.update_constraints(&mut ctx, |c| {
        c.width = Size::px(100.0);
        c.height = Size::px(30.0);
    });

    let mut check = |ctx: &mut Context, name: &str, last: &mut Vec<[u8; 4]>| {
        let (effects, texts) = (ctx.dirty_effects.clone(), ctx.dirty_text.clone());
        let a = cached.render(ctx).0;
        ctx.dirty_effects = effects;
        ctx.dirty_text = texts;
        let b = uncached.render(ctx).0;
        let worst = largest_difference(&a, &b);
        assert!(worst <= 1, "{name}: {worst}");
        if !last.is_empty() {
            assert!(largest_difference(&a, last) > 20, "{name} changed nothing");
        }
        *last = a;
    };
    let mut last = Vec::new();
    check(&mut ctx, "start", &mut Vec::new());
    check(&mut ctx, "start", &mut last);
    input.update_constraints(&mut ctx, |c| c.scroll.x = 33.0);
    check(&mut ctx, "input", &mut last);
    area.update_constraints(&mut ctx, |c| c.scroll.x = 21.0);
    check(&mut ctx, "text area", &mut last);
    clip.update_constraints(&mut ctx, |c| c.scroll.y = 120.0);
    check(&mut ctx, "gradient", &mut last);
    label.update_constraints(&mut ctx, |c| {
        c.padding = crate::style::LengthEdges::from(Edges::all(0.0).left(20.0));
    });
    check(&mut ctx, "padding", &mut last);
}

/// A box that vanishes and comes back, at any number of layers, is patched:
/// the others are not built again, but for the first time it needs the room.
#[test]
fn test_boxes_that_blink_are_patched() {
    let (Some((d1, q1)), Some((d2, q2))) = (test_gpu(), test_gpu()) else {
        return;
    };
    let (w, h) = (300u32, 200u32);
    let mut cached = OffscreenReferencePipe::new(d1, q1, w, h, false);
    let mut uncached = OffscreenReferencePipe::new(d2, q2, w, h, true);
    let mut ctx = Context::new();
    let root = striped_page(&mut ctx, w, h);
    let style = || Style::new().bg_color(Color::green);
    let color = put_box(&mut ctx, root, [20.0, 20.0, 40.0, 40.0], style());
    let faded = put_box(&mut ctx, root, [80.0, 20.0, 40.0, 40.0], style());
    let shadowed = put_box(&mut ctx, root, [150.0, 40.0, 40.0, 40.0], style());
    // Drawn as a texture between its shadows and nothing else.
    let svg = crate::image::SvgData::from_bytes(
        br#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40"><rect width="40" height="40" fill="red"/></svg>"#,
    )
    .unwrap();
    let fit = crate::image::ObjectFit::Contain;
    let picture = icon(&mut ctx, root, [220.0, 120.0, 40.0, 40.0], &svg, fit);
    let shadow = crate::effects::BoxShadow {
        color: Color::black,
        blur_radius: crate::Length::Px(6.0),
        ..Default::default()
    };
    for node in [picture, shadowed] {
        let shadow = shadow.clone();
        node.update_effects(&mut ctx, |e| e.additional_shadows.push(shadow));
    }

    let mut check = |ctx: &mut Context, name: &str| {
        let (effects, texts) = (ctx.dirty_effects.clone(), ctx.dirty_text.clone());
        let a = cached.render(ctx).0;
        ctx.dirty_effects = effects;
        ctx.dirty_text = texts;
        let b = uncached.render(ctx).0;
        let worst = largest_difference(&a, &b);
        assert!(worst <= 1, "{name}: {worst}");
        cached.last_patched
    };
    for _ in 0..3 {
        check(&mut ctx, "start");
    }
    for turn in 0..3 {
        // Built again while they do not show: the room must outlive it.
        for on in [false, true] {
            let background = if on { Color::green } else { Color::transparent };
            let opacity = if on { 1.0 } else { 0.0 };
            color.update_effects(&mut ctx, |e| e.background = background.into());
            let patched = check(&mut ctx, &format!("color {turn} {on}"));
            assert!(patched || (turn == 0 && on), "color {turn} {on}");
            faded.update_effects(&mut ctx, |e| e.opacity = opacity);
            let patched = check(&mut ctx, &format!("opacity {turn} {on}"));
            assert!(patched || (turn == 0 && on), "opacity {turn} {on}");
            if !on {
                put_box(
                    &mut ctx,
                    root,
                    [10.0 + 20.0 * turn as f32, 150.0, 10.0, 10.0],
                    style(),
                );
                check(&mut ctx, "another box");
            }
        }
        shadowed.update_effects(&mut ctx, |e| {
            if turn % 2 == 0 {
                e.additional_shadows.clear();
            } else {
                e.additional_shadows.push(shadow.clone());
            }
        });
        check(&mut ctx, &format!("shadow {turn}"));
        for opacity in [0.5, 0.0, 1.0] {
            picture.update_effects(&mut ctx, |e| e.opacity = opacity);
            check(&mut ctx, &format!("picture {turn} {opacity}"));
        }
        // Of its texture and of its shadow.
        let radius = crate::Radius::all(if turn % 2 == 0 { 20.0 } else { 0.0 });
        picture.update_effects(&mut ctx, |e| e.border.radius = radius);
        check(&mut ctx, &format!("picture's corners {turn}"));
    }
}

/// A small SVG looks the same from the atlas as from a texture of its own,
/// however it is drawn.
#[test]
fn test_icons_look_the_same_from_the_atlas() {
    use crate::image::{ObjectFit, SvgData};
    let (Some((d1, q1)), Some((d2, q2))) = (test_gpu(), test_gpu()) else {
        return;
    };
    let (w, h) = (640u32, 420u32);
    let mut packed = OffscreenReferencePipe::new(d1, q1, w, h, false);
    let mut alone = OffscreenReferencePipe::new(d2, q2, w, h, false);
    alone.svg_rasters.largest_icon = 0;
    let mut ctx = Context::new();
    let root = striped_page(&mut ctx, w, h);
    // Colored up to its edges, unlike its neighbors in the atlas.
    let svg = |i: u32, [w, h]: [u32; 2]| {
        let (r, g) = (40 + i * 53 % 200, i * 97 % 255);
        let source = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}"><rect width="{w}" height="{h}" fill="rgb({r},{g},90)" fill-opacity="0.8"/><circle cx="9" cy="9" r="6" fill="white"/></svg>"#
        );
        SvgData::from_bytes(source.as_bytes()).unwrap()
    };
    let mut nodes = Vec::new();
    for i in 0..40u32 {
        let (x, y) = ((i % 8) as f32 * 78.0 + 10.0, (i / 8) as f32 * 80.0 + 12.0);
        let size = [[24, 24], [30, 17], [16, 40], [50, 50]][(i % 4) as usize];
        let fit = [ObjectFit::Contain, ObjectFit::Fill, ObjectFit::Cover][(i % 3) as usize];
        let rect = [x + 0.3 * (i % 3) as f32, y, size[0] as f32, size[1] as f32];
        let mut style = Style::new();
        match i / 4 {
            1 => style = style.corner_radius(9.0),
            2 => style = style.border(3.0, Color::blue),
            3 => style = style.opacity(0.5),
            4 => style = style.rotate_deg(23.0),
            5 => style = style.scale(1.4),
            6 => style = style.blur(3.0),
            7 => {
                style = style.box_shadow(crate::effects::BoxShadow {
                    color: Color::black,
                    blur_radius: crate::Length::Px(6.0),
                    ..Default::default()
                });
            }
            _ => {}
        }
        let node = put_box(&mut ctx, root, rect, style);
        ctx.svgs.borrow_mut().insert(node, (svg(i, size), fit));
        nodes.push(node);
    }
    let mut compare = |ctx: &mut Context, name: &str| {
        for _ in 0..3 {
            let (effects, texts) = (ctx.dirty_effects.clone(), ctx.dirty_text.clone());
            let a = packed.render(ctx).0;
            (ctx.dirty_effects, ctx.dirty_text) = (effects, texts);
            let b = alone.render(ctx).0;
            let worst = largest_difference(&a, &b);
            assert!(worst <= 2, "{name}: {worst}");
        }
    };
    compare(&mut ctx, "start");

    // Others take the places of those that go, of the same size and not.
    for turn in 1..5u32 {
        for (k, &node) in nodes.iter().enumerate() {
            if (k as u32 + turn).is_multiple_of(3) {
                let size = [[24, 24], [30, 17], [16, 40], [50, 50]][k % 4];
                let new = (svg(k as u32 + turn * 40, size), ObjectFit::Fill);
                ctx.svgs.borrow_mut().insert(node, new);
                ctx.dirty_effects.insert(node);
            }
        }
        compare(&mut ctx, &format!("turn {turn}"));
    }
    let in_atlas = |pipe: &OffscreenReferencePipe| {
        let svgs = pipe.textures.svgs.values();
        svgs.filter(|s| matches!(s.store(), super::svg_textures::SvgStore::Icon(_)))
            .count()
    };
    assert_eq!((in_atlas(&packed), in_atlas(&alone)), (40, 0));
}

/// The atlas grows under the icons it holds, and what does not fit in it at
/// its largest is still drawn.
#[test]
fn test_icons_stay_when_the_atlas_grows() {
    let (Some((d1, q1)), Some((d2, q2))) = (test_gpu(), test_gpu()) else {
        return;
    };
    let (w, h) = (1200u32, 960u32);
    let mut packed = OffscreenReferencePipe::new(d1, q1, w, h, false);
    let mut alone = OffscreenReferencePipe::new(d2, q2, w, h, false);
    alone.svg_rasters.largest_icon = 0;
    let mut ctx = Context::new();
    let root = striped_page(&mut ctx, w, h);
    // 64 of this size fill the atlas as it starts.
    for range in [0..20u32, 20..60, 60..90] {
        for j in range {
            let source = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="110" height="110"><rect width="110" height="110" fill="rgb({},{},90)"/></svg>"#,
                j * 2,
                255 - j * 2
            );
            let svg = crate::image::SvgData::from_bytes(source.as_bytes()).unwrap();
            let rect = [
                (j % 10) as f32 * 118.0,
                (j / 10) as f32 * 105.0,
                110.0,
                110.0,
            ];
            icon(&mut ctx, root, rect, &svg, crate::image::ObjectFit::Fill);
        }
        for _ in 0..2 {
            let (effects, texts) = (ctx.dirty_effects.clone(), ctx.dirty_text.clone());
            let a = packed.render(&mut ctx).0;
            (ctx.dirty_effects, ctx.dirty_text) = (effects, texts);
            let b = alone.render(&mut ctx).0;
            assert!(largest_difference(&a, &b) <= 1);
        }
    }
}

/// A background that stops at its border leaves no gap along it.
#[test]
fn test_no_seam_between_a_border_and_its_background() {
    let Some((device, queue)) = test_gpu() else {
        return;
    };
    let mut ctx = Context::new();
    let root = white_page(&mut ctx, 80, 80);
    let black = || Style::new().bg_color(Color::black);
    let style = black().border(4.0, Color::black).corner_radius(16.0);
    let node = put_box(&mut ctx, root, [10.0, 10.0, 60.0, 60.0], style);
    node.update_effects(&mut ctx, |e| {
        e.background_clip = crate::effects::BackgroundClip::PaddingBox;
    });
    let mut pipe = OffscreenReferencePipe::new(device, queue, 80, 80, true);
    let pixels = pipe.render(&mut ctx).0;
    // Well inside the outer edge, and across the inner one.
    for y in 26..55usize {
        for x in 12..68usize {
            let p = pixels[y * 80 + x];
            assert!(p[0] <= 2, "{x} {y}: {p:?}");
        }
    }
    let diagonal = pixels[18 * 80 + 18];
    assert!(diagonal[0] <= 2, "{diagonal:?}");
}

/// Only the glyphs around what shows of a long text are made: the pixels are
/// those of the whole text, wherever it scrolls and however it is drawn.
#[test]
fn test_long_text_is_drawn_as_if_whole() {
    use super::text_batch::shown::ALL;
    let Some((device, queue)) = test_gpu() else {
        return;
    };
    let line =
        |i: usize| format!("{i} quick brown foxes \u{645}\u{631}\u{62d}\u{628}\u{627} jump over");
    let tall: String = (0..400).map(|i| line(i) + "\n").collect();
    let wide: String = (0..400).map(|i| line(i) + " ").collect();
    let blue = Color::blue;
    let plain = crate::TextStyle::new().color(Color::black).font_size(14.0);
    let decorated = plain.clone().underline(true).strikethrough(true);
    let (w, h) = (260, 120);
    let mut pipe = OffscreenReferencePipe::new(device.clone(), queue.clone(), w, h, false);
    let mut whole = OffscreenReferencePipe::new(device, queue, w, h, true);
    for (name, text, style, look) in [
        ("tall", &tall, &plain, Style::new()),
        ("wide", &wide, &plain, Style::new()),
        ("decorated", &tall, &decorated, Style::new()),
        ("decorated, wide", &wide, &decorated, Style::new()),
        ("wraps", &wide, &plain.clone().wrap(true), Style::new()),
        ("blurred", &tall, &plain, Style::new().blur(3.0)),
        ("turned", &tall, &plain, Style::new().rotate_deg(20.0)),
    ] {
        let mut ctx = Context::new();
        let root = white_page(&mut ctx, w, h);
        let node = put_box(&mut ctx, root, [20.0, 10.0, 200.0, 90.0], look);
        node.update_constraints(&mut ctx, |c| c.overflow = crate::Overflow::Hidden);
        let mut info = crate::TextRenderInfo::new(style.clone());
        info.style.selection_color = Color::red;
        info.style.selection_bg = blue;
        let mut fewest = usize::MAX;
        for step in 0..60usize {
            // Mostly small steps, that keep the glyphs, and some jumps.
            let at = (step * 13 + step / 10 * 900) as f32;
            node.update_constraints(&mut ctx, |c| {
                if name.contains("wide") {
                    c.scroll.x = at;
                } else {
                    c.scroll.y = at;
                }
            });
            info.cursor = Some(text.floor_char_boundary(step / 7 * 31));
            info.selection = match step / 6 % 4 {
                0 => None,
                1 => Some((0, text.len())),
                2 => Some((40, 900 + step * 7)),
                _ => Some((1000, 1030)),
            }
            .map(|(a, b)| (text.floor_char_boundary(a), text.floor_char_boundary(b)));
            node.set_text_with_userdata(&mut ctx, text, info.clone());
            ctx.compute_layout(w as f32, h as f32);
            let area = crate::style::Rect {
                x: 0.0,
                y: 0.0,
                w: w as f32,
                h: h as f32,
            };
            ctx.build_render_list(area);
            let (shown, _) = pipe.render(&mut ctx);
            fewest = fewest.min(pipe.text_batch.scratch_instances.len());
            ALL.set(true);
            let (all, _) = whole.render(&mut ctx);
            ALL.set(false);
            let glyphs = whole.text_batch.scratch_instances.len();
            assert!(fewest * 2 < glyphs, "{name}: {fewest} of {glyphs}");
            let worst = largest_difference(&shown, &all);
            // The GPU rounds a turned glyph otherwise among others.
            let allowed = match name {
                "blurred" => 3,
                "turned" => 2,
                _ => 0,
            };
            assert!(worst <= allowed, "{name}, step {step}: {worst}");
            ctx.dirty_effects.clear();
            ctx.dirty_text.clear();
        }
    }
}

/// Selected letters look as if a span coloured them.
#[test]
fn test_selected_letters_change_colour() {
    let Some((device, queue)) = test_gpu() else {
        return;
    };
    let text = "One fine day \u{645}\u{631}\u{62d}\u{628}\u{627} \u{628}\u{643} and more";
    let words = |a: &str, b: &str| (text.find(a).unwrap(), text.find(b).unwrap());
    for underline in [false, true] {
        for range in [
            words("fine", "day"),
            words("day", "\u{628}\u{643}"),
            (0, text.len()),
        ] {
            let draw = |selected: bool| {
                let mut ctx = Context::new();
                let root = white_page(&mut ctx, 300, 40);
                let node = put_box(&mut ctx, root, [5.0, 5.0, 290.0, 30.0], Style::new());
                let style = crate::TextStyle::new()
                    .color(Color::black)
                    .font_size(16.0)
                    .underline(underline);
                let mut info = crate::TextRenderInfo::new(style);
                info.style.selection_color = Color::red;
                info.style.selection_bg = Color::transparent;
                if selected {
                    info.selection = Some(range);
                } else {
                    let span = crate::text::TextSpan::new(range.0..range.1);
                    info.spans = vec![span.color(Color::red)].into();
                }
                node.set_text_with_userdata(&mut ctx, text, info);
                ctx.compute_layout(300.0, 40.0);
                ctx.build_render_list(crate::style::Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 300.0,
                    h: 40.0,
                });
                let (device, queue) = (device.clone(), queue.clone());
                OffscreenReferencePipe::new(device, queue, 300, 40, true)
                    .render(&mut ctx)
                    .0
            };
            let worst = largest_difference(&draw(true), &draw(false));
            assert_eq!(worst, 0, "{range:?}, underlined: {underline}");
        }
    }
}

/// A box that opens over a long text shows the lines it uncovers, though the
/// text itself does not change.
#[test]
fn test_opening_a_clip_shows_more_of_a_long_text() {
    let Some((device, queue)) = test_gpu() else {
        return;
    };
    let text: String = (0..400).map(|i| format!("line number {i}\n")).collect();
    let (w, h) = (200, 900);
    let mut ctx = Context::new();
    let root = white_page(&mut ctx, w, h);
    let clip = put_box(&mut ctx, root, [0.0, 0.0, 200.0, 40.0], Style::new());
    clip.update_constraints(&mut ctx, |c| c.overflow = crate::Overflow::Hidden);
    let node = put_box(&mut ctx, clip, [0.0, 0.0, 200.0, 8000.0], Style::new());
    let style = crate::TextStyle::new().color(Color::black).font_size(14.0);
    node.set_text_with_userdata(&mut ctx, &text, style);
    let mut kept = OffscreenReferencePipe::new(device.clone(), queue.clone(), w, h, false);
    for height in [40.0, 300.0, 880.0] {
        clip.update_constraints(&mut ctx, |c| c.height = Size::px(height));
        ctx.compute_layout(w as f32, h as f32);
        ctx.build_render_list(crate::style::Rect {
            x: 0.0,
            y: 0.0,
            w: w as f32,
            h: h as f32,
        });
        let (shown, _) = kept.render(&mut ctx);
        let (device, queue) = (device.clone(), queue.clone());
        let (fresh, _) = OffscreenReferencePipe::new(device, queue, w, h, true).render(&mut ctx);
        assert_eq!(largest_difference(&shown, &fresh), 0, "{height}");
        ctx.dirty_effects.clear();
        ctx.dirty_text.clear();
    }
}

/// Each line of a centred or right-aligned text is placed like a text of its
/// own, whether it was written as a line or wraps.
#[test]
fn test_each_line_is_aligned() {
    use parley::Alignment;
    let Some((device, queue)) = test_gpu() else {
        return;
    };
    let lines = ["Some long first line", "short", "a middle one"];
    let page = |style: &dyn Fn() -> crate::TextStyle, texts: &[(f32, String)]| {
        let mut ctx = Context::new();
        let root = white_page(&mut ctx, 200, 80);
        for (y, text) in texts {
            let node = put_box(&mut ctx, root, [10.0, *y, 180.0, 60.0], Style::new());
            node.set_text_with_userdata(&mut ctx, text, style());
        }
        ctx.compute_layout(200.0, 80.0);
        let area = crate::style::Rect {
            x: 0.0,
            y: 0.0,
            w: 200.0,
            h: 80.0,
        };
        ctx.build_render_list(area);
        let (device, queue) = (device.clone(), queue.clone());
        let mut pipe = OffscreenReferencePipe::new(device, queue, 200, 80, true);
        pipe.render(&mut ctx).0
    };
    // The columns with ink in each line of 20 pixels.
    let extents = |pixels: &[[u8; 4]]| -> Vec<(usize, usize)> {
        (0..3)
            .map(|line| {
                let inked =
                    |x: &usize| (line * 20..line * 20 + 20).any(|y| pixels[y * 200 + x][0] < 200);
                let first = (0..200).find(inked).unwrap();
                (first, (0..200).rev().find(inked).unwrap())
            })
            .collect()
    };
    for alignment in [
        Alignment::Center,
        Alignment::Right,
        Alignment::End,
        Alignment::Left,
    ] {
        for wrap in [false, true] {
            let style = || {
                crate::TextStyle::new()
                    .color(Color::black)
                    .font_size(14.0)
                    .line_height(crate::style::LineHeight::Relative(20.0 / 14.0))
                    .alignment(alignment)
                    .wrap(wrap)
            };
            let together = extents(&page(&style, &[(0.0, lines.join("\n"))]));
            let apart: Vec<_> = (0..3)
                .map(|i| (i as f32 * 20.0, lines[i].to_string()))
                .collect();
            let apart = extents(&page(&style, &apart));
            for (a, b) in together.iter().zip(&apart) {
                let same = a.0.abs_diff(b.0) <= 1 && a.1.abs_diff(b.1) <= 1;
                assert!(same, "{alignment:?}, wrap {wrap}: {together:?} {apart:?}");
            }
        }
    }
    // Of a line that wraps by itself, both parts are against the edge.
    let style = || {
        crate::TextStyle::new()
            .color(Color::black)
            .font_size(14.0)
            .line_height(crate::style::LineHeight::Relative(20.0 / 14.0))
            .alignment(Alignment::Right)
            .wrap(true)
    };
    let long = "words that wrap here and there onto two or three lines, no more";
    let ends = extents(&page(&style, &[(0.0, long.to_string())]));
    assert!(ends.iter().all(|end| end.1.abs_diff(189) <= 2), "{ends:?}");
}
