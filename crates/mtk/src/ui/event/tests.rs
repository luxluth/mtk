use super::*;
use crate::KeyEvent;
use crate::ui::{
    Event, View,
    widgets::{row, text},
};

#[derive(Clone, Debug, PartialEq)]
enum TestMsg {
    ParentClick,
    ChildClick,
}

#[test]
fn test_nested_event_handler_child_priority() {
    let mut ctx = Context::new();

    let child_view = row((text::<_, TestMsg>("Child"),))
        .on_event(EventKind::Click, |_| Some(TestMsg::ChildClick));

    let parent_view = row((child_view, text::<_, TestMsg>("Parent Text")))
        .on_event(EventKind::Click, |_| Some(TestMsg::ParentClick));

    let mut element = View::<()>::build(&parent_view, &mut ctx);
    let parent_node = View::<()>::get_node(&parent_view, &element);
    let child_node =
        View::<()>::get_node(&parent_view.inner.children.0, &element.inner_element.1.0);

    // 1. Click child node: both child and parent are in hit_nodes
    // Press on child
    let (res_down, msg_down) = View::<()>::handle_event(
        &parent_view,
        &mut element,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Left,
            pressed: true,
            hit_nodes: vec![child_node, parent_node],
            x: 0.0,
            y: 0.0,
        },
        &mut ctx,
    );
    // The child's click handler takes the press (an `os_draggable` around
    // them leaves it), but sends nothing yet.
    assert_eq!(res_down, EventResult::Handled);
    assert_eq!(msg_down, None);

    // Release on child: child handler must fire, parent handler must NOT fire
    let (res_up, msg_up) = View::<()>::handle_event(
        &parent_view,
        &mut element,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Left,
            pressed: false,
            hit_nodes: vec![child_node, parent_node],
            x: 0.0,
            y: 0.0,
        },
        &mut ctx,
    );
    assert_eq!(res_up, EventResult::Handled);
    assert_eq!(msg_up, Some(TestMsg::ChildClick));

    // 2. Click parent node directly (child not hit)
    let (p_down_res, p_down_msg) = View::<()>::handle_event(
        &parent_view,
        &mut element,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Left,
            pressed: true,
            hit_nodes: vec![parent_node],
            x: 0.0,
            y: 0.0,
        },
        &mut ctx,
    );
    assert_eq!(p_down_res, EventResult::Handled);
    assert_eq!(p_down_msg, None);

    let (p_up_res, p_up_msg) = View::<()>::handle_event(
        &parent_view,
        &mut element,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Left,
            pressed: false,
            hit_nodes: vec![parent_node],
            x: 0.0,
            y: 0.0,
        },
        &mut ctx,
    );
    assert_eq!(p_up_res, EventResult::Handled);
    assert_eq!(p_up_msg, Some(TestMsg::ParentClick));
}

#[test]
fn test_chained_press_and_release() {
    #[derive(Clone, Debug, PartialEq)]
    enum BtnMsg {
        Press,
        Release,
    }

    let mut ctx = Context::new();
    let btn_view = text::<_, BtnMsg>("7")
        .on_event(EventKind::Press, |_| Some(BtnMsg::Press))
        .on_event(EventKind::Release, |_| Some(BtnMsg::Release));

    let mut element = View::<()>::build(&btn_view, &mut ctx);
    let btn_node = View::<()>::get_node(&btn_view, &element);

    // 1. Mouse down on button
    let (down_res, down_msg) = View::<()>::handle_event(
        &btn_view,
        &mut element,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Left,
            pressed: true,
            hit_nodes: vec![btn_node],
            x: 0.0,
            y: 0.0,
        },
        &mut ctx,
    );
    assert_eq!(down_res, EventResult::Handled);
    assert_eq!(down_msg, Some(BtnMsg::Press));

    // 2. Mouse up on button -> Release MUST fire
    let (up_res, up_msg) = View::<()>::handle_event(
        &btn_view,
        &mut element,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Left,
            pressed: false,
            hit_nodes: vec![btn_node],
            x: 0.0,
            y: 0.0,
        },
        &mut ctx,
    );
    assert_eq!(up_res, EventResult::Handled);
    assert_eq!(up_msg, Some(BtnMsg::Release));
}

