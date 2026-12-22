use super::*;
use crate::style::Edges;
use crate::ui::ViewStyleExt;
use crate::ui::widgets::text;

#[test]
fn test_overlay_bottom_placement_coordinates() {
    let anchor_bounds = Rect::new(100.0, 100.0, 80.0, 30.0);
    let (rel_x, rel_y, placement) = compute_overlay_position(
        OverlayPlacement::BottomStart,
        4.0,
        anchor_bounds,
        None,
        120.0,
        60.0,
        800.0,
        600.0,
        true,
        true,
        8.0,
    );

    assert_eq!(placement, OverlayPlacement::BottomStart);
    assert_eq!(rel_x, 0.0);
    assert_eq!(rel_y, 34.0); // 30.0 (anchor_h) + 4.0 (offset)
}

#[test]
fn test_overlay_collision_flip_bottom_to_top() {
    // Anchor near bottom edge of 800x600 window: y=560, h=30 -> bottom is 590
    let anchor_bounds = Rect::new(100.0, 560.0, 80.0, 30.0);
    let (rel_x, rel_y, placement) = compute_overlay_position(
        OverlayPlacement::BottomStart,
        4.0,
        anchor_bounds,
        None,
        120.0,
        60.0,
        800.0,
        600.0,
        true,
        true,
        8.0,
    );

    // Should flip to TopStart because 560 + 30 + 4 + 60 = 654 > 592
    assert_eq!(placement, OverlayPlacement::TopStart);
    assert_eq!(rel_x, 0.0);
    assert_eq!(rel_y, -64.0); // -60.0 (flyout_h) - 4.0 (offset)
}

#[test]
fn test_overlay_collision_flip_right_to_left() {
    // Anchor near right edge: x=750, w=40 in 800x600
    let anchor_bounds = Rect::new(750.0, 200.0, 40.0, 30.0);
    let (_rel_x, _rel_y, placement) = compute_overlay_position(
        OverlayPlacement::RightStart,
        4.0,
        anchor_bounds,
        None,
        100.0,
        50.0,
        800.0,
        600.0,
        true,
        true,
        8.0,
    );

    assert_eq!(placement, OverlayPlacement::LeftStart);
}

#[test]
fn test_overlay_collision_clamp_viewport_bounds() {
    // Anchor right at window edge (x=780, w=20)
    let anchor_bounds = Rect::new(780.0, 100.0, 20.0, 30.0);
    let (rel_x, _rel_y, _) = compute_overlay_position(
        OverlayPlacement::BottomStart,
        4.0,
        anchor_bounds,
        None,
        100.0,
        50.0,
        800.0,
        600.0,
        false, // no flip, just clamp
        true,
        8.0,
    );

    // Max global x is 800 - 8 - 100 = 692. rel_x = 692 - 780 = -88.0
    assert_eq!(rel_x, -88.0);
}

#[test]
fn test_overlay_cursor_anchored_positioning() {
    let anchor_bounds = Rect::new(100.0, 100.0, 200.0, 200.0);
    let cursor_point = Some((250.0, 180.0));
    let (rel_x, rel_y, _) = compute_overlay_position(
        OverlayPlacement::BottomStart,
        2.0,
        anchor_bounds,
        cursor_point,
        80.0,
        40.0,
        800.0,
        600.0,
        true,
        true,
        8.0,
    );

    // rel_x = 250 - 100 = 150.0
    // rel_y = 180 + 0 + 2 - 100 = 82.0
    assert_eq!(rel_x, 150.0);
    assert_eq!(rel_y, 82.0);
}

