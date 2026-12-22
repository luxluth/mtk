//! The GPU textures of canvases, images and SVGs, and their uploads.

use super::Renderer;
use super::svg_cache::SvgRasterRequest;
use super::visibility::is_node_invisible;
use std::collections::HashMap;
use std::sync::Arc;

/// The textures of the canvases, images and SVGs shown, by node.
#[derive(Default)]
pub(super) struct Textures {
    pub(super) canvases: HashMap<crate::Node, CanvasGpuResource>,
    pub(super) images: HashMap<crate::Node, ImageGpuResource>,
    pub(super) svgs: HashMap<crate::Node, SvgGpuResource>,
}

pub struct CanvasGpuResource {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub bind_group: wgpu::BindGroup,
    pub width: u32,
    pub height: u32,
    pub format: wgpu::TextureFormat,
    pub revision: u64,
}

pub struct ImageSharedTexture {
    pub texture: wgpu::Texture,
    pub _view: wgpu::TextureView,
    pub bind_group: wgpu::BindGroup,
    pub _width: u32,
    pub _height: u32,
}

impl Drop for ImageSharedTexture {
    fn drop(&mut self) {
        self.texture.destroy();
    }
}

pub struct ImageGpuResource {
    pub shared: Arc<ImageSharedTexture>,
    pub image_id: u64,
}

pub struct SvgSharedTexture {
    pub texture: wgpu::Texture,
    pub _view: wgpu::TextureView,
    pub bind_group: wgpu::BindGroup,
    pub revision: u64,
}

