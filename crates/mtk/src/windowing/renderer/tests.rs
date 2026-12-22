use super::*;
use crate::Context;
use crate::style::Size;

fn collect_quads(ctx: &mut Context, w: u32, h: u32) -> Vec<QuadInstance> {
    ctx.compute_layout(w as f32, h as f32);
    ctx.build_render_list(crate::style::Rect {
        x: 0.0,
        y: 0.0,
        w: w as f32,
        h: h as f32,
    });
    let mut quads = Vec::new();
    let mut batches = Vec::new();
    prepare_command_slice(
        ctx.render_list().enumerate(),
        w,
        h,
        &HashMap::new(),
        &HashMap::new(),
        &HashMap::new(),
        &HashMap::new(),
        ctx,
        &mut quads,
        &mut batches,
    );
    quads
}

/// Unpacks `effects.yz` the way solid.wgsl's `clipRadii` does.
fn unpack_clip_radii(q: &QuadInstance) -> [f32; 4] {
    let (a, b) = (q.effects[1] as u32, q.effects[2] as u32);
    [a & 4095, a >> 12, b & 4095, b >> 12].map(|v| v as f32 / 4.0)
}

/// A capsule track (`overflow: hidden`, 7 px radius) holding a square
/// fill: the fill is drawn through the track's rounded shape.
fn progress_track(ctx: &mut Context, track_style: crate::Style) -> crate::Node {
    use crate::style::{Overflow, PositionStrategy};
    let track = ctx.create_node();
    track_style
        .width(Size::px(300.0))
        .height(Size::px(14.0))
        .corner_radius(7.)
        .overflow(Overflow::Hidden)
        .bg_color(crate::Color::from_rgba8(128, 128, 128, 255))
        .apply_to_node(ctx, track);
    let fill = ctx.create_node();
    crate::Style::new()
        .position(PositionStrategy::absolute().top(0.).left(0.))
        .width(Size::px(296.0))
        .height(Size::px(14.0))
        .bg_color(crate::Color::from_rgba8(255, 255, 255, 255))
        .apply_to_node(ctx, fill);
    track.append(ctx, fill);
    track
}

fn fill_quad(quads: &[QuadInstance]) -> QuadInstance {
    *quads
        .iter()
        .find(|q| q.color == [1.0, 1.0, 1.0, 1.0])
        .expect("fill quad")
}

#[test]
fn test_overflow_hidden_clips_to_rounded_corners() {
    let mut ctx = Context::new();
    let track = progress_track(&mut ctx, crate::Style::new());
    ctx.root_attach(track);
    let quads = collect_quads(&mut ctx, 400, 100);

    let fill = fill_quad(&quads);
    assert_eq!(fill.clip_rect, [0.0, 0.0, 300.0, 14.0]);
    assert_eq!(unpack_clip_radii(&fill), [7.0; 4]);
    // The track itself is not clipped by its own corners.
    let track_quad = quads
        .iter()
        .find(|q| q.color != [1.0, 1.0, 1.0, 1.0])
        .expect("track quad");
    assert_eq!(unpack_clip_radii(track_quad), [0.0; 4]);
}

/// The clip follows the padding box: radii shrink by the border width.
#[test]
fn test_rounded_clip_insets_radii_by_border() {
    let mut ctx = Context::new();
    let track = progress_track(
        &mut ctx,
        crate::Style::new().border(2.0, crate::Color::from_rgba8(0, 0, 0, 255)),
    );
    ctx.root_attach(track);
    let fill = fill_quad(&collect_quads(&mut ctx, 400, 100));
    assert_eq!(fill.clip_rect, [2.0, 2.0, 296.0, 10.0]);
    assert_eq!(unpack_clip_radii(&fill), [5.0; 4]);
}

/// `overflow_clip_margin` grows the clip past the padding box on every
/// side, and its round corners with it.
#[test]
fn test_overflow_clip_margin_grows_clip_and_radii() {
    let mut ctx = Context::new();
    let outer = ctx.create_node();
    crate::Style::new()
        .padding(crate::Edges::all(20.0))
        .apply_to_node(&mut ctx, outer);
    let track = progress_track(&mut ctx, crate::Style::new().overflow_clip_margin(4.0));
    outer.append(&mut ctx, track);
    ctx.root_attach(outer);
    let fill = fill_quad(&collect_quads(&mut ctx, 400, 100));
    assert_eq!(fill.clip_rect, [16.0, 16.0, 308.0, 22.0]);
    assert_eq!(unpack_clip_radii(&fill), [11.0; 4]);
}

/// A scroll container ignores `overflow_clip_margin`: its content must
/// not show past its edge.
#[test]
fn test_overflow_clip_margin_ignored_by_scroll() {
    use crate::style::Overflow;
    let mut ctx = Context::new();
    let outer = ctx.create_node();
    crate::Style::new()
        .padding(crate::Edges::all(20.0))
        .apply_to_node(&mut ctx, outer);
    let track = progress_track(&mut ctx, crate::Style::new().overflow_clip_margin(4.0));
    track.update_constraints(&mut ctx, |c| c.overflow = Overflow::Scroll);
    outer.append(&mut ctx, track);
    ctx.root_attach(outer);
    let fill = fill_quad(&collect_quads(&mut ctx, 400, 100));
    assert_eq!(fill.clip_rect, [20.0, 20.0, 300.0, 14.0]);
}