#[test]
fn test_drag_gesture_lifecycle() {
    #[derive(Clone, Debug, PartialEq)]
    enum DragMsg {
        Drag(DragPhase, (f32, f32), (f32, f32)),
    }

    let mut ctx = Context::new();
    let target = text::<_, DragMsg>("Draggable")
        .on_drag(|_state, d| Some(DragMsg::Drag(d.phase, d.delta, d.total_delta)));

    let mut element = View::<()>::build(&target, &mut ctx);
    let node = View::<()>::get_node(&target, &element);

    assert!(!ctx.has_pointer_capture());
    assert!(!ctx.is_pointer_captured(node));

    // 1. Mouse down on draggable target -> Starts drag and captures pointer
    let (start_res, start_msg) = View::<()>::handle_event(
        &target,
        &mut element,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Left,
            pressed: true,
            hit_nodes: vec![node],
            x: 50.0,
            y: 50.0,
        },
        &mut ctx,
    );
    assert_eq!(start_res, EventResult::Handled);
    assert_eq!(
        start_msg,
        Some(DragMsg::Drag(DragPhase::Start, (0.0, 0.0), (0.0, 0.0)))
    );
    assert!(ctx.has_pointer_capture());
    assert!(ctx.is_pointer_captured(node));
    assert_eq!(ctx.captured_node(), Some(node));

    // 2. Mouse move (even if hit_nodes doesn't include node, pointer is captured)
    let (move_res, move_msg) = View::<()>::handle_event(
        &target,
        &mut element,
        &(),
        Event::CursorMoved {
            x: 75.0,
            y: 60.0,
            delta_x: 25.0,
            delta_y: 10.0,
            hit_nodes: vec![],
        },
        &mut ctx,
    );
    assert_eq!(move_res, EventResult::Handled);
    assert_eq!(
        move_msg,
        Some(DragMsg::Drag(DragPhase::Move, (25.0, 10.0), (25.0, 10.0)))
    );

    // 3. Second mouse move
    let (move2_res, move2_msg) = View::<()>::handle_event(
        &target,
        &mut element,
        &(),
        Event::CursorMoved {
            x: 80.0,
            y: 70.0,
            delta_x: 5.0,
            delta_y: 10.0,
            hit_nodes: vec![],
        },
        &mut ctx,
    );
    assert_eq!(move2_res, EventResult::Handled);
    assert_eq!(
        move2_msg,
        Some(DragMsg::Drag(DragPhase::Move, (5.0, 10.0), (30.0, 20.0)))
    );

    // 4. Mouse up -> Ends drag and releases pointer
    let (end_res, end_msg) = View::<()>::handle_event(
        &target,
        &mut element,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Left,
            pressed: false,
            hit_nodes: vec![],
            x: 80.0,
            y: 70.0,
        },
        &mut ctx,
    );
    assert_eq!(end_res, EventResult::Handled);
    assert_eq!(
        end_msg,
        Some(DragMsg::Drag(DragPhase::End, (0.0, 0.0), (30.0, 20.0)))
    );
    assert!(!ctx.has_pointer_capture());
    assert_eq!(ctx.captured_node(), None);
}

#[test]
fn test_drag_relative_gesture() {
    #[derive(Clone, Debug, PartialEq)]
    enum RelMsg {
        Delta(f32, f32),
    }

    let mut ctx = Context::new();
    let dial = text::<_, RelMsg>("Dial")
        .on_drag_relative(|_state, d| Some(RelMsg::Delta(d.delta.0, d.delta.1)));

    let mut element = View::<()>::build(&dial, &mut ctx);
    let node = View::<()>::get_node(&dial, &element);

    // Mouse down
    let _ = View::<()>::handle_event(
        &dial,
        &mut element,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Left,
            pressed: true,
            hit_nodes: vec![node],
            x: 100.0,
            y: 100.0,
        },
        &mut ctx,
    );
    assert!(ctx.has_pointer_capture());
    assert_eq!(
        ctx.captured_pointer.as_ref().map(|c| c.policy),
        Some(crate::CursorGrabPolicy::Locked)
    );

    // Mouse motion with raw hardware delta
    let (res, msg) = View::<()>::handle_event(
        &dial,
        &mut element,
        &(),
        Event::CursorMoved {
            x: 100.0,
            y: 100.0,
            delta_x: 12.5,
            delta_y: -4.0,
            hit_nodes: vec![],
        },
        &mut ctx,
    );
    assert_eq!(res, EventResult::Handled);
    assert_eq!(msg, Some(RelMsg::Delta(12.5, -4.0)));

    // Release
    let _ = View::<()>::handle_event(
        &dial,
        &mut element,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Left,
            pressed: false,
            hit_nodes: vec![],
            x: 100.0,
            y: 100.0,
        },
        &mut ctx,
    );
    assert!(!ctx.has_pointer_capture());
}

