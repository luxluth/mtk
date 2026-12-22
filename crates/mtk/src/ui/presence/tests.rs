use super::*;
use crate::style::{PositionStrategy, Size, Style};
use crate::ui::style::ViewStyleExt;
use crate::ui::widgets::text;

#[test]
fn test_presence_initial_hidden_and_enter() {
    let mut ctx = Context::new();
    let p_hidden = presence(false, text::<_, ()>("Content"))
        .enter(Motion::fade_in())
        .duration_ms(200.0);
    let p_visible = presence(true, text::<_, ()>("Content"))
        .enter(Motion::fade_in())
        .duration_ms(200.0);

    let mut el = View::<()>::build(&p_hidden, &mut ctx);
    assert!(el.child.is_none());
    assert!(!View::<()>::get_node(&p_hidden, &el).is_valid());

    View::<()>::rebuild(&p_visible, &p_hidden, &mut ctx, &mut el);
    assert!(el.child.is_some());
    assert!(el.is_entering);
    assert!(View::<()>::get_node(&p_visible, &el).is_valid());

    let node = el.child.as_ref().unwrap().0;
    let eff = node.get_effects(&ctx).unwrap();
    assert_eq!(eff.opacity, 0.0);

    // Advance past completion
    std::thread::sleep(std::time::Duration::from_millis(250));
    View::<()>::handle_event(&p_visible, &mut el, &(), Event::Tick { dt: 0.25 }, &mut ctx);

    let eff_after = node.get_effects(&ctx).unwrap();
    assert_eq!(eff_after.opacity, 1.0);
    assert_eq!(eff_after.transform.scale[0], 1.0);
}

#[test]
fn test_presence_slide_keeps_the_child_in_flow() {
    // A sliding child keeps its layout slot (siblings don't jump) and is
    // moved by translation; frames leave layout clean.
    let mut ctx = Context::new();
    let hidden = presence(false, text::<_, ()>("Sliding"))
        .enter(Motion::slide_in_right())
        .duration_ms(200.0);
    let shown = presence(true, text::<_, ()>("Sliding"))
        .enter(Motion::slide_in_right())
        .duration_ms(200.0);
    let root = ctx.create_node();
    root.update_constraints(&mut ctx, |c| {
        c.width = crate::style::Size::px(400.0);
        c.height = crate::style::Size::px(100.0);
    });
    ctx.root_attach(root);
    let mut el = View::<()>::build(&hidden, &mut ctx);
    el.parent_node = Some(root);
    View::<()>::rebuild(&shown, &hidden, &mut ctx, &mut el);
    let node = el.child.as_ref().unwrap().0;
    assert_eq!(
        node.get_constraints(&ctx).unwrap().positioning,
        PositionStrategy::Inflow
    );
    ctx.compute_layout(400.0, 100.0);
    let (w, h) = resolve_node_bounds(&ctx, node);
    let x = node.get_effects(&ctx).unwrap().transform.translate[0].as_px();
    assert!(x.unwrap() > 0.0);

    Motion::slide_in_right().apply(&mut ctx, node, 0.5, w, h);
    assert!(!ctx.layout.is_dirty(node.0));
    Motion::slide_in_right().apply(&mut ctx, node, 1.0, w, h);
    assert!(node.get_effects(&ctx).unwrap().transform.is_identity());
}

#[test]
fn test_presence_exit_and_deferred_unmount() {
    let mut ctx = Context::new();
    let p_visible = presence(true, text::<_, ()>("Goodbye"))
        .exit(Motion::fade_out())
        .duration_ms(200.0);
    let p_hidden = presence(false, text::<_, ()>("Goodbye"))
        .exit(Motion::fade_out())
        .duration_ms(200.0);

    let mut el = View::<()>::build(&p_visible, &mut ctx);
    assert!(el.child.is_some());
    assert!(View::<()>::get_node(&p_visible, &el).is_valid());

    // When switching to hidden, node moves to outgoing and stays alive
    View::<()>::rebuild(&p_hidden, &p_visible, &mut ctx, &mut el);
    assert!(el.child.is_none());
    assert!(el.outgoing.is_some());
    assert!(View::<()>::get_node(&p_hidden, &el).is_valid());

    let out_node = el.outgoing.as_ref().unwrap().0;
    // A fade-out at progress 0 is the default look, which needs no effects entry.
    let eff = out_node.get_effects(&ctx).unwrap_or_default();
    assert_eq!(eff.opacity, 1.0);

    // Advance past duration
    std::thread::sleep(std::time::Duration::from_millis(250));
    View::<()>::handle_event(&p_hidden, &mut el, &(), Event::Tick { dt: 0.25 }, &mut ctx);

    // Deferred unmount now tears down and destroys outgoing node
    assert!(el.outgoing.is_none());
    assert!(!View::<()>::get_node(&p_hidden, &el).is_valid());
}