/// Corners an outer square clip cuts off stay square; the others keep
/// the rounded clip's radii. Scale factor 2: radii are physical.
#[test]
fn test_rounded_clip_cut_by_outer_clip() {
    use crate::style::Overflow;
    let mut ctx = Context::new();
    ctx.scale_factor = 2.0;
    let outer = ctx.create_node();
    crate::Style::new()
        .width(Size::px(400.0))
        .height(Size::px(10.0))
        .overflow(Overflow::Hidden)
        .apply_to_node(&mut ctx, outer);
    let track = progress_track(&mut ctx, crate::Style::new());
    outer.append(&mut ctx, track);
    ctx.root_attach(outer);
    let fill = fill_quad(&collect_quads(&mut ctx, 800, 200));
    assert_eq!(fill.clip_rect, [0.0, 0.0, 600.0, 20.0]);
    assert_eq!(unpack_clip_radii(&fill), [14.0, 14.0, 0.0, 0.0]);
}

#[test]
fn test_nested_square_clip_inherits_outer_rounded_clip_across_scales() {
    use crate::style::Overflow;
    for scale in [1.0_f32, 1.25, 1.5, 1.75, 2.0] {
        let mut ctx = Context::new();
        ctx.scale_factor = scale;

        let frame = ctx.create_node();
        crate::Style::new()
            .width(Size::percent(1.0))
            .height(Size::percent(1.0))
            .border(1.0, crate::Color::from_rgba8(0, 0, 0, 255))
            .corner_radius(12.0)
            .overflow(Overflow::Hidden)
            .bg_color(crate::Color::from_rgba8(15, 23, 42, 255))
            .apply_to_node(&mut ctx, frame);

        let router = ctx.create_node();
        crate::Style::new()
            .width(Size::percent(1.0))
            .height(Size::percent(1.0))
            .overflow(Overflow::Hidden)
            .apply_to_node(&mut ctx, router);

        let fill = ctx.create_node();
        crate::Style::new()
            .width(Size::percent(1.0))
            .height(Size::percent(1.0))
            .bg_color(crate::Color::from_rgba8(255, 255, 255, 255))
            .apply_to_node(&mut ctx, fill);

        router.append(&mut ctx, fill);
        frame.append(&mut ctx, router);
        ctx.root_attach(frame);

        let (phys_w, phys_h) = (600_u32, 400_u32);
        let (logical_w, logical_h) = (phys_w as f32 / scale, phys_h as f32 / scale);
        ctx.compute_layout(logical_w, logical_h);
        ctx.build_render_list(crate::style::Rect {
            x: 0.0,
            y: 0.0,
            w: logical_w,
            h: logical_h,
        });
        let mut quads = Vec::new();
        let mut batches = Vec::new();
        prepare_command_slice(
            ctx.render_list().enumerate(),
            phys_w,
            phys_h,
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
            &ctx,
            &mut quads,
            &mut batches,
        );

        let radii = unpack_clip_radii(&fill_quad(&quads));
        if (scale - 1.0).abs() < f32::EPSILON {
            assert_eq!(radii, [11.0; 4]);
        }
        for r in radii {
            assert!(
                r >= 11.0 * scale - 0.75 && r <= 11.0 * scale + 0.25,
                "scale {scale}: unexpected clip radius {r} (radii = {radii:?})"
            );
        }
    }
}

#[test]
fn test_nested_rounded_clips_keep_tightest_corner_radius() {
    use crate::style::Overflow;
    let mut ctx = Context::new();

    let outer = ctx.create_node();
    crate::Style::new()
        .width(Size::px(200.0))
        .height(Size::px(100.0))
        .corner_radius(16.0)
        .overflow(Overflow::Hidden)
        .apply_to_node(&mut ctx, outer);

    let inner = ctx.create_node();
    crate::Style::new()
        .width(Size::px(200.0))
        .height(Size::px(100.0))
        .corner_radius(6.0)
        .overflow(Overflow::Hidden)
        .apply_to_node(&mut ctx, inner);

    let fill = ctx.create_node();
    crate::Style::new()
        .width(Size::px(200.0))
        .height(Size::px(100.0))
        .bg_color(crate::Color::from_rgba8(255, 255, 255, 255))
        .apply_to_node(&mut ctx, fill);

    inner.append(&mut ctx, fill);
    outer.append(&mut ctx, inner);
    ctx.root_attach(outer);

    let quads = collect_quads(&mut ctx, 400, 200);
    assert_eq!(unpack_clip_radii(&fill_quad(&quads)), [16.0; 4]);
}

#[test]
fn test_css_corner_radii() {
    // A round start on a 4 px wide box spans its whole width.
    assert_eq!(
        css_corner_radii([7.0, 0.0, 0.0, 7.0], 4.0, 14.0),
        [4.0, 0.0, 0.0, 4.0]
    );
    // A huge radius makes a capsule.
    assert_eq!(
        css_corner_radii([9999.0; 4], 300.0, 14.0).map(|r| (r * 1e3).round()),
        [7000.0; 4]
    );
    // Radii that fit are left alone.
    assert_eq!(
        css_corner_radii([3.0, 0.0, 5.0, 1.0], 20.0, 20.0),
        [3.0, 0.0, 5.0, 1.0]
    );
}

