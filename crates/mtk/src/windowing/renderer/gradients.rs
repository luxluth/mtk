//! The color stops of the gradients that boxes are filled with, in one storage
//! buffer: a quad holds only where its own start there, so that a gradient has
//! as many as it likes.

use crate::colors::ColorStop;
use bytemuck::{Pod, Zeroable};
use std::hash::BuildHasher;

/// `ColorStop` as `shaders/solid.wgsl` reads it.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
struct GpuStop {
    color: [f32; 4],
    position: f32,
    _pad: [f32; 3],
}

/// Stops are only ever added, and equal lists share their place. Until
/// [`Self::begin_build`] empties the buffer, two quads with the same range thus
/// have the same gradient: what compares quads needs not look at the stops.
pub struct GradientStops {
    stops: Vec<GpuStop>,
    /// How many of `stops` the GPU has.
    uploaded: usize,
    /// Where each list starts, by its hash.
    starts: foldhash::HashMap<u64, u32>,
    /// Past this many stops, the next build starts from none.
    limit: usize,
    /// Whether `stops` holds only those of the last build.
    emptied: bool,
}

impl GradientStops {
    /// An animated gradient leaves new stops each frame: this many (128 KiB)
    /// before they are thrown away.
    const MIN_LIMIT: usize = 4096;

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.stops.len()
    }

    /// Whether stops no longer drawn take too much room: the scene must be
    /// built again, for [`Self::begin_build`] to throw them away.
    pub fn is_full(&self) -> bool {
        self.stops.len() > self.limit
    }

    /// Before every quad of the scene is made again. Returns whether the
    /// ranges of earlier quads now mean something else.
    pub fn begin_build(&mut self) -> bool {
        if !self.is_full() {
            return false;
        }
        self.stops.clear();
        self.starts.clear();
        self.uploaded = 0;
        self.emptied = true;
        true
    }

    /// The range (start, count) of `stops` in the buffer.
    pub fn push(&mut self, stops: &[ColorStop]) -> [u32; 2] {
        let start = self.stops.len();
        // As in CSS, a stop placed before the one it follows moves onto it.
        let mut last = f32::NEG_INFINITY;
        self.stops.extend(stops.iter().map(|s| {
            last = last.max(s.position);
            GpuStop {
                color: s.color.into(),
                position: last,
                _pad: [0.0; 3],
            }
        }));
        let count = stops.len();
        let added = &self.stops[start..];
        let hash = foldhash::fast::FixedState::default()
            .hash_one(bytemuck::cast_slice::<GpuStop, u8>(added));
        if let Some(&known) = self.starts.get(&hash) {
            let at = known as usize;
            if self.stops[..start].get(at..at + count) == Some(added) {
                self.stops.truncate(start);
                return [known, count as u32];
            }
        }
        self.starts.insert(hash, start as u32);
        [start as u32, count as u32]
    }
}

impl Default for GradientStops {
    fn default() -> Self {
        Self {
            stops: Vec::new(),
            uploaded: 0,
            starts: Default::default(),
            limit: Self::MIN_LIMIT,
            emptied: false,
        }
    }
}

/// The [`GradientStops`] on the GPU.
pub struct GradientBuffer {
    device: wgpu::Device,
    layout: wgpu::BindGroupLayout,
    buffer: wgpu::Buffer,
    pub bind_group: wgpu::BindGroup,
    /// Stops the buffer has room for.
    capacity: usize,
}

impl GradientBuffer {
    pub fn new(device: &wgpu::Device, layout: &wgpu::BindGroupLayout) -> Self {
        let capacity = 256;
        let (buffer, bind_group) = Self::create_buffer(device, layout, capacity);
        Self {
            device: device.clone(),
            layout: layout.clone(),
            buffer,
            bind_group,
            capacity,
        }
    }

    pub fn bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Gradient Stops Bind Group Layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        })
    }

    fn create_buffer(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        capacity: usize,
    ) -> (wgpu::Buffer, wgpu::BindGroup) {
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Gradient Stops Buffer"),
            size: (capacity * std::mem::size_of::<GpuStop>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Gradient Stops Bind Group"),
            layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            }],
        });
        (buffer, bind_group)
    }

    /// Sends the stops added since the last call.
    pub fn upload(&mut self, gradients: &mut GradientStops, queue: &wgpu::Queue) {
        let count = gradients.stops.len();
        if gradients.emptied {
            // Room for as many again: a scene with this many gradients must
            // not be built from nothing each frame.
            gradients.limit = GradientStops::MIN_LIMIT.max(count * 2);
            gradients.emptied = false;
        }
        if count > self.capacity {
            self.capacity = count * 2;
            (self.buffer, self.bind_group) =
                Self::create_buffer(&self.device, &self.layout, self.capacity);
            gradients.uploaded = 0;
        }
        let new = &gradients.stops[gradients.uploaded..];
        if !new.is_empty() {
            let offset = (gradients.uploaded * std::mem::size_of::<GpuStop>()) as u64;
            queue.write_buffer(&self.buffer, offset, bytemuck::cast_slice(new));
            gradients.uploaded = count;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Color;

    #[test]
    fn test_equal_stops_share_a_range_and_old_ones_are_thrown_away() {
        let Some((device, queue)) = super::super::dirty_caching_tests::test_gpu() else {
            return;
        };
        let layout = GradientBuffer::bind_group_layout(&device);
        let mut buffer = GradientBuffer::new(&device, &layout);
        let mut pool = GradientStops::default();
        let list = |p: f32| {
            [
                ColorStop::new(0.0, Color::red),
                ColorStop::new(p, Color::blue),
            ]
        };
        let a = pool.push(&list(0.5));
        let b = pool.push(&list(0.6));
        assert_ne!(a, b);
        assert_eq!(pool.push(&list(0.5)), a);
        assert_eq!(pool.push(&list(0.6)), b);
        // Out of order: the second moves onto the first.
        let [at, _] = pool.push(&[
            ColorStop::new(0.4, Color::red),
            ColorStop::new(0.1, Color::blue),
        ]);
        assert_eq!(pool.stops[at as usize + 1].position, 0.4);
        assert!(!pool.begin_build());

        let mut i = 0;
        while !pool.is_full() {
            i += 1;
            pool.push(&list(i as f32));
            buffer.upload(&mut pool, &queue);
        }
        assert!(pool.begin_build());
        // More than the limit in one scene: the next build keeps them.
        for i in 0..GradientStops::MIN_LIMIT {
            pool.push(&list(i as f32));
        }
        buffer.upload(&mut pool, &queue);
        assert!(!pool.is_full());
    }
}
