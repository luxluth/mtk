use super::*;
use crate::Context;
use crate::style::Size;

/// A headless device, or `None` where there is no GPU (CI).
fn gpu() -> Option<(wgpu::Device, wgpu::Queue, wgpu::BindGroupLayout)> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).ok()?;
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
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
    Some((device, queue, layout))
}

fn instances(
    batch: &mut TextBatch,
    gpu: &(wgpu::Device, wgpu::Queue, wgpu::BindGroupLayout),
    atlas: &mut Atlas,
    ctx: &mut Context,
) -> Vec<[f32; 12]> {
    ctx.compute_layout(400.0, 300.0);
    ctx.build_render_list(crate::style::Rect {
        x: 0.0,
        y: 0.0,
        w: 400.0,
        h: 300.0,
    });
    batch.prepare(&gpu.0, &gpu.1, atlas, &gpu.2, ctx, false);
    batch
        .scratch_instances
        .iter()
        .map(|g| {
            let mut v = [0.0; 12];
            v[..2].copy_from_slice(&g.pos);
            v[2..4].copy_from_slice(&g.size);
            v[4..6].copy_from_slice(&g.uv_pos);
            v[6..8].copy_from_slice(&g.uv_size);
            v[8..].copy_from_slice(&g.color);
            v
        })
        .collect()
}

#[test]
fn test_unscaled_glyphs_land_on_whole_pixels() {
    let Some(gpu) = gpu() else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    let mut atlas = Atlas::new(&gpu.0);
    let mut batch = TextBatch::new(&gpu.0, &gpu.2, &atlas.view, &atlas.sampler);

    let mut ctx = Context::new();
    ctx.scale_factor = 1.25;
    let root = ctx.create_node();
    root.update_constraints(&mut ctx, |c| {
        c.width = Size::px(400.0);
        c.height = Size::px(300.0);
    });
    let card = ctx.create_node();
    root.append(&mut ctx, card);
    let label = ctx.create_node();
    label.set_text(&mut ctx, "Small text, sharp edges: 0123456789");
    card.append(&mut ctx, label);
    ctx.root_attach(root);

    // Fractional offsets, at a fractional scale factor: nothing lines up by luck.
    for pad in [0.0, 3.3, 7.55, 10.9] {
        card.update_constraints(&mut ctx, |k| {
            k.padding = crate::style::Edges::all(pad).into()
        });
        let glyphs = instances(&mut batch, &gpu, &mut atlas, &mut ctx);
        assert!(!glyphs.is_empty());
        for g in &glyphs {
            assert_eq!(g[0], g[0].round(), "x off the pixel grid at padding {pad}");
            assert_eq!(g[1], g[1].round(), "y off the pixel grid at padding {pad}");
        }
    }

    // Scaled text keeps its exact, fractional placement.
    card.update_effects(&mut ctx, |e| e.transform.scale = [0.9, 0.9]);
    let scaled = instances(&mut batch, &gpu, &mut atlas, &mut ctx);
    assert!(scaled.iter().any(|g| g[1] != g[1].round()));
}

#[test]
fn test_cached_glyphs_match_a_cold_build() {
    let Some(gpu) = gpu() else {
        eprintln!("no GPU adapter: skipped");
        return;
    };
    let mut atlas = Atlas::new(&gpu.0);
    let mut warm = TextBatch::new(&gpu.0, &gpu.2, &atlas.view, &atlas.sampler);

    let mut ctx = Context::new();
    ctx.scale_factor = 1.25;
    let root = ctx.create_node();
    root.update_constraints(&mut ctx, |c| {
        c.width = Size::px(400.0);
        c.height = Size::px(300.0);
    });
    let card = ctx.create_node();
    root.append(&mut ctx, card);
    let label = ctx.create_node();
    label.set_text(&mut ctx, "Cached glyphs, moved");
    card.append(&mut ctx, label);
    ctx.root_attach(root);

    let changes: Vec<Box<dyn Fn(&mut Context)>> = vec![
        Box::new(|_| {}),
        // Moves by whole and by fractional pixels (new sub-pixel phase).
        Box::new(move |c| {
            card.update_constraints(c, |k| k.padding = crate::style::Edges::all(8.0).into())
        }),
        Box::new(move |c| {
            card.update_constraints(c, |k| k.padding = crate::style::Edges::all(8.3).into())
        }),
        Box::new(move |c| {
            card.update_constraints(c, |k| k.padding = crate::style::Edges::all(8.55).into())
        }),
        Box::new(move |c| label.set_text(c, "Different text now")),
        Box::new(move |c| card.update_effects(c, |e| e.transform.scale = [0.9, 0.9])),
        Box::new(move |c| card.update_effects(c, |e| e.opacity = 0.5)),
        Box::new(move |c| c.scale_factor = 2.0),
    ];
    for (step, change) in changes.iter().enumerate() {
        change(&mut ctx);
        let reused = instances(&mut warm, &gpu, &mut atlas, &mut ctx);
        let mut cold = TextBatch::new(&gpu.0, &gpu.2, &atlas.view, &atlas.sampler);
        let fresh = instances(&mut cold, &gpu, &mut atlas, &mut ctx);
        assert!(!fresh.is_empty());
        assert_eq!(reused.len(), fresh.len(), "step {step}");
        for (a, b) in reused.iter().zip(&fresh) {
            for (x, y) in a.iter().zip(b) {
                assert!((x - y).abs() < 1e-3, "step {step}: {a:?} vs {b:?}");
            }
        }
    }
}