#[test]
fn test_nested_scales_compose_about_each_centre() {
    // Each scale pivots on its own node's centre, and children inherit
    // their ancestors' transforms: the world transform must match scaling
    // about every centre in turn, innermost first.
    let mut ctx = Context::new();
    let outer = ctx.create_node();
    outer.update_constraints(&mut ctx, |c| {
        c.width = Size::px(400.0);
        c.height = Size::px(300.0);
        c.padding = crate::style::Edges::all(30.0).into();
    });
    let mid = ctx.create_node();
    mid.update_constraints(&mut ctx, |c| {
        c.width = Size::px(200.0);
        c.height = Size::px(120.0);
        c.padding = crate::style::Edges::all(12.0).into();
    });
    let label = ctx.create_node();
    label.update_constraints(&mut ctx, |c| {
        c.width = Size::px(80.0);
        c.height = Size::px(20.0);
    });
    outer.append(&mut ctx, mid);
    mid.append(&mut ctx, label);
    ctx.root_attach(outer);
    let scales = [(outer, 0.9), (mid, 1.07), (label, 0.95)];
    for (n, k) in scales {
        n.update_effects(&mut ctx, |e| e.transform.scale = [k, k]);
    }
    ctx.compute_layout(400.0, 300.0);

    for p in [(0.0, 0.0), (55.0, 20.0), (61.25, 33.5), (300.0, -4.0)] {
        let mut expected = p;
        for (n, k) in scales.iter().rev() {
            let c = n.get_computed(&ctx).unwrap();
            let (cx, cy) = (c.x + c.w / 2.0, c.y + c.h / 2.0);
            expected = (cx + (expected.0 - cx) * k, cy + (expected.1 - cy) * k);
        }
        let drawn = transform_node_point(&mut ctx, label, p);
        assert!(
            (drawn.0 - expected.0).abs() < 1e-3 && (drawn.1 - expected.1).abs() < 1e-3,
            "{drawn:?} vs {expected:?}"
        );
    }
    let world = ctx.layout.world_transform(label.0);
    assert!((world.a - 0.9 * 1.07 * 0.95).abs() < 1e-5);
}

#[test]
fn test_rotated_box_quad_carries_its_transform() {
    let mut ctx = Context::new();
    ctx.scale_factor = 2.0;
    let root = ctx.create_node();
    root.update_constraints(&mut ctx, |c| {
        c.width = Size::px(400.0);
        c.height = Size::px(300.0);
    });
    let card = ctx.create_node();
    card.update_constraints(&mut ctx, |c| {
        c.width = Size::px(100.0);
        c.height = Size::px(50.0);
    });
    card.update_effects(&mut ctx, |e| {
        e.background = crate::Color::red.into();
        e.transform.rotate = 90.0;
    });
    root.append(&mut ctx, card);
    ctx.root_attach(root);

    let quads = collect_quads(&mut ctx, 800, 600);
    assert_eq!(quads.len(), 1);
    let q = quads[0];
    // Geometry stays in physical layout space, unrotated.
    assert_eq!((q.pos, q.quad_size), ([0.0, 0.0], [200.0, 100.0]));
    // A quarter turn: (a, b, c, d) = (0, 1, -1, 0), about the centre
    // (100, 50) in physical pixels, so the translation is (150, -50).
    let [a, b, c, d] = q.transform;
    assert!(a.abs() < 1e-5 && (b - 1.0).abs() < 1e-5);
    assert!((c + 1.0).abs() < 1e-5 && d.abs() < 1e-5);
    assert!((q.shadow_params[1] - 150.0).abs() < 1e-3);
    assert!((q.shadow_params[2] + 50.0).abs() < 1e-3);
}

#[test]
fn test_untransformed_quads_use_the_identity() {
    let mut ctx = Context::new();
    let node = ctx.create_node();
    node.update_constraints(&mut ctx, |c| {
        c.width = Size::px(50.0);
        c.height = Size::px(50.0);
    });
    node.update_effects(&mut ctx, |e| e.background = crate::Color::red.into());
    ctx.root_attach(node);
    let q = collect_quads(&mut ctx, 100, 100)[0];
    assert_eq!(q.transform, [1.0, 0.0, 0.0, 1.0]);
    assert_eq!((q.shadow_params[1], q.shadow_params[2]), (0.0, 0.0));
}

#[test]
fn test_invisible_boxes_emit_no_quads() {
    let mut ctx = Context::new();
    let root = ctx.create_node();
    root.update_constraints(&mut ctx, |c| {
        c.width = Size::px(800.0);
        c.height = Size::px(600.0);
    });
    // Nothing to draw: no background, border colour without width,
    // border width with a transparent colour, a transparent shadow.
    let plain = ctx.create_node();
    let colour_only = ctx.create_node();
    colour_only.update_effects(&mut ctx, |e| e.border.color = crate::Color::red);
    let width_only = ctx.create_node();
    width_only.update_constraints(&mut ctx, |c| {
        c.border = crate::style::Edges::all(2.0).into()
    });
    let clear_shadow = ctx.create_node();
    clear_shadow.update_effects(&mut ctx, |e| e.box_shadow.blur_radius = 8.0.into());
    // Visible: a background, a border, a shadow.
    let filled = ctx.create_node();
    filled.update_effects(&mut ctx, |e| e.background = crate::Color::red.into());
    let bordered = ctx.create_node();
    bordered.update_constraints(&mut ctx, |c| {
        c.border = crate::style::Edges::all(1.0).into()
    });
    bordered.update_effects(&mut ctx, |e| e.border.color = crate::Color::blue);
    let shadowed = ctx.create_node();
    shadowed.update_effects(&mut ctx, |e| {
        e.box_shadow.color = crate::Color::black;
        e.box_shadow.blur_radius = 8.0.into();
    });
    for n in [
        plain,
        colour_only,
        width_only,
        clear_shadow,
        filled,
        bordered,
        shadowed,
    ] {
        n.update_constraints(&mut ctx, |c| {
            c.width = Size::px(50.0);
            c.height = Size::px(50.0);
        });
        root.append(&mut ctx, n);
    }
    ctx.root_attach(root);

    assert_eq!(collect_quads(&mut ctx, 800, 600).len(), 3);
}