#[test]
fn test_key_events_focused_and_global() {
    #[derive(Clone, Debug, PartialEq)]
    enum KeyMsg {
        EscPressed,
        EnterUp,
        GlobalA,
    }

    let mut ctx = Context::new();
    let editor_input = text::<_, KeyMsg>("Input")
        .on_key_down(|_state, key| {
            if key.is_escape() {
                Some(KeyMsg::EscPressed)
            } else {
                None
            }
        })
        .on_key_up(|_state, key| {
            if key.is_enter() {
                Some(KeyMsg::EnterUp)
            } else {
                None
            }
        })
        .on_global_key_down(|_state, key| {
            if key.key_matches("a") {
                Some(KeyMsg::GlobalA)
            } else {
                None
            }
        });

    let mut element = View::<()>::build(&editor_input, &mut ctx);
    let node = View::<()>::get_node(&editor_input, &element);

    // 1. Without focus, on_key_down(Escape) should NOT fire
    let esc_event = KeyEvent::new(
        winit::keyboard::Key::Named(winit::keyboard::NamedKey::Escape),
        winit::event::ElementState::Pressed,
    );
    let (esc_res, esc_msg) = View::<()>::handle_event(
        &editor_input,
        &mut element,
        &(),
        Event::KeyboardInput {
            event: esc_event.clone(),
            is_synthetic: false,
        },
        &mut ctx,
    );
    assert_eq!(esc_res, EventResult::Ignored);
    assert_eq!(esc_msg, None);

    // 2. Global key down SHOULD fire even without focus
    let mut a_event = KeyEvent::new(
        winit::keyboard::Key::Character("a".into()),
        winit::event::ElementState::Pressed,
    );
    a_event.text = Some("a".into());
    let (a_res, a_msg) = View::<()>::handle_event(
        &editor_input,
        &mut element,
        &(),
        Event::KeyboardInput {
            event: a_event,
            is_synthetic: false,
        },
        &mut ctx,
    );
    assert_eq!(a_res, EventResult::Handled);
    assert_eq!(a_msg, Some(KeyMsg::GlobalA));

    // 3. Now request focus on element
    ctx.request_focus(node);

    // Now on_key_down(Escape) MUST fire
    let (f_res, f_msg) = View::<()>::handle_event(
        &editor_input,
        &mut element,
        &(),
        Event::KeyboardInput {
            event: esc_event,
            is_synthetic: false,
        },
        &mut ctx,
    );
    assert_eq!(f_res, EventResult::Handled);
    assert_eq!(f_msg, Some(KeyMsg::EscPressed));

    // on_key_up(Enter) when released
    let enter_up_event = KeyEvent::new(
        winit::keyboard::Key::Named(winit::keyboard::NamedKey::Enter),
        winit::event::ElementState::Released,
    );
    let (enter_res, enter_msg) = View::<()>::handle_event(
        &editor_input,
        &mut element,
        &(),
        Event::KeyboardInput {
            event: enter_up_event,
            is_synthetic: false,
        },
        &mut ctx,
    );
    assert_eq!(enter_res, EventResult::Handled);
    assert_eq!(enter_msg, Some(KeyMsg::EnterUp));
}

#[test]
fn test_thumb_scroll_handler() {
    use crate::style::Rect;
    use crate::ui::widgets::button;
    let mut ctx = Context::new();

    #[derive(Debug, PartialEq, Clone)]
    struct ScrolledData {
        pct: f32,
        dragging: bool,
        y: f32,
    }

    let inner = button("test");
    let handled = inner.on_thumb_scroll(|_state, ctx| {
        Some(ScrolledData {
            pct: ctx.scroll_pct,
            dragging: ctx.is_dragging,
            y: ctx.thumb.y,
        })
    });

    let mut element = View::<()>::build(&handled, &mut ctx);
    let node = View::<()>::get_node(&handled, &element);

    // Matching node receives event
    let (res, msg) = View::<()>::handle_event(
        &handled,
        &mut element,
        &(),
        Event::ThumbScroll {
            node,
            context: ThumbScrollContext {
                thumb: Rect {
                    x: 95.0,
                    y: 45.0,
                    w: 5.0,
                    h: 20.0,
                },
                scroll_pct: 0.5,
                is_dragging: true,
            },
        },
        &mut ctx,
    );
    assert_eq!(res, EventResult::Handled);
    assert_eq!(
        msg,
        Some(ScrolledData {
            pct: 0.5,
            dragging: true,
            y: 45.0,
        })
    );

    // Unrelated node does not trigger handler
    let other_node = ctx.create_node();
    let (other_res, other_msg) = View::<()>::handle_event(
        &handled,
        &mut element,
        &(),
        Event::ThumbScroll {
            node: other_node,
            context: ThumbScrollContext {
                thumb: Rect::default(),
                scroll_pct: 0.0,
                is_dragging: false,
            },
        },
        &mut ctx,
    );
    assert_eq!(other_res, EventResult::Ignored);
    assert_eq!(other_msg, None);
}

