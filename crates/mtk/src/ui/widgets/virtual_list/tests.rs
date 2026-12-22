use super::*;
use crate::ui::style::ViewStyleExt;
use crate::ui::widgets::text;

#[test]
fn test_virtual_list_lifecycle_and_virtualization() {
    let mut ctx = Context::new();
    let items: Vec<String> = (0..10_000).map(|i| format!("Row {i}")).collect();

    let widget = virtual_list(items, 30.0, |_idx, item| {
        text::<_, ()>(item.clone()).style(Style::new().height(Size::px(30.0)))
    });

    let mut element = View::<()>::build(&widget, &mut ctx);

    assert!(element.visible_elements.len() < 50);
    assert!(!element.visible_elements.is_empty());

    // Simulate scrolling down by 3,000 pixels (to item #100)
    element.container_node.update_constraints(&mut ctx, |c| {
        c.scroll.y = 3000.0;
    });

    View::<()>::rebuild(&widget, &widget, &mut ctx, &mut element);

    let (start, end) = element.rendered_range;
    assert!((90..=100).contains(&start));
    assert!(end > start && end <= 140);
    assert!(element.visible_elements.len() < 50);

    // Verify sequential scrolling and reverse scrolling
    for scroll in [500.0, 12000.0, 200.0, 8000.0, 0.0, 50000.0] {
        element.container_node.update_constraints(&mut ctx, |c| {
            c.scroll.y = scroll;
        });
        View::<()>::rebuild(&widget, &widget, &mut ctx, &mut element);
    }

    View::<()>::teardown(&widget, &mut ctx, &mut element);
}

#[test]
fn test_virtual_list_1m_layout_and_render_list() {
    let mut ctx = Context::new();
    let header =
        crate::ui::widgets::text::<&str, ()>("Header").style(Style::new().height(Size::px(50.0)));
    let vlist = virtual_list_count(1_000_000, 36.0, |idx| {
        crate::ui::widgets::text::<String, ()>(format!("Row {idx}"))
            .style(Style::new().height(Size::px(36.0)))
    })
    .style(
        Style::new()
            .width(Size::percent(1.0))
            .flex_grow(1.0)
            .flex_shrink(1.0)
            .min_height(0.0),
    );

    let root_view = crate::ui::widgets::column((header, vlist)).style(
        Style::new()
            .width(Size::percent(1.0))
            .height(Size::percent(1.0)),
    );

    let mut element = View::<()>::build(&root_view, &mut ctx);
    let root_node = View::<()>::get_node(&root_view, &element);
    ctx.root_attach(root_node);

    let t0 = std::time::Instant::now();
    ctx.compute_layout(800.0, 600.0);
    println!("compute_layout took: {:?}", t0.elapsed());

    let t1 = std::time::Instant::now();
    ctx.build_render_list(crate::style::Rect {
        x: 0.0,
        y: 0.0,
        w: 800.0,
        h: 600.0,
    });
    println!("build_render_list took: {:?}", t1.elapsed());

    // Check computed dimensions
    let comp = root_node.get_computed(&ctx).unwrap();
    assert_eq!(comp.w, 800.0);
    assert_eq!(comp.h, 600.0);

    let container_comp = element.0.1.1.container_node.get_computed(&ctx).unwrap();
    assert_eq!(container_comp.h, 550.0);
    assert_eq!(container_comp.content_h, 36_000_000.0);

    for _ in 0..5 {
        root_view.handle_event(&mut element, &(), Event::Tick { dt: 0.016 }, &mut ctx);
    }

    let (start, end) = element.0.1.1.rendered_range;
    assert_eq!(start, 0);
    assert!(end <= 30);
    assert!(element.0.1.1.visible_elements.len() <= 30);

    View::<()>::teardown(&root_view, &mut ctx, &mut element);
}

#[test]
fn test_virtual_list_start_offset_pixel_and_index() {
    let mut ctx = Context::new();
    let items: Vec<String> = (0..1000).map(|i| format!("Row {i}")).collect();

    // 1. start_offset_index(50) with item_height = 30.0 -> pixel offset 1500.0
    let widget = virtual_list(items.clone(), 30.0, |_idx, item| {
        text::<_, ()>(item.clone()).style(Style::new().height(Size::px(30.0)))
    })
    .start_offset_index(50);

    let mut element = View::<()>::build(&widget, &mut ctx);

    let constraints = element.container_node.get_constraints(&ctx).unwrap();
    assert_eq!(constraints.scroll.y, 1500.0);

    let (start, end) = element.rendered_range;
    assert!((46..=50).contains(&start));
    assert!(end > 50);

    View::<()>::teardown(&widget, &mut ctx, &mut element);
}

