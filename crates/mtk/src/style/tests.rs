use super::*;

/// The caret follows the text's color unless its own is set, and
/// `merge` copies a set caret color, black included.
#[test]
fn test_caret_color_defaults_to_text_color() {
    let light = TextStyle::new().color(clr!(white));
    assert_eq!(light.caret_color, None);
    assert_eq!(light.resolved_caret_color(), clr!(white));

    let red = light.clone().caret_color(clr!(red));
    assert_eq!(red.resolved_caret_color(), clr!(red));

    let mut merged = red.clone();
    merged.merge(&TextStyle::new().caret_color(clr!(black)));
    assert_eq!(merged.resolved_caret_color(), clr!(black));

    let mut kept = red;
    kept.merge(&TextStyle::new());
    assert_eq!(kept.resolved_caret_color(), clr!(red));
}

#[test]
pub(crate) fn test_row_flex_direction_preserved_when_styled() {
    let style = Style::new();
    assert_eq!(style.base_constraints.flex_direction, FlexDirection::Column);
}

#[test]
fn test_flexbox_new_properties() {
    let style = Style::new()
        .align_self(AlignSelf::End)
        .flex_grow(2.0)
        .flex_shrink(0.5)
        .flex_basis(Size::px(100.0));

    assert_eq!(style.base_constraints.align_self, AlignSelf::End);
    assert_eq!(style.base_constraints.flex_grow, 2.0);
    assert_eq!(style.base_constraints.flex_shrink, 0.5);
    assert_eq!(style.base_constraints.flex_basis, Size::px(100.0));
}

#[test]
fn test_root_node_size_fill() {
    let mut ctx = crate::Context::new();
    let root = ctx.create_node();
    root.update_constraints(&mut ctx, |c| {
        c.width = Size::Fill;
        c.height = Size::Fill;
    });
    ctx.root_attach(root);
    ctx.compute_layout(1024.0, 768.0);

    let bounds = root.get_computed(&ctx).unwrap();
    assert_eq!(bounds.w, 1024.0);
    assert_eq!(bounds.h, 768.0);
}

#[test]
fn test_flex_shrink_distribution() {
    let mut ctx = crate::Context::new();
    let root = ctx.create_node();
    root.update_constraints(&mut ctx, |c| {
        c.width = Size::px(100.0);
        c.height = Size::px(50.0);
        c.flex_direction = FlexDirection::Row;
    });

    let child1 = ctx.create_node();
    child1.update_constraints(&mut ctx, |c| {
        c.width = Size::px(80.0);
        c.height = Size::px(50.0);
        c.flex_shrink = 1.0;
    });

    let child2 = ctx.create_node();
    child2.update_constraints(&mut ctx, |c| {
        c.width = Size::px(40.0);
        c.height = Size::px(50.0);
        c.flex_shrink = 1.0;
    });

    root.append(&mut ctx, child1);
    root.append(&mut ctx, child2);
    ctx.root_attach(root);
    ctx.compute_layout(100.0, 50.0);

    let c1_bounds = child1.get_computed(&ctx).unwrap();
    let c2_bounds = child2.get_computed(&ctx).unwrap();

    // 80 / 120 * 20 = 13.333... -> 80 - 13.333 = 66.666...
    // 40 / 120 * 20 = 6.666... -> 40 - 6.666 = 33.333...
    // Snapped to whole device pixels (scale 1): 67 and 33, edge to edge.
    assert_eq!(c1_bounds.w, 67.0);
    assert_eq!(c2_bounds.x, 67.0);
    assert_eq!(c2_bounds.w, 33.0);

    // Unsnapped, the exact shares.
    ctx.layout.set_pixel_snapping(false);
    ctx.compute_layout(100.0, 50.0);
    let c1_bounds = child1.get_computed(&ctx).unwrap();
    let c2_bounds = child2.get_computed(&ctx).unwrap();
    assert!((c1_bounds.w - 66.666).abs() < 0.1);
    assert!((c2_bounds.w - 33.333).abs() < 0.1);
    assert!(((c1_bounds.w + c2_bounds.w) - 100.0).abs() < 0.1);
}

