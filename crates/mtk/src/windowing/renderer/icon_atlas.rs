//! One texture that holds the small SVGs, which lets them be drawn as boxes,
//! in the draw call of the boxes around them.

use super::svg_textures::Gpu;
use std::sync::mpsc::{Receiver, Sender, channel};

/// The atlas is cut into square blocks of this side, each cut in turn into
/// equal squares for icons of about one size. A block whose icons are all gone
/// can be cut anew.
const BLOCK: u32 = 256;
/// The most icons along a side of a block.
const MOST_PER_ROW: u32 = 16;
/// The longest side of an icon: four of that size fill a block.
pub(super) const LARGEST_ICON: u32 = BLOCK / 2;

struct Block {
    at: [u32; 2],
    /// Into how many squares its side is cut; 0 while it holds nothing.
    per_row: u32,
    /// Its squares that hold nothing.
    free: Vec<u32>,
}

/// A square of a block.
type Place = (usize, u32);

/// An icon's room in the atlas, given back when it is dropped.
pub(super) struct IconSlot {
    /// Its top-left corner, in texels.
    pub at: [u32; 2],
    place: Place,
    given_back: Sender<Place>,
}

impl Drop for IconSlot {
    fn drop(&mut self) {
        // The atlas may be gone already.
        let _ = self.given_back.send(self.place);
    }
}

/// Which parts of the atlas are taken.
struct Blocks {
    /// The side of the atlas.
    size: u32,
    blocks: Vec<Block>,
    given_back: (Sender<Place>, Receiver<Place>),
}

impl Blocks {
    fn new() -> Self {
        Self {
            size: 0,
            blocks: Vec::new(),
            given_back: channel(),
        }
    }

    /// Makes room, without moving what is there.
    fn grow_to(&mut self, size: u32) {
        for y in (0..size).step_by(BLOCK as usize) {
            for x in (0..size).step_by(BLOCK as usize) {
                if x >= self.size || y >= self.size {
                    self.blocks.push(Block {
                        at: [x, y],
                        per_row: 0,
                        free: Vec::new(),
                    });
                }
            }
        }
        self.size = size;
    }

    /// Room for an icon whose longest side is `side`, if there is any.
    fn take(&mut self, side: u32) -> Option<IconSlot> {
        while let Ok((block, index)) = self.given_back.1.try_recv() {
            let block = &mut self.blocks[block];
            block.free.push(index);
            if block.free.len() as u32 == block.per_row * block.per_row {
                block.per_row = 0;
                block.free.clear();
            }
        }
        let per_row = (BLOCK / side.max(1)).min(MOST_PER_ROW);
        if per_row == 0 {
            return None;
        }
        let blocks = &mut self.blocks;
        let i = blocks
            .iter()
            .position(|b| b.per_row == per_row && !b.free.is_empty())
            .or_else(|| blocks.iter().position(|b| b.per_row == 0))?;
        let block = &mut blocks[i];
        if block.per_row == 0 {
            block.per_row = per_row;
            block.free.extend((0..per_row * per_row).rev());
        }
        let index = block.free.pop()?;
        let step = BLOCK / per_row;
        Some(IconSlot {
            at: [
                block.at[0] + index % per_row * step,
                block.at[1] + index / per_row * step,
            ],
            place: (i, index),
            given_back: self.given_back.0.clone(),
        })
    }
}

pub(super) struct IconAtlas {
    blocks: Blocks,
    /// Made for the first icon.
    texture: Option<(wgpu::Texture, wgpu::BindGroup)>,
}

impl IconAtlas {
    /// 4 MiB: 1296 icons of 24 pixels, of any number of SVGs.
    const FIRST_SIZE: u32 = 1024;
    /// 64 MiB.
    const MAX_SIZE: u32 = 4096;

    pub fn new() -> Self {
        Self {
            blocks: Blocks::new(),
            texture: None,
        }
    }

    pub fn bind_group(&self) -> Option<&wgpu::BindGroup> {
        self.texture.as_ref().map(|(_, bind_group)| bind_group)
    }

    /// Puts the `width` x `height` picture of `pixels` in the atlas. `None`
    /// when there is no room left.
    pub fn insert(
        &mut self,
        gpu: &Gpu<'_>,
        [width, height]: [u32; 2],
        pixels: &[u8],
    ) -> Option<IconSlot> {
        let side = width.max(height);
        let slot = loop {
            if let Some(slot) = self.blocks.take(side) {
                break slot;
            }
            if side > BLOCK || !self.grow(gpu) {
                return None;
            }
        };
        let (texture, _) = self.texture.as_ref()?;
        gpu.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: slot.at[0],
                    y: slot.at[1],
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4 * width),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        Some(slot)
    }

    /// Makes the atlas twice as large. What it holds stays where it is, in
    /// texels, so nothing that is drawn from it changes.
    fn grow(&mut self, gpu: &Gpu<'_>) -> bool {
        let old = self.blocks.size;
        let max = Self::MAX_SIZE.min(gpu.device.limits().max_texture_dimension_2d);
        let size = (old * 2).max(Self::FIRST_SIZE);
        if size > max {
            return false;
        }
        let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Icon Atlas"),
            size: wgpu::Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        if let Some((from, _)) = &self.texture {
            let mut encoder = gpu.device.create_command_encoder(&Default::default());
            encoder.copy_texture_to_texture(
                from.as_image_copy(),
                texture.as_image_copy(),
                from.size(),
            );
            gpu.queue.submit([encoder.finish()]);
        }
        let view = texture.create_view(&Default::default());
        let bind_group = gpu.bind_group("Icon Atlas Bind Group", &view);
        self.texture = Some((texture, bind_group));
        self.blocks.grow_to(size);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_slots_never_overlap_and_are_used_again() {
        let mut blocks = Blocks::new();
        blocks.grow_to(512);
        let mut held: Vec<(IconSlot, u32)> = Vec::new();
        let mut state = 1u32;
        let mut random = |n: u32| {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            (state >> 16) % n
        };
        let mut refused = 0;
        for turn in 0..4000 {
            if turn == 2000 {
                blocks.grow_to(1024);
            }
            if random(5) < 2 && !held.is_empty() {
                held.swap_remove(random(held.len() as u32) as usize);
                continue;
            }
            let side = 1 + random(LARGEST_ICON);
            let Some(slot) = blocks.take(side) else {
                refused += 1;
                held.drain(..held.len() / 2);
                continue;
            };
            let [x, y] = slot.at;
            assert!(x + side <= blocks.size && y + side <= blocks.size);
            for (other, s) in &held {
                let [ox, oy] = other.at;
                let apart = x + side <= ox || ox + s <= x || y + side <= oy || oy + s <= y;
                assert!(apart, "{x} {y} {side}, {ox} {oy} {s}");
            }
            held.push((slot, side));
        }
        assert!(refused > 0);
        // Empty again: all of it can be cut for the largest.
        held.clear();
        let all: Vec<_> = std::iter::from_fn(|| blocks.take(LARGEST_ICON)).collect();
        assert_eq!(all.len(), 64);
        assert!(blocks.take(BLOCK + 1).is_none());
    }
}
