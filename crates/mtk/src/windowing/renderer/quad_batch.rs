use super::scene_data::{SceneData, SceneDataBuffer};
use bytemuck::{Pod, Zeroable};

/// GPU vertex attribute layout and per-instance data for solid quads.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct QuadInstance {
    pub pos: [f32; 2],
    pub quad_size: [f32; 2],
    pub color: [f32; 4],
    pub border_radii: [f32; 4], // tl, tr, br, bl
    pub border_color: [f32; 4],
    pub border_widths: [f32; 4], // top, right, bottom, left
    pub shadow_color: [f32; 4],
    pub shadow_offset: [f32; 4], // offset_x, offset_y, blur_radius, spread_radius
    pub shadow_params: [f32; 4], // inset (1.0 or 0.0), translate_x, translate_y, alpha
    pub effects: [f32; 4], // vibrancy, clip shapes (see SceneData::push_clip), frosted glass, background clip
    pub clip_rect: [f32; 4], // clip_x, clip_y, clip_w, clip_h (w<=0 or h<=0 disables clipping)
    pub gradient_params: [f32; 4], // type (0=solid, 1=linear, 2=radial, 3=icon), angle/center_x, center_y, radius; an icon's place in its atlas
    pub padding_widths: [f32; 4],  // top, right, bottom, left
    /// Linear part (a, b, c, d) of the transform from the box's physical
    /// layout coordinates to the screen; its translation is in `shadow_params`.
    pub transform: [f32; 4],
    /// Where the gradient's stops start in the [`SceneData`], and how many, or
    /// the width and height of the icon in its atlas.
    pub gradient_range: [u32; 2],
}

impl QuadInstance {
    // Of the 16 attributes a GPU may be limited to; `pos` and `quad_size` are
    // read as one vec4.
    pub const ATTRIBS: [wgpu::VertexAttribute; 14] = [
        // 0: pos, quad_size
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x4,
            offset: 0,
            shader_location: 0,
        },
        // 1: transform (linear part)
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x4,
            offset: 192,
            shader_location: 1,
        },
        // 2: color
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x4,
            offset: 16,
            shader_location: 2,
        },
        // 3: border_radii
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x4,
            offset: 32,
            shader_location: 3,
        },
        // 4: border_color
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x4,
            offset: 48,
            shader_location: 4,
        },
        // 5: border_widths
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x4,
            offset: 64,
            shader_location: 5,
        },
        // 6: shadow_color
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x4,
            offset: 80,
            shader_location: 6,
        },
        // 7: shadow_offset
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x4,
            offset: 96,
            shader_location: 7,
        },
        // 8: shadow_params
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x4,
            offset: 112,
            shader_location: 8,
        },
        // 9: effects
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x4,
            offset: 128,
            shader_location: 9,
        },
        // 10: clip_rect
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x4,
            offset: 144,
            shader_location: 10,
        },
        // 11: gradient_params
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x4,
            offset: 160,
            shader_location: 11,
        },
        // 12: padding_widths
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x4,
            offset: 176,
            shader_location: 12,
        },
        // 13: gradient_range
        wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Uint32x2,
            offset: 208,
            shader_location: 13,
        },
    ];

    pub fn solid(
        pos: [f32; 2],
        quad_size: [f32; 2],
        color: [f32; 4],
        border_radii: [f32; 4],
        border_color: [f32; 4],
        border_widths: [f32; 4],
        shadow_color: [f32; 4],
        shadow_offset: [f32; 4],
        shadow_params: [f32; 4],
        effects: [f32; 4],
        clip_rect: [f32; 4],
    ) -> Self {
        Self {
            pos,
            quad_size,
            color,
            border_radii,
            border_color,
            border_widths,
            shadow_color,
            shadow_offset,
            shadow_params,
            effects,
            clip_rect,
            gradient_params: [0.0; 4],
            padding_widths: [0.0; 4],
            transform: [1.0, 0.0, 0.0, 1.0],
            gradient_range: [0; 2],
        }
    }

    /// Draws the quad through `m` (physical layout space to screen).
    pub fn with_transform(mut self, m: &mtk_layout::Affine) -> Self {
        self.transform = [m.a, m.b, m.c, m.d];
        self.shadow_params[1] = m.e;
        self.shadow_params[2] = m.f;
        self
    }

    pub fn desc() -> wgpu::VertexBufferLayout<'static> {
        wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Self>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &Self::ATTRIBS,
        }
    }
}