#[test]
fn test_virtual_list_start_offset_percent() {
    let mut ctx = Context::new();
    let items: Vec<String> = (0..1000).map(|i| format!("Row {i}")).collect();

    // 50% scroll offset on 1000 items (total height 30,000px)
    let widget = virtual_list(items, 30.0, |_idx, item| {
        text::<_, ()>(item.clone()).style(Style::new().height(Size::px(30.0)))
    })
    .scroll_offset(ScrollOffset::percent(0.5));

    let mut element = View::<()>::build(&widget, &mut ctx);

    // Pre-layout sync encodes negative percentage offset and translates to around 50%
    let (start, end) = element.rendered_range;
    assert!((450..=500).contains(&start), "start={start}");
    assert!(end > start);

    View::<()>::teardown(&widget, &mut ctx, &mut element);
}

#[test]
fn test_virtual_list_rebuild_offset_change() {
    let mut ctx = Context::new();
    fn render_row(idx: usize) -> crate::ui::widgets::Text<()> {
        text::<String, ()>(format!("Row {idx}"))
    }

    let widget_v1 = virtual_list_count(1000, 30.0, render_row).scroll_to_index(10);

    let mut element = View::<()>::build(&widget_v1, &mut ctx);
    let (start1, _) = element.rendered_range;
    assert!(start1 <= 10);

    // Simulate manual user scrolling to item 30
    element.container_node.update_constraints(&mut ctx, |c| {
        c.scroll.y = 900.0;
    });

    // Rebuilding with SAME offset preserves user's manual scroll
    let widget_v1_same = virtual_list_count(1000, 30.0, render_row).scroll_to_index(10);

    View::<()>::rebuild(&widget_v1_same, &widget_v1, &mut ctx, &mut element);
    let cons = element.container_node.get_constraints(&ctx).unwrap();
    assert_eq!(cons.scroll.y, 900.0);

    // Rebuilding with DIFFERENT offset triggers programmatic jump
    let widget_v2 = virtual_list_count(1000, 30.0, render_row).scroll_to_index(100);

    View::<()>::rebuild(&widget_v2, &widget_v1_same, &mut ctx, &mut element);
    let cons2 = element.container_node.get_constraints(&ctx).unwrap();
    assert_eq!(cons2.scroll.y, 3000.0);

    let (start2, end2) = element.rendered_range;
    assert!((96..=100).contains(&start2));
    assert!(end2 > 100);

    View::<()>::teardown(&widget_v2, &mut ctx, &mut element);
}

#[test]
fn test_virtual_list_percent_offset_resolved_scroll() {
    let mut ctx = Context::new();
    fn render_row(idx: usize) -> crate::ui::widgets::Text<()> {
        text::<String, ()>(format!("Row {idx}"))
    }

    let widget =
        virtual_list_count(1000, 30.0, render_row).scroll_offset(ScrollOffset::Percent(0.35));
    let mut element = View::<()>::build(&widget, &mut ctx);

    let constraints = element.container_node.get_constraints(&ctx).unwrap();
    assert!(constraints.scroll.y < 0.0);

    let total_h = 1000.0 * 30.0;
    let viewport_h = 600.0;
    let max_scroll_y = total_h - viewport_h;

    let resolved = constraints.resolved_scroll_y(max_scroll_y);
    assert!((resolved - 0.35 * max_scroll_y).abs() < 1.0);

    ctx.root_attach(element.container_node);
    ctx.compute_layout(800.0, 600.0);

    let scroll_ctx = crate::ScrollContext::from_node(
        element.container_node,
        &ctx,
        0.0,
        0.0,
        crate::ui::event::ScrollSource::Touchpad,
    )
    .unwrap();
    assert!((scroll_ctx.scroll_pct_y - 0.35).abs() < 0.01);
    assert!((scroll_ctx.scroll_y - 0.35 * scroll_ctx.max_scroll_y).abs() < 1.0);

    let widget_same =
        virtual_list_count(1000, 30.0, render_row).scroll_offset(ScrollOffset::Percent(0.35));
    View::<()>::rebuild(&widget_same, &widget, &mut ctx, &mut element);

    let cons_after = element.container_node.get_constraints(&ctx).unwrap();
    let resolved_after = cons_after.resolved_scroll_y(max_scroll_y);
    assert!((resolved_after - resolved).abs() < 1.0);

    View::<()>::teardown(&widget, &mut ctx, &mut element);
}