#[test]
fn test_hierarchical_scale_cascading() {
    let mut ctx = Context::new();

    let parent = ctx.create_node();
    parent.update_constraints(&mut ctx, |c| {
        c.width = Size::px(100.0);
        c.height = Size::px(100.0);
    });
    parent.update_effects(&mut ctx, |e| e.transform.scale = [0.5, 0.5]);

    let child = ctx.create_node();
    child.update_constraints(&mut ctx, |c| {
        c.width = Size::px(20.0);
        c.height = Size::px(20.0);
    });
    child.update_effects(&mut ctx, |e| e.transform.scale = [0.8, 0.8]);

    parent.append(&mut ctx, child);
    ctx.root_attach(parent);
    ctx.compute_layout(100.0, 100.0);

    // The child's centre (10, 10) stays put under its own scale, then
    // moves with the parent's about (50, 50): (10 - 50) * 0.5 + 50 = 30.
    let centre = transform_node_point(&mut ctx, child, (10.0, 10.0));
    assert!((centre.0 - 30.0).abs() < 1e-4);
    assert!((centre.1 - 30.0).abs() < 1e-4);
    // Effective scale compounds: 0.5 * 0.8 = 0.4.
    assert!((ctx.layout.world_transform(child.0).a - 0.4).abs() < 1e-5);
    assert!((ctx.layout.world_transform(parent.0).a - 0.5).abs() < 1e-5);
}

#[test]
fn test_batched_quad_collection_and_analytical_scissoring() {
    let mut ctx = Context::new();

    let root = ctx.create_node();
    root.update_constraints(&mut ctx, |c| {
        c.width = Size::px(800.0);
        c.height = Size::px(600.0);
        c.flex_direction = crate::FlexDirection::Column;
    });
    root.update_effects(&mut ctx, |e| e.background = crate::Color::white.into());

    for i in 0..10 {
        let child = ctx.create_node();
        child.update_constraints(&mut ctx, |c| {
            c.width = Size::px(100.0);
            c.height = Size::px(40.0);
        });
        child.update_effects(&mut ctx, |e| {
            e.background = if i % 2 == 0 {
                crate::colors::Color::red
            } else {
                crate::colors::Color::blue
            }
            .into();
        });
        root.append(&mut ctx, child);
    }

    ctx.root_attach(root);
    ctx.compute_layout(800.0, 600.0);
    ctx.build_render_list(crate::style::Rect {
        x: 0.0,
        y: 0.0,
        w: 800.0,
        h: 600.0,
    });

    let mut quad_instances = Vec::new();
    let mut draw_batches = Vec::new();
    let dummy_text_ranges = HashMap::new();
    let dummy_canvas = HashMap::new();
    let dummy_images = HashMap::new();
    let dummy_svgs = HashMap::new();

    prepare_command_slice(
        ctx.render_list().enumerate(),
        800,
        600,
        &dummy_text_ranges,
        &dummy_canvas,
        &dummy_images,
        &dummy_svgs,
        &ctx,
        &mut quad_instances,
        &mut draw_batches,
    );

    // 1 root + 10 children = 11 quads
    assert_eq!(quad_instances.len(), 11);
    // All 11 consecutive solid quads MUST be coalesced into a single draw batch!
    assert_eq!(draw_batches.len(), 1);
    match &draw_batches[0] {
        DrawBatch::SolidQuads { start, count } => {
            assert_eq!(*start, 0);
            assert_eq!(*count, 11);
        }
        _ => panic!("Expected DrawBatch::SolidQuads"),
    }
}

#[test]
fn test_analytical_scissoring_preserves_single_batch() {
    let mut ctx = Context::new();

    let scroll_container = ctx.create_node();
    scroll_container.update_constraints(&mut ctx, |c| {
        c.width = Size::px(300.0);
        c.height = Size::px(200.0);
        c.overflow = crate::Overflow::Scroll;
    });
    scroll_container.update_effects(&mut ctx, |e| e.background = crate::Color::red.into());

    for _ in 0..5 {
        let item = ctx.create_node();
        item.update_constraints(&mut ctx, |c| {
            c.width = Size::px(100.0);
            c.height = Size::px(50.0);
        });
        item.update_effects(&mut ctx, |e| e.background = crate::Color::blue.into());
        scroll_container.append(&mut ctx, item);
    }

    ctx.root_attach(scroll_container);
    ctx.compute_layout(800.0, 600.0);
    ctx.build_render_list(crate::style::Rect {
        x: 0.0,
        y: 0.0,
        w: 800.0,
        h: 600.0,
    });

    let mut quad_instances = Vec::new();
    let mut draw_batches = Vec::new();
    let dummy_text_ranges = HashMap::new();
    let dummy_canvas = HashMap::new();
    let dummy_images = HashMap::new();
    let dummy_svgs = HashMap::new();

    prepare_command_slice(
        ctx.render_list().enumerate(),
        800,
        600,
        &dummy_text_ranges,
        &dummy_canvas,
        &dummy_images,
        &dummy_svgs,
        &ctx,
        &mut quad_instances,
        &mut draw_batches,
    );

    // All quads (scroll container + 5 clipped items) must be in ONE single draw batch!
    assert_eq!(draw_batches.len(), 1);
    match &draw_batches[0] {
        DrawBatch::SolidQuads { count, .. } => {
            assert_eq!(*count, 6);
        }
        _ => panic!("Expected DrawBatch::SolidQuads"),
    }

    // Children must have non-negative clip_rect matching the scroll container clip
    for instance in &quad_instances[1..] {
        assert!(instance.clip_rect[2] > 0.0);
        assert!(instance.clip_rect[3] > 0.0);
        assert_eq!(instance.clip_rect[2], 300.0);
        assert_eq!(instance.clip_rect[3], 200.0);
    }
}

