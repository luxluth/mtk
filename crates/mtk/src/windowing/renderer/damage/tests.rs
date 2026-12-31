use super::*;
use crate::style::{PositionStrategy, Size, Style};
use crate::{Color, Context};

#[test]
fn test_stable_focus_and_full_direct_no_ping_pong() {
    let mut ctx = Context::new();
    let root = ctx.create_node();
    Style::new()
        .width(Size::px(200.0))
        .height(Size::px(200.0))
        .bg_color(Color::from_rgba8(10, 10, 10, 255))
        .apply_to_node(&mut ctx, root);
    ctx.root_attach(root);

    let focused = ctx.create_node();
    Style::new()
        .position(PositionStrategy::absolute().left(10.0).top(10.0))
        .width(Size::px(40.0))
        .height(Size::px(20.0))
        .bg_color(Color::from_rgba8(80, 80, 80, 255))
        .apply_to_node(&mut ctx, focused);
    root.append(&mut ctx, focused);

    let big = ctx.create_node();
    Style::new()
        .position(PositionStrategy::absolute().left(0.0).top(0.0))
        .width(Size::px(180.0))
        .height(Size::px(180.0))
        .bg_color(Color::from_rgba8(30, 30, 30, 255))
        .apply_to_node(&mut ctx, big);
    root.append(&mut ctx, big);

    ctx.focused_node = Some(focused);
    ctx.compute_layout(200.0, 200.0);
    ctx.build_render_list(Rect {
        x: 0.0,
        y: 0.0,
        w: 200.0,
        h: 200.0,
    });
    let cmds: Vec<_> = ctx.render_list().collect();

    let mut tracker = DamageTracker::default();
    let empty = HashSet::new();

    // 1. Initial frame -> WarmScene
    assert!(matches!(
        tracker.compute_damage(
            &ctx,
            &cmds,
            &[],
            &empty,
            &[],
            200,
            200,
            1.0,
            1,
            false,
            false,
            |_| ()
        ),
        DamageDecision::WarmScene
    ));

    // 2. Stable focused_node -> Unchanged (must not damage focused node)
    assert!(matches!(
        tracker.compute_damage(
            &ctx,
            &cmds,
            &[],
            &empty,
            &[],
            200,
            200,
            1.0,
            1,
            false,
            false,
            |_| ()
        ),
        DamageDecision::Unchanged
    ));

    // 3. Consecutive >50% damage frames stay in FullDirect (no WarmScene ping-pong)
    let mut big_dirty = HashSet::new();
    big_dirty.insert(big);
    assert!(matches!(
        tracker.compute_damage(
            &ctx,
            &cmds,
            &[],
            &big_dirty,
            &[],
            200,
            200,
            1.0,
            1,
            false,
            false,
            |_| ()
        ),
        DamageDecision::FullDirect
    ));
    assert!(matches!(
        tracker.compute_damage(
            &ctx,
            &cmds,
            &[],
            &big_dirty,
            &[],
            200,
            200,
            1.0,
            1,
            false,
            false,
            |_| ()
        ),
        DamageDecision::FullDirect
    ));

    // 4. Once damage drops <=50%, warms SceneTarget once then goes Partial
    let mut small_dirty = HashSet::new();
    small_dirty.insert(focused);
    assert!(matches!(
        tracker.compute_damage(
            &ctx,
            &cmds,
            &[],
            &small_dirty,
            &[],
            200,
            200,
            1.0,
            1,
            false,
            false,
            |_| ()
        ),
        DamageDecision::WarmScene
    ));
    assert!(matches!(
        tracker.compute_damage(
            &ctx,
            &cmds,
            &[],
            &small_dirty,
            &[],
            200,
            200,
            1.0,
            1,
            false,
            false,
            |_| ()
        ),
        DamageDecision::Partial(_)
    ));
}

