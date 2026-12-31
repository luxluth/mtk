use super::*;

/// Every shader compiles and every pipeline validates (vertex layouts,
/// immediates sizes), on whatever GPU the tests run on.
#[test]
fn test_pipelines_validate() {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    let (device, _queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: wgpu::Features::IMMEDIATES,
        required_limits: adapter.limits(),
        ..Default::default()
    }))
    .expect("device");
    let config = wgpu::SurfaceConfiguration {
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        format: wgpu::TextureFormat::Bgra8Unorm,
        width: 64,
        height: 64,
        present_mode: wgpu::PresentMode::Fifo,
        desired_maximum_frame_latency: 2,
        alpha_mode: wgpu::CompositeAlphaMode::Auto,
        view_formats: vec![],
        color_space: Default::default(),
    };
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let _pipelines = Pipelines::new(&device, &config);
    let error = pollster::block_on(scope.pop());
    assert!(error.is_none(), "{error:?}");
}

/// Draws `quads` with the solid pipeline into a transparent `w`×`h`
/// target and reads back each pixel's alpha (0..=255), row by row.
/// `None` without a GPU.
fn render_solid_alpha(quads: &[QuadInstance], w: u32, h: u32) -> Option<Vec<u8>> {
    let rgba = render_solid_rgba(quads, w, h)?;
    Some(rgba.into_iter().map(|p| p[3]).collect())
}

/// Like [`render_solid_alpha`], with every channel of each pixel.
fn render_solid_rgba(quads: &[QuadInstance], w: u32, h: u32) -> Option<Vec<[u8; 4]>> {
    use wgpu::util::DeviceExt;
    render_rgba(w, h, |device, queue, pipelines, pass| {
        let vertices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::cast_slice(quads),
            usage: wgpu::BufferUsages::VERTEX,
        });
        pass.set_pipeline(&pipelines.solid);
        pass.set_bind_group(0, pipelines.no_backdrop().bind_group, &[]);
        pass.set_bind_group(2, &pipelines.dummy_solid_bind_group, &[]);
        set_test_clip(device, queue, pipelines, pass);
        pass.set_immediates(
            0,
            bytemuck::bytes_of(&SolidPushConstants {
                screen_size: [w as f32, h as f32],
                _pad: [0.0; 2],
                backdrop: [0.0; 4],
            }),
        );
        pass.set_vertex_buffer(0, vertices.slice(..));
        pass.draw(0..6, 0..quads.len() as u32);
    })
}

/// The clip of one round corner in the scene data that the tests here draw
/// with: the second there.
const ONE_CORNER: f32 = 5.0;

/// Binds a scene data that holds two clips: a 300×14 capsule, then at
/// [`ONE_CORNER`] a 20 px box at 10, 10.
fn set_test_clip(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    pipelines: &Pipelines,
    pass: &mut wgpu::RenderPass<'_>,
) {
    let clip = |pos: f32, half: [f32; 2], radii| super::super::clip::ClipShape {
        to_local: mtk_layout::Affine::translate(-pos - half[0], -pos - half[1]),
        half,
        radii,
        pixel: 1.0,
    };
    let mut data = super::super::scene_data::SceneData::default();
    assert_eq!(data.push_clip(&[clip(0.0, [150.0, 7.0], [7.0; 4])]), 1.0);
    let one_corner = clip(10.0, [10.0, 10.0], [0.0, 0.0, 8.0, 0.0]);
    assert_eq!(data.push_clip(&[one_corner]), ONE_CORNER);
    let mut buffer = SceneDataBuffer::new(device, &pipelines.scene_data_layout);
    buffer.upload(&mut data, queue);
    pass.set_bind_group(1, &buffer.bind_group, &[]);
}

/// Runs `draw` in a render pass over a transparent `w`×`h` target and
/// reads back every pixel, row by row. `None` without a GPU.
fn render_rgba(
    w: u32,
    h: u32,
    draw: impl FnOnce(&wgpu::Device, &wgpu::Queue, &Pipelines, &mut wgpu::RenderPass<'_>),
) -> Option<Vec<[u8; 4]>> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: wgpu::Features::IMMEDIATES,
        required_limits: adapter.limits(),
        ..Default::default()
    }))
    .ok()?;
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
    let bytes_per_row = (w * 4).div_ceil(256) * 256;
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: (bytes_per_row * h) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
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
        draw(&device, &queue, &pipelines, &mut pass);
    }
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

fn white_box(pos: [f32; 2], size: [f32; 2], radii: [f32; 4], clip: [f32; 4]) -> QuadInstance {
    color_box(pos, size, [1.0; 4], radii, clip)
}

fn color_box(
    pos: [f32; 2],
    size: [f32; 2],
    color: [f32; 4],
    radii: [f32; 4],
    clip: [f32; 4],
) -> QuadInstance {
    QuadInstance::solid(
        pos,
        size,
        color,
        radii,
        [0.0; 4],
        [0.0; 4],
        [0.0; 4],
        [0.0; 4],
        [0.0, 0.0, 0.0, 1.0],
        [0.0; 4],
        clip,
    )
}