/// `on_wheel` fires over its view only; of nested listeners the innermost
/// that returns a message takes the wheel, and one returning `None`
/// leaves it to the next one out.
#[test]
fn test_wheel_handler() {
    let mut ctx = Context::new();
    // Whether the inner listener takes the wheel.
    let view = row((
        row((text::<_, &'static str>("inner"),)).on_wheel(|takes: &bool, w| {
            takes.then_some(if w.delta_y < 0.0 {
                "inner down"
            } else {
                "inner up"
            })
        }),
    ))
    .on_wheel(|_, _| Some("outer"));
    let mut element = View::<bool>::build(&view, &mut ctx);
    let outer = View::<bool>::get_node(&view, &element);
    let inner = View::<bool>::get_node(&view.inner.children.0, &element.1.0);

    let mut wheel = |takes: bool, hit_nodes: Vec<Node>| {
        ctx.event_handled_node = None;
        ctx.wheel_claimed_by = None;
        let (res, msg) = view.handle_event(
            &mut element,
            &takes,
            Event::MouseWheel {
                delta_x: 0.0,
                delta_y: -20.0,
                is_touchpad: false,
                phase: winit::event::TouchPhase::Moved,
                hit_nodes,
            },
            &mut ctx,
        );
        let extra = ctx.drain_extra_messages::<&'static str>();
        assert!(extra.is_empty(), "only one listener answers: {extra:?}");
        (res, msg, ctx.wheel_claimed_by)
    };

    assert_eq!(
        wheel(true, vec![inner, outer]),
        (EventResult::Handled, Some("inner down"), Some(inner))
    );
    assert_eq!(
        wheel(false, vec![inner, outer]),
        (EventResult::Handled, Some("outer"), Some(outer))
    );
    assert_eq!(
        wheel(true, vec![outer]),
        (EventResult::Handled, Some("outer"), Some(outer))
    );
    assert_eq!(wheel(true, vec![]), (EventResult::Ignored, None, None));
}

#[test]
fn test_scroll_handler() {
    use crate::ui::widgets::button;
    let mut ctx = Context::new();

    let inner = button("test");
    let handled = inner.on_scroll(|_state, ctx| Some(ctx.scroll_y));

    let mut element = View::<()>::build(&handled, &mut ctx);
    let node = View::<()>::get_node(&handled, &element);

    let scroll_ctx = ScrollContext {
        scroll_x: 0.0,
        scroll_y: 120.0,
        max_scroll_x: 0.0,
        max_scroll_y: 500.0,
        viewport_w: 200.0,
        viewport_h: 300.0,
        content_w: 200.0,
        content_h: 800.0,
        scroll_pct_x: 0.0,
        scroll_pct_y: 0.24,
        delta_x: 0.0,
        delta_y: 20.0,
        source: ScrollSource::Wheel,
    };

    // Matching node receives event
    let (res, msg) = View::<()>::handle_event(
        &handled,
        &mut element,
        &(),
        Event::Scroll {
            node,
            context: scroll_ctx,
        },
        &mut ctx,
    );
    assert_eq!(res, EventResult::Handled);
    assert_eq!(msg, Some(120.0));

    // Unrelated node does not trigger handler
    let other_node = ctx.create_node();
    let (other_res, other_msg) = View::<()>::handle_event(
        &handled,
        &mut element,
        &(),
        Event::Scroll {
            node: other_node,
            context: scroll_ctx,
        },
        &mut ctx,
    );
    assert_eq!(other_res, EventResult::Ignored);
    assert_eq!(other_msg, None);
}