#[test]
fn test_overlay_outside_click_and_escape_dismissal() {
    let mut ctx = Context::new();
    let target = text::<_, &'static str>("Anchor")
        .overlay(text::<_, &'static str>("Menu"))
        .is_open(true)
        .on_dismiss(|| "Dismissed");

    let mut element = View::<()>::build(&target, &mut ctx);

    // Click outside both anchor and flyout (hit_nodes is empty or some other node)
    let other_node = ctx.create_node();
    let (click_res, click_msg) = View::<()>::handle_event(
        &target,
        &mut element,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Left,
            pressed: true,
            hit_nodes: vec![other_node],
            x: 0.0,
            y: 0.0,
        },
        &mut ctx,
    );
    assert_eq!(click_res, EventResult::Handled);
    assert_eq!(click_msg, Some("Dismissed"));

    // Press Escape key
    let esc_event = crate::ui::KeyEvent::new(
        winit::keyboard::Key::Named(winit::keyboard::NamedKey::Escape),
        winit::event::ElementState::Pressed,
    );
    let (esc_res, esc_msg) = View::<()>::handle_event(
        &target,
        &mut element,
        &(),
        Event::KeyboardInput {
            event: esc_event,
            is_synthetic: false,
        },
        &mut ctx,
    );
    assert_eq!(esc_res, EventResult::Handled);
    assert_eq!(esc_msg, Some("Dismissed"));
}

#[test]
fn test_overlay_presence_motions() {
    let mut ctx = Context::new();
    let target_closed = text::<_, ()>("Anchor")
        .overlay(text::<_, ()>("Flyout"))
        .is_open(false)
        .enter(Motion::fade_in())
        .exit(Motion::fade_out())
        .duration_ms(100.0);

    let mut element = View::<()>::build(&target_closed, &mut ctx);
    assert!(!element.is_open);
    assert!(element.flyout_element.is_none());
    assert!(!ctx.is_overlay_open());

    // Transition: closed -> open
    let target_open = text::<_, ()>("Anchor")
        .overlay(text::<_, ()>("Flyout"))
        .is_open(true)
        .enter(Motion::fade_in())
        .exit(Motion::fade_out())
        .duration_ms(100.0);

    View::<()>::rebuild(&target_open, &target_closed, &mut ctx, &mut element);
    assert!(element.is_open);
    assert!(element.flyout_element.is_some());
    assert!(ctx.is_overlay_open());

    // Verify unclipped constraint and z_index on flyout
    let (fl_node, _) = element.flyout_element.unwrap();
    let fl_cons = fl_node.get_constraints(&ctx).unwrap();
    assert!(fl_cons.unclipped);
    assert_eq!(fl_cons.z_index, 9000);

    // Transition: open -> closed
    View::<()>::rebuild(&target_closed, &target_open, &mut ctx, &mut element);
    assert!(!element.is_open);
    assert!(element.outgoing_flyout.is_some());
    assert!(!ctx.is_overlay_open());
}

#[test]
fn test_flyout_hover_preserves_unclipped_and_positioning() {
    let mut ctx = Context::new();
    let menu_item = text::<_, ()>("Menu Item").style(
        Style::new()
            .padding(Edges::all(8.0))
            .on_hover(|s| s.bg_color(crate::Color::white)),
    );
    let flyout_menu = crate::ui::widgets::column((menu_item,))
        .style(Style::new().width(Size::px(180.0)).padding(Edges::all(6.0)));
    let overlay_view = text::<_, ()>("Anchor")
        .overlay(flyout_menu)
        .is_open(true)
        .duration_ms(0.0);

    let mut element = View::<()>::build(&overlay_view, &mut ctx);
    let fl_node = element.flyout_element.as_ref().unwrap().0;

    let fl_cons = fl_node.get_constraints(&ctx).unwrap();
    assert!(fl_cons.unclipped);
    assert_eq!(fl_cons.z_index, 9000);
    assert!(matches!(
        fl_cons.positioning,
        PositionStrategy::Absolute { .. }
    ));

    // Send hover event hitting the flyout node
    let _ = View::<()>::handle_event(
        &overlay_view,
        &mut element,
        &(),
        Event::CursorMoved {
            x: 10.0,
            y: 10.0,
            delta_x: 0.0,
            delta_y: 0.0,
            hit_nodes: vec![fl_node],
        },
        &mut ctx,
    );

    // Verify that after hover event, flyout node STILL has unclipped, z_index: 9000, and Absolute positioning!
    let fl_cons_after = fl_node.get_constraints(&ctx).unwrap();
    assert!(
        fl_cons_after.unclipped,
        "fl_cons.unclipped must remain true after hover"
    );
    assert_eq!(
        fl_cons_after.z_index, 9000,
        "fl_cons.z_index must remain 9000 after hover"
    );
    assert!(
        matches!(fl_cons_after.positioning, PositionStrategy::Absolute { .. }),
        "fl_cons.positioning must remain Absolute after hover"
    );
}
fn cursor_over(hit_nodes: Vec<Node>) -> Event {
    Event::CursorMoved {
        x: 0.0,
        y: 0.0,
        delta_x: 0.0,
        delta_y: 0.0,
        hit_nodes,
    }
}