/// A rounded `overflow: hidden` clip cuts a square fill to its shape, and
/// a single rounded corner may span the whole side (CSS radius scaling).
#[test]
fn test_solid_shader_rounded_clip_and_css_radii() {
    const W: u32 = 320;
    const H: u32 = 20;
    let unclipped = [-1.0; 4];
    // Fill near the end of a 300×14 capsule track: square ends.
    let mut fill = white_box([0.0, 0.0], [299.0, 14.0], [0.0; 4], [0.0, 0.0, 300.0, 14.0]);
    fill.effects[1] = 1.0;
    // A 4×14 box rounded on its left only, at x = 310. (Interior samples
    // stay a pixel in from the boxes' own anti-aliased edges.)
    let half_pill = white_box([310.0, 0.0], [4.0, 14.0], [7.0, 0.0, 0.0, 7.0], unclipped);
    let Some(alpha) = render_solid_alpha(&[fill, half_pill], W, H) else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    let at = |x: u32, y: u32| alpha[(y * W + x) as usize];

    // The fill follows the track's round start...
    assert_eq!(at(0, 0), 0, "fill pokes out of the round start");
    assert_eq!(at(1, 7), 255);
    assert_eq!(at(150, 1), 255);
    // ...and its square end stays inside the round end.
    assert_eq!(at(298, 1), 0, "fill pokes out of the round end");
    assert_eq!(at(297, 7), 255);

    // Left radius 7 on a 4 px wide box scales to 4: the curve spans the
    // whole width (clamping to half the width would leave a 2 px corner).
    assert!(at(310, 1) < 100, "corner too small: {}", at(310, 1));
    assert_eq!(at(311, 7), 255);
    assert_eq!(at(312, 1), 255, "square right corner");
}

/// Translucent colors blend like CSS, on sRGB-encoded values: white at
/// alpha 8 over `#101010` gives about `#171717`, not the `#363636` that
/// blending in linear light gives.
#[test]
fn test_translucent_colors_blend_like_css() {
    use crate::Color;
    let unclipped = [-1.0; 4];
    let backdrop = color_box(
        [0.0, 0.0],
        [8.0, 8.0],
        Color::from_rgba8(0x10, 0x10, 0x10, 255).into(),
        [0.0; 4],
        unclipped,
    );
    let tint = color_box(
        [0.0, 0.0],
        [8.0, 8.0],
        Color::white.with_alpha(8).into(),
        [0.0; 4],
        unclipped,
    );
    let Some(pixels) = render_solid_rgba(&[backdrop, tint], 8, 8) else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    // 16 × (1 − 8/255) + 255 × 8/255 = 23.5
    let [r, g, b, a] = pixels[4 * 8 + 4];
    assert!((23..=24).contains(&r), "r = {r}");
    assert_eq!((r, r, 255), (g, b, a));
}

/// Draws a 4×4 texture filled with `texel` through the texture pipeline,
/// over transparent black, and reads back one pixel. `None` without a GPU.
fn draw_texel(texel: [u8; 4], premultiplied: f32) -> Option<[u8; 4]> {
    let immediate = ImmediateData {
        pos: [0.0, 0.0],
        screen_size: [4.0, 4.0],
        quad_size: [4.0, 4.0],
        alpha: 1.0,
        premultiplied,
        border_radii: [0.0; 4],
        border_color: [0.0; 4],
        shadow_color: [0.0; 4],
        border_widths: [0.0; 4],
        shadow_offset: [0.0; 2],
        shadow_blur: 0.0,
        shadow_spread: 0.0,
        shadow_inset: 0.0,
        image_rect: [0.0; 4],
        transform: [1.0, 0.0, 0.0, 1.0],
        translate: [0.0; 2],
        clip_shapes: 0.0,
    };
    draw_texture(4, texel, immediate).map(|p| p[4 + 1])
}

/// Draws a 4×4 texture filled with `texel` as `immediate` says, on a square
/// target of side `side`. `None` without a GPU.
fn draw_texture(side: u32, texel: [u8; 4], immediate: ImmediateData) -> Option<Vec<[u8; 4]>> {
    render_rgba(side, side, |device, queue, pipelines, pass| {
        let size = wgpu::Extent3d {
            width: 4,
            height: 4,
            depth_or_array_layers: 1,
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        queue.write_texture(
            texture.as_image_copy(),
            &texel.repeat(16),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4 * 4),
                rows_per_image: Some(4),
            },
            size,
        );
        let view = texture.create_view(&Default::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipelines.texture_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&pipelines.texture_sampler),
                },
            ],
        });
        set_test_clip(device, queue, pipelines, pass);
        pass.set_pipeline(&pipelines.texture);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.set_immediates(0, bytemuck::bytes_of(&TextureConstants::from(&immediate)));
        pass.draw(0..6, 0..1);
    })
}

