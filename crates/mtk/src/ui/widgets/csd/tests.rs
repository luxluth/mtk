use super::*;
use crate::ui::widgets::text;

#[derive(Clone, Debug, PartialEq, Eq)]
enum TestMsg {
    Close,
    Minimize,
    Maximize,
}

#[test]
fn test_action_buttons_custom_list_and_click() {
    let mut ctx = Context::new();
    let buttons = action_buttons::<TestMsg>()
        .buttons(&[
            ActionButton::Close,
            ActionButton::Hide,
            ActionButton::Expand,
        ])
        .dominant_color(rgb!(200, 200, 200))
        .stroke_width(2.0)
        .on_close(TestMsg::Close)
        .on_minimize(TestMsg::Minimize)
        .on_maximize(TestMsg::Maximize);

    let mut element = View::<()>::build(&buttons, &mut ctx);
    let node = View::<()>::get_node(&buttons, &element);
    assert!(ctx.layout.is_valid(node.0));
    assert_eq!(element.slots.len(), 3);

    let close_node = View::<()>::get_node(&element.slots[0].view, &element.slots[0].element);

    // Hover over close button -> StyledView sets hover state
    let (hover_res, _) = View::<()>::handle_event(
        &buttons,
        &mut element,
        &(),
        Event::CursorMoved {
            x: 0.0,
            y: 0.0,
            delta_x: 0.0,
            delta_y: 0.0,
            hit_nodes: vec![close_node],
        },
        &mut ctx,
    );
    assert_eq!(hover_res, EventResult::Ignored);
    assert!(element.slots[0].element.1.is_hovered);

    // Press down on close button
    let (down_res, down_msg) = View::<()>::handle_event(
        &buttons,
        &mut element,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Left,
            pressed: true,
            x: 0.0,
            y: 0.0,
            hit_nodes: vec![close_node],
        },
        &mut ctx,
    );
    assert_eq!(down_res, EventResult::Handled);
    assert_eq!(down_msg, None);
    assert!(element.slots[0].element.1.is_active);

    // Release close button -> emits TestMsg::Close
    let (up_res, up_msg) = View::<()>::handle_event(
        &buttons,
        &mut element,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Left,
            pressed: false,
            x: 0.0,
            y: 0.0,
            hit_nodes: vec![close_node],
        },
        &mut ctx,
    );
    assert_eq!(up_res, EventResult::Handled);
    assert_eq!(up_msg, Some(TestMsg::Close));

    View::<()>::teardown(&buttons, &mut ctx, &mut element);
}

#[test]
fn test_action_buttons_rebuild_updates_buttons_and_order() {
    let make = |list: &[ActionButton]| {
        action_buttons::<TestMsg>()
            .buttons(list)
            .on_close(TestMsg::Close)
            .on_minimize(TestMsg::Minimize)
            .on_maximize(TestMsg::Maximize)
    };

    let mut ctx = Context::new();
    let initial = make(&[]);
    let mut element = View::<()>::build(&initial, &mut ctx);
    let container_node = View::<()>::get_node(&initial, &element);
    assert!(element.slots.is_empty());
    assert!(container_node.children(&ctx).is_empty());

    let three = make(&[
        ActionButton::Hide,
        ActionButton::Expand,
        ActionButton::Close,
    ]);
    View::<()>::rebuild(&three, &initial, &mut ctx, &mut element);
    assert_eq!(
        element.slots.iter().map(|s| s.kind).collect::<Vec<_>>(),
        vec![
            ActionButton::Hide,
            ActionButton::Expand,
            ActionButton::Close
        ]
    );
    let three_nodes: Vec<Node> = element
        .slots
        .iter()
        .map(|s| View::<()>::get_node(&s.view, &s.element))
        .collect();
    assert_eq!(container_node.children(&ctx), three_nodes);

    let reordered = make(&[ActionButton::Close, ActionButton::Hide]);
    View::<()>::rebuild(&reordered, &three, &mut ctx, &mut element);
    for old_node in three_nodes {
        assert!(!ctx.layout.is_valid(old_node.0));
    }
    assert_eq!(
        element.slots.iter().map(|s| s.kind).collect::<Vec<_>>(),
        vec![ActionButton::Close, ActionButton::Hide]
    );
    let two_nodes: Vec<Node> = element
        .slots
        .iter()
        .map(|s| View::<()>::get_node(&s.view, &s.element))
        .collect();
    assert_eq!(container_node.children(&ctx), two_nodes);

    let close_node = two_nodes[0];
    let _ = View::<()>::handle_event(
        &reordered,
        &mut element,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Left,
            pressed: true,
            x: 0.0,
            y: 0.0,
            hit_nodes: vec![close_node],
        },
        &mut ctx,
    );
    let (up_res, up_msg) = View::<()>::handle_event(
        &reordered,
        &mut element,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Left,
            pressed: false,
            x: 0.0,
            y: 0.0,
            hit_nodes: vec![close_node],
        },
        &mut ctx,
    );
    assert_eq!(up_res, EventResult::Handled);
    assert_eq!(up_msg, Some(TestMsg::Close));

    let empty = make(&[]);
    View::<()>::rebuild(&empty, &reordered, &mut ctx, &mut element);
    assert!(element.slots.is_empty());
    assert!(container_node.children(&ctx).is_empty());

    View::<()>::teardown(&empty, &mut ctx, &mut element);
}