pub struct SvgGpuResource {
    pub shared: Arc<SvgSharedTexture>,
    pub svg_id: u64,
    pub width: u32,
    pub height: u32,
    pub fit: crate::image::ObjectFit,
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

/// The texture shader's `premultiplied` mode for a canvas: 0 for straight
/// alpha; 1 for a premultiplied pixel buffer (or non-sRGB GPU canvas), whose
/// bytes are sRGB-encoded and premultiplied as they are; 2 for a premultiplied
/// GPU painter on an sRGB target, which premultiplied linear colors before
/// encoding.
pub(super) fn canvas_premultiplied_mode(
    context: &crate::Context,
    node: crate::Node,
    canvas_textures: &HashMap<crate::Node, CanvasGpuResource>,
) -> f32 {
    use crate::ui::widgets::CanvasPainterKind;
    match context.canvases.borrow().get(&node) {
        Some(data) if data.premultiplied => match data.painter {
            CanvasPainterKind::Pixel(_) => 1.0,
            CanvasPainterKind::Wgpu(_) => {
                if canvas_textures
                    .get(&node)
                    .is_some_and(|r| r.format.has_srgb_suffix())
                {
                    2.0
                } else {
                    1.0
                }
            }
        },
        _ => 0.0,
    }
}

/// Synchronizes offscreen GPU textures for mounted canvases, painting only
/// newly created, resized, rebuilt, or frame-requesting (`dirty`) canvases.
/// Returns `(canvases_painted, any_canvas_requested_frame)`.
#[allow(clippy::too_many_arguments)]
pub(super) fn sync_canvas_textures(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture_bind_group_layout: &wgpu::BindGroupLayout,
    texture_sampler: &wgpu::Sampler,
    canvas_textures: &mut HashMap<crate::Node, CanvasGpuResource>,
    next_resource_rev: &mut u64,
    no_cache: bool,
    supports_view_formats: bool,
    context: &crate::Context,
    encoder: &mut wgpu::CommandEncoder,
) -> (u32, bool) {
    canvas_textures.retain(|node, res| {
        let keep = context.canvases.borrow().contains_key(node);
        if !keep {
            res.texture.destroy();
        }
        keep
    });

    let mut painted_count = 0u32;
    let mut any_requested_frame = false;

    let scale_factor = context.scale_factor.max(0.1);
    let mut canvases = context.canvases.borrow_mut();
    for (node, canvas_data) in canvases.iter_mut() {
        if is_node_invisible(context, *node) {
            continue;
        }
        let Some(computed) = node.get_computed(context) else {
            continue;
        };
        let w = ((computed.w * scale_factor).round() as u32).max(1);
        let h = ((computed.h * scale_factor).round() as u32).max(1);

        let needs_recreate = match canvas_textures.get(node) {
            Some(res) => res.width != w || res.height != h,
            None => true,
        };

        let canvas_format = if supports_view_formats {
            wgpu::TextureFormat::Rgba8UnormSrgb
        } else {
            wgpu::TextureFormat::Rgba8Unorm
        };
        let canvas_view_formats: &[wgpu::TextureFormat] = if supports_view_formats {
            &[wgpu::TextureFormat::Rgba8Unorm]
        } else {
            &[]
        };

        if needs_recreate {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("Canvas Offscreen Texture"),
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: canvas_format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::COPY_DST,
                view_formats: canvas_view_formats,
                texture_binding_view_dimension: None,
            });

            // Painters draw linear colors into the sRGB view when view_formats
            // are supported, and the renderer samples the encoded values through
            // a plain view; on backends without VIEW_FORMATS (e.g. OpenGL ES /
            // RenderDoc), both views use Rgba8Unorm.
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            let sample_view = if supports_view_formats {
                texture.create_view(&wgpu::TextureViewDescriptor {
                    format: Some(wgpu::TextureFormat::Rgba8Unorm),
                    ..Default::default()
                })
            } else {
                texture.create_view(&wgpu::TextureViewDescriptor::default())
            };

            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Canvas Bind Group"),
                layout: texture_bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&sample_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(texture_sampler),
                    },
                ],
            });

            *next_resource_rev = next_resource_rev.wrapping_add(1);
            if let Some(old) = canvas_textures.insert(
                *node,
                CanvasGpuResource {
                    texture,
                    view,
                    bind_group,
                    width: w,
                    height: h,
                    format: canvas_format,
                    revision: *next_resource_rev,
                },
            ) {
                old.texture.destroy();
            }

            canvas_data.width = w;
            canvas_data.height = h;
            canvas_data.dirty = true;

            match &mut canvas_data.painter {
                crate::ui::widgets::CanvasPainterKind::Pixel(_) => {
                    canvas_data.cpu_buffer.resize((w * h) as usize, 0);
                }
                crate::ui::widgets::CanvasPainterKind::Wgpu(p) => {
                    if !canvas_data.initialized {
                        p.init(device, queue, canvas_format);
                        canvas_data.initialized = true;
                    }
                    p.resize(device, queue, w, h);
                }
            }
        }

        if !no_cache && !canvas_data.dirty && canvas_data.initialized {
            continue;
        }

        let this_requested_frame = std::cell::Cell::new(false);
        let gpu_res = canvas_textures.get_mut(node).unwrap();
        match &mut canvas_data.painter {
            crate::ui::widgets::CanvasPainterKind::Pixel(p) => {
                canvas_data.initialized = true;
                if canvas_data.cpu_buffer.len() != (w * h) as usize {
                    canvas_data.cpu_buffer.resize((w * h) as usize, 0);
                }
                let mut p_buf = crate::ui::widgets::PixelBuffer::new(
                    w,
                    h,
                    scale_factor,
                    &mut canvas_data.cpu_buffer,
                    &this_requested_frame,
                );
                p.paint(&mut p_buf);

                queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &gpu_res.texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    bytemuck::cast_slice(&canvas_data.cpu_buffer),
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(4 * w),
                        rows_per_image: Some(h),
                    },
                    wgpu::Extent3d {
                        width: w,
                        height: h,
                        depth_or_array_layers: 1,
                    },
                );
            }
            crate::ui::widgets::CanvasPainterKind::Wgpu(p) => {
                // A painter that replaced another one on a canvas
                // already sized: initialize it and give it the size.
                if !canvas_data.initialized {
                    p.init(device, queue, gpu_res.format);
                    canvas_data.initialized = true;
                    p.resize(device, queue, w, h);
                }
                p.prepare(device, queue);

                let mut paint_ctx = crate::ui::widgets::PaintContext {
                    device,
                    queue,
                    encoder,
                    target: &gpu_res.view,
                    width: w,
                    height: h,
                    format: gpu_res.format,
                    dt: context.dt,
                    scale_factor,
                    frame_requested: &this_requested_frame,
                };
                p.paint(&mut paint_ctx);
            }
        }

        *next_resource_rev = next_resource_rev.wrapping_add(1);
        gpu_res.revision = *next_resource_rev;
        painted_count += 1;

        let requested = this_requested_frame.get();
        canvas_data.dirty = requested;
        if requested {
            any_requested_frame = true;
        }
    }

    (painted_count, any_requested_frame)
}