#[test]
fn test_scroll_context_helpers() {
    let top_start = ScrollContext {
        scroll_x: 0.0,
        scroll_y: 0.0,
        max_scroll_x: 300.0,
        max_scroll_y: 600.0,
        viewport_w: 100.0,
        viewport_h: 100.0,
        content_w: 400.0,
        content_h: 700.0,
        scroll_pct_x: 0.0,
        scroll_pct_y: 0.0,
        delta_x: 0.0,
        delta_y: 0.0,
        source: ScrollSource::Touchpad,
    };
    assert!(top_start.is_at_top());
    assert!(top_start.is_at_start());
    assert!(!top_start.is_at_bottom());
    assert!(!top_start.is_at_end());
    assert_eq!(top_start.scroll_pct(), 0.0);

    let bottom_end = ScrollContext {
        scroll_x: 300.0,
        scroll_y: 600.0,
        max_scroll_x: 300.0,
        max_scroll_y: 600.0,
        viewport_w: 100.0,
        viewport_h: 100.0,
        content_w: 400.0,
        content_h: 700.0,
        scroll_pct_x: 1.0,
        scroll_pct_y: 1.0,
        delta_x: 10.0,
        delta_y: 15.0,
        source: ScrollSource::Thumb,
    };
    assert!(!bottom_end.is_at_top());
    assert!(!bottom_end.is_at_start());
    assert!(bottom_end.is_at_bottom());
    assert!(bottom_end.is_at_end());
    assert_eq!(bottom_end.scroll_pct(), 1.0);
}

#[test]
fn test_scroll_context_from_node() {
    let mut ctx = Context::new();
    let node = ctx.create_node();

    node.update_constraints(&mut ctx, |c| {
        c.width = crate::style::Size::px(200.0);
        c.height = crate::style::Size::px(100.0);
        c.scroll.y = 50.0;
        c.scroll.x = 25.0;
    });

    // Compute layout
    ctx.root_attach(node);
    ctx.compute_layout(800.0, 600.0);

    let scroll_ctx = ScrollContext::from_node(node, &ctx, 10.0, 30.0, ScrollSource::Kinetic)
        .expect("ScrollContext should be generated for laid out node");

    assert_eq!(scroll_ctx.scroll_x, 25.0);
    assert_eq!(scroll_ctx.scroll_y, 50.0);
    assert_eq!(scroll_ctx.delta_x, 15.0);
    assert_eq!(scroll_ctx.delta_y, 20.0);
    assert_eq!(scroll_ctx.source, ScrollSource::Kinetic);
    assert_eq!(scroll_ctx.viewport_w, 200.0);
    assert_eq!(scroll_ctx.viewport_h, 100.0);
}

#[test]
fn test_mouse_button_discrimination_left_right_middle() {
    #[derive(Clone, Debug, PartialEq)]
    enum ClickMsg {
        Left,
        Right,
        Middle,
        Any,
    }

    let mut ctx = Context::new();
    let target = text::<_, ClickMsg>("Button")
        .on_event(EventKind::Click, |_| Some(ClickMsg::Left))
        .on_event(EventKind::RightClick, |_| Some(ClickMsg::Right))
        .on_event(EventKind::MiddleClick, |_| Some(ClickMsg::Middle));

    let mut element = View::<()>::build(&target, &mut ctx);
    let node = View::<()>::get_node(&target, &element);

    // 1. Right click: must fire RightClick, and MUST NOT fire Click
    let (down_res, down_msg) = View::<()>::handle_event(
        &target,
        &mut element,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Right,
            pressed: true,
            hit_nodes: vec![node],
            x: 10.0,
            y: 20.0,
        },
        &mut ctx,
    );
    // The right-click handler takes the press; nothing is sent yet.
    assert_eq!(down_res, EventResult::Handled);
    assert_eq!(down_msg, None);

    let (up_res, up_msg) = View::<()>::handle_event(
        &target,
        &mut element,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Right,
            pressed: false,
            hit_nodes: vec![node],
            x: 10.0,
            y: 20.0,
        },
        &mut ctx,
    );
    assert_eq!(up_res, EventResult::Handled);
    assert_eq!(up_msg, Some(ClickMsg::Right));

    // 2. Left click: must fire Left, and NOT Right
    let _ = View::<()>::handle_event(
        &target,
        &mut element,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Left,
            pressed: true,
            hit_nodes: vec![node],
            x: 10.0,
            y: 20.0,
        },
        &mut ctx,
    );
    let (l_res, l_msg) = View::<()>::handle_event(
        &target,
        &mut element,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Left,
            pressed: false,
            hit_nodes: vec![node],
            x: 10.0,
            y: 20.0,
        },
        &mut ctx,
    );
    assert_eq!(l_res, EventResult::Handled);
    assert_eq!(l_msg, Some(ClickMsg::Left));

    // 3. Middle click: must fire Middle
    let _ = View::<()>::handle_event(
        &target,
        &mut element,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Middle,
            pressed: true,
            hit_nodes: vec![node],
            x: 10.0,
            y: 20.0,
        },
        &mut ctx,
    );
    let (m_res, m_msg) = View::<()>::handle_event(
        &target,
        &mut element,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Middle,
            pressed: false,
            hit_nodes: vec![node],
            x: 10.0,
            y: 20.0,
        },
        &mut ctx,
    );
    assert_eq!(m_res, EventResult::Handled);
    assert_eq!(m_msg, Some(ClickMsg::Middle));

    // 4. ClickAny triggers on secondary button too
    let any_target =
        text::<_, ClickMsg>("AnyButton").on_event(EventKind::ClickAny, |_| Some(ClickMsg::Any));
    let mut any_element = View::<()>::build(&any_target, &mut ctx);
    let any_node = View::<()>::get_node(&any_target, &any_element);

    let _ = View::<()>::handle_event(
        &any_target,
        &mut any_element,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Right,
            pressed: true,
            hit_nodes: vec![any_node],
            x: 10.0,
            y: 20.0,
        },
        &mut ctx,
    );
    let (any_res, any_msg) = View::<()>::handle_event(
        &any_target,
        &mut any_element,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Right,
            pressed: false,
            hit_nodes: vec![any_node],
            x: 10.0,
            y: 20.0,
        },
        &mut ctx,
    );
    assert_eq!(any_res, EventResult::Handled);
    assert_eq!(any_msg, Some(ClickMsg::Any));
}

