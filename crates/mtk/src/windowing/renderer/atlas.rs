use swash::scale::image::Content;
use swash::scale::{Render, Scaler, Source, StrikeWith};
use swash::zeno::{Format, Vector};
use wgpu::{Device, Extent3d, Queue, Texture, TextureDescriptor, TextureFormat};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CacheKey {
    /// The font file: unlike the address of its data, never reused.
    pub font_id: u64,
    /// The face in it: a collection (`.ttc`) holds several, and the same
    /// glyph id draws something else in each.
    pub font_index: u32,
    pub font_size: u32,
    pub glyph_id: u16,
    pub subpx: u8,
    pub coords_hash: u64,
    pub hinted: bool,
}

pub struct Atlas {
    pub texture: Texture,
    pub view: wgpu::TextureView,
    pub sampler: wgpu::Sampler,

    pub size: u32,
    /// How large it may grow, in texels a side.
    max_size: u32,

    /// Looked up once per glyph per frame: a fast hasher matters here.
    glyphs: foldhash::HashMap<CacheKey, GlyphInfo>,
    /// Glyphs rasterised since the counter was last reset (frame stats).
    pub rasterized: u32,

    next_x: u32,
    next_y: u32,
    row_height: u32,
    pub generation: u64,
    pub overflowed: bool,
}

#[derive(Clone, Copy)]
pub struct GlyphInfo {
    pub uv_x: f32,
    pub uv_y: f32,
    pub uv_w: f32,
    pub uv_h: f32,
    pub offset_x: i32,
    pub offset_y: i32,
    pub physical_w: u32,
    pub physical_h: u32,
    pub is_color: bool,
}

impl CacheKey {
    /// The key of a glyph of `font`, `font_size` in quarter pixels, `subpx`
    /// quarter pixels right of a whole one.
    pub fn new(
        font: &parley::FontData,
        font_size: u32,
        glyph_id: u16,
        subpx: u8,
        coords_hash: u64,
    ) -> Self {
        Self {
            font_id: font.data.id(),
            font_index: font.index,
            font_size,
            glyph_id,
            subpx,
            coords_hash,
            hinted: false,
        }
    }
}

/// A square atlas texture of `size` texels a side (4 bytes each).
fn create_texture(device: &Device, size: u32) -> (Texture, wgpu::TextureView) {
    let texture = device.create_texture(&TextureDescriptor {
        label: Some("Text Atlas"),
        size: Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: TextureFormat::Rgba8Unorm, // Color glyphs stay sRGB-encoded
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });

    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    (texture, view)
}

impl Atlas {
    /// Where the atlas starts (16 MiB): enough for most pages.
    const FIRST_SIZE: u32 = 2048;
    /// Where it stops growing (256 MiB), on GPUs that allow larger textures.
    const MAX_SIZE: u32 = 8192;