#[test]
fn test_flex_grow_distribution() {
    let mut ctx = crate::Context::new();
    let root = ctx.create_node();
    root.update_constraints(&mut ctx, |c| {
        c.width = Size::px(200.0);
        c.height = Size::px(50.0);
        c.flex_direction = FlexDirection::Row;
    });

    let child1 = ctx.create_node();
    child1.update_constraints(&mut ctx, |c| {
        c.flex_grow = 1.0;
        c.height = Size::px(50.0);
    });

    let child2 = ctx.create_node();
    child2.update_constraints(&mut ctx, |c| {
        c.flex_grow = 3.0;
        c.height = Size::px(50.0);
    });

    root.append(&mut ctx, child1);
    root.append(&mut ctx, child2);
    ctx.root_attach(root);
    ctx.compute_layout(200.0, 50.0);

    let c1_bounds = child1.get_computed(&ctx).unwrap();
    let c2_bounds = child2.get_computed(&ctx).unwrap();

    assert_eq!(c1_bounds.w, 50.0);
    assert_eq!(c2_bounds.w, 150.0);
}

#[test]
fn test_flex_wrap_layout() {
    let mut ctx = crate::Context::new();
    let root = ctx.create_node();
    root.update_constraints(&mut ctx, |c| {
        c.width = Size::px(120.0);
        c.height = Size::Fit;
        c.flex_direction = FlexDirection::Row;
        c.flex_wrap = FlexWrap::Wrap;
        c.set_gap(10.0);
    });

    let child1 = ctx.create_node();
    child1.update_constraints(&mut ctx, |c| {
        c.width = Size::px(50.0);
        c.height = Size::px(30.0);
    });

    let child2 = ctx.create_node();
    child2.update_constraints(&mut ctx, |c| {
        c.width = Size::px(50.0);
        c.height = Size::px(30.0);
    });

    let child3 = ctx.create_node();
    child3.update_constraints(&mut ctx, |c| {
        c.width = Size::px(50.0);
        c.height = Size::px(30.0);
    });

    root.append(&mut ctx, child1);
    root.append(&mut ctx, child2);
    root.append(&mut ctx, child3);
    ctx.root_attach(root);
    ctx.compute_layout(120.0, 100.0);

    let c1_bounds = child1.get_computed(&ctx).unwrap();
    let c2_bounds = child2.get_computed(&ctx).unwrap();
    let c3_bounds = child3.get_computed(&ctx).unwrap();
    let root_bounds = root.get_computed(&ctx).unwrap();

    assert_eq!(c1_bounds.x, 0.0);
    assert_eq!(c1_bounds.y, 0.0);

    assert_eq!(c2_bounds.x, 60.0);
    assert_eq!(c2_bounds.y, 0.0);

    assert_eq!(c3_bounds.x, 0.0);
    assert_eq!(c3_bounds.y, 40.0);

    assert_eq!(root_bounds.h, 70.0);
}

#[test]
fn test_flex_basis_with_grow() {
    let mut ctx = crate::Context::new();
    let root = ctx.create_node();
    root.update_constraints(&mut ctx, |c| {
        c.width = Size::px(200.0);
        c.height = Size::px(50.0);
        c.flex_direction = FlexDirection::Row;
    });

    let child1 = ctx.create_node();
    child1.update_constraints(&mut ctx, |c| {
        c.flex_basis = Size::px(40.0);
        c.flex_grow = 1.0;
        c.height = Size::px(50.0);
    });

    let child2 = ctx.create_node();
    child2.update_constraints(&mut ctx, |c| {
        c.flex_basis = Size::px(60.0);
        c.flex_grow = 1.0;
        c.height = Size::px(50.0);
    });

    root.append(&mut ctx, child1);
    root.append(&mut ctx, child2);
    ctx.root_attach(root);
    ctx.compute_layout(200.0, 50.0);

    // Total basis = 40 + 60 = 100. Free space = 200 - 100 = 100.
    // Child 1 = 40 + (1/2)*100 = 90.
    // Child 2 = 60 + (1/2)*100 = 110.
    let c1_bounds = child1.get_computed(&ctx).unwrap();
    let c2_bounds = child2.get_computed(&ctx).unwrap();

    assert_eq!(c1_bounds.w, 90.0);
    assert_eq!(c2_bounds.w, 110.0);
}