#[test]
fn test_transparent_container_dirty_effects_does_not_damage() {
    let mut ctx = Context::new();
    let root = ctx.create_node();
    Style::new()
        .width(Size::px(200.0))
        .height(Size::px(200.0))
        .bg_color(Color::from_rgba8(10, 10, 10, 255))
        .apply_to_node(&mut ctx, root);
    ctx.root_attach(root);

    let wrapper = ctx.create_node();
    Style::new()
        .width(Size::px(180.0))
        .height(Size::px(180.0))
        .apply_to_node(&mut ctx, wrapper);
    root.append(&mut ctx, wrapper);

    ctx.compute_layout(200.0, 200.0);
    ctx.build_render_list(Rect {
        x: 0.0,
        y: 0.0,
        w: 200.0,
        h: 200.0,
    });
    let cmds: Vec<_> = ctx.render_list().collect();

    let mut tracker = DamageTracker::default();
    let empty = HashSet::new();
    assert!(matches!(
        tracker.compute_damage(
            &ctx,
            &cmds,
            &[],
            &empty,
            &[],
            200,
            200,
            1.0,
            1,
            false,
            false,
            |_| ()
        ),
        DamageDecision::WarmScene
    ));

    let mut dirty = HashSet::new();
    dirty.insert(wrapper);
    assert!(matches!(
        tracker.compute_damage(
            &ctx,
            &cmds,
            &[],
            &dirty,
            &[],
            200,
            200,
            1.0,
            1,
            false,
            false,
            |_| ()
        ),
        DamageDecision::Unchanged
    ));
}

#[test]
fn test_add_remove_without_reorder_stays_partial_and_swap_warms_scene() {
    let mut ctx = Context::new();
    let root = ctx.create_node();
    Style::new()
        .width(Size::px(200.0))
        .height(Size::px(200.0))
        .bg_color(Color::from_rgba8(10, 10, 10, 255))
        .apply_to_node(&mut ctx, root);
    ctx.root_attach(root);

    let a = ctx.create_node();
    Style::new()
        .position(PositionStrategy::absolute().left(10.0).top(10.0))
        .width(Size::px(30.0))
        .height(Size::px(20.0))
        .bg_color(Color::from_rgba8(100, 100, 100, 255))
        .apply_to_node(&mut ctx, a);
    root.append(&mut ctx, a);

    let b = ctx.create_node();
    Style::new()
        .position(PositionStrategy::absolute().left(10.0).top(40.0))
        .width(Size::px(30.0))
        .height(Size::px(20.0))
        .bg_color(Color::from_rgba8(120, 120, 120, 255))
        .apply_to_node(&mut ctx, b);
    root.append(&mut ctx, b);

    macro_rules! rebuild {
        ($ctx:expr) => {{
            $ctx.compute_layout(200.0, 200.0);
            $ctx.build_render_list(Rect {
                x: 0.0,
                y: 0.0,
                w: 200.0,
                h: 200.0,
            });
            $ctx.render_list().collect::<Vec<_>>()
        }};
    }

    let cmds = rebuild!(ctx);
    let mut tracker = DamageTracker::default();
    let empty = HashSet::new();
    assert!(matches!(
        tracker.compute_damage(
            &ctx,
            &cmds,
            &[],
            &empty,
            &[],
            200,
            200,
            1.0,
            1,
            false,
            false,
            |_| ()
        ),
        DamageDecision::WarmScene
    ));

    // Add child c at end -> Partial
    let c = ctx.create_node();
    Style::new()
        .position(PositionStrategy::absolute().left(10.0).top(70.0))
        .width(Size::px(30.0))
        .height(Size::px(20.0))
        .bg_color(Color::from_rgba8(140, 140, 140, 255))
        .apply_to_node(&mut ctx, c);
    root.append(&mut ctx, c);
    let cmds = rebuild!(ctx);
    assert!(matches!(
        tracker.compute_damage(
            &ctx,
            &cmds,
            &[],
            &empty,
            &[],
            200,
            200,
            1.0,
            1,
            false,
            false,
            |_| ()
        ),
        DamageDecision::Partial(_)
    ));

    // Remove child b -> Partial
    b.remove(&mut ctx);
    let cmds = rebuild!(ctx);
    assert!(matches!(
        tracker.compute_damage(
            &ctx,
            &cmds,
            &[],
            &empty,
            &[],
            200,
            200,
            1.0,
            1,
            false,
            false,
            |_| ()
        ),
        DamageDecision::Partial(_)
    ));

    // Reorder c before a -> WarmScene
    c.put_before(&mut ctx, a);
    let cmds = rebuild!(ctx);
    assert!(matches!(
        tracker.compute_damage(
            &ctx,
            &cmds,
            &[],
            &empty,
            &[],
            200,
            200,
            1.0,
            1,
            false,
            false,
            |_| ()
        ),
        DamageDecision::WarmScene
    ));
}