/// Push constant containing screen dimensions for vertex NDC transformation.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct SolidPushConstants {
    pub screen_size: [f32; 2],
    pub _pad: [f32; 2],
    /// See `glass::Backdrop::place`.
    pub backdrop: [f32; 4],
}

/// Push constants for `text.wgsl`.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct TextPushConstants {
    pub screen_size: [f32; 2],
    /// See `SceneData::push_clip`.
    pub clip_shapes: f32,
    pub _pad: f32,
}

/// Manages dynamic GPU vertex buffer allocation for batched quads.
pub struct QuadBatch {
    pub buffer: wgpu::Buffer,
    pub capacity: usize,
    /// The gradients and clip shapes that what is drawn refers to.
    pub scene_data: SceneData,
    pub scene_data_buffer: SceneDataBuffer,
}

impl QuadBatch {
    pub fn new(device: &wgpu::Device, scene_data_layout: &wgpu::BindGroupLayout) -> Self {
        let capacity = 1024;
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Quad Instance Vertex Buffer"),
            size: (capacity * std::mem::size_of::<QuadInstance>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        Self {
            buffer,
            capacity,
            scene_data: SceneData::default(),
            scene_data_buffer: SceneDataBuffer::new(device, scene_data_layout),
        }
    }

    pub fn ensure_capacity(&mut self, device: &wgpu::Device, count: usize) {
        if count > self.capacity {
            self.capacity = (count * 2).max(1024);
            self.buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Quad Instance Vertex Buffer"),
                size: (self.capacity * std::mem::size_of::<QuadInstance>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }
    }

    /// Sends the scene data added since the last call, before anything is drawn.
    pub fn upload_scene_data(&mut self, queue: &wgpu::Queue) {
        self.scene_data_buffer.upload(&mut self.scene_data, queue);
    }

    pub fn upload(&self, queue: &wgpu::Queue, instances: &[QuadInstance]) {
        if !instances.is_empty() {
            queue.write_buffer(&self.buffer, 0, bytemuck::cast_slice(instances));
        }
    }

    pub fn upload_range(&self, queue: &wgpu::Queue, start: usize, instances: &[QuadInstance]) {
        if !instances.is_empty() {
            let byte_offset = (start * std::mem::size_of::<QuadInstance>()) as u64;
            queue.write_buffer(&self.buffer, byte_offset, bytemuck::cast_slice(instances));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_quad_instance_layout() {
        assert_eq!(std::mem::size_of::<QuadInstance>(), 216);
        assert_eq!(std::mem::align_of::<QuadInstance>(), 4);
        assert_eq!(std::mem::size_of::<SolidPushConstants>(), 32);

        let desc = QuadInstance::desc();
        assert_eq!(desc.array_stride, 216);
        assert_eq!(desc.step_mode, wgpu::VertexStepMode::Instance);

        // pos and quad_size are read as one vec4.
        use std::mem::offset_of;
        let offsets = [
            offset_of!(QuadInstance, pos),
            offset_of!(QuadInstance, transform),
            offset_of!(QuadInstance, color),
            offset_of!(QuadInstance, border_radii),
            offset_of!(QuadInstance, border_color),
            offset_of!(QuadInstance, border_widths),
            offset_of!(QuadInstance, shadow_color),
            offset_of!(QuadInstance, shadow_offset),
            offset_of!(QuadInstance, shadow_params),
            offset_of!(QuadInstance, effects),
            offset_of!(QuadInstance, clip_rect),
            offset_of!(QuadInstance, gradient_params),
            offset_of!(QuadInstance, padding_widths),
            offset_of!(QuadInstance, gradient_range),
        ];
        assert_eq!(desc.attributes.len(), offsets.len());
        for (i, (attribute, offset)) in desc.attributes.iter().zip(offsets).enumerate() {
            assert_eq!(attribute.shader_location, i as u32);
            assert_eq!(attribute.offset, offset as u64, "location {i}");
        }
    }
}
