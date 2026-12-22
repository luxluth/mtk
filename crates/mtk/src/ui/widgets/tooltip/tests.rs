use super::*;
use crate::ui::widgets::button;

#[test]
fn test_tooltip_defaults() {
    let t = tooltip(button::<_, ()>("Save"), "Save file");
    assert_eq!(t.text, "Save file");
    assert_eq!(t.placement, TooltipPlacement::Top);
    assert_eq!(t.offset, 6.0);
    assert_eq!(t.delay, Duration::ZERO);
    assert_eq!(t.enter_duration, Duration::from_millis(150));
    assert_eq!(t.exit_duration, Duration::from_millis(150));
    assert_eq!(t.animation, TooltipAnimation::FadeAndScale);
    assert!(t.custom_style.is_none());
    assert!(t.override_style.is_none());
}

#[test]
fn test_tooltip_builder_chaining() {
    let t = tooltip(button::<_, ()>("Delete"), "Delete item")
        .placement(TooltipPlacement::BottomEnd)
        .offset(10.0)
        .delay_ms(300)
        .enter_duration_ms(200)
        .exit_duration_ms(100)
        .animation(TooltipAnimation::Fade)
        .style(Style::new().bg_color(rgb!(220, 38, 38)));

    assert_eq!(t.placement, TooltipPlacement::BottomEnd);
    assert_eq!(t.offset, 10.0);
    assert_eq!(t.delay, Duration::from_millis(300));
    assert_eq!(t.enter_duration, Duration::from_millis(200));
    assert_eq!(t.exit_duration, Duration::from_millis(100));
    assert_eq!(t.animation, TooltipAnimation::Fade);
    assert!(t.custom_style.is_some());
}

#[test]
fn test_tooltip_style_merge() {
    let custom = Style::new().bg_color(rgb!(255, 0, 0)).corner_radius(8.0);
    let t = tooltip(button::<_, ()>("Action"), "Hint").style(custom);
    let resolved = t.resolve_style();

    // Overridden properties
    assert_eq!(resolved.base_effects.background_color(), rgb!(255, 0, 0));
    assert_eq!(
        resolved.base_effects.border.radius.tl,
        crate::style::Length::Px(8.0)
    );

    // Preserved defaults
    assert_eq!(
        resolved.base_constraints.padding.left,
        crate::style::Length::Px(8.0)
    );
    assert_eq!(
        resolved.base_constraints.padding.top,
        crate::style::Length::Px(4.0)
    );
    assert_eq!(resolved.base_constraints.z_index, 3000);
    assert_eq!(resolved.base_text_style.color, clr!(white));
    assert_eq!(
        resolved.base_text_style.font_size,
        crate::style::Length::Px(11.0)
    );
}

#[test]
fn test_tooltip_style_override() {
    let overhaul = Style::new().bg_color(clr!(black)).padding(Edges::all(16.0));
    let t = tooltip(button::<_, ()>("Action"), "Hint").override_style(overhaul);
    let resolved = t.resolve_style();

    assert_eq!(resolved.base_effects.background_color(), clr!(black));
    assert_eq!(
        resolved.base_constraints.padding.left,
        crate::style::Length::Px(16.0)
    );
    assert_eq!(resolved.base_constraints.z_index, 0);
    assert_eq!(
        resolved.base_constraints.border.top,
        crate::style::Length::Px(0.0)
    );
}

#[test]
fn test_tooltip_compute_positions() {
    let pw = 100.0;
    let ph = 40.0;
    let tw = 60.0;
    let th = 20.0;
    let offset = 8.0;

    // Top
    let pos_top = compute_absolute_position(TooltipPlacement::Top, offset, pw, ph, tw, th);
    if let PositionStrategy::Absolute { left, top, .. } = pos_top {
        assert_eq!(left, crate::style::Length::Px((100.0 - 60.0) / 2.0));
        assert_eq!(top, crate::style::Length::Px(-(20.0 + 8.0)));
    } else {
        panic!("Expected absolute position");
    }

    // Bottom
    let pos_bot = compute_absolute_position(TooltipPlacement::Bottom, offset, pw, ph, tw, th);
    if let PositionStrategy::Absolute { left, top, .. } = pos_bot {
        assert_eq!(left, crate::style::Length::Px(20.0));
        assert_eq!(top, crate::style::Length::Px(48.0));
    } else {
        panic!("Expected absolute position");
    }

    // Left
    let pos_left = compute_absolute_position(TooltipPlacement::Left, offset, pw, ph, tw, th);
    if let PositionStrategy::Absolute { top, left, .. } = pos_left {
        assert_eq!(top, crate::style::Length::Px(10.0));
        assert_eq!(left, crate::style::Length::Px(-(60.0 + 8.0)));
    } else {
        panic!("Expected absolute position");
    }

    // Right
    let pos_right = compute_absolute_position(TooltipPlacement::Right, offset, pw, ph, tw, th);
    if let PositionStrategy::Absolute { top, left, .. } = pos_right {
        assert_eq!(top, crate::style::Length::Px(10.0));
        assert_eq!(left, crate::style::Length::Px(108.0));
    } else {
        panic!("Expected absolute position");
    }
}