#[test]
fn test_text_batch_receives_scroll_container_clip() {
    let mut ctx = Context::new();

    let scroll_container = ctx.create_node();
    scroll_container.update_constraints(&mut ctx, |c| {
        c.width = Size::px(300.0);
        c.height = Size::px(200.0);
        c.overflow = crate::Overflow::Scroll;
    });

    let text_node = ctx.create_node();
    text_node.update_constraints(&mut ctx, |c| {
        c.width = Size::px(150.0);
        c.height = Size::px(30.0);
    });
    text_node.set_text(&mut ctx, "Hello Scroll");
    scroll_container.append(&mut ctx, text_node);

    ctx.root_attach(scroll_container);
    ctx.compute_layout(800.0, 600.0);
    ctx.build_render_list(crate::style::Rect {
        x: 0.0,
        y: 0.0,
        w: 800.0,
        h: 600.0,
    });

    // Verify that the text RenderCommand has clip assigned from its parent scrollview
    let text_cmd = ctx
        .render_list()
        .enumerate()
        .find(|(_, cmd)| cmd.kind() == RenderCommandKind::Text);
    assert!(text_cmd.is_some());
    let (cmd_idx, cmd) = text_cmd.unwrap();
    assert!(cmd.has_clip());
    assert_eq!(cmd.clip().w, 300.0);
    assert_eq!(cmd.clip().h, 200.0);

    let mut quad_instances = Vec::new();
    let mut draw_batches = Vec::new();
    let mut text_ranges = HashMap::new();
    text_ranges.insert(
        cmd_idx,
        RenderTextData {
            glyphs: 0..12,
            glyph_bounds: None,
            selections: Vec::new(),
            strikethroughs: Vec::new(),
            underlines: Vec::new(),
            caret: None,
            selection_bg: [0.0; 4],
            caret_color: [0.0; 4],
            alpha: 1.0,
            had_clip_text: false,
            transform: crate::layout::Affine::IDENTITY,
        },
    );
    let dummy_canvas = HashMap::new();
    let dummy_images = HashMap::new();
    let dummy_svgs = HashMap::new();

    prepare_command_slice(
        ctx.render_list().enumerate(),
        800,
        600,
        &text_ranges,
        &dummy_canvas,
        &dummy_images,
        &dummy_svgs,
        &ctx,
        &mut quad_instances,
        &mut draw_batches,
    );

    // Find the TextGlyphs batch and ensure clip matches the scroll container
    let text_batch = draw_batches
        .iter()
        .find(|b| matches!(b, DrawBatch::TextGlyphs { .. }));
    assert!(text_batch.is_some());
    match text_batch.unwrap() {
        DrawBatch::TextGlyphs { clip, count, .. } => {
            assert_eq!(*count, 12);
            assert!(clip.is_some());
            let clip_rect = clip.unwrap();
            assert_eq!(clip_rect.w, 300.0);
            assert_eq!(clip_rect.h, 200.0);
        }
        _ => unreachable!(),
    }
}

#[test]
fn test_underline_decoration_quad_rendered_with_custom_color() {
    use super::text_batch::DecorationLine;
    let mut ctx = Context::new();
    let text_node = ctx.create_node();
    text_node.update_constraints(&mut ctx, |c| {
        c.width = Size::px(150.0);
        c.height = Size::px(30.0);
    });
    text_node.set_text(&mut ctx, "Underline Test");
    ctx.root_attach(text_node);
    ctx.compute_layout(800.0, 600.0);
    ctx.build_render_list(crate::style::Rect {
        x: 0.0,
        y: 0.0,
        w: 800.0,
        h: 600.0,
    });

    let (cmd_idx, _) = ctx
        .render_list()
        .enumerate()
        .find(|(_, cmd)| cmd.kind() == RenderCommandKind::Text)
        .expect("Must have Text command");

    let mut quad_instances = Vec::new();
    let mut draw_batches = Vec::new();
    let mut text_ranges = HashMap::new();

    let expected_color = [0.2, 0.4, 0.8, 1.0];
    text_ranges.insert(
        cmd_idx,
        RenderTextData {
            glyphs: 0..14,
            glyph_bounds: None,
            selections: Vec::new(),
            strikethroughs: Vec::new(),
            underlines: vec![DecorationLine {
                rect: [10.0, 20.0, 60.0, 2.0],
                color: expected_color,
            }],
            caret: None,
            selection_bg: [0.0; 4],
            caret_color: [0.0; 4],
            alpha: 1.0,
            had_clip_text: false,
            transform: crate::layout::Affine::IDENTITY,
        },
    );

    let dummy_canvas = HashMap::new();
    let dummy_images = HashMap::new();
    let dummy_svgs = HashMap::new();

    prepare_command_slice(
        ctx.render_list().enumerate(),
        800,
        600,
        &text_ranges,
        &dummy_canvas,
        &dummy_images,
        &dummy_svgs,
        &ctx,
        &mut quad_instances,
        &mut draw_batches,
    );

    // Verify that a quad was emitted for the underline with the expected custom color
    let un_quad = quad_instances.iter().find(|q| q.color == expected_color);
    assert!(
        un_quad.is_some(),
        "Must produce quad instance with decoration underline color"
    );
}

