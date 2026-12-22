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
    let mut content_blur = ContentBlur::new(&device, &pipelines.texture_bind_group_layout, format);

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
    let mut content_blur = ContentBlur::new(&device, &pipelines.texture_bind_group_layout, format);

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