#[test]
fn test_tooltip_lifecycle_hover_and_dismiss() {
    let mut ctx = Context::new();
    let btn = button::<_, ()>("Click").on_click(());
    let t = tooltip(btn, "Helpful Tip")
        .delay(Duration::ZERO)
        .animation(TooltipAnimation::None);

    let mut el = View::<()>::build(&t, &mut ctx);
    let node = View::<()>::get_node(&t, &el);

    assert!(!el.is_attached);

    // Hover over node
    let _ = View::<()>::handle_event(
        &t,
        &mut el,
        &(),
        Event::CursorMoved {
            x: 10.0,
            y: 10.0,
            delta_x: 0.0,
            delta_y: 0.0,
            hit_nodes: vec![node],
        },
        &mut ctx,
    );

    assert!(el.is_hovered);
    assert!(el.is_attached);
    assert_eq!(el.anim_progress.get(), 1.0);

    // Mouse click dismisses immediately
    let _ = View::<()>::handle_event(
        &t,
        &mut el,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Left,
            pressed: true,
            x: 10.0,
            y: 10.0,
            hit_nodes: vec![node],
        },
        &mut ctx,
    );

    assert!(!el.is_hovered);
    assert!(!el.is_attached);

    View::<()>::teardown(&t, &mut ctx, &mut el);
}

#[test]
fn test_tooltip_fade_and_scale_animation_lifecycle() {
    let mut ctx = Context::new();
    let btn = button::<_, ()>("Click").on_click(());
    let t = tooltip(btn, "Helpful Tip")
        .delay(Duration::ZERO)
        .enter_duration_ms(100)
        .exit_duration_ms(100)
        .animation(TooltipAnimation::FadeAndScale);

    let mut el = View::<()>::build(&t, &mut ctx);
    let node = View::<()>::get_node(&t, &el);

    assert_eq!(el.anim_phase, TooltipAnimPhase::Hidden);
    assert!(!el.is_attached);

    // 1. Mouse hover enters
    let _ = View::<()>::handle_event(
        &t,
        &mut el,
        &(),
        Event::CursorMoved {
            x: 10.0,
            y: 10.0,
            delta_x: 0.0,
            delta_y: 0.0,
            hit_nodes: vec![node],
        },
        &mut ctx,
    );

    assert!(el.is_hovered);
    assert!(el.is_attached);
    assert_eq!(el.anim_phase, TooltipAnimPhase::Entering);

    // 2. Tick while entering
    el.anim_start = Instant::now() - Duration::from_millis(50);
    let _ = View::<()>::handle_event(&t, &mut el, &(), Event::Tick { dt: 0.05 }, &mut ctx);

    assert_eq!(el.anim_phase, TooltipAnimPhase::Entering);
    let mid_progress = el.anim_progress.get();
    assert!(mid_progress > 0.1 && mid_progress < 0.99);

    // 3. Tick after enter duration completes
    el.anim_start = Instant::now() - Duration::from_millis(150);
    let _ = View::<()>::handle_event(&t, &mut el, &(), Event::Tick { dt: 0.1 }, &mut ctx);

    assert_eq!(el.anim_phase, TooltipAnimPhase::Visible);
    assert_eq!(el.anim_progress.get(), 1.0);

    // 4. Mouse leaves anchor node
    let _ = View::<()>::handle_event(
        &t,
        &mut el,
        &(),
        Event::CursorMoved {
            x: 999.0,
            y: 999.0,
            delta_x: 0.0,
            delta_y: 0.0,
            hit_nodes: vec![],
        },
        &mut ctx,
    );

    assert!(!el.is_hovered);
    assert!(el.is_attached);
    assert_eq!(el.anim_phase, TooltipAnimPhase::Exiting);

    // 5. Tick after exit duration completes
    el.anim_start = Instant::now() - Duration::from_millis(300);
    let _ = View::<()>::handle_event(&t, &mut el, &(), Event::Tick { dt: 0.15 }, &mut ctx);

    assert_eq!(el.anim_phase, TooltipAnimPhase::Hidden);
    assert!(!el.is_attached);

    View::<()>::teardown(&t, &mut ctx, &mut el);
}

#[test]
fn test_tooltip_delayed_hover_lifecycle() {
    let mut ctx = Context::new();
    let btn = button::<_, ()>("Click").on_click(());
    let t = tooltip(btn, "Delayed Hint")
        .delay_ms(200)
        .enter_duration_ms(100)
        .animation(TooltipAnimation::Fade);

    let mut el = View::<()>::build(&t, &mut ctx);
    let node = View::<()>::get_node(&t, &el);

    // Hover over node at t = 0
    let _ = View::<()>::handle_event(
        &t,
        &mut el,
        &(),
        Event::CursorMoved {
            x: 10.0,
            y: 10.0,
            delta_x: 0.0,
            delta_y: 0.0,
            hit_nodes: vec![node],
        },
        &mut ctx,
    );

    assert!(el.is_hovered);
    assert!(!el.is_attached);
    assert_eq!(el.anim_phase, TooltipAnimPhase::Hidden);

    // Tick before delay has passed (100ms < 200ms)
    el.hover_start = Some(Instant::now() - Duration::from_millis(100));
    let _ = View::<()>::handle_event(&t, &mut el, &(), Event::Tick { dt: 0.016 }, &mut ctx);

    assert!(!el.is_attached);
    assert_eq!(el.anim_phase, TooltipAnimPhase::Hidden);

    // Tick after delay has passed (250ms >= 200ms)
    el.hover_start = Some(Instant::now() - Duration::from_millis(250));
    let _ = View::<()>::handle_event(&t, &mut el, &(), Event::Tick { dt: 0.016 }, &mut ctx);

    assert!(el.is_attached);
    assert_eq!(el.anim_phase, TooltipAnimPhase::Entering);

    View::<()>::teardown(&t, &mut ctx, &mut el);
}