#[test]
fn test_virtual_list_scroll_preserves_surviving_rows_without_rebuild() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let mut ctx = Context::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_cb = Arc::clone(&calls);

    let widget = virtual_list_count(100, 40.0, move |idx| {
        calls_cb.fetch_add(1, Ordering::Relaxed);
        text::<String, ()>(format!("Row {idx}"))
    })
    .buffer(1);
    let mut element = View::<()>::build(&widget, &mut ctx);
    ctx.root_attach(element.container_node);
    ctx.compute_layout(400.0, 200.0);
    widget.sync_visible_range::<(), ()>(&mut ctx, &mut element, false);

    let (start0, end0) = element.rendered_range;
    let first_surviving_node = element
        .visible_elements
        .iter()
        .find(|(idx, _, _)| *idx == start0 + 1)
        .map(|(_, v, e)| View::<()>::get_node(v, e))
        .unwrap();
    let calls_before = calls.load(Ordering::Relaxed);

    // Scroll down past the 1-row buffer (2 rows = 80px) so start_idx advances by 1
    element
        .container_node
        .update_constraints(&mut ctx, |c| c.scroll.y = 80.0);
    widget.sync_visible_range::<(), ()>(&mut ctx, &mut element, false);

    let (start1, end1) = element.rendered_range;
    assert_eq!(start1, start0 + 1);
    assert!(end1 >= end0);

    // Surviving row kept exact same NodeId and was NOT re-rendered via render_fn
    let surviving_after = element
        .visible_elements
        .iter()
        .find(|(idx, _, _)| *idx == start0 + 1)
        .map(|(_, v, e)| View::<()>::get_node(v, e))
        .unwrap();
    assert_eq!(surviving_after, first_surviving_node);

    let new_calls = calls.load(Ordering::Relaxed) - calls_before;
    assert_eq!(new_calls, end1 - end0);

    // Verify DOM child order: top_spacer -> visible_elements -> bottom_spacer
    let children = element.content_node.children(&ctx);
    assert_eq!(children.first().copied(), Some(element.top_spacer));
    assert_eq!(children.last().copied(), Some(element.bottom_spacer));
    assert_eq!(children.len(), element.visible_elements.len() + 2);
    for (i, (_, v, e)) in element.visible_elements.iter().enumerate() {
        assert_eq!(children[i + 1], View::<()>::get_node(v, e));
    }

    // Scroll back up by 1 row
    element
        .container_node
        .update_constraints(&mut ctx, |c| c.scroll.y = 0.0);
    widget.sync_visible_range::<(), ()>(&mut ctx, &mut element, false);
    assert_eq!(element.rendered_range.0, start0);
    let children_up = element.content_node.children(&ctx);
    assert_eq!(children_up.first().copied(), Some(element.top_spacer));
    assert_eq!(children_up.last().copied(), Some(element.bottom_spacer));
    for (i, (_, v, e)) in element.visible_elements.iter().enumerate() {
        assert_eq!(children_up[i + 1], View::<()>::get_node(v, e));
    }

    View::<()>::teardown(&widget, &mut ctx, &mut element);
}

#[test]
fn test_virtual_list_force_rebuild_same_range_does_not_dirty_or_detach() {
    let mut ctx = Context::new();
    let make = |label: &'static str| {
        virtual_list_count(100, 40.0, move |idx| {
            text::<String, ()>(format!("{label} {idx}"))
        })
        .buffer(1)
    };

    let w1 = make("Item");
    let mut element = View::<()>::build(&w1, &mut ctx);
    ctx.root_attach(element.container_node);
    ctx.compute_layout(400.0, 200.0);
    w1.sync_visible_range::<(), ()>(&mut ctx, &mut element, false);
    ctx.compute_layout(400.0, 200.0);
    assert!(!element.visible_elements.is_empty());

    let nodes_before: Vec<Node> = element
        .visible_elements
        .iter()
        .map(|(_, v, e)| View::<()>::get_node(v, e))
        .collect();

    // Rebuild with identical output -> nodes stay attached and layout stays clean
    ctx.dirty_text.clear();
    ctx.dirty_effects.clear();
    let w2 = make("Item");
    View::<()>::rebuild(&w2, &w1, &mut ctx, &mut element);

    let nodes_after: Vec<Node> = element
        .visible_elements
        .iter()
        .map(|(_, v, e)| View::<()>::get_node(v, e))
        .collect();
    assert_eq!(nodes_before, nodes_after);
    assert!(!ctx.layout.is_dirty(element.content_node.0));
    assert!(!ctx.layout.is_dirty(element.container_node.0));
    assert!(ctx.dirty_text.is_empty());

    View::<()>::teardown(&w2, &mut ctx, &mut element);
}
