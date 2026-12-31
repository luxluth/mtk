//! The textures of the SVGs shown: at which size each is rasterised, when,
//! and which can be shared.
//!
//! An SVG is rasterised at the size it has on the screen. While its scale
//! changes, it keeps the texture it has, stretched, and gets a new one once
//! the scale settles (see [`super::raster_zoom`]).

use super::raster_zoom::{RasterZooms, WhileChanging};
use super::svg_cache::{SvgRasterRequest, SvgRasterResponse};
use crate::image::ObjectFit;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// The longest side of an enlarged SVG's texture, in pixels: past it, it is
/// stretched. A square one takes 64 MiB.
const MAX_SIDE: u32 = 4096;

/// What a texture holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SvgRaster {
    pub svg_id: u64,
    pub fit: ObjectFit,
    /// The box the SVG is fitted into, in pixels, before any transform.
    pub laid_out: [u32; 2],
    /// The size of the texture, that box enlarged.
    pub size: [u32; 2],
}

impl SvgRaster {
    fn is_as_laid_out(&self) -> bool {
        self.size == self.laid_out
    }

    /// Whether both draw the same but for their size.
    fn same_picture(&self, other: &Self) -> bool {
        Self {
            size: other.size,
            ..*self
        } == *other
    }
}

pub struct SvgSharedTexture {
    pub _view: wgpu::TextureView,
    pub bind_group: wgpu::BindGroup,
    pub revision: u64,
}

pub struct SvgGpuResource {
    pub shared: Arc<SvgSharedTexture>,
    pub raster: SvgRaster,
    /// How many times larger than laid out it was rasterised.
    pub zoom: f32,
    /// The texture at the size it is laid out, kept while a larger or smaller
    /// one is shown: most scales end where they started.
    base: Option<Arc<SvgSharedTexture>>,
}

impl SvgGpuResource {
    #[inline]
    pub fn bind_group(&self) -> &wgpu::BindGroup {
        &self.shared.bind_group
    }

    #[inline]
    pub fn revision(&self) -> u64 {
        self.shared.revision
    }
}

/// What it takes to make a texture.
pub(super) struct Gpu<'a> {
    pub device: &'a wgpu::Device,
    pub queue: &'a wgpu::Queue,
    pub layout: &'a wgpu::BindGroupLayout,
    pub sampler: &'a wgpu::Sampler,
}

pub(super) struct SvgRasters {
    pub zooms: RasterZooms,
    /// The textures in use, that nodes showing the same thing share.
    cache: HashMap<SvgRaster, Arc<SvgSharedTexture>>,
    /// The raster each node waits for, and its zoom.
    pending: HashMap<crate::Node, (SvgRaster, f32)>,
    /// Those being made in the background: once each, however many nodes wait.
    pub requested: HashSet<SvgRaster>,
    /// The rasters to make in the background, for [`Self::receive`].
    pub requests: Vec<SvgRasterRequest>,
    /// The nodes that look different since this was last emptied.
    pub changed: HashSet<crate::Node>,
    /// SVGs rasterised at once since this was last reset (frame stats).
    pub rasterized: u32,
    no_cache: bool,
}

impl SvgRasters {
    pub fn new(no_cache: bool) -> Self {
        Self {
            zooms: RasterZooms::new(WhileChanging::Keep),
            cache: HashMap::new(),
            pending: HashMap::new(),
            requested: HashSet::new(),
            requests: Vec::new(),
            changed: HashSet::new(),
            rasterized: 0,
            no_cache,
        }
    }

    /// Takes a raster made in the background, for the nodes that still want it.
    pub fn receive(
        &mut self,
        response: SvgRasterResponse,
        gpu: &Gpu<'_>,
        svgs: &mut HashMap<crate::Node, SvgGpuResource>,
        next_revision: &mut u64,
    ) {
        let raster = response.raster;
        // One that failed stays asked for: it would fail again.
        let Some(pixmap) = response.pixmap else {
            return;
        };
        self.requested.remove(&raster);
        let waiting: Vec<_> = self
            .pending
            .iter()
            .filter(|(_, (wanted, _))| *wanted == raster)
            .map(|(&node, &(_, zoom))| (node, zoom))
            .collect();
        if waiting.is_empty() {
            return;
        }
        let shared = self.upload(gpu, raster, &pixmap, next_revision);
        for (node, zoom) in waiting {
            self.show(svgs, node, Arc::clone(&shared), raster, zoom, next_revision);
        }
    }

