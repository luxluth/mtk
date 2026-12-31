use super::clip::css_corner_radii;
use super::quad_batch::{QuadInstance, SolidPushConstants, TextPushConstants};
use super::scene_data::SceneDataBuffer;
use bytemuck::{Pod, Zeroable};
use std::borrow::Cow;

/// How a texture is drawn: its box, and what goes around it. The shader gets
/// it as [`TextureConstants`].
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct ImmediateData {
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
    /// Where the image lands inside the box (x, y, w, h from its top-left, in
    /// physical pixels), from its `ObjectFit`. Zero width: the whole box.
    pub image_rect: [f32; 4],
    /// Linear part (a, b, c, d) of the transform from physical layout
    /// coordinates to the screen.
    pub transform: [f32; 4],
    pub translate: [f32; 2],
    /// The shapes of its clip (see `SceneData::push_clip`); the scissor clips to
    /// the clip's box.
    pub clip_shapes: f32,
}

impl ImmediateData {
    /// Draws through `m` (physical layout space to screen).
    pub fn with_transform(mut self, m: &mtk_layout::Affine) -> Self {
        self.transform = [m.a, m.b, m.c, m.d];
        self.translate = [m.e, m.f];
        self
    }
}

/// [`ImmediateData`] as `shaders/texture.wgsl` reads it, packed into the 128
/// bytes that DirectX 12 allows. Lengths take 16 bits, in sixteenths of a
/// pixel, and so does each channel of a color.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct TextureConstants {
    transform: [f32; 4],
    image_rect: [f32; 4],
    border_radii: [u32; 2],
    border_color: [u32; 2],
    shadow_color: [u32; 2],
    pos: [f32; 2],
    quad_size: [f32; 2],
    translate: [f32; 2],
    border_widths: [u32; 2],
    shadow_offset: u32,
    /// Blur, then spread.
    shadow_size: u32,
    /// Whole pixels.
    screen_size: u32,
    /// Bits 0 and 1: `premultiplied`; bit 2: an inset shadow; the upper
    /// half: `alpha`.
    params: u32,
    clip_shapes: f32,
    _pad: [f32; 3],
}

const _: () = assert!(std::mem::size_of::<TextureConstants>() <= 128);

impl From<&ImmediateData> for TextureConstants {
    fn from(d: &ImmediateData) -> Self {
        let pair = |low: u16, high: u16| low as u32 | (high as u32) << 16;
        let length = |v: f32| (v * 16.0).round() as u16;
        let signed = |v: f32| (v * 16.0).round() as i16 as u16;
        let unit = |v: f32| (v * 65535.0).round() as u16;
        let four = |v: [u16; 4]| [pair(v[0], v[1]), pair(v[2], v[3])];
        let [w, h] = d.quad_size;
        Self {
            transform: d.transform,
            image_rect: d.image_rect,
            // A radius may be huge, to mean "round": it is cut to the box here.
            border_radii: four(css_corner_radii(d.border_radii, w, h).map(length)),
            border_color: four(d.border_color.map(unit)),
            shadow_color: four(d.shadow_color.map(unit)),
            pos: d.pos,
            quad_size: d.quad_size,
            translate: d.translate,
            border_widths: four(d.border_widths.map(length)),
            shadow_offset: pair(signed(d.shadow_offset[0]), signed(d.shadow_offset[1])),
            shadow_size: pair(length(d.shadow_blur), signed(d.shadow_spread)),
            screen_size: pair(d.screen_size[0] as u16, d.screen_size[1] as u16),
            params: pair(
                d.premultiplied as u16 | (u16::from(d.shadow_inset > 0.5) << 2),
                unit(d.alpha),
            ),
            clip_shapes: d.clip_shapes,
            _pad: [0.0; 3],
        }
    }
}

/// GPU Render Pipelines and associated Bind Group Layouts.
pub struct Pipelines {
    pub solid: wgpu::RenderPipeline,
    pub text: wgpu::RenderPipeline,
    pub texture: wgpu::RenderPipeline,
    pub blit: wgpu::RenderPipeline,
    pub clear_rect: wgpu::RenderPipeline,

    pub solid_bind_group_layout: wgpu::BindGroupLayout,
    pub dummy_solid_bind_group: wgpu::BindGroup,
    pub scene_data_layout: wgpu::BindGroupLayout,
    pub text_bind_group_layout: wgpu::BindGroupLayout,
    pub texture_bind_group_layout: wgpu::BindGroupLayout,
    pub texture_sampler: wgpu::Sampler,
}

impl Pipelines {
    pub fn new(device: &wgpu::Device, config: &wgpu::SurfaceConfiguration) -> Self {
        // 1. Shaders
        let solid_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Solid Shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(concat!(
                include_str!("shaders/solid.wgsl"),
                include_str!("shaders/shared.wgsl")
            ))),
        });

        let text_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Text Shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(concat!(
                include_str!("shaders/text.wgsl"),
                include_str!("shaders/shared.wgsl")
            ))),
        });

        let texture_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Texture Shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(concat!(
                include_str!("shaders/texture.wgsl"),
                include_str!("shaders/shared.wgsl")
            ))),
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

        let scene_data_layout = SceneDataBuffer::bind_group_layout(device);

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
                bind_group_layouts: &[Some(&solid_bind_group_layout), Some(&scene_data_layout)],
                immediate_size: std::mem::size_of::<SolidPushConstants>() as u32,
            });

        let text_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Text Pipeline Layout"),
            bind_group_layouts: &[Some(&text_bind_group_layout), Some(&scene_data_layout)],
            immediate_size: std::mem::size_of::<TextPushConstants>() as u32,
        });

        let texture_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Texture Pipeline Layout"),
                bind_group_layouts: &[Some(&texture_bind_group_layout), Some(&scene_data_layout)],
                immediate_size: std::mem::size_of::<TextureConstants>() as u32,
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
            scene_data_layout,
            text_bind_group_layout,
            texture_bind_group_layout,
            texture_sampler,
        }
    }
}

#[cfg(test)]
mod tests;