#[test]
fn test_presence_preserves_child_dimensions_and_no_container() {
    let mut ctx = Context::new();
    let styled_text = text::<_, ()>("Fill Item").style(
        Style::new()
            .width(Size::Fill)
            .height(Size::px(40.0))
            .flex_grow(2.0),
    );
    let p = presence(true, styled_text);
    let el = View::<()>::build(&p, &mut ctx);
    let node = View::<()>::get_node(&p, &el);

    // Verify the node returned is the child node directly with its own constraints preserved
    let cons = node.get_constraints(&ctx).unwrap();
    assert_eq!(cons.width, Size::Fill);
    assert_eq!(cons.height, Size::px(40.0));
    assert_eq!(cons.flex_grow, 2.0);
}

#[test]
fn test_presence_in_container_does_not_stay_in_tree_when_hidden() {
    use crate::ui::widgets::column;

    let mut ctx = Context::new();
    let v1 = column((
        text::<_, ()>("Header"),
        presence(false, text::<_, ()>("Hidden Banner")),
        text::<_, ()>("Footer"),
    ));

    let mut el = View::<()>::build(&v1, &mut ctx);
    let parent = View::<()>::get_node(&v1, &el);

    // Presence is hidden: only Header and Footer must be in the layout tree!
    let children1 = parent.children(&ctx);
    assert_eq!(children1.len(), 2);
    assert_eq!(children1[0].get_text(&ctx), Some("Header"));
    assert_eq!(children1[1].get_text(&ctx), Some("Footer"));

    // Rebuild: show the banner with instant duration
    let v2 = column((
        text::<_, ()>("Header"),
        presence(true, text::<_, ()>("Hidden Banner")).duration_ms(0.0),
        text::<_, ()>("Footer"),
    ));
    View::<()>::rebuild(&v2, &v1, &mut ctx, &mut el);

    let children2 = parent.children(&ctx);
    assert_eq!(children2.len(), 3);
    assert_eq!(children2[0].get_text(&ctx), Some("Header"));
    assert_eq!(children2[1].get_text(&ctx), Some("Hidden Banner"));
    assert_eq!(children2[2].get_text(&ctx), Some("Footer"));

    // Rebuild: hide again with instant duration
    let v3 = column((
        text::<_, ()>("Header"),
        presence(false, text::<_, ()>("Hidden Banner")).duration_ms(0.0),
        text::<_, ()>("Footer"),
    ));
    View::<()>::rebuild(&v3, &v2, &mut ctx, &mut el);

    let children3 = parent.children(&ctx);
    assert_eq!(children3.len(), 2);
    assert_eq!(children3[0].get_text(&ctx), Some("Header"));
    assert_eq!(children3[1].get_text(&ctx), Some("Footer"));

    View::<()>::teardown(&v3, &mut ctx, &mut el);
}

#[test]
fn test_presence_animated_exit_unmount_in_container() {
    use crate::ui::widgets::column;

    let mut ctx = Context::new();
    let v1 = column((
        text::<_, ()>("Header"),
        presence(true, text::<_, ()>("Animated Banner"))
            .exit(Motion::fade_out())
            .duration_ms(200.0),
        text::<_, ()>("Footer"),
    ));

    let mut el = View::<()>::build(&v1, &mut ctx);
    let parent = View::<()>::get_node(&v1, &el);
    assert_eq!(parent.children(&ctx).len(), 3);

    // Rebuild to hidden: banner is in exit animation and stays during animation
    let v2 = column((
        text::<_, ()>("Header"),
        presence(false, text::<_, ()>("Animated Banner"))
            .exit(Motion::fade_out())
            .duration_ms(200.0),
        text::<_, ()>("Footer"),
    ));
    View::<()>::rebuild(&v2, &v1, &mut ctx, &mut el);
    assert_eq!(parent.children(&ctx).len(), 3);

    // Advance past duration and dispatch Tick
    std::thread::sleep(std::time::Duration::from_millis(250));
    View::<()>::handle_event(&v2, &mut el, &(), Event::Tick { dt: 0.25 }, &mut ctx);

    // After unmount, banner node is removed from parent
    let children = parent.children(&ctx);
    assert_eq!(children.len(), 2);
    assert_eq!(children[0].get_text(&ctx), Some("Header"));
    assert_eq!(children[1].get_text(&ctx), Some("Footer"));

    View::<()>::teardown(&v2, &mut ctx, &mut el);
}

#[test]
fn test_presence_direct_view_sequence() {
    use crate::ui::widgets::column;

    let mut ctx = Context::new();
    let v1 = column(presence(true, text::<_, ()>("Only Presence")));
    let mut el = View::<()>::build(&v1, &mut ctx);
    let parent = View::<()>::get_node(&v1, &el);
    assert_eq!(parent.children(&ctx).len(), 1);

    let v2 = column(presence(false, text::<_, ()>("Only Presence")).duration_ms(0.0));
    View::<()>::rebuild(&v2, &v1, &mut ctx, &mut el);
    assert_eq!(parent.children(&ctx).len(), 0);

    View::<()>::teardown(&v2, &mut ctx, &mut el);
}

#[test]
fn test_presence_extension_trait() {
    let mut ctx = Context::new();
    let view = text::<_, ()>("Hello").presence(true);
    let el = View::<()>::build(&view, &mut ctx);
    assert!(el.child.is_some());
}