fn backdate<TE, ME>(element: &mut SubMenuElement<TE, ME>, ms: u64) {
    element.hover_changed_at = Instant::now() - Duration::from_millis(ms);
}

#[test]
fn test_submenu_opens_and_closes_after_hover_delays() {
    let mut ctx = Context::new();
    let sm = submenu(text::<_, ()>("More"), text::<_, ()>("Leaf"))
        .open_delay_ms(200)
        .close_delay_ms(200)
        .duration_ms(0.0);
    let mut el = View::<()>::build(&sm, &mut ctx);
    let trigger = el.inner.anchor_node;

    // Resting on the trigger: nothing until the open delay has passed.
    let _ = View::<()>::handle_event(&sm, &mut el, &(), cursor_over(vec![trigger]), &mut ctx);
    assert!(el.hovered);
    assert!(!el.inner.is_open);
    let _ = View::<()>::handle_event(&sm, &mut el, &(), Event::Tick { dt: 0.016 }, &mut ctx);
    assert!(!el.inner.is_open);

    backdate(&mut el, 250);
    let _ = View::<()>::handle_event(&sm, &mut el, &(), Event::Tick { dt: 0.016 }, &mut ctx);
    assert!(el.inner.is_open);
    let menu_node = el.inner.flyout_element.as_ref().unwrap().0;

    // Moving onto the nested menu keeps it open, however long the pointer stays.
    let _ = View::<()>::handle_event(&sm, &mut el, &(), cursor_over(vec![menu_node]), &mut ctx);
    backdate(&mut el, 1000);
    let _ = View::<()>::handle_event(&sm, &mut el, &(), Event::Tick { dt: 0.016 }, &mut ctx);
    assert!(el.inner.is_open);

    // Leaving both: it survives the close delay, then goes.
    let other = ctx.create_node();
    let _ = View::<()>::handle_event(&sm, &mut el, &(), cursor_over(vec![other]), &mut ctx);
    assert!(!el.hovered);
    assert!(el.inner.is_open);
    backdate(&mut el, 250);
    let _ = View::<()>::handle_event(&sm, &mut el, &(), Event::Tick { dt: 0.016 }, &mut ctx);
    assert!(!el.inner.is_open);
    assert!(el.inner.flyout_element.is_none());
}

#[test]
fn test_submenu_pointer_returning_cancels_close() {
    let mut ctx = Context::new();
    let sm = submenu(text::<_, ()>("More"), text::<_, ()>("Leaf")).duration_ms(0.0);
    let mut el = View::<()>::build(&sm, &mut ctx);
    let trigger = el.inner.anchor_node;
    let other = ctx.create_node();

    let _ = View::<()>::handle_event(&sm, &mut el, &(), cursor_over(vec![trigger]), &mut ctx);
    backdate(&mut el, 250);
    let _ = View::<()>::handle_event(&sm, &mut el, &(), Event::Tick { dt: 0.016 }, &mut ctx);
    assert!(el.inner.is_open);

    // Crossing a sibling item briefly, then reaching the trigger again.
    let _ = View::<()>::handle_event(&sm, &mut el, &(), cursor_over(vec![other]), &mut ctx);
    backdate(&mut el, 100);
    let _ = View::<()>::handle_event(&sm, &mut el, &(), cursor_over(vec![trigger]), &mut ctx);
    backdate(&mut el, 1000);
    let _ = View::<()>::handle_event(&sm, &mut el, &(), Event::Tick { dt: 0.016 }, &mut ctx);
    assert!(el.inner.is_open);
}