impl Renderer {
    pub(super) fn update_all_textures_tracking(
        &mut self,
        context: &crate::Context,
        encoder: &mut wgpu::CommandEncoder,
    ) -> std::collections::HashSet<crate::Node> {
        let mut dirty = std::collections::HashSet::new();
        let prev_canvas: HashMap<crate::Node, u64> = self
            .textures
            .canvases
            .iter()
            .map(|(&n, r)| (n, r.revision))
            .collect();
        let prev_image: HashMap<crate::Node, u64> = self
            .textures
            .images
            .iter()
            .map(|(&n, r)| (n, r.image_id))
            .collect();
        let prev_svg: HashMap<crate::Node, (u64, u32, u32, u64)> = self
            .textures
            .svgs
            .iter()
            .map(|(&n, r)| (n, (r.svg_id, r.width, r.height, r.revision())))
            .collect();

        self.update_canvas_textures(context, encoder);
        self.update_image_textures(context);
        self.update_svg_textures(context);

        for (&n, r) in &self.textures.canvases {
            if prev_canvas.get(&n) != Some(&r.revision) {
                dirty.insert(n);
            }
        }
        for (&n, r) in &self.textures.images {
            if prev_image.get(&n) != Some(&r.image_id) {
                dirty.insert(n);
            }
        }
        for (&n, r) in &self.textures.svgs {
            if prev_svg.get(&n) != Some(&(r.svg_id, r.width, r.height, r.revision())) {
                dirty.insert(n);
            }
        }
        dirty
    }

    fn update_canvas_textures(
        &mut self,
        context: &crate::Context,
        encoder: &mut wgpu::CommandEncoder,
    ) {
        let (painted, any_requested_frame) = sync_canvas_textures(
            &self.device,
            &self.queue,
            &self.pipelines.texture_bind_group_layout,
            &self.pipelines.texture_sampler,
            &mut self.textures.canvases,
            &mut self.next_resource_rev,
            self.no_cache,
            self.supports_view_formats,
            context,
            encoder,
        );
        self.timings.canvases += painted;
        if any_requested_frame {
            self.window.request_redraw();
        }
    }

    fn update_image_textures(&mut self, context: &crate::Context) {
        self.upload_image_texture(context);
        self.textures
            .images
            .retain(|node, _| context.images.borrow().contains_key(node));
        if self.no_cache {
            self.image_gpu_cache.clear();
        } else {
            self.image_gpu_cache
                .retain(|_, shared| Arc::strong_count(shared) > 1);
        }
    }