#[test]
fn test_pre_distribution_cross_axis_stretch() {
    let mut ctx = crate::Context::new();
    let root = ctx.create_node();
    root.update_constraints(&mut ctx, |c| {
        c.width = Size::px(300.0);
        c.height = Size::px(400.0);
        c.flex_direction = FlexDirection::Column;
        c.align_items = AlignItems::Stretch;
    });

    let card = ctx.create_node();
    card.update_constraints(&mut ctx, |c| {
        c.height = Size::px(80.0);
        c.flex_direction = FlexDirection::Row;
    });

    let card_inner_fill = ctx.create_node();
    card_inner_fill.update_constraints(&mut ctx, |c| {
        c.width = Size::percent(1.0);
        c.height = Size::px(30.0);
    });

    card.append(&mut ctx, card_inner_fill);
    root.append(&mut ctx, card);
    ctx.root_attach(root);
    ctx.compute_layout(300.0, 400.0);

    // Card is stretched by root column to 300px width.
    // Inner fill child resolves its 100% width against card's 300px width!
    let card_bounds = card.get_computed(&ctx).unwrap();
    let inner_bounds = card_inner_fill.get_computed(&ctx).unwrap();

    assert_eq!(card_bounds.w, 300.0);
    assert_eq!(inner_bounds.w, 300.0);
}

#[test]
fn test_incremental_dirty_layout_speed() {
    let mut ctx = crate::Context::new();
    let root = ctx.create_node();
    root.update_constraints(&mut ctx, |c| {
        c.width = Size::px(1000.0);
        c.height = Size::px(1000.0);
        c.flex_direction = FlexDirection::Column;
    });

    let mut leaf_nodes = Vec::new();
    for _ in 0..10 {
        let row = ctx.create_node();
        row.update_constraints(&mut ctx, |c| {
            c.width = Size::percent(1.0);
            c.height = Size::px(50.0);
            c.flex_direction = FlexDirection::Row;
        });
        for _ in 0..10 {
            let leaf = ctx.create_node();
            leaf.update_constraints(&mut ctx, |c| {
                c.width = Size::px(50.0);
                c.height = Size::px(50.0);
            });
            row.append(&mut ctx, leaf);
            leaf_nodes.push(leaf);
        }
        root.append(&mut ctx, row);
    }

    ctx.root_attach(root);
    ctx.compute_layout(1000.0, 1000.0);

    // Initial layout complete. Now modify only one single leaf
    let target_leaf = leaf_nodes[42];
    target_leaf.update_constraints(&mut ctx, |c| {
        c.width = Size::px(80.0);
    });

    // Incremental re-layout
    ctx.compute_layout(1000.0, 1000.0);

    let target_bounds = target_leaf.get_computed(&ctx).unwrap();
    assert_eq!(target_bounds.w, 80.0);

    // Untouched leaf retains its computed size
    let untouched_leaf = leaf_nodes[0];
    let untouched_bounds = untouched_leaf.get_computed(&ctx).unwrap();
    assert_eq!(untouched_bounds.w, 50.0);
}

#[test]
fn test_aspect_ratio_resolution_modes() {
    let mut ctx = crate::Context::new();

    // 1. Fixed width + Fit height + Aspect Ratio 2.0
    let node1 = ctx.create_node();
    node1.update_constraints(&mut ctx, |c| {
        c.width = Size::px(100.0);
        c.height = Size::Fit;
        c.aspect_ratio = 2.0;
    });
    ctx.root_attach(node1);
    ctx.compute_layout(500.0, 500.0);
    let b1 = node1.get_computed(&ctx).unwrap();
    assert_eq!(b1.w, 100.0);
    assert_eq!(b1.h, 50.0);

    // 2. Fixed height + Fit width + Aspect Ratio 2.0
    let node2 = ctx.create_node();
    node2.update_constraints(&mut ctx, |c| {
        c.width = Size::Fit;
        c.height = Size::px(50.0);
        c.aspect_ratio = 2.0;
    });
    ctx.root_attach(node2);
    ctx.compute_layout(500.0, 500.0);
    let b2 = node2.get_computed(&ctx).unwrap();
    assert_eq!(b2.w, 100.0);
    assert_eq!(b2.h, 50.0);

    // 3. Child with height: Fill + width: Fit in a Row (Cross-axis stretch)
    let row = ctx.create_node();
    row.update_constraints(&mut ctx, |c| {
        c.width = Size::px(400.0);
        c.height = Size::px(40.0);
        c.flex_direction = FlexDirection::Row;
    });
    let child_fill_h = ctx.create_node();
    child_fill_h.update_constraints(&mut ctx, |c| {
        c.height = Size::Fill;
        c.width = Size::Fit;
        c.aspect_ratio = 1.5; // w = h * 1.5 = 40 * 1.5 = 60
    });
    row.append(&mut ctx, child_fill_h);
    ctx.root_attach(row);
    ctx.compute_layout(400.0, 400.0);
    let b3 = child_fill_h.get_computed(&ctx).unwrap();
    assert_eq!(b3.h, 40.0);
    assert_eq!(b3.w, 60.0);

    // 4. Child with width: Fill + height: Fit in a Column
    let col = ctx.create_node();
    col.update_constraints(&mut ctx, |c| {
        c.width = Size::px(300.0);
        c.height = Size::px(500.0);
        c.flex_direction = FlexDirection::Column;
    });
    let child_fill_w = ctx.create_node();
    child_fill_w.update_constraints(&mut ctx, |c| {
        c.width = Size::Fill;
        c.height = Size::Fit;
        c.aspect_ratio = 1.5; // h = w / 1.5 = 300 / 1.5 = 200
    });
    col.append(&mut ctx, child_fill_w);
    ctx.root_attach(col);
    ctx.compute_layout(300.0, 500.0);
    let b4 = child_fill_w.get_computed(&ctx).unwrap();
    assert_eq!(b4.w, 300.0);
    assert_eq!(b4.h, 200.0);
}