#[test]
fn test_submenu_click_opens_immediately() {
    let mut ctx = Context::new();
    let sm = submenu(text::<_, ()>("More"), text::<_, ()>("Leaf")).duration_ms(0.0);
    let mut el = View::<()>::build(&sm, &mut ctx);
    let trigger = el.inner.anchor_node;

    let (res, _) = View::<()>::handle_event(
        &sm,
        &mut el,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Left,
            pressed: true,
            hit_nodes: vec![trigger],
            x: 0.0,
            y: 0.0,
        },
        &mut ctx,
    );
    assert_eq!(res, EventResult::Handled);
    assert!(el.inner.is_open);
}

#[test]
fn test_submenu_leaves_overlay_layer_to_root_menu() {
    let mut ctx = Context::new();
    let root_menu = ctx.create_node();
    ctx.show_overlay(root_menu);

    let sm = submenu(text::<_, ()>("More"), text::<_, ()>("Leaf")).duration_ms(0.0);
    let mut el = View::<()>::build(&sm, &mut ctx);
    let trigger = el.inner.anchor_node;
    let other = ctx.create_node();

    let _ = View::<()>::handle_event(&sm, &mut el, &(), cursor_over(vec![trigger]), &mut ctx);
    backdate(&mut el, 250);
    let _ = View::<()>::handle_event(&sm, &mut el, &(), Event::Tick { dt: 0.016 }, &mut ctx);
    assert!(el.inner.is_open);
    assert_eq!(ctx.overlay_node(), Some(root_menu));

    let _ = View::<()>::handle_event(&sm, &mut el, &(), cursor_over(vec![other]), &mut ctx);
    backdate(&mut el, 250);
    let _ = View::<()>::handle_event(&sm, &mut el, &(), Event::Tick { dt: 0.016 }, &mut ctx);
    assert!(!el.inner.is_open);
    assert_eq!(ctx.overlay_node(), Some(root_menu));

    View::<()>::teardown(&sm, &mut ctx, &mut el);
    assert!(ctx.is_overlay_open());
}

