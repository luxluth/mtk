use super::quad_batch::{QuadInstance, SolidPushConstants};
use bytemuck::{Pod, Zeroable};
use std::borrow::Cow;

/// Immediate push constant data for solid and texture shader pipelines.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct ImmediateData {
    pub color: [f32; 4],
    pub pos: [f32; 2],
    pub screen_size: [f32; 2],
    pub quad_size: [f32; 2],
    pub alpha: f32,
    /// 1 when the texture holds premultiplied colors (an SVG raster from
    /// resvg, a premultiplied pixel canvas): the shader divides them back
    /// out before blending. 2 when they were premultiplied in linear light
    /// and then sRGB-encoded (a premultiplied GPU canvas): the shader
    /// decodes, divides, and encodes again. 0 for straight alpha (images,
    /// canvases by default).
    pub premultiplied: f32,
    pub border_radii: [f32; 4], // tl, tr, br, bl
    pub border_color: [f32; 4],
    pub shadow_color: [f32; 4],
    pub border_widths: [f32; 4], // top, right, bottom, left
    pub shadow_offset: [f32; 2],
    pub shadow_blur: f32,
    pub shadow_spread: f32,
    pub shadow_inset: f32,
    pub vibrancy: f32,
    pub vibrancy_darkness: f32,
    pub passes: f32,
    /// Where the image lands inside the box (x, y, w, h from its top-left, in
    /// physical pixels), from its `ObjectFit`. Zero width: the whole box.
    pub image_rect: [f32; 4],
    /// Linear part (a, b, c, d) of the transform from physical layout
    /// coordinates to the screen.
    pub transform: [f32; 4],
    pub translate: [f32; 2],
    pub _pad1: [f32; 2],
    /// The clip rectangle (x, y, w, h, physical screen pixels) when it has
    /// round corners; the scissor already clips to its box.
    pub clip_rect: [f32; 4],
    /// The clip's corner radii (tl, tr, br, bl, physical pixels); all zero
    /// for a square clip.
    pub clip_radii: [f32; 4],
}

impl ImmediateData {
    /// Draws through `m` (physical layout space to screen).
    pub fn with_transform(mut self, m: &mtk_layout::Affine) -> Self {
        self.transform = [m.a, m.b, m.c, m.d];
        self.translate = [m.e, m.f];
        self
    }
}

// The WGSL struct rounds up to a multiple of 16 bytes: keep the layouts equal.
const _: () = assert!(std::mem::size_of::<ImmediateData>() == 224);

/// GPU Render Pipelines and associated Bind Group Layouts.
pub struct Pipelines {
    pub solid: wgpu::RenderPipeline,
    pub text: wgpu::RenderPipeline,
    pub texture: wgpu::RenderPipeline,
    pub blit: wgpu::RenderPipeline,
    pub clear_rect: wgpu::RenderPipeline,

    pub solid_bind_group_layout: wgpu::BindGroupLayout,
    pub dummy_solid_bind_group: wgpu::BindGroup,
    pub text_bind_group_layout: wgpu::BindGroupLayout,
    pub texture_bind_group_layout: wgpu::BindGroupLayout,
    pub texture_sampler: wgpu::Sampler,
}