#[test]
fn test_scroll_clamping_on_content_shrink() {
    let mut ctx = crate::Context::new();

    let container = ctx.create_node();
    container.update_constraints(&mut ctx, |c| {
        c.width = Size::px(200.0);
        c.height = Size::px(200.0);
        c.overflow = Overflow::Scroll;
        c.flex_direction = FlexDirection::Column;
    });

    let child = ctx.create_node();
    child.update_constraints(&mut ctx, |c| {
        c.width = Size::px(200.0);
        c.height = Size::px(600.0);
    });
    container.append(&mut ctx, child);
    ctx.root_attach(container);

    // Scroll to 300px (max scroll is 400px)
    container.update_constraints(&mut ctx, |c| {
        c.scroll.y = 300.0;
    });

    ctx.compute_layout(400.0, 400.0);
    let cons = container.get_constraints(&ctx).unwrap();
    assert_eq!(cons.scroll.y, 300.0);

    // Shrink child to 100px (now fits in 200px container, max scroll is 0.0)
    child.update_constraints(&mut ctx, |c| {
        c.height = Size::px(100.0);
    });

    ctx.compute_layout(400.0, 400.0);
    let cons = container.get_constraints(&ctx).unwrap();
    assert_eq!(cons.scroll.y, 0.0);

    let child_comp = child.get_computed(&ctx).unwrap();
    let container_comp = container.get_computed(&ctx).unwrap();
    assert_eq!(child_comp.y, container_comp.y);
}

#[test]
fn test_flex_fill_hover_incremental_layout() {
    let mut ctx = crate::Context::new();

    let root = ctx.create_node();
    root.update_constraints(&mut ctx, |c| {
        c.width = Size::px(400.0);
        c.height = Size::px(400.0);
        c.flex_direction = FlexDirection::Column;
    });

    let row = ctx.create_node();
    row.update_constraints(&mut ctx, |c| {
        c.width = Size::percent(1.0);
        c.height = Size::Fill;
        c.set_gap(10.0);
        c.flex_direction = FlexDirection::Row;
    });
    root.append(&mut ctx, row);

    let mut buttons = Vec::new();
    for _ in 0..4 {
        let btn = ctx.create_node();
        btn.update_constraints(&mut ctx, |c| {
            c.width = Size::Fill;
            c.height = Size::Fill;
        });
        row.append(&mut ctx, btn);
        buttons.push(btn);
    }

    ctx.root_attach(root);
    // Exact flex geometry: no snapping to device pixels.
    ctx.layout.set_pixel_snapping(false);
    ctx.compute_layout(400.0, 400.0);

    // Expected button width: (400 - 3 * 10) / 4 = 370 / 4 = 92.5
    for &btn in &buttons {
        let comp = btn.get_computed(&ctx).unwrap();
        assert!((comp.w - 92.5).abs() < 1e-3, "Initial width was {}", comp.w);
    }

    // Simulate hover on button 0 by setting it dirty
    buttons[0].set_dirty(&mut ctx);
    ctx.compute_layout(400.0, 400.0);

    // Verify that incremental layout maintains exact geometries for all buttons
    for &btn in &buttons {
        let comp = btn.get_computed(&ctx).unwrap();
        assert!(
            (comp.w - 92.5).abs() < 1e-3,
            "Button {:?} width corrupted after hover on button 0: {}",
            btn,
            comp.w
        );
    }

    // Simulate hover on button 2
    buttons[2].set_dirty(&mut ctx);
    ctx.compute_layout(400.0, 400.0);

    for &btn in &buttons {
        let comp = btn.get_computed(&ctx).unwrap();
        assert!(
            (comp.w - 92.5).abs() < 1e-3,
            "Button {:?} width corrupted after hover on button 2: {}",
            btn,
            comp.w
        );
    }
}