    pub fn new(device: &Device) -> Self {
        let max_size = device.limits().max_texture_dimension_2d.min(Self::MAX_SIZE);
        let size = Self::FIRST_SIZE.min(max_size);
        let (texture, view) = create_texture(device, size);

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Text Sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });

        Self {
            texture,
            view,
            sampler,
            size,
            max_size,
            glyphs: foldhash::HashMap::default(),
            rasterized: 0,
            next_x: 1,
            next_y: 1,
            row_height: 0,
            generation: 0,
            overflowed: false,
        }
    }

    /// Evicts all cached glyphs so the atlas can be repopulated for the current frame.
    pub fn clear(&mut self) {
        self.glyphs.clear();
        self.next_x = 1;
        self.next_y = 1;
        self.row_height = 0;
        self.overflowed = false;
        self.generation += 1;
    }

    pub fn can_grow(&self) -> bool {
        self.size < self.max_size
    }

    /// Makes the texture twice as large, and empty: every bind group on
    /// [`Self::view`] must be made again.
    pub fn grow(&mut self, device: &Device) {
        self.size = (self.size * 2).min(self.max_size);
        (self.texture, self.view) = create_texture(device, self.size);
        self.clear();
    }

    pub fn get(&self, key: CacheKey) -> Option<GlyphInfo> {
        self.glyphs.get(&key).copied()
    }

    pub fn get_or_insert(
        &mut self,
        queue: &Queue,
        scaler: &mut Scaler<'_>,
        cache_key: CacheKey,
    ) -> Option<GlyphInfo> {
        if let Some(info) = self.glyphs.get(&cache_key) {
            return Some(*info);
        }

        self.rasterized += 1;
        let subpx_offset = (cache_key.subpx as f32) * 0.25;
        let rendered_glyph = Render::new(&[
            Source::ColorOutline(0),
            Source::ColorBitmap(StrikeWith::BestFit),
            Source::Outline,
        ])
        .format(Format::Alpha)
        .offset(Vector::new(subpx_offset, 0.0))
        .render(scaler, cache_key.glyph_id)?;

        let width = rendered_glyph.placement.width;
        let height = rendered_glyph.placement.height;

        if width == 0 || height == 0 {
            let info = GlyphInfo {
                uv_x: 0.0,
                uv_y: 0.0,
                uv_w: 0.0,
                uv_h: 0.0,
                offset_x: rendered_glyph.placement.left,
                offset_y: -rendered_glyph.placement.top,
                physical_w: 0,
                physical_h: 0,
                is_color: false,
            };
            self.glyphs.insert(cache_key, info);
            return Some(info);
        }

        // We need RGBA data for the atlas
        let (data, is_color) = match rendered_glyph.content {
            Content::Mask => {
                let mut rgba = Vec::with_capacity((width * height * 4) as usize);
                for &alpha in rendered_glyph.data.iter() {
                    rgba.push(255);
                    rgba.push(255);
                    rgba.push(255);
                    rgba.push(alpha);
                }
                (rgba, false)
            }
            Content::Color => (rendered_glyph.data.clone(), true),
            Content::SubpixelMask => {
                // Convert subpixel to alpha by taking green
                let mut rgba = Vec::with_capacity((width * height * 4) as usize);
                for chunk in rendered_glyph.data.as_chunks::<3>().0 {
                    rgba.push(255);
                    rgba.push(255);
                    rgba.push(255);
                    rgba.push(chunk[1]);
                }
                (rgba, false)
            }
        };

        // The glyph is uploaded inside a transparent one-texel ring. Linear
        // sampling at a quad's edge (and under any scale) reads half a texel
        // past the bitmap: that texel must be clear, and after `clear()` the
        // texture still holds the glyphs that were there before.
        let slot_w = width + 2;
        let slot_h = height + 2;

        if self.next_x + slot_w + 1 > self.size {
            self.next_x = 1;
            self.next_y += self.row_height + 1;
            self.row_height = 0;
        }

        if self.next_x + slot_w + 1 > self.size || self.next_y + slot_h + 1 > self.size {
            self.overflowed = true;
            return None; // Out of atlas memory
        }

        let x = self.next_x + 1;
        let y = self.next_y + 1;

        self.next_x += slot_w + 1;
        self.row_height = self.row_height.max(slot_h);

        let row = (slot_w * 4) as usize;
        let mut padded = vec![0u8; row * slot_h as usize];
        for (r, src) in data.chunks_exact((width * 4) as usize).enumerate() {
            let at = (r + 1) * row + 4;
            padded[at..at + src.len()].copy_from_slice(src);
        }

        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: x - 1,
                    y: y - 1,
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            &padded,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(slot_w * 4),
                rows_per_image: Some(slot_h),
            },
            Extent3d {
                width: slot_w,
                height: slot_h,
                depth_or_array_layers: 1,
            },
        );

        let info = GlyphInfo {
            uv_x: x as f32 / self.size as f32,
            uv_y: y as f32 / self.size as f32,
            uv_w: width as f32 / self.size as f32,
            uv_h: height as f32 / self.size as f32,
            offset_x: rendered_glyph.placement.left,
            offset_y: -rendered_glyph.placement.top,
            physical_w: width,
            physical_h: height,
            is_color,
        };

        self.glyphs.insert(cache_key, info);
        Some(info)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use parley::FontData;
    use parley::fontique::Blob;
    use std::sync::Arc;

    /// The faces of a font collection share its data, not their glyphs.
    #[test]
    fn test_faces_of_a_collection_have_their_own_glyphs() {
        let file = Blob::new(Arc::new(vec![0u8; 4]));
        let key = |index| CacheKey::new(&FontData::new(file.clone(), index), 64, 36, 0, 0);
        assert_eq!(key(0), key(0));
        assert_ne!(key(0), key(1));
        let other = Blob::new(Arc::new(vec![0u8; 4]));
        assert_ne!(
            key(0),
            CacheKey::new(&FontData::new(other, 0), 64, 36, 0, 0)
        );
    }
}