#[test]
fn test_scale_factor_scaling_quads_and_clips() {
    let mut ctx = Context::new();
    ctx.scale_factor = 1.25;

    let container = ctx.create_node();
    container.update_constraints(&mut ctx, |c| {
        c.width = Size::px(200.0);
        c.height = Size::px(100.0);
        c.border = crate::style::LengthEdges::all(2.0);
        c.overflow = crate::Overflow::Scroll;
    });
    container.update_effects(&mut ctx, |e| e.background = crate::Color::red.into());

    let text_node = ctx.create_node();
    text_node.update_constraints(&mut ctx, |c| {
        c.width = Size::px(100.0);
        c.height = Size::px(20.0);
    });
    text_node.set_text(&mut ctx, "Scaled Text");
    container.append(&mut ctx, text_node);

    ctx.root_attach(container);
    ctx.compute_layout(800.0, 600.0);
    ctx.build_render_list(crate::style::Rect {
        x: 0.0,
        y: 0.0,
        w: 800.0,
        h: 600.0,
    });

    let text_cmd = ctx
        .render_list()
        .enumerate()
        .find(|(_, cmd)| cmd.kind() == RenderCommandKind::Text);
    assert!(text_cmd.is_some());
    let (cmd_idx, _) = text_cmd.unwrap();

    let mut quad_instances = Vec::new();
    let mut draw_batches = Vec::new();
    let mut text_ranges = HashMap::new();
    text_ranges.insert(
        cmd_idx,
        RenderTextData {
            glyphs: 0..11,
            glyph_bounds: None,
            selections: vec![[10.0, 5.0, 50.0, 15.0]],
            strikethroughs: Vec::new(),
            underlines: Vec::new(),
            caret: Some([20.0, 5.0, 2.0, 15.0]),
            selection_bg: [0.0; 4],
            caret_color: [0.0; 4],
            alpha: 1.0,
            had_clip_text: false,
            transform: crate::layout::Affine::IDENTITY,
        },
    );
    let dummy_canvas = HashMap::new();
    let dummy_images = HashMap::new();
    let dummy_svgs = HashMap::new();

    prepare_command_slice(
        ctx.render_list().enumerate(),
        1000,
        750,
        &text_ranges,
        &dummy_canvas,
        &dummy_images,
        &dummy_svgs,
        &ctx,
        &mut quad_instances,
        &mut draw_batches,
    );

    assert!(!quad_instances.is_empty());
    let container_quad = quad_instances[0];
    assert_eq!(container_quad.quad_size, [250.0, 125.0]);
    assert_eq!(container_quad.border_widths, [2.5, 2.5, 2.5, 2.5]);

    let text_batch = draw_batches
        .iter()
        .find(|b| matches!(b, DrawBatch::TextGlyphs { .. }));
    assert!(text_batch.is_some());
    if let DrawBatch::TextGlyphs { clip, .. } = text_batch.unwrap() {
        let clip_rect = clip.unwrap();
        assert_eq!(clip_rect.w, 245.0); // (200 - 2*2) * 1.25
        assert_eq!(clip_rect.h, 120.0); // (100 - 2*2) * 1.25
    }

    let selection_quad = quad_instances
        .iter()
        .find(|q| q.quad_size == [50.0 * 1.25, 15.0 * 1.25]);
    assert!(selection_quad.is_some());
    assert_eq!(selection_quad.unwrap().pos, [12.5, 6.25]);

    let caret_quad = quad_instances
        .iter()
        .find(|q| q.quad_size == [2.0 * 1.25, 15.0 * 1.25]);
    assert!(caret_quad.is_some());
    assert_eq!(caret_quad.unwrap().pos, [25.0, 6.25]);
}

#[test]
fn test_morph_suppressed_nodes_in_renderer() {
    let mut ctx = Context::new();
    let node = ctx.create_node();
    node.set_constraints(
        &mut ctx,
        crate::style::Constraints {
            width: crate::style::Size::px(200.0),
            height: crate::style::Size::px(100.0),
            ..Default::default()
        },
    );
    node.set_effects(
        &mut ctx,
        crate::effects::Effects {
            background: crate::rgb!(255, 0, 0).into(),
            box_shadow: crate::BoxShadow::drop(crate::rgba!(0, 0, 0, 100)).blur(10.0),
            ..Default::default()
        },
    );
    ctx.root_attach(node);
    ctx.compute_layout(800.0, 600.0);
    ctx.build_render_list(crate::style::Rect {
        x: 0.0,
        y: 0.0,
        w: 800.0,
        h: 600.0,
    });

    let mut quad_instances = Vec::new();
    let mut draw_batches = Vec::new();
    let dummy_text = HashMap::new();
    let dummy_canvas = HashMap::new();
    let dummy_images = HashMap::new();
    let dummy_svgs = HashMap::new();

    prepare_command_slice(
        ctx.render_list().enumerate(),
        800,
        600,
        &dummy_text,
        &dummy_canvas,
        &dummy_images,
        &dummy_svgs,
        &ctx,
        &mut quad_instances,
        &mut draw_batches,
    );
    assert!(!quad_instances.is_empty());
    let q = quad_instances[0];
    assert_eq!(q.color, [1.0, 0.0, 0.0, 1.0]);
    assert_eq!(q.shadow_offset[2], 10.0);

    ctx.morph_suppressed_nodes.insert(node);
    quad_instances.clear();
    draw_batches.clear();
    prepare_command_slice(
        ctx.render_list().enumerate(),
        800,
        600,
        &dummy_text,
        &dummy_canvas,
        &dummy_images,
        &dummy_svgs,
        &ctx,
        &mut quad_instances,
        &mut draw_batches,
    );
    // Suppressed: background and shadow are hidden, so nothing is drawn.
    assert!(quad_instances.is_empty());
}

