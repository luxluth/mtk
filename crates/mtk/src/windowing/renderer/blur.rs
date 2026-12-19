use bytemuck::{Pod, Zeroable};

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct BlurParams {
    pub src_size: [f32; 2],
    pub dst_size: [f32; 2],
    pub offset: f32,
    pub _pad1: f32,
    pub _pad2: f32,
    pub _pad3: f32,
}

const _: () = assert!(std::mem::size_of::<BlurParams>() == 32);

pub struct PyramidLevel {
    #[allow(dead_code)]
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub width: u32,
    pub height: u32,
}

pub struct BlurPipeline {
    pub downsample_pipeline: wgpu::ComputePipeline,
    pub upsample_pipeline: wgpu::ComputePipeline,
    pub bind_group_layout: wgpu::BindGroupLayout,
    pub linear_sampler: wgpu::Sampler,
    pub pyramid: Vec<PyramidLevel>,
    pass0_bind_group: Option<wgpu::BindGroup>,
    pyramid_bind_groups: Option<[wgpu::BindGroup; 4]>,
    solid_bind_group: Option<wgpu::BindGroup>,
    pub width: u32,
    pub height: u32,
}

impl BlurPipeline {
    pub fn new(
        device: &wgpu::Device,
        solid_bind_group_layout: &wgpu::BindGroupLayout,
        texture_sampler: &wgpu::Sampler,
        width: u32,
        height: u32,
    ) -> Self {
        let shader = device.create_shader_module(wgpu::include_wgsl!("shaders/blur.wgsl"));

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Blur Bind Group Layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::WriteOnly,
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Blur Compute Pipeline Layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: std::mem::size_of::<BlurParams>() as u32,
        });

        let downsample_pipeline =
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("Dual Kawase Downsample Pipeline"),
                layout: Some(&pipeline_layout),
                module: &shader,
                entry_point: Some("cs_downsample"),
                compilation_options: Default::default(),
                cache: None,
            });

        let upsample_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("Dual Kawase Upsample Pipeline"),
            layout: Some(&pipeline_layout),
            module: &shader,
            entry_point: Some("cs_upsample"),
            compilation_options: Default::default(),
            cache: None,
        });

        let linear_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Blur Linear Sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });

        let mut instance = Self {
            downsample_pipeline,
            upsample_pipeline,
            bind_group_layout,
            linear_sampler,
            pyramid: Vec::new(),
            pass0_bind_group: None,
            pyramid_bind_groups: None,
            solid_bind_group: None,
            width: 0,
            height: 0,
        };

        instance.resize(
            device,
            solid_bind_group_layout,
            texture_sampler,
            width.max(1),
            height.max(1),
        );
        instance
    }

    fn make_pass_bind_group(
        &self,
        device: &wgpu::Device,
        label: &str,
        src: &wgpu::TextureView,
        dst: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout: &self.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(src),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(dst),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.linear_sampler),
                },
            ],
        })
    }

    /// Resizes the blur pyramid when dimensions change; returns `true` if reallocated.
    pub fn resize(
        &mut self,
        device: &wgpu::Device,
        solid_bind_group_layout: &wgpu::BindGroupLayout,
        texture_sampler: &wgpu::Sampler,
        width: u32,
        height: u32,
    ) -> bool {
        let w = width.max(1);
        let h = height.max(1);
        if self.width == w && self.height == h && !self.pyramid.is_empty() {
            return false;
        }
        self.width = w;
        self.height = h;
        self.pass0_bind_group = None;
        for level in self.pyramid.drain(..) {
            level.texture.destroy();
        }

        // 3 pyramid levels (1/2, 1/4, 1/8)
        let mut cur_w = (self.width / 2).max(1);
        let mut cur_h = (self.height / 2).max(1);

        for i in 0..3 {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some(&format!("Blur Pyramid Level {}", i)),
                size: wgpu::Extent3d {
                    width: cur_w,
                    height: cur_h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::STORAGE_BINDING
                    | wgpu::TextureUsages::COPY_SRC
                    | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
                texture_binding_view_dimension: None,
            });

            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());

            self.pyramid.push(PyramidLevel {
                texture,
                view,
                width: cur_w,
                height: cur_h,
            });

            cur_w = (cur_w / 2).max(1);
            cur_h = (cur_h / 2).max(1);
        }

        let bg1 = self.make_pass_bind_group(
            device,
            "Blur Pass 1 BindGroup",
            &self.pyramid[0].view,
            &self.pyramid[1].view,
        );
        let bg2 = self.make_pass_bind_group(
            device,
            "Blur Pass 2 BindGroup",
            &self.pyramid[1].view,
            &self.pyramid[2].view,
        );
        let bg3 = self.make_pass_bind_group(
            device,
            "Blur Pass 3 BindGroup",
            &self.pyramid[2].view,
            &self.pyramid[1].view,
        );
        let bg4 = self.make_pass_bind_group(
            device,
            "Blur Pass 4 BindGroup",
            &self.pyramid[1].view,
            &self.pyramid[0].view,
        );
        self.pyramid_bind_groups = Some([bg1, bg2, bg3, bg4]);

        self.solid_bind_group = Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Blurred Solid Bind Group"),
            layout: solid_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&self.pyramid[0].view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(texture_sampler),
                },
            ],
        }));

        true
    }

    pub fn ensure_pass0_bind_group(
        &mut self,
        device: &wgpu::Device,
        src_view: &wgpu::TextureView,
        force_rebind: bool,
    ) {
        if (force_rebind || self.pass0_bind_group.is_none()) && !self.pyramid.is_empty() {
            self.pass0_bind_group = Some(self.make_pass_bind_group(
                device,
                "Blur Pass 0 BindGroup",
                src_view,
                &self.pyramid[0].view,
            ));
        }
    }

    pub fn solid_bind_group(&self) -> Option<&wgpu::BindGroup> {
        self.solid_bind_group.as_ref()
    }

    pub fn execute(&self, encoder: &mut wgpu::CommandEncoder, src_w: u32, src_h: u32) {
        let (Some(bg0), Some([bg1, bg2, bg3, bg4])) =
            (&self.pass0_bind_group, &self.pyramid_bind_groups)
        else {
            return;
        };

        let steps = [
            (
                "Blur Downsample Pass 0",
                &self.downsample_pipeline,
                bg0,
                (src_w, src_h),
                (self.pyramid[0].width, self.pyramid[0].height),
                1.0,
            ),
            (
                "Blur Downsample Pass 1",
                &self.downsample_pipeline,
                bg1,
                (self.pyramid[0].width, self.pyramid[0].height),
                (self.pyramid[1].width, self.pyramid[1].height),
                1.0,
            ),
            (
                "Blur Downsample Pass 2",
                &self.downsample_pipeline,
                bg2,
                (self.pyramid[1].width, self.pyramid[1].height),
                (self.pyramid[2].width, self.pyramid[2].height),
                2.0,
            ),
            (
                "Blur Upsample Pass 3",
                &self.upsample_pipeline,
                bg3,
                (self.pyramid[2].width, self.pyramid[2].height),
                (self.pyramid[1].width, self.pyramid[1].height),
                2.0,
            ),
            (
                "Blur Upsample Pass 4",
                &self.upsample_pipeline,
                bg4,
                (self.pyramid[1].width, self.pyramid[1].height),
                (self.pyramid[0].width, self.pyramid[0].height),
                1.0,
            ),
        ];

        for (label, pipeline, bind_group, (sw, sh), (dw, dh), offset) in steps {
            let params = BlurParams {
                src_size: [sw as f32, sh as f32],
                dst_size: [dw as f32, dh as f32],
                offset,
                _pad1: 0.0,
                _pad2: 0.0,
                _pad3: 0.0,
            };

            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some(label),
                timestamp_writes: None,
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, bind_group, &[]);
            pass.set_immediates(0, bytemuck::bytes_of(&params));
            pass.dispatch_workgroups(dw.div_ceil(8), dh.div_ceil(8), 1);
        }
    }
}