#[test]
fn test_scroll_offset_percentage_initial_position() {
    let mut ctx = crate::Context::new();

    let root = ctx.create_node();
    root.update_constraints(&mut ctx, |c| {
        c.width = Size::px(200.0);
        c.height = Size::px(200.0);
        c.overflow = Overflow::Scroll;
        c.scroll.y = -1.0001;
    });

    let child = ctx.create_node();
    child.update_constraints(&mut ctx, |c| {
        c.width = Size::px(200.0);
        c.height = Size::px(1000.0);
    });

    let grandchild = ctx.create_node();
    grandchild.update_constraints(&mut ctx, |c| {
        c.width = Size::px(200.0);
        c.height = Size::px(50.0);
    });

    child.append(&mut ctx, grandchild);
    root.append(&mut ctx, child);
    ctx.root_attach(root);

    ctx.compute_layout(200.0, 200.0);

    let root_cons = root.get_constraints(&ctx).unwrap();
    let child_comp = child.get_computed(&ctx).unwrap();
    let grandchild_comp = grandchild.get_computed(&ctx).unwrap();

    assert!(
        (root_cons.scroll.y - 800.0).abs() < 1e-3,
        "scroll.y was {}",
        root_cons.scroll.y
    );
    assert!(
        (child_comp.y - (-800.0)).abs() < 1e-3,
        "child.y was {}",
        child_comp.y
    );
    assert!(
        (grandchild_comp.y - (-800.0)).abs() < 1e-3,
        "grandchild.y was {}",
        grandchild_comp.y
    );
}

#[test]
fn test_scroll_offset_percentage_horizontal_and_partial() {
    let mut ctx = crate::Context::new();

    let root = ctx.create_node();
    root.update_constraints(&mut ctx, |c| {
        c.width = Size::px(200.0);
        c.height = Size::px(200.0);
        c.overflow = Overflow::Scroll;
        c.scroll.y = -0.5001;
        c.scroll.x = -1.0001;
    });

    let child = ctx.create_node();
    child.update_constraints(&mut ctx, |c| {
        c.width = Size::px(600.0);
        c.height = Size::px(1000.0);
    });

    root.append(&mut ctx, child);
    ctx.root_attach(root);

    ctx.compute_layout(200.0, 200.0);

    let root_cons = root.get_constraints(&ctx).unwrap();
    let child_comp = child.get_computed(&ctx).unwrap();

    assert!(
        (root_cons.scroll.y - 400.0).abs() < 1e-3,
        "scroll.y was {}",
        root_cons.scroll.y
    );
    assert!(
        (child_comp.y - (-400.0)).abs() < 1e-3,
        "child.y was {}",
        child_comp.y
    );

    assert!(
        (root_cons.scroll.x - 400.0).abs() < 1e-3,
        "scroll.x was {}",
        root_cons.scroll.x
    );
    assert!(
        (child_comp.x - (-400.0)).abs() < 1e-3,
        "child.x was {}",
        child_comp.x
    );
}

#[test]
fn test_style_box_shadows() {
    let s1 = BoxShadow::sm();
    let s2 = BoxShadow::md();
    let style = Style::new()
        .box_shadow(s1.clone())
        .add_box_shadow(s2.clone());

    assert_eq!(style.base_effects.box_shadow, s1);
    assert_eq!(style.base_effects.additional_shadows, vec![s2.clone()]);

    let s3 = BoxShadow::lg();
    let style2 = Style::new().box_shadows([s1.clone(), s2.clone(), s3.clone()]);
    assert_eq!(style2.base_effects.box_shadow, s1);
    assert_eq!(style2.base_effects.additional_shadows, vec![s2, s3]);
}

#[test]
fn test_style_flags_and_explicit_sentinel_overrides() {
    // Transparent color override (previously broken by magic sentinel comparisons)
    let base = Style::new().bg_color(Color::from_rgba8(255, 0, 0, 255));
    let override_style = Style::new().bg_color(Color::transparent);
    let merged = base.merge(override_style);
    assert_eq!(
        merged.base_effects.background,
        Background::Color(Color::transparent)
    );

    // Explicit font size 16.0 override (previously ignored because 16.0 was default)
    let base = Style::new().font_size(24.0);
    let override_style = Style::new().font_size(16.0);
    let merged = base.merge(override_style);
    assert_eq!(merged.base_text_style.font_size, Length::Px(16.0));

    // Explicit padding 0.0 override (previously ignored if checking default edges)
    let base = Style::new().padding(Edges::all(20.0));
    let override_style = Style::new().padding(Edges::all(0.0));
    let merged = base.merge(override_style);
    assert_eq!(
        merged.base_constraints.padding,
        crate::style::LengthEdges::all(0.0)
    );
}