#[test]
fn test_text_glyph_scaling_kerning_invariance() {
    let mut ctx = Context::new();
    let btn = ctx.create_node();
    btn.set_constraints(
        &mut ctx,
        crate::style::Constraints {
            width: crate::style::Size::px(120.0),
            height: crate::style::Size::px(40.0),
            ..Default::default()
        },
    );
    ctx.root_attach(btn);
    ctx.compute_layout(800.0, 600.0);

    // Simulated glyph local offsets in a text run ("AB")
    let glyph_a_local = 10.0f32;
    let glyph_b_local = 28.5f32;
    let original_distance = glyph_b_local - glyph_a_local;

    // At scale 1.05 (e.g. hover zoom):
    let scale = 1.05f32;
    btn.update_effects(&mut ctx, |e| e.transform.scale = [scale, scale]);

    let pt_a = transform_node_point(&mut ctx, btn, (glyph_a_local, 20.0));
    let pt_b = transform_node_point(&mut ctx, btn, (glyph_b_local, 20.0));
    let scaled_distance = pt_b.0 - pt_a.0;

    // Mathematical kerning invariance: distance must scale by exactly `scale`
    let expected_distance = original_distance * scale;
    assert!(
        (scaled_distance - expected_distance).abs() < 1e-5,
        "Scaled distance {} != expected {}",
        scaled_distance,
        expected_distance
    );

    // At scale 0.95 (e.g. press):
    let scale_press = 0.95f32;
    btn.update_effects(&mut ctx, |e| e.transform.scale = [scale_press, scale_press]);
    let pt_a_press = transform_node_point(&mut ctx, btn, (glyph_a_local, 20.0));
    let pt_b_press = transform_node_point(&mut ctx, btn, (glyph_b_local, 20.0));
    let pressed_distance = pt_b_press.0 - pt_a_press.0;
    let expected_press_distance = original_distance * scale_press;
    assert!(
        (pressed_distance - expected_press_distance).abs() < 1e-5,
        "Pressed distance {} != expected {}",
        pressed_distance,
        expected_press_distance
    );
}

#[test]
fn test_text_glyph_translation_kerning_invariance() {
    let mut ctx = Context::new();
    let card = ctx.create_node();
    card.set_constraints(
        &mut ctx,
        crate::style::Constraints {
            width: crate::style::Size::px(200.0),
            height: crate::style::Size::px(50.0),
            ..Default::default()
        },
    );
    ctx.root_attach(card);

    let glyph_a = 12.3f32;
    let glyph_b = 31.8f32;
    let original_distance = glyph_b - glyph_a;

    let mut prev_a_pos = -1.0f32;

    // Continuous fractional translation steps (simulating a smooth 60fps/120fps transition)
    for step in 0..100 {
        let offset_x = 10.0 + (step as f32) * 0.05;
        card.update_constraints(&mut ctx, |c| {
            c.positioning = crate::style::PositionStrategy::Absolute {
                left: crate::style::Length::Px(offset_x),
                top: crate::style::Length::Px(20.0),
                right: crate::style::Length::Auto,
                bottom: crate::style::Length::Auto,
            };
        });
        ctx.compute_layout(800.0, 600.0);

        let local_a = offset_x + glyph_a;
        let total_quarters_a = (local_a * 4.0).round() as i32;
        let subpx_a = total_quarters_a.rem_euclid(4) as u8;
        let anchor_a = local_a - (subpx_a as f32) * 0.25;

        let local_b = offset_x + glyph_b;
        let total_quarters_b = (local_b * 4.0).round() as i32;
        let subpx_b = total_quarters_b.rem_euclid(4) as u8;
        let anchor_b = local_b - (subpx_b as f32) * 0.25;

        let pt_a = transform_node_point(&mut ctx, card, (anchor_a, 10.0));
        let pt_b = transform_node_point(&mut ctx, card, (anchor_b, 10.0));

        // Continuous subpixel positioning restores the fractional subpx offset:
        let visual_a = pt_a.0 + (subpx_a as f32) * 0.25;
        let visual_b = pt_b.0 + (subpx_b as f32) * 0.25;

        let distance = visual_b - visual_a;
        assert!(
            (distance - original_distance).abs() < 1e-5,
            "Inter-glyph distance {} wobbled at step {} (expected {})",
            distance,
            step,
            original_distance
        );

        if prev_a_pos >= 0.0 {
            assert!(
                visual_a >= prev_a_pos,
                "Backward position snap detected: previous {}, current {}",
                prev_a_pos,
                visual_a
            );
        }
        prev_a_pos = visual_a;
    }
}

#[test]
fn test_gradient_quad_generation() {
    use crate::colors::{Color, LinearGradient, RadialGradient};
    use crate::style::{Size, Style};

    let mut ctx = crate::Context::new();
    let root = ctx.create_node();
    ctx.root_attach(root);

    let linear_node = ctx.create_node();
    let radial_node = ctx.create_node();
    root.append(&mut ctx, linear_node);
    root.append(&mut ctx, radial_node);

    let red = Color::from_rgba8(255, 0, 0, 255);
    let blue = Color::from_rgba8(0, 0, 255, 255);

    Style::new()
        .width(Size::px(100.0))
        .height(Size::px(100.0))
        .bg_gradient(LinearGradient::vertical(red, blue))
        .apply_to_node(&mut ctx, linear_node);

    Style::new()
        .width(Size::px(100.0))
        .height(Size::px(100.0))
        .bg_gradient(RadialGradient::circle(red, blue))
        .apply_to_node(&mut ctx, radial_node);

    ctx.compute_layout(800.0, 600.0);
    ctx.build_render_list(crate::style::Rect {
        x: 0.0,
        y: 0.0,
        w: 800.0,
        h: 600.0,
    });

    let mut quad_instances = Vec::new();
    let mut draw_batches = Vec::new();
    let dummy_text = HashMap::new();
    let dummy_canvas = HashMap::new();
    let dummy_images = HashMap::new();
    let dummy_svgs = HashMap::new();

    prepare_command_slice(
        ctx.render_list().enumerate(),
        800,
        600,
        &dummy_text,
        &dummy_canvas,
        &dummy_images,
        &dummy_svgs,
        &ctx,
        &mut quad_instances,
        &mut draw_batches,
    );

    // Find the quads for linear and radial nodes
    let lin_quad = quad_instances.iter().find(|q| q.gradient_params[0] == 1.0);
    assert!(lin_quad.is_some(), "Linear gradient quad must be generated");
    let lq = lin_quad.unwrap();
    assert_eq!(lq.gradient_params[1], 180.0); // 180 deg (vertical)
    assert_eq!(lq.color, [1.0, 0.0, 0.0, 1.0]); // red
    assert_eq!(lq.gradient_color, [0.0, 0.0, 1.0, 1.0]); // blue
    assert_eq!(lq.gradient_stops[3], 2.0); // 2 stops

    let rad_quad = quad_instances.iter().find(|q| q.gradient_params[0] == 2.0);
    assert!(rad_quad.is_some(), "Radial gradient quad must be generated");
    let rq = rad_quad.unwrap();
    assert_eq!(rq.gradient_params[1], 0.5); // center.x
    assert_eq!(rq.gradient_params[2], 0.5); // center.y
    assert_eq!(rq.gradient_params[3], 0.5); // radius
    assert_eq!(rq.color, [1.0, 0.0, 0.0, 1.0]); // red
    assert_eq!(rq.gradient_color, [0.0, 0.0, 1.0, 1.0]); // blue
    assert_eq!(rq.gradient_stops[3], 2.0); // 2 stops
}