/// An SVG raster is premultiplied (resvg): its anti-aliased edges keep
/// their coverage. A white pixel at half coverage, stored as
/// (128, 128, 128, 128), comes out at 128 over transparent black, not
/// at 64 as when the alpha is applied twice, which broke thin strokes
/// up. The same texel read as straight alpha (an image) stays as before.
#[test]
fn test_premultiplied_textures_keep_their_coverage() {
    let Some(svg) = draw_texel([128; 4], 1.0) else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    let image = draw_texel([128; 4], 0.0).unwrap();
    assert!(
        (127..=129).contains(&svg[0]),
        "premultiplied texel: {svg:?}"
    );
    assert!((63..=65).contains(&image[0]), "straight texel: {image:?}");
}

/// A GPU canvas marked premultiplied: its painter blended premultiplied
/// linear colors into an sRGB target, so a texel holds the encoding of
/// (linear color × alpha). Linear 0.2 at half alpha is stored as
/// encode(0.1) = 89. Decoded, divided and encoded again it is
/// encode(0.2) = 124, at half alpha 62 over transparent black. Divided
/// in encoded space (as SVGs are) it would be 89, and read as straight
/// alpha 44.
#[test]
fn test_premultiplied_gpu_canvas_divides_in_linear_light() {
    let texel = [89, 89, 89, 128];
    let Some(canvas) = draw_texel(texel, 2.0) else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    assert!(
        (61..=63).contains(&canvas[0]),
        "gpu canvas texel: {canvas:?}"
    );
    assert_eq!(canvas[3], 128);
    let encoded = draw_texel(texel, 1.0).unwrap();
    assert!(
        (88..=90).contains(&encoded[0]),
        "encoded division: {encoded:?}"
    );
    let straight = draw_texel(texel, 0.0).unwrap();
    assert!(
        (43..=45).contains(&straight[0]),
        "straight texel: {straight:?}"
    );
}

/// Draws a white 20×20 texture over a 40×40 target with `change` made to how.
fn draw_box(change: impl FnOnce(&mut ImmediateData)) -> Option<Vec<[u8; 4]>> {
    let mut immediate = ImmediateData {
        pos: [10.0, 10.0],
        screen_size: [40.0, 40.0],
        quad_size: [20.0, 20.0],
        alpha: 1.0,
        premultiplied: 0.0,
        border_radii: [0.0; 4],
        border_color: [0.0; 4],
        shadow_color: [0.0; 4],
        border_widths: [0.0; 4],
        shadow_offset: [0.0; 2],
        shadow_blur: 0.0,
        shadow_spread: 0.0,
        shadow_inset: 0.0,
        image_rect: [0.0; 4],
        transform: [1.0, 0.0, 0.0, 1.0],
        translate: [0.0; 2],
        clip_shapes: 0.0,
    };
    change(&mut immediate);
    draw_texture(40, [255; 4], immediate)
}

/// What is packed for the shader comes out whole: each corner and side its
/// own, lengths of both signs, and colors.
#[test]
fn test_texture_constants_survive_packing() {
    let at = |p: &[[u8; 4]], x: usize, y: usize| p[y * 40 + x];

    // A huge radius means a round corner, and only the asked one is.
    let Some(p) = draw_box(|d| d.border_radii = [0.0, 9999.0, 0.0, 0.0]) else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    assert_eq!(at(&p, 11, 11)[3], 255);
    assert_eq!(at(&p, 28, 11)[3], 0);
    assert_eq!(at(&p, 28, 28)[3], 255);

    // Top 2, right 4, bottom 0, left 6, half-transparent blue.
    let p = draw_box(|d| {
        d.border_widths = [2.0, 4.0, 0.0, 6.0];
        d.border_color = [0.0, 0.0, 1.0, 1.0];
        d.alpha = 0.5;
    })
    .unwrap();
    // Anti-aliasing leaves a little white next to the edge.
    let blue = |x, y| at(&p, x, y)[0] < 32;
    assert!(blue(20, 11) && !blue(20, 13));
    assert!(blue(27, 20) && !blue(24, 20));
    assert!(blue(14, 20) && !blue(17, 20));
    assert!(!blue(20, 28));
    assert!((127..=128).contains(&at(&p, 20, 20)[3]));

    // A sharp red shadow, up and to the right, one pixel smaller all round.
    let p = draw_box(|d| {
        d.shadow_color = [1.0, 0.0, 0.0, 1.0];
        d.shadow_offset = [6.0, -5.0];
        d.shadow_spread = -1.0;
    })
    .unwrap();
    assert_eq!(at(&p, 33, 15), [255, 0, 0, 255]);
    assert_eq!(at(&p, 36, 15)[3], 0);
    assert_eq!(at(&p, 25, 7), [255, 0, 0, 255]);
    assert_eq!(at(&p, 25, 4)[3], 0);
    assert_eq!(at(&p, 7, 20)[3], 0);

    // A clip with one round corner.
    let p = draw_box(|d| {
        d.clip_shapes = ONE_CORNER;
    })
    .unwrap();
    assert_eq!(at(&p, 28, 28)[3], 0);
    assert_eq!(at(&p, 11, 28)[3], 255);
}