#[test]
fn test_style_interaction_consolidation() {
    let style = Style::new()
        .bg_color(Color::from_rgba8(10, 20, 30, 255))
        .on_hover(|s| s.bg_color(Color::from_rgba8(40, 50, 60, 255)))
        .on_active(|s| s.scale(0.95))
        .on_focus(|s| s.border(2.0, Color::from_rgba8(0, 100, 200, 255)))
        .on_disabled(|s| s.opacity(0.5));

    assert!(style.interaction.is_some());
    assert_eq!(
        style.hover().unwrap().base_effects.background,
        Background::Color(Color::from_rgba8(40, 50, 60, 255))
    );
    assert_eq!(
        style.active().unwrap().base_effects.transform.scale[0],
        0.95
    );
    assert_eq!(
        style.focus().unwrap().base_constraints.border,
        crate::style::LengthEdges::all(2.0)
    );
    assert_eq!(style.disabled().unwrap().base_effects.opacity, 0.5);

    // Unconfigured style has None for interaction -> zero heap allocation
    let plain_style = Style::new().padding(Edges::all(10.0));
    assert!(plain_style.interaction.is_none());
    assert!(plain_style.hover().is_none());
}

#[test]
fn test_style_memory_footprint() {
    use std::mem::size_of;
    // ScrollbarStyle is now boxed, saving 56 bytes
    assert_eq!(size_of::<Option<Box<ScrollbarStyle>>>(), 8);
    // Interaction is now consolidated into a single Option<Box>, saving 24 bytes on stack
    assert_eq!(size_of::<Option<Box<InteractiveStyles>>>(), 8);
    // Flags is a compact 8-byte bitmask
    assert_eq!(size_of::<StyleFlags>(), 8);
    println!("Style size: {} bytes", size_of::<Style>());
}

#[test]
fn test_grid_template_merge_keeps_unset_parts() {
    let base = Style::new()
        .grid_columns(vec![GridTrack::Fr(1.0), GridTrack::Fr(2.0)])
        .grid_rows(vec![GridTrack::Fixed(30.0)]);
    let hover = Style::new().grid_auto_rows(GridTrack::Fixed(40.0));

    let merged = base.merge(hover);
    let gt = merged.grid_template.as_deref().unwrap();
    assert_eq!(gt.columns, vec![GridTrack::Fr(1.0), GridTrack::Fr(2.0)]);
    assert_eq!(gt.rows, vec![GridTrack::Fixed(30.0)]);
    assert_eq!(gt.auto_rows, GridTrack::Fixed(40.0));
    assert_eq!(gt.auto_columns, GridTrack::Auto);
    assert_eq!(merged.base_constraints.layout_mode, LayoutMode::Grid);
}

#[test]
fn test_grid_template_merge_overrides_set_parts() {
    let base = Style::new().grid_columns(vec![GridTrack::Fr(1.0)]);
    let other = Style::new().grid_columns(vec![GridTrack::Fixed(10.0), GridTrack::Auto]);
    let merged = base.merge(other);
    assert_eq!(
        merged.grid_template.as_deref().unwrap().columns,
        vec![GridTrack::Fixed(10.0), GridTrack::Auto]
    );
}

#[test]
fn test_grid_props_can_be_reset_to_default_by_merge() {
    let base = Style::new()
        .grid()
        .grid_auto_flow(GridAutoFlow::Column)
        .grid_column(GridPlacement::at_span(1, 2))
        .grid_row(GridPlacement::at(3))
        .justify_items(AlignItems::Center)
        .justify_self(AlignSelf::End);
    let reset = Style::new()
        .layout_mode(LayoutMode::Flex)
        .grid_auto_flow(GridAutoFlow::Row)
        .grid_column(GridPlacement::auto())
        .grid_row(GridPlacement::auto())
        .justify_items(AlignItems::Start)
        .justify_self(AlignSelf::Auto);

    let c = base.merge(reset).base_constraints;
    assert_eq!(c.layout_mode, LayoutMode::Flex);
    assert_eq!(c.grid_auto_flow, GridAutoFlow::Row);
    assert_eq!(c.grid_column, GridPlacement::auto());
    assert_eq!(c.grid_row, GridPlacement::auto());
    assert_eq!(c.justify_items, AlignItems::Start);
    assert_eq!(c.justify_self, AlignSelf::Auto);
}