    fn upload_image_texture(&mut self, context: &crate::Context) {
        let images = context.images.borrow();
        for (node, (image_data, _fit)) in images.iter() {
            let needs_upload = match self.textures.images.get(node) {
                Some(res) => res.image_id != image_data.id,
                None => true,
            };

            if needs_upload {
                if !self.no_cache
                    && let Some(shared) = self.image_gpu_cache.get(&image_data.id).cloned()
                {
                    self.textures.images.insert(
                        *node,
                        ImageGpuResource {
                            shared,
                            image_id: image_data.id,
                        },
                    );
                    continue;
                }

                self.timings.images += 1;
                let w = image_data.width.max(1);
                let h = image_data.height.max(1);
                let mipmaps = image_data.mipmaps();
                let mip_level_count = 1 + mipmaps.len() as u32;

                let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("Image Offscreen Texture"),
                    size: wgpu::Extent3d {
                        width: w,
                        height: h,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                });

                self.queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    &image_data.pixels,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(4 * w),
                        rows_per_image: Some(h),
                    },
                    wgpu::Extent3d {
                        width: w,
                        height: h,
                        depth_or_array_layers: 1,
                    },
                );

                for (idx, (mip_w, mip_h, mip_data)) in mipmaps.iter().enumerate() {
                    self.queue.write_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &texture,
                            mip_level: (idx + 1) as u32,
                            origin: wgpu::Origin3d::ZERO,
                            aspect: wgpu::TextureAspect::All,
                        },
                        mip_data,
                        wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(4 * mip_w),
                            rows_per_image: Some(*mip_h),
                        },
                        wgpu::Extent3d {
                            width: *mip_w,
                            height: *mip_h,
                            depth_or_array_layers: 1,
                        },
                    );
                }

                let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
                let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Image Bind Group"),
                    layout: &self.pipelines.texture_bind_group_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(&view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Sampler(
                                &self.pipelines.texture_sampler,
                            ),
                        },
                    ],
                });

                let shared = Arc::new(ImageSharedTexture {
                    texture,
                    _view: view,
                    bind_group,
                    _width: w,
                    _height: h,
                });
                if !self.no_cache {
                    self.image_gpu_cache
                        .insert(image_data.id, Arc::clone(&shared));
                }
                self.textures.images.insert(
                    *node,
                    ImageGpuResource {
                        shared,
                        image_id: image_data.id,
                    },
                );
            }
        }
    }

    fn upload_svg_texture(
        &mut self,
        node: crate::Node,
        svg_id: u64,
        width: u32,
        height: u32,
        fit: crate::image::ObjectFit,
        pixmap: resvg::tiny_skia::Pixmap,
    ) {
        self.next_resource_rev = self.next_resource_rev.wrapping_add(1);
        let revision = self.next_resource_rev;
        if let Some(existing) = self.textures.svgs.get_mut(&node)
            && existing.width == width
            && existing.height == height
            && Arc::strong_count(&existing.shared) == 1
        {
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &existing.shared.texture,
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
                wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
            );
            let old_key = (
                existing.svg_id,
                existing.width,
                existing.height,
                existing.fit,
            );
            self.svg_raster_cache.remove(&old_key);
            if let Some(shared) = Arc::get_mut(&mut existing.shared) {
                shared.revision = revision;
            }
            existing.svg_id = svg_id;
            existing.fit = fit;
            if !self.no_cache {
                self.svg_raster_cache
                    .insert((svg_id, width, height, fit), Arc::clone(&existing.shared));
            }
            return;
        }

        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("SVG Rendered Texture"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });

        self.queue.write_texture(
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
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );

        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("SVG Bind Group"),
            layout: &self.pipelines.texture_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.pipelines.texture_sampler),
                },
            ],
        });

        let shared = Arc::new(SvgSharedTexture {
            texture,
            _view: view,
            bind_group,
            revision,
        });
        if !self.no_cache {
            self.svg_raster_cache
                .insert((svg_id, width, height, fit), Arc::clone(&shared));
        }
        self.textures.svgs.insert(
            node,
            SvgGpuResource {
                shared,
                svg_id,
                width,
                height,
                fit,
            },
        );
    }

    fn update_svg_textures(&mut self, context: &crate::Context) {
        self.textures
            .svgs
            .retain(|node, _| context.svgs.borrow().contains_key(node));
        if self.no_cache {
            self.svg_raster_cache.clear();
        } else {
            self.svg_raster_cache
                .retain(|_, shared| Arc::strong_count(shared) > 1);
        }
        self.svg_generations
            .retain(|node, _| context.svgs.borrow().contains_key(node));
        self.svg_requested_sizes
            .retain(|node, _| context.svgs.borrow().contains_key(node));

        while let Some(res) = self.svg_pool.try_recv() {
            if let Some(&expected_gen) = self.svg_generations.get(&res.node)
                && expected_gen == res.generation
                && let Some(pixmap) = res.pixmap
            {
                self.upload_svg_texture(
                    res.node,
                    res.svg_id,
                    res.target_w,
                    res.target_h,
                    res.fit,
                    pixmap,
                );
            }
        }

        let scale_factor = context.scale_factor.max(0.1);
        let svgs = context.svgs.borrow();
        for (node, (svg_data, fit)) in svgs.iter() {
            if let Some(computed) = node.get_computed(context) {
                let target_w = ((computed.w * scale_factor).round() as u32).max(1);
                let target_h = ((computed.h * scale_factor).round() as u32).max(1);

                match self.textures.svgs.get(node) {
                    None => {
                        if !self.no_cache
                            && let Some(shared) = self
                                .svg_raster_cache
                                .get(&(svg_data.id, target_w, target_h, *fit))
                                .cloned()
                        {
                            self.textures.svgs.insert(
                                *node,
                                SvgGpuResource {
                                    shared,
                                    svg_id: svg_data.id,
                                    width: target_w,
                                    height: target_h,
                                    fit: *fit,
                                },
                            );
                            self.svg_requested_sizes
                                .insert(*node, (svg_data.id, target_w, target_h, *fit));
                        } else {
                            self.timings.svgs_sync += 1;
                            if let Some(pixmap) =
                                svg_data.render_to_pixmap(target_w, target_h, *fit)
                            {
                                self.upload_svg_texture(
                                    *node,
                                    svg_data.id,
                                    target_w,
                                    target_h,
                                    *fit,
                                    pixmap,
                                );
                                self.svg_requested_sizes
                                    .insert(*node, (svg_data.id, target_w, target_h, *fit));
                            }
                        }
                    }
                    Some(res) => {
                        let needs_update = res.svg_id != svg_data.id
                            || res.fit != *fit
                            || res.width != target_w
                            || res.height != target_h;

                        if needs_update {
                            if !self.no_cache
                                && let Some(shared) = self
                                    .svg_raster_cache
                                    .get(&(svg_data.id, target_w, target_h, *fit))
                                    .cloned()
                            {
                                self.textures.svgs.insert(
                                    *node,
                                    SvgGpuResource {
                                        shared,
                                        svg_id: svg_data.id,
                                        width: target_w,
                                        height: target_h,
                                        fit: *fit,
                                    },
                                );
                                self.svg_requested_sizes
                                    .insert(*node, (svg_data.id, target_w, target_h, *fit));
                                continue;
                            }
                            let requested = self.svg_requested_sizes.get(node).copied();
                            if requested != Some((svg_data.id, target_w, target_h, *fit)) {
                                self.next_svg_gen += 1;
                                let generation = self.next_svg_gen;
                                self.svg_generations.insert(*node, generation);
                                self.svg_requested_sizes
                                    .insert(*node, (svg_data.id, target_w, target_h, *fit));

                                self.timings.svgs_async += 1;
                                self.svg_pool.schedule(SvgRasterRequest {
                                    node: *node,
                                    svg_data: svg_data.clone(),
                                    target_w,
                                    target_h,
                                    fit: *fit,
                                    generation,
                                });
                            }
                        }
                    }
                }
            }
        }
    }
}