#[test]
fn test_scrollbar_scroll_damages_only_scrollbar_strip() {
    let mut ctx = Context::new();
    let root = ctx.create_node();
    Style::new()
        .width(Size::px(200.0))
        .height(Size::px(200.0))
        .overflow(crate::Overflow::Scroll)
        .apply_to_node(&mut ctx, root);
    root.set_scrollbar_style(
        &mut ctx,
        crate::ScrollbarStyle {
            width: 6.0,
            margin: 2.0,
            visibility: crate::style::ScrollbarVisibility::Auto,
            ..Default::default()
        },
    );
    ctx.root_attach(root);

    let child = ctx.create_node();
    Style::new()
        .width(Size::px(100.0))
        .height(Size::px(500.0))
        .apply_to_node(&mut ctx, child);
    root.append(&mut ctx, child);

    macro_rules! rebuild {
        () => {{
            ctx.compute_layout(200.0, 200.0);
            ctx.build_render_list(Rect {
                x: 0.0,
                y: 0.0,
                w: 200.0,
                h: 200.0,
            });
            ctx.render_list().collect::<Vec<_>>()
        }};
    }

    let cmds = rebuild!();
    let mut tracker = DamageTracker::default();
    let empty = HashSet::new();
    assert!(matches!(
        tracker.compute_damage(
            &ctx,
            &cmds,
            &[],
            &empty,
            &[],
            200,
            200,
            1.0,
            1,
            false,
            false,
            |_| ()
        ),
        DamageDecision::WarmScene
    ));

    root.update_constraints(&mut ctx, |c| c.scroll.y = 120.0);
    let cmds = rebuild!();
    let decision = tracker.compute_damage(
        &ctx,
        &cmds,
        &[],
        &empty,
        &[],
        200,
        200,
        1.0,
        1,
        false,
        false,
        |_| (),
    );
    match decision {
        DamageDecision::Partial(rects) => {
            assert_eq!(rects.len(), 1);
            assert!(rects[0].x >= 188 && rects[0].w <= 16);
        }
        other => panic!("expected Partial scrollbar strip damage, got {other:?}"),
    }
}

#[test]
fn test_zero_opacity_subtree_and_scrollbar_culled_from_damage() {
    let mut ctx = Context::new();
    let root = ctx.create_node();
    Style::new()
        .width(Size::px(200.0))
        .height(Size::px(200.0))
        .bg_color(Color::from_rgba8(10, 10, 10, 255))
        .apply_to_node(&mut ctx, root);
    ctx.root_attach(root);

    let hidden_scroll = ctx.create_node();
    Style::new()
        .width(Size::px(200.0))
        .height(Size::px(200.0))
        .bg_color(Color::from_rgba8(40, 40, 40, 255))
        .opacity(0.0)
        .overflow(crate::Overflow::Scroll)
        .apply_to_node(&mut ctx, hidden_scroll);
    hidden_scroll.set_scrollbar_style(
        &mut ctx,
        crate::ScrollbarStyle {
            width: 6.0,
            margin: 2.0,
            visibility: crate::style::ScrollbarVisibility::Always,
            ..Default::default()
        },
    );
    root.append(&mut ctx, hidden_scroll);

    let child = ctx.create_node();
    Style::new()
        .width(Size::px(100.0))
        .height(Size::px(400.0))
        .bg_color(Color::from_rgba8(200, 100, 100, 255))
        .apply_to_node(&mut ctx, child);
    hidden_scroll.append(&mut ctx, child);

    macro_rules! rebuild {
        () => {{
            ctx.compute_layout(200.0, 200.0);
            ctx.build_render_list(Rect {
                x: 0.0,
                y: 0.0,
                w: 200.0,
                h: 200.0,
            });
            ctx.render_list().collect::<Vec<_>>()
        }};
    }

    let cmds = rebuild!();
    let mut tracker = DamageTracker::default();
    let empty = HashSet::new();
    assert!(matches!(
        tracker.compute_damage(
            &ctx,
            &cmds,
            &[],
            &empty,
            &[],
            200,
            200,
            1.0,
            1,
            false,
            false,
            |_| ()
        ),
        DamageDecision::WarmScene
    ));

    hidden_scroll.update_constraints(&mut ctx, |c| c.scroll.y = 100.0);
    let cmds = rebuild!();
    let mut dirty = HashSet::new();
    dirty.insert(child);
    assert!(matches!(
        tracker.compute_damage(
            &ctx,
            &cmds,
            &[],
            &dirty,
            &[],
            200,
            200,
            1.0,
            1,
            false,
            false,
            |_| ()
        ),
        DamageDecision::Unchanged
    ));
}