#[test]
fn test_apply_to_node_syncs_and_clears_grid_template() {
    let mut ctx = crate::Context::new();
    let node = ctx.create_node();

    let grid_style = Style::new().grid_columns(vec![GridTrack::Fr(1.0), GridTrack::Fr(1.0)]);
    grid_style.apply_to_node(&mut ctx, node);
    assert_eq!(
        ctx.layout.get_grid(node.0).map(|g| g.columns.len()),
        Some(2)
    );

    // Re-applying an identical template must not dirty the node.
    ctx.layout.root_attach(node.0);
    ctx.layout
        .compute_layout(100.0, 100.0, |_, _, _, _, _| Default::default());
    assert!(!ctx.layout.is_dirty(node.0));
    grid_style.apply_to_node(&mut ctx, node);
    assert!(!ctx.layout.is_dirty(node.0));

    Style::new().apply_to_node(&mut ctx, node);
    assert!(ctx.layout.get_grid(node.0).is_none());
}

#[test]
fn test_scrollbar_visibility_can_be_restored_by_merge() {
    let hidden = Style::new().no_scrollbar();
    assert!(!hidden.base_constraints.scrollbar_visible);

    let shown = hidden
        .clone()
        .merge(Style::new().scrollbar_visibility(ScrollbarVisibility::Auto));
    assert!(shown.base_constraints.scrollbar_visible);

    // A cosmetic scrollbar change must not re-show a hidden scrollbar.
    let still_hidden = hidden.merge(Style::new().scrollbar_width(4.0));
    assert!(!still_hidden.base_constraints.scrollbar_visible);
}

/// Viewport, `rem` and calc lengths reach layout through `Style`, and
/// `rem` follows the context's root font size.
#[test]
fn test_css_units_through_style() {
    let mut ctx = crate::Context::new();
    let root = ctx.create_node();
    Style::new()
        .width(Size::Fill)
        .height(Size::Fill)
        .apply_to_node(&mut ctx, root);
    let child = ctx.create_node();
    Style::new()
        .width(Length::Percent(1.0) - Length::Px(40.0))
        .height(Size::rem(2.0))
        .padding(LengthEdges::all(Length::Vmin(0.01)))
        .apply_to_node(&mut ctx, child);
    root.append(&mut ctx, child);
    ctx.root_attach(root);
    ctx.compute_layout(800.0, 600.0);

    let c = child.get_computed(&ctx).unwrap();
    assert_eq!((c.w, c.h), (760.0, 32.0));
    assert_eq!(c.padding.left, 6.0);

    ctx.set_root_font_size(20.0);
    ctx.compute_layout(800.0, 600.0);
    assert_eq!(child.get_computed(&ctx).unwrap().h, 40.0);
    assert_eq!(ctx.units().root_font_size, 20.0);
}

/// Lengths in different units animate through a calc, and land on the
/// end value exactly.
#[test]
fn test_length_animates_across_units() {
    use crate::animation::Animatable;
    let units = crate::style::UnitContext::default();
    let (start, end) = (Length::Px(100.0), Length::Percent(0.5));
    let mid = Length::interpolate(&start, &end, 0.5);
    assert!(mid.calc().is_some());
    // Half of 100 px plus half of 50% of 400 px.
    assert_eq!(mid.resolve(400.0, &units), 150.0);
    assert!(!mid.is_finished(&end));
    assert_eq!(Length::interpolate(&start, &end, 1.0), end);
    // The same unit stays plain.
    assert_eq!(
        Length::interpolate(&Length::Rem(1.0), &Length::Rem(2.0), 0.5),
        Length::Rem(1.5)
    );
}

#[test]
fn test_margin_builders_and_merge() {
    let base = Style::new()
        .margin(Edges::all(4.0))
        .padding(LengthEdges::all(Length::Percent(0.1)));
    let pushed = Style::new().margin_left(Length::Auto);
    let merged = base.clone().merge(pushed);
    assert_eq!(merged.base_constraints.margin.left, Length::Auto);
    // The other sides come from the overriding style's margin, set as a whole.
    assert_eq!(merged.base_constraints.margin.top, Length::ZERO);
    assert_eq!(
        merged.base_constraints.padding,
        LengthEdges::all(Length::Percent(0.1))
    );

    // A style that sets no margin keeps the one it is merged into.
    let kept = base.clone().merge(Style::new().gap(2.0));
    assert_eq!(kept.base_constraints.margin, LengthEdges::all(4.0));
    assert_eq!(kept.base_constraints.row_gap, Length::Px(2.0));
}