    /// Gives each SVG of `context` its texture. One that has none yet is
    /// rasterised now, the others through [`Self::requests`].
    pub fn sync(
        &mut self,
        context: &crate::Context,
        gpu: &Gpu<'_>,
        svgs: &mut HashMap<crate::Node, SvgGpuResource>,
        next_revision: &mut u64,
    ) {
        let shown = context.svgs.borrow();
        svgs.retain(|node, _| shown.contains_key(node));
        self.pending.retain(|node, _| shown.contains_key(node));
        if self.no_cache {
            self.cache.clear();
        } else {
            self.cache.retain(|_, s| Arc::strong_count(s) > 1);
        }

        self.zooms.begin_frame();
        let max_side = MAX_SIDE.min(gpu.device.limits().max_texture_dimension_2d);
        for (&node, (svg, fit)) in shown.iter() {
            let Some(computed) = node.get_computed(context) else {
                continue;
            };
            let scale = context.scale_factor.max(0.1);
            let world = context.layout.world_transform(node.0);
            let sides = [computed.w * scale, computed.h * scale];
            let zoom = self.zooms.raster_zoom(node, &world, || {
                max_side as f32 / sides[0].max(sides[1]).max(1.0)
            });
            let raster = SvgRaster {
                svg_id: svg.id,
                fit: *fit,
                laid_out: sides.map(|v| (v.round() as u32).max(1)),
                size: sides.map(|v| ((v * zoom).round() as u32).max(1)),
            };

            let current = svgs.get_mut(&node);
            let has_one = current.is_some();
            if let Some(current) = current
                && current.raster == raster
            {
                self.pending.remove(&node);
                if current.zoom != zoom {
                    // The same pixels, but maybe not in the same place.
                    current.zoom = zoom;
                    *next_revision = next_revision.wrapping_add(1);
                    self.changed.insert(node);
                }
            } else if let Some(shared) = self.cache.get(&raster).cloned() {
                self.show(svgs, node, shared, raster, zoom, next_revision);
            } else if !has_one {
                self.rasterized += 1;
                if let Some(pixmap) = svg.render_enlarged(raster.laid_out, raster.size, *fit) {
                    let shared = self.upload(gpu, raster, &pixmap, next_revision);
                    self.show(svgs, node, shared, raster, zoom, next_revision);
                }
            } else {
                self.pending.insert(node, (raster, zoom));
                if self.requested.insert(raster) {
                    self.requests.push(SvgRasterRequest {
                        svg_data: svg.clone(),
                        raster,
                    });
                }
            }
        }
        if !self.requested.is_empty() {
            let wanted: HashSet<_> = self.pending.values().map(|(raster, _)| *raster).collect();
            self.requested.retain(|raster| wanted.contains(raster));
        }
        self.zooms.retain_seen();
    }

    /// Shows `shared` for `node`. A raster still under way for it is no
    /// longer wanted.
    fn show(
        &mut self,
        svgs: &mut HashMap<crate::Node, SvgGpuResource>,
        node: crate::Node,
        shared: Arc<SvgSharedTexture>,
        raster: SvgRaster,
        zoom: f32,
        next_revision: &mut u64,
    ) {
        self.pending.remove(&node);
        self.changed.insert(node);
        *next_revision = next_revision.wrapping_add(1);
        let base = svgs
            .remove(&node)
            .filter(|old| !raster.is_as_laid_out() && old.raster.same_picture(&raster))
            .and_then(|old| {
                if old.raster.is_as_laid_out() {
                    Some(old.shared)
                } else {
                    old.base
                }
            });
        svgs.insert(
            node,
            SvgGpuResource {
                shared,
                raster,
                zoom,
                base,
            },
        );
    }

    fn upload(
        &mut self,
        gpu: &Gpu<'_>,
        raster: SvgRaster,
        pixmap: &resvg::tiny_skia::Pixmap,
        next_revision: &mut u64,
    ) -> Arc<SvgSharedTexture> {
        *next_revision = next_revision.wrapping_add(1);
        let [width, height] = raster.size;
        let size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("SVG Rendered Texture"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        gpu.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            pixmap.data(),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4 * width),
                rows_per_image: Some(height),
            },
            size,
        );
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("SVG Bind Group"),
            layout: gpu.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(gpu.sampler),
                },
            ],
        });
        let shared = Arc::new(SvgSharedTexture {
            _view: view,
            bind_group,
            revision: *next_revision,
        });
        if !self.no_cache {
            self.cache.insert(raster, Arc::clone(&shared));
        }
        shared
    }
}
