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

/// The buttons follow the desktop from an event alone: a memoized view does not
/// pass a rebuild on.
#[test]
fn test_system_buttons_follow_the_layout() {
    use ActionButton::{Close, Expand, Hide};

    let mut ctx = Context::new();
    ctx.button_layout = ButtonLayout {
        left: vec![],
        right: vec![Hide, Expand, Close],
    };
    let groups = [ButtonSide::Left, ButtonSide::Right]
        .map(|side| action_buttons::<TestMsg>().system_buttons(side));
    let own = action_buttons::<TestMsg>().buttons(&[Hide]);
    let mut elements = [&groups[0], &groups[1], &own].map(|b| View::<()>::build(b, &mut ctx));

    let kinds = |elements: &[ActionButtonsElement<TestMsg>; 3]| {
        elements
            .each_ref()
            .map(|e| e.slots.iter().map(|s| s.kind).collect::<Vec<_>>())
    };
    let right = vec![Hide, Expand, Close];
    assert_eq!(kinds(&elements), [vec![], right, vec![Hide]]);

    ctx.button_layout = ButtonLayout {
        left: vec![Close],
        right: vec![Expand],
    };
    for (buttons, element) in [&groups[0], &groups[1], &own].iter().zip(&mut elements) {
        let _ =
            View::<()>::handle_event(*buttons, element, &(), Event::ButtonLayoutChanged, &mut ctx);
        assert_eq!(element.container_node.children(&ctx), slot_nodes(element));
    }
    assert_eq!(kinds(&elements), [vec![Close], vec![Expand], vec![Hide]]);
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

fn move_over(
    buttons: &ActionButtons<TestMsg>,
    ctx: &mut Context,
    element: &mut ActionButtonsElement<TestMsg>,
    hit_nodes: Vec<Node>,
) {
    let event = Event::CursorMoved {
        x: 0.0,
        y: 0.0,
        delta_x: 0.0,
        delta_y: 0.0,
        hit_nodes,
    };
    let _ = View::<()>::handle_event(buttons, element, &(), event, ctx);
}

fn slot_nodes(element: &ActionButtonsElement<TestMsg>) -> Vec<Node> {
    element
        .slots
        .iter()
        .map(|s| View::<()>::get_node(&s.view, &s.element))
        .collect()
}

fn icon_color(slot: &ButtonSlot<TestMsg>) -> Option<Color> {
    slot.view.inner.children.0.inner.style_opts.color
}

#[test]
fn test_windows_buttons_fill_header_and_touch() {
    let mut ctx = Context::new();
    // The circle size and the gap are not for these buttons.
    let buttons = action_buttons::<TestMsg>()
        .button_style(ActionButtonsStyle::Windows)
        .circle_size(12.0)
        .gap(9.0);
    let mut element = View::<()>::build(&buttons, &mut ctx);

    let header = ctx.create_node();
    Style::new()
        .width(Size::px(400.0))
        .height(Size::px(32.0))
        .apply_to_node(&mut ctx, header);
    header.append(&mut ctx, element.container_node);
    ctx.root_attach(header);
    ctx.compute_layout(400.0, 32.0);

    let boxes: Vec<_> = slot_nodes(&element)
        .iter()
        .map(|n| n.get_computed(&ctx).unwrap())
        .collect();
    assert_eq!(boxes.len(), 3);
    for (i, b) in boxes.iter().enumerate() {
        assert_eq!((b.w, b.h), (46.0, 32.0));
        assert_eq!(b.x - boxes[0].x, 46.0 * i as f32);
    }

    View::<()>::teardown(&buttons, &mut ctx, &mut element);
}

#[test]
fn test_windows_close_icon_turns_white_only_while_hovered() {
    let mut ctx = Context::new();
    let dark = rgb!(24, 24, 24);
    let make = || {
        action_buttons::<TestMsg>()
            .button_style(ActionButtonsStyle::Windows)
            .dominant_color(dark)
            .on_close(TestMsg::Close)
    };
    let buttons = make();
    let mut element = View::<()>::build(&buttons, &mut ctx);
    let nodes = slot_nodes(&element);
    let red: crate::Background = rgb!(196, 43, 28).into();
    let background = |ctx: &Context, node: Node| node.get_effects(ctx).unwrap().background.clone();

    assert_eq!(icon_color(&element.slots[2]), Some(dark));

    move_over(&buttons, &mut ctx, &mut element, vec![nodes[2]]);
    assert_eq!(icon_color(&element.slots[2]), Some(clr!(white)));
    assert_eq!(background(&ctx, nodes[2]), red);

    // A rebuild under the pointer keeps the hovered look.
    let rebuilt = make();
    View::<()>::rebuild(&rebuilt, &buttons, &mut ctx, &mut element);
    assert_eq!(icon_color(&element.slots[2]), Some(clr!(white)));

    // One move straight to the next button is enough to leave.
    move_over(&rebuilt, &mut ctx, &mut element, vec![nodes[1]]);
    assert_eq!(icon_color(&element.slots[2]), Some(dark));
    assert_ne!(background(&ctx, nodes[2]), red);
    assert_eq!(icon_color(&element.slots[1]), Some(dark));
    assert_ne!(background(&ctx, nodes[1]), red);

    View::<()>::teardown(&rebuilt, &mut ctx, &mut element);
}

#[test]
fn test_windows_buttons_click() {
    let mut ctx = Context::new();
    let buttons = action_buttons::<TestMsg>()
        .button_style(ActionButtonsStyle::Windows)
        .on_close(TestMsg::Close)
        .on_minimize(TestMsg::Minimize)
        .on_maximize(TestMsg::Maximize);
    let mut element = View::<()>::build(&buttons, &mut ctx);

    let expected = [TestMsg::Minimize, TestMsg::Maximize, TestMsg::Close];
    for (node, expected) in slot_nodes(&element).into_iter().zip(expected) {
        move_over(&buttons, &mut ctx, &mut element, vec![node]);
        let mut last = None;
        for pressed in [true, false] {
            let event = Event::MouseInput {
                button: winit::event::MouseButton::Left,
                pressed,
                x: 0.0,
                y: 0.0,
                hit_nodes: vec![node],
            };
            last = View::<()>::handle_event(&buttons, &mut element, &(), event, &mut ctx).1;
        }
        assert_eq!(last, Some(expected));
    }

    View::<()>::teardown(&buttons, &mut ctx, &mut element);
}

#[test]
fn test_windows_expand_icon_follows_maximized() {
    let buttons = action_buttons::<TestMsg>().button_style(ActionButtonsStyle::Windows);
    let icon = |is_maximized| {
        let view = buttons.create_button_view(ActionButton::Expand, is_maximized, false);
        view.inner.children.0.inner.data.id
    };
    assert_eq!(
        icon(false),
        SvgData::from_str(WINDOWS_MAXIMIZE_ICON_SVG).unwrap().id
    );
    assert_eq!(
        icon(true),
        SvgData::from_str(WINDOWS_RESTORE_ICON_SVG).unwrap().id
    );
}

#[test]
fn test_button_style_defaults_to_circles_and_can_change() {
    let mut ctx = Context::new();
    let circles = action_buttons::<TestMsg>();
    assert_eq!(circles.button_style, ActionButtonsStyle::Circles);
    let windows = action_buttons::<TestMsg>().button_style(ActionButtonsStyle::Windows);

    let mut element = View::<()>::build(&circles, &mut ctx);
    ctx.root_attach(element.container_node);
    let size = |ctx: &mut Context, element: &ActionButtonsElement<TestMsg>| {
        ctx.compute_layout(400.0, 40.0);
        let b = slot_nodes(element)[0].get_computed(ctx).unwrap();
        (b.w, b.h)
    };
    assert_eq!(size(&mut ctx, &element), (20.0, 20.0));

    View::<()>::rebuild(&windows, &circles, &mut ctx, &mut element);
    assert_eq!(size(&mut ctx, &element), (46.0, 40.0));

    View::<()>::rebuild(&circles, &windows, &mut ctx, &mut element);
    assert_eq!(size(&mut ctx, &element), (20.0, 20.0));

    View::<()>::teardown(&circles, &mut ctx, &mut element);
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

/// The resize edge covers the content under it: going onto it ends the hover
/// there, and leaving the window from it forgets the edge.
#[test]
fn test_csd_frame_resize_edge_ends_hover() {
    let mut ctx = Context::new();
    let frame = csd_frame(
        text::<&str, ()>("Content").style(
            Style::new()
                .width(Size::percent(1.0))
                .height(Size::percent(1.0))
                .on_hover(|s| s.bg_color(clr!(red))),
        ),
    );
    let mut element = View::<()>::build(&frame, &mut ctx);
    let root = View::<()>::get_node(&frame, &element);
    ctx.root_attach(root);
    ctx.compute_layout(200.0, 100.0);
    // Hit-testing goes by what was drawn.
    ctx.build_render_list(crate::style::Rect {
        x: 0.0,
        y: 0.0,
        w: 200.0,
        h: 100.0,
    });

    let mut move_to = |element: &mut _, x: f32, y: f32, inside: bool| {
        let hit_nodes = if inside { ctx.pick(x, y) } else { Vec::new() };
        assert_eq!(hit_nodes.is_empty(), !inside);
        let event = Event::CursorMoved {
            x,
            y,
            delta_x: 0.0,
            delta_y: 0.0,
            hit_nodes,
        };
        let _ = View::<()>::handle_event(&frame, element, &(), event, &mut ctx);
    };

    move_to(&mut element, 150.0, 50.0, true);
    assert!(element.inner_element.1.is_hovered);

    move_to(&mut element, 197.0, 50.0, true);
    assert_eq!(element.hovered_resize, Some(ResizeDirection::East));
    assert!(!element.inner_element.1.is_hovered);

    move_to(&mut element, 197.0, 50.0, false);
    assert_eq!(element.hovered_resize, None);

    move_to(&mut element, 150.0, 50.0, true);
    assert!(element.inner_element.1.is_hovered);
    View::<()>::teardown(&frame, &mut ctx, &mut element);
}

/// On an opaque window the frame fills it, square: what is outside round
/// corners or in a margin would show black. The border goes only when the
/// system draws one.
#[test]
fn test_csd_frame_is_a_plain_box_on_an_opaque_window() {
    let mut ctx = Context::new();
    let frame = csd_frame(text::<&str, ()>("Content"))
        .shadow_margin(14.0)
        .corner_radius(10.0)
        .border(2.0, rgb!(51, 65, 85));
    let mut element = View::<()>::build(&frame, &mut ctx);
    ctx.root_attach(View::<()>::get_node(&frame, &element));

    for (window_frame, x, border, radius) in [
        (WindowFrame::Drawn, 14.0, 2.0, 10.0),
        (WindowFrame::Square, 0.0, 2.0, 0.0),
        (WindowFrame::System, 0.0, 0.0, 0.0),
    ] {
        ctx.window_frame = window_frame;
        View::<()>::rebuild(&frame, &frame, &mut ctx, &mut element);
        ctx.compute_layout(200.0, 100.0);
        let node = element.frame_node;
        let computed = node.get_computed(&ctx).unwrap();
        assert_eq!((computed.x, computed.border.left), (x, border));
        let r = ctx.effects[&node]
            .border
            .radius
            .resolve(computed.w, computed.h, &ctx.units());
        assert_eq!(r.tl, radius, "{window_frame:?}");
    }
    View::<()>::teardown(&frame, &mut ctx, &mut element);
}