#[test]
fn test_action_buttons_default_blend_in() {
    let mut ctx = Context::new();
    let buttons = action_buttons::<()>();
    let mut element = View::<()>::build(&buttons, &mut ctx);
    assert_eq!(element.slots.len(), 3);
    let close_node = View::<()>::get_node(&element.slots[2].view, &element.slots[2].element);

    // Press down on close button
    let _ = View::<()>::handle_event(
        &buttons,
        &mut element,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Left,
            pressed: true,
            x: 0.0,
            y: 0.0,
            hit_nodes: vec![close_node],
        },
        &mut ctx,
    );

    // Release close button without custom message handler -> calls ctx.request_window_close()
    let (up_res, up_msg) = View::<()>::handle_event(
        &buttons,
        &mut element,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Left,
            pressed: false,
            x: 0.0,
            y: 0.0,
            hit_nodes: vec![close_node],
        },
        &mut ctx,
    );

    assert_eq!(up_res, EventResult::Handled);
    assert_eq!(up_msg, None);
    assert!(ctx.close_requested);

    View::<()>::teardown(&buttons, &mut ctx, &mut element);
}

#[test]
fn test_csd_frame_build_and_style() {
    let mut ctx = Context::new();
    let frame = csd_frame(text::<&str, ()>("Hello Window"))
        .shadow_margin(14.0)
        .corner_radius(10.0)
        .border(1.0, rgb!(51, 65, 85))
        .bg_color(rgb!(15, 23, 42));

    let mut element = View::<()>::build(&frame, &mut ctx);
    let node = View::<()>::get_node(&frame, &element);
    assert!(ctx.layout.is_valid(node.0));
    assert!(!element.is_max_or_fullscreen);
    assert!(element.tiled_edges.is_empty());
    View::<()>::teardown(&frame, &mut ctx, &mut element);
}

#[test]
fn test_csd_frame_tiled_and_maximized_rebuild() {
    let mut ctx = Context::new();
    let frame = csd_frame(text::<&str, ()>("Hello Window")).shadow_margin(14.0);

    let mut element = View::<()>::build(&frame, &mut ctx);
    assert!(!element.is_max_or_fullscreen);
    assert!(element.tiled_edges.is_empty());

    // Simulate snapping to left edge (half-screen tiled)
    ctx.set_window_tiled_edges_override(Some(TiledEdges::LEFT));
    View::<()>::rebuild(&frame, &frame, &mut ctx, &mut element);
    assert!(element.tiled_edges.contains(TiledEdges::LEFT));
    assert!(!element.tiled_edges.contains(TiledEdges::RIGHT));

    // Simulate restoring to floating
    ctx.set_window_tiled_override(Some(false));
    View::<()>::rebuild(&frame, &frame, &mut ctx, &mut element);
    assert!(element.tiled_edges.is_empty());

    View::<()>::teardown(&frame, &mut ctx, &mut element);
}