#[test]
fn test_mouse_handler_contextual_methods_and_payload() {
    #[derive(Clone, Debug, PartialEq)]
    enum ActionMsg {
        LeftClick(f32, f32),
        RightClick(f32, f32),
        AnyClick(winit::event::MouseButton, f32, f32),
        Down(winit::event::MouseButton),
        Up(winit::event::MouseButton),
    }

    let mut ctx = Context::new();
    let target = text::<_, ActionMsg>("Action")
        .on_click(|_state, mouse| Some(ActionMsg::LeftClick(mouse.x, mouse.y)))
        .on_right_click(|_state, mouse| Some(ActionMsg::RightClick(mouse.x, mouse.y)))
        .on_click_any(|_state, mouse| Some(ActionMsg::AnyClick(mouse.button, mouse.x, mouse.y)));

    let mut element = View::<()>::build(&target, &mut ctx);
    let node = View::<()>::get_node(&target, &element);

    // Right click down & up
    let (d_res, d_msg) = View::<()>::handle_event(
        &target,
        &mut element,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Right,
            pressed: true,
            hit_nodes: vec![node],
            x: 120.0,
            y: 45.0,
        },
        &mut ctx,
    );
    // The right-click handler takes the press; nothing is sent yet.
    assert_eq!(d_res, EventResult::Handled);
    assert_eq!(d_msg, None);

    let (u_res, u_msg) = View::<()>::handle_event(
        &target,
        &mut element,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Right,
            pressed: false,
            hit_nodes: vec![node],
            x: 120.0,
            y: 45.0,
        },
        &mut ctx,
    );
    assert_eq!(u_res, EventResult::Handled);
    // Inner on_right_click takes priority over outer on_click_any
    assert_eq!(u_msg, Some(ActionMsg::RightClick(120.0, 45.0)));

    // Left click down & up
    let _ = View::<()>::handle_event(
        &target,
        &mut element,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Left,
            pressed: true,
            hit_nodes: vec![node],
            x: 50.0,
            y: 25.0,
        },
        &mut ctx,
    );
    let (l_res, l_msg) = View::<()>::handle_event(
        &target,
        &mut element,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Left,
            pressed: false,
            hit_nodes: vec![node],
            x: 50.0,
            y: 25.0,
        },
        &mut ctx,
    );
    assert_eq!(l_res, EventResult::Handled);
    assert_eq!(l_msg, Some(ActionMsg::LeftClick(50.0, 25.0)));

    // Test on_mouse_down and on_mouse_up
    let down_up_target = text::<_, ActionMsg>("DownUp")
        .on_mouse_down(|_state, mouse| Some(ActionMsg::Down(mouse.button)))
        .on_mouse_up(|_state, mouse| Some(ActionMsg::Up(mouse.button)));
    let mut du_element = View::<()>::build(&down_up_target, &mut ctx);
    let du_node = View::<()>::get_node(&down_up_target, &du_element);

    let (du_d_res, du_d_msg) = View::<()>::handle_event(
        &down_up_target,
        &mut du_element,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Middle,
            pressed: true,
            hit_nodes: vec![du_node],
            x: 10.0,
            y: 10.0,
        },
        &mut ctx,
    );
    assert_eq!(du_d_res, EventResult::Handled);
    assert_eq!(
        du_d_msg,
        Some(ActionMsg::Down(winit::event::MouseButton::Middle))
    );

    let (du_u_res, du_u_msg) = View::<()>::handle_event(
        &down_up_target,
        &mut du_element,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Middle,
            pressed: false,
            hit_nodes: vec![du_node],
            x: 10.0,
            y: 10.0,
        },
        &mut ctx,
    );
    assert_eq!(du_u_res, EventResult::Handled);
    assert_eq!(
        du_u_msg,
        Some(ActionMsg::Up(winit::event::MouseButton::Middle))
    );
}