#[test]
fn test_submenu_fills_row_and_opens_beside_it() {
    let mut ctx = Context::new();
    let menu = crate::ui::widgets::column((
        text::<_, ()>("Open"),
        submenu(
            text::<_, ()>("More"),
            crate::ui::widgets::column((text::<_, ()>("Leaf"),))
                .style(Style::new().width(Size::px(120.0))),
        )
        .offset(2.0)
        .duration_ms(0.0),
    ))
    .style(Style::new().width(Size::px(180.0)).padding(Edges::all(6.0)));
    let mut el = View::<()>::build(&menu, &mut ctx);
    let menu_node = View::<()>::get_node(&menu, &el);
    ctx.root_attach(menu_node);

    let sm_el = &mut (el.0).1.1;
    let trigger = sm_el.inner.anchor_node;
    let _ = View::<()>::handle_event(
        &menu.inner.children.1,
        sm_el,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Left,
            pressed: true,
            hit_nodes: vec![trigger],
            x: 0.0,
            y: 0.0,
        },
        &mut ctx,
    );

    // Lay out, let the overlay place itself from the computed bounds, lay out again.
    ctx.compute_layout(800.0, 600.0);
    let comp = menu_node.get_computed(&ctx).unwrap();
    View::<()>::on_layout(&menu, &mut el, comp, &mut ctx);
    ctx.compute_layout(800.0, 600.0);

    let row = (el.0).1.1.inner.container_node.get_computed(&ctx).unwrap();
    let flyout = (el.0).1.1.inner.flyout_element.as_ref().unwrap().0;
    let fly = flyout.get_computed(&ctx).unwrap();

    assert_eq!(row.w, 168.0, "trigger row fills the menu's content width");
    assert_eq!(fly.x, row.x + row.w + 2.0, "nested menu opens to the right");
    assert_eq!(fly.y, row.y, "nested menu aligns with the trigger's top");
    assert_eq!(fly.w, 120.0);
}
#[test]
fn test_nested_flyouts_stack_above_their_parent_menu() {
    let mut ctx = Context::new();
    let menu = crate::ui::widgets::column((
        submenu(text::<_, ()>("More"), text::<_, ()>("Leaf")).duration_ms(0.0),
        text::<_, ()>("Later row"),
    ));
    let root = text::<_, ()>("Anchor")
        .overlay(menu)
        .is_open(true)
        .duration_ms(0.0);
    let mut el = View::<()>::build(&root, &mut ctx);
    let (menu_node, menu_el) = el.flyout_element.as_mut().unwrap();
    assert_eq!(
        menu_node.get_constraints(&ctx).unwrap().z_index,
        OVERLAY_Z_INDEX
    );

    let sm_el = &mut menu_el.1.0;
    let trigger = sm_el.inner.anchor_node;
    let sm_view = &root.flyout_view.children.0;
    let _ = View::<()>::handle_event(
        sm_view,
        sm_el,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Left,
            pressed: true,
            hit_nodes: vec![trigger],
            x: 0.0,
            y: 0.0,
        },
        &mut ctx,
    );
    let nested = sm_el.inner.flyout_element.as_ref().unwrap().0;
    assert_eq!(
        nested.get_constraints(&ctx).unwrap().z_index,
        OVERLAY_Z_INDEX + 1,
        "a sub-menu paints above every row of the menu it opens from"
    );
}
#[test]
fn test_submenu_trigger_stays_hovered_while_menu_is_open() {
    let mut ctx = Context::new();
    let trigger =
        text::<_, ()>("Share").style(Style::new().on_hover(|s| s.bg_color(crate::Color::white)));
    let sm = submenu(trigger, text::<_, ()>("Copy Link")).duration_ms(0.0);
    let mut el = View::<()>::build(&sm, &mut ctx);
    let trigger_node = el.inner.anchor_node;
    let other = ctx.create_node();

    let _ = View::<()>::handle_event(&sm, &mut el, &(), cursor_over(vec![trigger_node]), &mut ctx);
    backdate(&mut el, 250);
    let _ = View::<()>::handle_event(&sm, &mut el, &(), Event::Tick { dt: 0.016 }, &mut ctx);
    assert!(el.inner.is_open);
    let menu_node = el.inner.flyout_element.as_ref().unwrap().0;

    // In the nested menu, off the trigger: the trigger keeps its hover.
    let _ = View::<()>::handle_event(&sm, &mut el, &(), cursor_over(vec![menu_node]), &mut ctx);
    assert!(el.inner.anchor_element.1.is_hovered);

    // Elsewhere, still open during the close delay: still highlighted.
    let _ = View::<()>::handle_event(&sm, &mut el, &(), cursor_over(vec![other]), &mut ctx);
    assert!(el.inner.anchor_element.1.is_hovered);

    // The menu closes on a tick, with no pointer move: the hover goes with it.
    backdate(&mut el, 250);
    let _ = View::<()>::handle_event(&sm, &mut el, &(), Event::Tick { dt: 0.016 }, &mut ctx);
    assert!(!el.inner.is_open);
    assert!(!el.inner.anchor_element.1.is_hovered);
}