#[test]
fn test_transform_parts_layer_like_css_properties() {
    // A hover scale on top of a base rotation keeps the rotation.
    let style = Style::new()
        .rotate_deg(15.0)
        .translate(4.0, 0.0)
        .on_hover(|s| s.scale(1.1));
    // The hover style holds only its own parts; it is merged onto the
    // base when the pointer is over the element.
    let hovered = style.clone().merge(style.hover().unwrap().clone());
    let t = hovered.base_effects.transform;
    assert_eq!(t.rotate, 15.0);
    assert_eq!(t.translate, [Length::Px(4.0), Length::ZERO]);
    assert_eq!(t.scale, [1.1, 1.1]);

    // Style mixins merge the same way.
    let merged = Style::new()
        .rotate_deg(30.0)
        .merge(Style::new().scale_xy(-1.0, 1.0));
    assert_eq!(merged.base_effects.transform.rotate, 30.0);
    assert_eq!(merged.base_effects.transform.scale, [-1.0, 1.0]);
}

#[test]
fn test_styled_transform_reaches_the_layout_engine() {
    let mut ctx = crate::Context::new();
    let node = ctx.create_node();
    Style::new()
        .width(Size::px(100.0))
        .height(Size::px(40.0))
        .rotate_deg(90.0)
        .transform_origin(0.0, 0.0)
        .apply_to_node(&mut ctx, node);
    ctx.root_attach(node);
    ctx.compute_layout(400.0, 400.0);
    ctx.build_render_list(Rect::new(0.0, 0.0, 400.0, 400.0));

    // A quarter turn about the top-left corner maps (1, 0) to (0, 1).
    let world = ctx.layout.world_transform(node.0);
    let (x, y) = world.apply(1.0, 0.0);
    assert!(x.abs() < 1e-5 && (y - 1.0).abs() < 1e-5, "{world:?}");

    // Back to no transform: the engine forgets it.
    Style::new()
        .width(Size::px(100.0))
        .height(Size::px(40.0))
        .apply_to_node(&mut ctx, node);
    ctx.build_render_list(Rect::new(0.0, 0.0, 400.0, 400.0));
    assert!(ctx.layout.world_transform(node.0).is_identity());
}

/// Font sizes are lengths: `rem`, viewport units and calcs resolve
/// against the layout's units, and text in viewport units is measured
/// again when the window resizes.
#[test]
fn test_font_size_follows_the_units() {
    let units = UnitContext {
        viewport_width: 1000.0,
        viewport_height: 500.0,
        root_font_size: 10.0,
    };
    let fluid =
        TextStyle::new().font_size(Length::Vw(0.02).clamp(Length::Rem(1.0), Length::Px(32.0)));
    assert_eq!(fluid.font_px(&units), 20.0);
    let narrow = UnitContext {
        viewport_width: 300.0,
        ..units
    };
    assert_eq!(fluid.font_px(&narrow), 10.0);
    // A percentage is one of the root font size.
    assert_eq!(
        TextStyle::new()
            .font_size(Length::Percent(1.5))
            .font_px(&units),
        15.0
    );
    assert_eq!(
        TextStyle::new().font_size(Length::Px(-3.0)).font_px(&units),
        0.0
    );

    // Through layout: a line as tall as its font size.
    let mut ctx = crate::Context::new();
    ctx.set_text_sizing_func(|ctx, _node, _text, userdata, _w, _h| {
        let style = userdata
            .and_then(|u| u.downcast_ref::<TextStyle>())
            .cloned()
            .unwrap_or_default();
        let px = style.font_px(&ctx.units());
        crate::text::TextComputedOutput {
            computed_width: px * 4.0,
            computed_height: px,
            baseline_offset: px,
        }
    });
    let root = ctx.create_node();
    let label = ctx.create_node();
    label.set_text_with_userdata(
        &mut ctx,
        "text",
        TextStyle::new().font_size(Length::Vw(0.02)),
    );
    root.append(&mut ctx, label);
    ctx.root_attach(root);

    ctx.compute_layout(1000.0, 500.0);
    assert_eq!(label.get_computed(&ctx).unwrap().h, 20.0);
    // Resized: the cached measurement is for the old viewport.
    ctx.compute_layout(500.0, 500.0);
    assert_eq!(label.get_computed(&ctx).unwrap().h, 10.0);
    assert_eq!(ctx.text_context.lock().unwrap().units.viewport_width, 500.0);
}