#[test]
fn test_mouse_event_context_helpers() {
    let mouse = MouseEventContext {
        button: winit::event::MouseButton::Right,
        x: 100.0,
        y: 200.0,
        modifiers: winit::keyboard::ModifiersState::SHIFT,
        click_count: 1,
    };

    assert!(!mouse.is_left());
    assert!(mouse.is_right());
    assert!(!mouse.is_middle());
    assert_eq!(mouse.pos(), (100.0, 200.0));
    assert!(mouse.shift());
    assert!(!mouse.control());
    assert!(!mouse.alt());
    assert!(!mouse.super_key());
}

/// Presses of the same button, close in time and place, count up; any
/// other press starts a new series.
#[test]
fn test_click_count() {
    use std::time::Duration;
    use winit::event::MouseButton::{Left, Right};
    let mut ctx = Context::new();
    let t0 = std::time::Instant::now();
    let ms = |n| t0 + Duration::from_millis(n);

    assert_eq!(ctx.click_count(), 1);
    assert_eq!(ctx.register_press(Left, (10.0, 10.0), ms(0)), 1);
    assert_eq!(ctx.register_press(Left, (12.0, 11.0), ms(200)), 2);
    assert_eq!(ctx.register_press(Left, (12.0, 11.0), ms(400)), 3);
    assert_eq!(ctx.click_count(), 3);
    // Too late
    assert_eq!(ctx.register_press(Left, (12.0, 11.0), ms(1000)), 1);
    // Too far
    assert_eq!(ctx.register_press(Left, (30.0, 11.0), ms(1100)), 1);
    // Another button
    assert_eq!(ctx.register_press(Right, (30.0, 11.0), ms(1200)), 1);
    assert_eq!(ctx.register_press(Left, (30.0, 11.0), ms(1300)), 1);
}

/// `on_double_click` and `EventKind::DoubleClick` fire on the release of
/// the second quick press, not on the first or the third.
#[test]
fn test_double_click() {
    use winit::event::MouseButton::Left;
    #[derive(Clone, Debug, PartialEq)]
    enum M {
        Double(u32),
        Kind,
    }
    fn run<V: View<(), Message = M>>(view: V) -> Vec<Option<M>> {
        let mut ctx = Context::new();
        let mut el = view.build(&mut ctx);
        let node = view.get_node(&el);
        let t0 = std::time::Instant::now();
        let mut out = Vec::new();
        for i in 0..3u64 {
            ctx.register_press(
                Left,
                (5.0, 5.0),
                t0 + std::time::Duration::from_millis(i * 150),
            );
            for pressed in [true, false] {
                let ev = Event::MouseInput {
                    button: Left,
                    pressed,
                    x: 5.0,
                    y: 5.0,
                    hit_nodes: vec![node],
                };
                let (_, msg) = view.handle_event(&mut el, &(), ev, &mut ctx);
                if !pressed {
                    out.push(msg);
                }
            }
        }
        view.teardown(&mut ctx, &mut el);
        out
    }

    assert_eq!(
        run(text::<_, M>("a").on_double_click(|_, m| Some(M::Double(m.click_count)))),
        vec![None, Some(M::Double(2)), None]
    );
    assert_eq!(
        run(text::<_, M>("b").on_event(EventKind::DoubleClick, |_| Some(M::Kind))),
        vec![None, Some(M::Kind), None]
    );
}