impl Pipelines {
    pub fn new(device: &wgpu::Device, config: &wgpu::SurfaceConfiguration) -> Self {
        // 1. Shaders
        let solid_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Solid Shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(include_str!("shaders/solid.wgsl"))),
        });

        let text_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Text Shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(include_str!("shaders/text.wgsl"))),
        });

        let texture_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Texture Shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(include_str!("shaders/texture.wgsl"))),
        });

        let blit_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Blit Shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(include_str!("shaders/blit.wgsl"))),
        });

        let clear_rect_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Clear Rect Shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(include_str!(
                "shaders/clear_rect.wgsl"
            ))),
        });

        // 2. Bind Group Layouts
        let solid_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Solid Pipeline Bind Group Layout (Frosted Texture & Sampler)"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });

        let text_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Text Bind Group Layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::VERTEX,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage { read_only: true },
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });

        let texture_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Texture Bind Group Layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });

        let texture_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Texture Sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });

        // 3. Fallback dummy texture for solid pipeline when no blur is sampled
        let dummy_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Dummy Solid Texture"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: config.format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let dummy_view = dummy_texture.create_view(&wgpu::TextureViewDescriptor::default());
        let dummy_solid_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Dummy Solid Bind Group"),
            layout: &solid_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&dummy_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&texture_sampler),
                },
            ],
        });

        // 4. Pipeline Layouts
        let solid_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Solid Pipeline Layout"),
                bind_group_layouts: &[Some(&solid_bind_group_layout)],
                immediate_size: std::mem::size_of::<SolidPushConstants>() as u32,
            });

        let text_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Text Pipeline Layout"),
            bind_group_layouts: &[Some(&text_bind_group_layout)],
            immediate_size: 8, // pc.screen_size: vec2<f32>
        });

        let texture_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Texture Pipeline Layout"),
                bind_group_layouts: &[Some(&texture_bind_group_layout)],
                immediate_size: std::mem::size_of::<ImmediateData>() as u32,
            });

        let blit_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Blit Pipeline Layout"),
            bind_group_layouts: &[Some(&texture_bind_group_layout)],
            immediate_size: 0,
        });

        let clear_rect_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Clear Rect Pipeline Layout"),
                bind_group_layouts: &[],
                immediate_size: 0,
            });

        // 5. Render Pipelines
        let solid = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Solid Pipeline"),
            layout: Some(&solid_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &solid_shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(QuadInstance::desc())],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &solid_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: config.format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None,
                unclipped_depth: false,
                polygon_mode: wgpu::PolygonMode::Fill,
                conservative: false,
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let text = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Text Pipeline"),
            layout: Some(&text_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &text_shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &text_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: config.format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None,
                unclipped_depth: false,
                polygon_mode: wgpu::PolygonMode::Fill,
                conservative: false,
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let texture = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Texture Pipeline"),
            layout: Some(&texture_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &texture_shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &texture_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: config.format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None,
                unclipped_depth: false,
                polygon_mode: wgpu::PolygonMode::Fill,
                conservative: false,
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let blit = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Blit Pipeline"),
            layout: Some(&blit_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &blit_shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &blit_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: config.format,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let clear_rect = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Clear Rect Pipeline"),
            layout: Some(&clear_rect_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &clear_rect_shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &clear_rect_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: config.format,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        Self {
            solid,
            text,
            texture,
            blit,
            clear_rect,
            solid_bind_group_layout,
            dummy_solid_bind_group,
            text_bind_group_layout,
            texture_bind_group_layout,
            texture_sampler,
        }
    }
}

#[cfg(test)]
mod tests {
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
        let (device, _queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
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
        render_rgba(w, h, |device, _, pipelines, pass| {
            let vertices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents: bytemuck::cast_slice(quads),
                usage: wgpu::BufferUsages::VERTEX,
            });
            pass.set_pipeline(&pipelines.solid);
            pass.set_bind_group(0, &pipelines.dummy_solid_bind_group, &[]);
            pass.set_immediates(
                0,
                bytemuck::bytes_of(&SolidPushConstants {
                    screen_size: [w as f32, h as f32],
                }),
            );
            pass.set_vertex_buffer(0, vertices.slice(..));
            pass.draw(0..6, 0..quads.len() as u32);
        })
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
        let packed = super::super::pack_clip_radii([7.0; 4]);
        fill.effects[1] = packed[0];
        fill.effects[2] = packed[1];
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
        render_rgba(4, 4, |device, queue, pipelines, pass| {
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
            let immediate = ImmediateData {
                color: [1.0; 4],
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
                vibrancy: 0.0,
                vibrancy_darkness: 0.0,
                passes: 0.0,
                image_rect: [0.0; 4],
                transform: [1.0, 0.0, 0.0, 1.0],
                translate: [0.0; 2],
                _pad1: [0.0; 2],
                clip_rect: [0.0; 4],
                clip_radii: [0.0; 4],
            };
            pass.set_pipeline(&pipelines.texture);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.set_immediates(0, bytemuck::bytes_of(&immediate));
            pass.draw(0..6, 0..1);
        })
        .map(|p| p[4 + 1])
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
}
