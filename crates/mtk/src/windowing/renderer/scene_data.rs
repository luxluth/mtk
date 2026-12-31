//! What the shaders read from one storage buffer, as many of them as a box
//! needs: the color stops of the gradients that boxes are filled with, and the
//! shapes of the clips that everything is drawn through. A box holds only
//! where its own start there.

use super::clip::ClipShape;
use crate::colors::ColorStop;
use std::hash::BuildHasher;

/// The unit of the buffer, as `shaders/shared.wgsl` reads it.
type Row = [f32; 4];

/// Rows are only ever added, and equal runs of them share their place. Until
/// [`Self::begin_build`] empties the buffer, two quads with the same start thus
/// have the same gradient and clip: what compares quads needs not look here.
pub struct SceneData {
    rows: Vec<Row>,
    /// How many of `rows` the GPU has.
    uploaded: usize,
    /// Where each run starts, by its hash.
    starts: foldhash::HashMap<u64, u32>,
    /// Past this many rows, the next build starts from none.
    limit: usize,
    /// Whether `rows` holds only those of the last build.
    emptied: bool,
}

impl SceneData {
    /// An animated gradient or clip leaves new rows each frame: this many
    /// (128 KiB) before they are thrown away.
    const MIN_LIMIT: usize = 8192;

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// Whether rows no longer used take too much room: the scene must be
    /// built again, for [`Self::begin_build`] to throw them away.
    pub fn is_full(&self) -> bool {
        self.rows.len() > self.limit
    }

    /// Before every quad of the scene is made again. Returns whether the
    /// starts that earlier quads hold now mean something else.
    pub fn begin_build(&mut self) -> bool {
        if !self.is_full() {
            return false;
        }
        self.rows.clear();
        self.starts.clear();
        self.uploaded = 0;
        self.emptied = true;
        true
    }

    /// Where the rows from `start` on are: there, or where equal ones already
    /// were.
    fn share(&mut self, start: usize) -> u32 {
        let added = &self.rows[start..];
        let hash =
            foldhash::fast::FixedState::default().hash_one(bytemuck::cast_slice::<Row, u8>(added));
        if let Some(&known) = self.starts.get(&hash) {
            let at = known as usize;
            if self.rows[..start].get(at..at + added.len()) == Some(added) {
                self.rows.truncate(start);
                return known;
            }
        }
        self.starts.insert(hash, start as u32);
        start as u32
    }

    /// Where the gradient of `stops` starts, and how many it has.
    pub fn push_gradient(&mut self, stops: &[ColorStop]) -> [u32; 2] {
        let start = self.rows.len();
        // As in CSS, a stop placed before the one it follows moves onto it.
        let mut last = f32::NEG_INFINITY;
        for s in stops {
            last = last.max(s.position);
            self.rows.push(s.color.into());
            self.rows.push([last, 0.0, 0.0, 0.0]);
        }
        [self.share(start), stops.len() as u32]
    }

    /// What leads the shaders to `shapes`, each linked to the next. 0 when
    /// there is none. A whole number, which a float holds exactly.
    pub fn push_clip(&mut self, shapes: &[ClipShape]) -> f32 {
        let mut link = 0.0;
        for shape in shapes.iter().rev() {
            let start = self.rows.len();
            let m = &shape.to_local;
            self.rows.extend([
                [m.a, m.b, m.c, m.d],
                [m.e, m.f, shape.half[0], shape.half[1]],
                shape.radii,
                [link, shape.pixel, 0.0, 0.0],
            ]);
            link = (self.share(start) + 1) as f32;
        }
        link
    }
}

impl Default for SceneData {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            uploaded: 0,
            starts: Default::default(),
            limit: Self::MIN_LIMIT,
            emptied: false,
        }
    }
}

/// The [`SceneData`] on the GPU.
pub struct SceneDataBuffer {
    device: wgpu::Device,
    layout: wgpu::BindGroupLayout,
    buffer: wgpu::Buffer,
    pub bind_group: wgpu::BindGroup,
    /// Rows the buffer has room for.
    capacity: usize,
}

impl SceneDataBuffer {
    pub fn new(device: &wgpu::Device, layout: &wgpu::BindGroupLayout) -> Self {
        let capacity = 512;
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
            label: Some("Scene Data Bind Group Layout"),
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
            label: Some("Scene Data Buffer"),
            size: (capacity * std::mem::size_of::<Row>()) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Scene Data Bind Group"),
            layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: buffer.as_entire_binding(),
            }],
        });
        (buffer, bind_group)
    }

    /// Sends the rows added since the last call.
    pub fn upload(&mut self, data: &mut SceneData, queue: &wgpu::Queue) {
        let count = data.rows.len();
        if data.emptied {
            // Room for as many again: a scene with this many must
            // not be built from nothing each frame.
            data.limit = SceneData::MIN_LIMIT.max(count * 2);
            data.emptied = false;
        }
        if count > self.capacity {
            self.capacity = count * 2;
            (self.buffer, self.bind_group) =
                Self::create_buffer(&self.device, &self.layout, self.capacity);
            data.uploaded = 0;
        }
        let new = &data.rows[data.uploaded..];
        if !new.is_empty() {
            let offset = (data.uploaded * std::mem::size_of::<Row>()) as u64;
            queue.write_buffer(&self.buffer, offset, bytemuck::cast_slice(new));
            data.uploaded = count;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Color;

    #[test]
    fn test_equal_rows_share_their_place_and_old_ones_are_thrown_away() {
        let Some((device, queue)) = super::super::dirty_caching_tests::test_gpu() else {
            return;
        };
        let layout = SceneDataBuffer::bind_group_layout(&device);
        let mut buffer = SceneDataBuffer::new(&device, &layout);
        let mut pool = SceneData::default();
        let list = |p: f32| {
            [
                ColorStop::new(0.0, Color::red),
                ColorStop::new(p, Color::blue),
            ]
        };
        let a = pool.push_gradient(&list(0.5));
        let b = pool.push_gradient(&list(0.6));
        assert_ne!(a, b);
        assert_eq!(pool.push_gradient(&list(0.5)), a);
        assert_eq!(pool.push_gradient(&list(0.6)), b);
        // Out of order: the second moves onto the first.
        let [at, _] = pool.push_gradient(&[
            ColorStop::new(0.4, Color::red),
            ColorStop::new(0.1, Color::blue),
        ]);
        assert_eq!(pool.rows[at as usize + 3][0], 0.4);
        assert!(!pool.begin_build());

        let mut i = 0;
        while !pool.is_full() {
            i += 1;
            pool.push_gradient(&list(i as f32));
            buffer.upload(&mut pool, &queue);
        }
        assert!(pool.begin_build());
        // More than the limit in one scene: the next build keeps them.
        for i in 0..SceneData::MIN_LIMIT {
            pool.push_gradient(&list(i as f32));
        }
        buffer.upload(&mut pool, &queue);
        assert!(!pool.is_full());
    }
}