#[test]
fn test_mouse_button_chording() {
    let mut ctx = Context::new();
    let target = text::<_, (winit::event::MouseButton, bool)>("Chord")
        .on_mouse_down(|_state, mouse| Some((mouse.button, true)))
        .on_mouse_up(|_state, mouse| Some((mouse.button, false)));

    let mut element = View::<()>::build(&target, &mut ctx);
    let node = View::<()>::get_node(&target, &element);

    // Press Left button down
    let (_, msg) = View::<()>::handle_event(
        &target,
        &mut element,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Left,
            pressed: true,
            hit_nodes: vec![node],
            x: 10.0,
            y: 10.0,
        },
        &mut ctx,
    );
    assert_eq!(msg, Some((winit::event::MouseButton::Left, true)));

    // Press Right button down while Left is still held
    let (_, msg) = View::<()>::handle_event(
        &target,
        &mut element,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Right,
            pressed: true,
            hit_nodes: vec![node],
            x: 10.0,
            y: 10.0,
        },
        &mut ctx,
    );
    assert_eq!(msg, Some((winit::event::MouseButton::Right, true)));

    // Release Left button - Right button should still be tracked as pressed
    let (_, msg) = View::<()>::handle_event(
        &target,
        &mut element,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Left,
            pressed: false,
            hit_nodes: vec![node],
            x: 10.0,
            y: 10.0,
        },
        &mut ctx,
    );
    assert_eq!(msg, Some((winit::event::MouseButton::Left, false)));

    // Release Right button
    let (_, msg) = View::<()>::handle_event(
        &target,
        &mut element,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Right,
            pressed: false,
            hit_nodes: vec![node],
            x: 10.0,
            y: 10.0,
        },
        &mut ctx,
    );
    assert_eq!(msg, Some((winit::event::MouseButton::Right, false)));
}

/// Moves the pointer over `hit_nodes`, and returns every message this sends.
fn hover_messages<V: View<(), Message = &'static str>>(
    view: &V,
    element: &mut V::Element,
    ctx: &mut Context,
    hit_nodes: Vec<Node>,
) -> Vec<&'static str> {
    ctx.event_handled_node = None;
    let event = Event::CursorMoved {
        x: 0.0,
        y: 0.0,
        delta_x: 0.0,
        delta_y: 0.0,
        hit_nodes,
    };
    let (_, msg) = view.handle_event(element, &(), event, ctx);
    let mut msgs: Vec<_> = msg.into_iter().collect();
    msgs.extend(ctx.drain_extra_messages::<&'static str>());
    msgs
}

/// `HoverIn` and `HoverOut` on one view both fire, in whichever order they are
/// attached, even when the pointer stays for a single move.
#[test]
fn test_chained_hover_in_and_out() {
    fn check<V: View<(), Message = &'static str>>(view: V) {
        let mut ctx = Context::new();
        let mut el = view.build(&mut ctx);
        let node = view.get_node(&el);
        for _ in 0..2 {
            assert_eq!(hover_messages(&view, &mut el, &mut ctx, vec![node]), ["in"]);
            assert!(hover_messages(&view, &mut el, &mut ctx, vec![node]).is_empty());
            assert_eq!(hover_messages(&view, &mut el, &mut ctx, vec![]), ["out"]);
            // A single move inside.
            assert_eq!(hover_messages(&view, &mut el, &mut ctx, vec![node]), ["in"]);
            assert_eq!(hover_messages(&view, &mut el, &mut ctx, vec![]), ["out"]);
        }
    }

    let label = || text::<_, &'static str>("Hover");
    check(
        label()
            .on_event(EventKind::HoverIn, |_| Some("in"))
            .on_event(EventKind::HoverOut, |_| Some("out")),
    );
    check(
        label()
            .on_event(EventKind::HoverOut, |_| Some("out"))
            .on_event(EventKind::HoverIn, |_| Some("in")),
    );
}

/// One move may cross the edges of nested views: each is told.
#[test]
fn test_nested_hover_crossed_in_one_move() {
    let mut ctx = Context::new();
    let child = text::<_, &'static str>("Child")
        .on_event(EventKind::HoverIn, |_| Some("child in"))
        .on_event(EventKind::HoverOut, |_| Some("child out"));
    let view = row((child,))
        .on_event(EventKind::HoverIn, |_| Some("parent in"))
        .on_event(EventKind::HoverOut, |_| Some("parent out"));
    let mut el = View::<()>::build(&view, &mut ctx);
    let parent = View::<()>::get_node(&view, &el);
    let child = parent.children(&ctx)[0];

    assert_eq!(
        hover_messages(&view, &mut el, &mut ctx, vec![child, parent]),
        ["child in", "parent in"]
    );
    assert_eq!(
        hover_messages(&view, &mut el, &mut ctx, vec![parent]),
        ["child out"]
    );
    assert_eq!(
        hover_messages(&view, &mut el, &mut ctx, vec![child, parent]),
        ["child in"]
    );
    assert_eq!(
        hover_messages(&view, &mut el, &mut ctx, vec![]),
        ["child out", "parent out"]
    );
}