#[test]
fn test_background_clip_quad_generation() {
    use crate::colors::Color;
    use crate::effects::BackgroundClip;
    use crate::style::{Edges, Size, Style};

    let mut ctx = crate::Context::new();
    let root = ctx.create_node();
    ctx.root_attach(root);

    let border_box_node = ctx.create_node();
    let padding_box_node = ctx.create_node();
    let content_box_node = ctx.create_node();
    let text_box_node = ctx.create_node();

    root.append(&mut ctx, border_box_node);
    root.append(&mut ctx, padding_box_node);
    root.append(&mut ctx, content_box_node);
    root.append(&mut ctx, text_box_node);

    Style::new()
        .width(Size::px(100.0))
        .height(Size::px(100.0))
        .padding(Edges::all(8.0))
        .border(2.0, Color::from_rgba8(255, 255, 255, 128))
        .bg_color(Color::from_rgba8(255, 0, 0, 255))
        .bg_clip(BackgroundClip::BorderBox)
        .apply_to_node(&mut ctx, border_box_node);

    Style::new()
        .width(Size::px(100.0))
        .height(Size::px(100.0))
        .padding(Edges::all(8.0))
        .border(2.0, Color::from_rgba8(255, 255, 255, 128))
        .bg_color(Color::from_rgba8(0, 255, 0, 255))
        .bg_clip(BackgroundClip::PaddingBox)
        .apply_to_node(&mut ctx, padding_box_node);

    Style::new()
        .width(Size::px(100.0))
        .height(Size::px(100.0))
        .padding(Edges::symmetric(12.0, 16.0))
        .border(4.0, Color::from_rgba8(255, 255, 255, 128))
        .bg_color(Color::from_rgba8(0, 0, 255, 255))
        .bg_clip(BackgroundClip::ContentBox)
        .apply_to_node(&mut ctx, content_box_node);

    Style::new()
        .width(Size::px(100.0))
        .height(Size::px(100.0))
        .bg_gradient(crate::colors::LinearGradient::horizontal(
            Color::from_rgba8(30, 144, 255, 255),
            Color::from_rgba8(0, 128, 0, 255),
        ))
        .bg_clip(BackgroundClip::Text)
        .apply_to_node(&mut ctx, text_box_node);

    ctx.compute_layout(800.0, 600.0);
    ctx.build_render_list(crate::style::Rect {
        x: 0.0,
        y: 0.0,
        w: 800.0,
        h: 600.0,
    });

    let mut quad_instances = Vec::new();
    let mut draw_batches = Vec::new();
    let dummy_text = HashMap::new();
    let dummy_canvas = HashMap::new();
    let dummy_images = HashMap::new();
    let dummy_svgs = HashMap::new();

    prepare_command_slice(
        ctx.render_list().enumerate(),
        800,
        600,
        &dummy_text,
        &dummy_canvas,
        &dummy_images,
        &dummy_svgs,
        &ctx,
        &mut quad_instances,
        &mut draw_batches,
    );

    let bb_quad = quad_instances
        .iter()
        .find(|q| q.color == [1.0, 0.0, 0.0, 1.0])
        .expect("BorderBox quad");
    assert_eq!(bb_quad.effects[3], 0.0); // 0.0 = BorderBox
    assert_eq!(bb_quad.padding_widths, [8.0, 8.0, 8.0, 8.0]);

    let pb_quad = quad_instances
        .iter()
        .find(|q| q.color == [0.0, 1.0, 0.0, 1.0])
        .expect("PaddingBox quad");
    assert_eq!(pb_quad.effects[3], 1.0); // 1.0 = PaddingBox

    let cb_quad = quad_instances
        .iter()
        .find(|q| q.color == [0.0, 0.0, 1.0, 1.0])
        .expect("ContentBox quad");
    assert_eq!(cb_quad.effects[3], 2.0); // 2.0 = ContentBox
    assert_eq!(cb_quad.padding_widths, [16.0, 12.0, 16.0, 12.0]);

    // Text clip: the gradient is drawn by the text pipeline and the box
    // has no border or shadow, so it emits no quad.
    assert!(!quad_instances.iter().any(|q| q.effects[3] == 3.0));
}
