use super::*;
use crate::style::{Size, Style};
use crate::ui::memoize::memoize;
use crate::ui::widgets::{column, text, virtual_list_count};
use crate::ui::{BoxedViewExt, Either, ViewEventExt};
use std::sync::atomic::AtomicUsize;

#[test]
fn test_signal_read_write_partial_eq_and_untracked() {
    let s = signal(10i32);
    let id = s.id();
    assert_eq!(s.get(), 10);
    assert_eq!(s.version(), 0);

    // Setting the same value is a no-op.
    s.set(10);
    assert_eq!(s.version(), 0);

    s.set(25);
    assert_eq!(s.get_untracked(), 25);
    assert_eq!(s.version(), 1);
    assert_eq!(s.id(), id);

    s.update(|v| *v += 5);
    assert_eq!(s.with_untracked(|v| *v), 30);
    assert_eq!(s.version(), 2);

    let changed = s.update_if_changed(|_| false);
    assert!(!changed);
    assert_eq!(s.version(), 2);

    let changed = s.update_if_changed(|v| {
        *v += 1;
        true
    });
    assert!(changed);
    assert_eq!(s.get(), 31);
    assert_eq!(s.version(), 3);
}

#[test]
fn test_signal_cross_thread_wakeup() {
    let mut ctx = Context::new();
    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_clone = Arc::clone(&wakes);
    ctx.reactive.set_waker(move || {
        wakes_clone.fetch_add(1, Ordering::Relaxed);
    });

    let sig = signal(0i32);
    let sig_read = sig.clone();
    let view = scope::<(), _, _>(move || text::<_, ()>(sig_read.get().to_string()));
    let mut el = view.build(&mut ctx);
    assert_eq!(wakes.load(Ordering::Relaxed), 0);

    let handle = std::thread::spawn(move || {
        sig.set(42);
    });
    handle.join().unwrap();

    assert!(ctx.reactive.has_dirty());
    assert_eq!(wakes.load(Ordering::Relaxed), 1);

    assert!(ctx.reactive.take_has_dirty());
    view.recompose(&mut el, &mut ctx, None, None);
    assert_eq!(view.get_node(&el).get_text(&ctx), Some("42"));
}

#[test]
fn test_derived_lazy_caching_chains_diamonds_and_branch_unsub() {
    let a = signal(2i32);
    let b = signal(3i32);
    let flag = signal(true);

    let d1_calls = Arc::new(AtomicUsize::new(0));
    let d1_calls_c = Arc::clone(&d1_calls);
    let a1 = a.clone();
    let d1 = derived(move || {
        d1_calls_c.fetch_add(1, Ordering::Relaxed);
        a1.get() * 10
    });

    let d2_calls = Arc::new(AtomicUsize::new(0));
    let d2_calls_c = Arc::clone(&d2_calls);
    let d1_c = d1.clone();
    let d2 = derived(move || {
        d2_calls_c.fetch_add(1, Ordering::Relaxed);
        d1_c.get() + 1
    });

    // Lazy: neither has run yet.
    assert_eq!(d1_calls.load(Ordering::Relaxed), 0);
    assert_eq!(d2_calls.load(Ordering::Relaxed), 0);

    assert_eq!(d2.get(), 21);
    assert_eq!(d1_calls.load(Ordering::Relaxed), 1);
    assert_eq!(d2_calls.load(Ordering::Relaxed), 1);

    // Cached on repeat read.
    assert_eq!(d2.get(), 21);
    assert_eq!(d1_calls.load(Ordering::Relaxed), 1);
    assert_eq!(d2_calls.load(Ordering::Relaxed), 1);

    // Diamond: `sum` depends on `d1` and `d2`, both derived from `a`.
    let sum_calls = Arc::new(AtomicUsize::new(0));
    let sum_calls_c = Arc::clone(&sum_calls);
    let d1_s = d1.clone();
    let d2_s = d2.clone();
    let sum = derived(move || {
        sum_calls_c.fetch_add(1, Ordering::Relaxed);
        d1_s.get() + d2_s.get()
    });
    assert_eq!(sum.get(), 41);
    assert_eq!(sum_calls.load(Ordering::Relaxed), 1);

    a.set(5);
    assert_eq!(sum.get(), 101);
    assert_eq!(d1_calls.load(Ordering::Relaxed), 2);
    assert_eq!(d2_calls.load(Ordering::Relaxed), 2);
    assert_eq!(sum_calls.load(Ordering::Relaxed), 2);

    // Dynamic branch unsubscription: when `flag` is false, `b` is no longer read.
    let branch_calls = Arc::new(AtomicUsize::new(0));
    let branch_calls_c = Arc::clone(&branch_calls);
    let flag_c = flag.clone();
    let b_c = b.clone();
    let branch = derived(move || {
        branch_calls_c.fetch_add(1, Ordering::Relaxed);
        if flag_c.get() { b_c.get() } else { 999 }
    });
    assert_eq!(branch.get(), 3);
    assert_eq!(branch_calls.load(Ordering::Relaxed), 1);

    flag.set(false);
    assert_eq!(branch.get(), 999);
    assert_eq!(branch_calls.load(Ordering::Relaxed), 2);

    // Mutating `b` while `flag` is false should NOT invalidate `branch`.
    b.set(100);
    assert_eq!(branch.get(), 999);
    assert_eq!(branch_calls.load(Ordering::Relaxed), 2);
}

#[test]
fn test_batch_coalesces_waker() {
    let mut ctx = Context::new();
    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_c = Arc::clone(&wakes);
    ctx.reactive.set_waker(move || {
        wakes_c.fetch_add(1, Ordering::Relaxed);
    });

    let a = signal(1);
    let b = signal(2);
    let ac = a.clone();
    let bc = b.clone();
    let view = scope::<(), _, _>(move || text::<_, ()>(format!("{}-{}", ac.get(), bc.get())));
    let _el = view.build(&mut ctx);

    batch(|| {
        a.set(10);
        b.set(20);
        batch(|| {
            a.set(11);
            b.set(21);
        });
        assert_eq!(wakes.load(Ordering::Relaxed), 0);
    });

    assert_eq!(wakes.load(Ordering::Relaxed), 1);
}

#[test]
fn test_scope_surgical_recomposition_only_rebuilds_dirty_sibling() {
    let mut ctx = Context::new();
    let sig_a = signal(1);
    let sig_b = signal(100);
    let builds_a = Arc::new(AtomicUsize::new(0));
    let builds_b = Arc::new(AtomicUsize::new(0));

    let sa = sig_a.clone();
    let ba = Arc::clone(&builds_a);
    let sb = sig_b.clone();
    let bb = Arc::clone(&builds_b);

    let view = column((
        scope::<(), _, _>(move || {
            ba.fetch_add(1, Ordering::Relaxed);
            text::<_, ()>(sa.get().to_string())
        }),
        scope::<(), _, _>(move || {
            bb.fetch_add(1, Ordering::Relaxed);
            text::<_, ()>(sb.get().to_string())
        }),
    ));

    let mut el = view.build(&mut ctx);
    ctx.root_attach(view.get_node(&el));
    assert_eq!(builds_a.load(Ordering::Relaxed), 1);
    assert_eq!(builds_b.load(Ordering::Relaxed), 1);

    sig_a.set(2);
    assert!(ctx.reactive.take_has_dirty());
    view.recompose(&mut el, &mut ctx, None, None);

    assert_eq!(builds_a.load(Ordering::Relaxed), 2);
    assert_eq!(builds_b.load(Ordering::Relaxed), 1);
}

#[test]
fn test_scope_root_node_swap_preserves_sibling_order() {
    let mut ctx = Context::new();
    let toggle = signal(true);
    let tc = toggle.clone();

    let view = column((
        text::<_, ()>("before"),
        scope::<(), _, _>(move || {
            if tc.get() {
                Either::Left(text::<_, ()>("left"))
            } else {
                Either::Right(column((text::<_, ()>("right"),)))
            }
        }),
        text::<_, ()>("after"),
    ));

    let mut el = view.build(&mut ctx);
    let root = view.get_node(&el);
    ctx.root_attach(root);

    assert_eq!(root.children(&ctx).len(), 3);
    let before_id = root.children(&ctx)[0];
    let after_id = root.children(&ctx)[2];

    toggle.set(false);
    assert!(ctx.reactive.take_has_dirty());
    view.recompose(&mut el, &mut ctx, None, None);

    let children = root.children(&ctx);
    assert_eq!(children.len(), 3);
    assert_eq!(children[0], before_id);
    assert_eq!(children[2], after_id);
}

#[test]
fn test_scope_inside_memoize_boxed_and_virtual_list() {
    let mut ctx = Context::new();
    let item_sig = signal(7i32);
    let is_c = item_sig.clone();

    let vl = virtual_list_count(3, 20.0, move |i| {
        let s = is_c.clone();
        memoize(i, move |&idx| {
            let s2 = s.clone();
            scope::<(), _, _>(move || text::<_, ()>(format!("{}:{}", idx, s2.get()))).boxed()
        })
    })
    .style(Style::new().width(Size::px(200.0)).height(Size::px(100.0)));

    let mut el = vl.build(&mut ctx);
    let root = vl.get_node(&el);
    ctx.root_attach(root);
    ctx.compute_layout(200.0, 100.0);
    let comp = root.get_computed(&ctx).unwrap();
    vl.on_layout(&mut el, comp, &mut ctx);

    item_sig.set(99);
    assert!(ctx.reactive.take_has_dirty());
    vl.recompose(&mut el, &mut ctx, None, None);

    let content_node = root.children(&ctx)[0];
    let texts: Vec<String> = content_node
        .children(&ctx)
        .into_iter()
        .filter_map(|n| n.get_text(&ctx).map(str::to_owned))
        .collect();
    assert_eq!(texts, vec!["0:99", "1:99", "2:99"]);
}

#[test]
fn test_stateful_preserves_local_state_across_parent_rebuild() {
    let mut ctx = Context::new();
    let make_view = |label: &'static str| {
        stateful::<i32, (), _, _, _>(
            || 0,
            move |count| {
                let c_read = count.clone();
                let c_write = count.clone();
                text::<_, ()>(format!("{label}:{}", c_read.get())).on_click(move |_, _| {
                    c_write.update(|v| *v += 1);
                    None
                })
            },
        )
    };

    let v1 = make_view("A");
    let mut el = v1.build(&mut ctx);
    let node = v1.get_node(&el);
    ctx.root_attach(node);
    assert_eq!(node.get_text(&ctx), Some("A:0"));

    let _ = v1.handle_event(
        &mut el,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Left,
            pressed: true,
            x: 0.0,
            y: 0.0,
            hit_nodes: vec![node],
        },
        &mut ctx,
    );
    let (_res, msg) = v1.handle_event(
        &mut el,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Left,
            pressed: false,
            x: 0.0,
            y: 0.0,
            hit_nodes: vec![node],
        },
        &mut ctx,
    );
    assert!(msg.is_none());
    assert!(ctx.reactive.take_has_dirty());
    v1.recompose(&mut el, &mut ctx, None, None);
    assert_eq!(v1.get_node(&el).get_text(&ctx), Some("A:1"));

    // Parent rebuild keeps the local Signal's count (1).
    let v2 = make_view("B");
    v2.rebuild(&v1, &mut ctx, &mut el);
    assert_eq!(v2.get_node(&el).get_text(&ctx), Some("B:1"));
}

fn label(s: &str) -> crate::ui::widgets::Text<()> {
    text(s)
}

fn texts(ctx: &Context, parent: Node) -> Vec<String> {
    parent
        .children(ctx)
        .into_iter()
        .map(|n| n.get_text(ctx).unwrap_or("<box>").to_owned())
        .collect()
}

/// A scope whose root node is replaced when `left` changes.
fn swapping(left: &Signal<bool>) -> impl View<(), Message = ()> + use<> {
    let left = left.clone();
    scope(move || {
        if left.get() {
            Either::Left(label("left"))
        } else {
            Either::Right(column((label("right"),)))
        }
    })
}

/// A scope that has no node at all while `shown` is false.
fn optional(shown: &Signal<bool>) -> impl View<(), Message = ()> + use<> {
    let shown = shown.clone();
    scope(move || shown.get().then(|| label("mid")))
}

fn mount<V: View<()>>(view: &V, ctx: &mut Context) -> (V::Element, Node) {
    let el = view.build(ctx);
    let root = view.get_node(&el);
    ctx.root_attach(root);
    (el, root)
}

#[test]
fn test_scope_mounts_content_that_starts_without_a_node() {
    let mut ctx = Context::new();
    let shown = signal(false);

    let hidden = {
        let shown = shown.clone();
        scope::<(), _, _>(move || crate::ui::presence(shown.get(), label("mid")))
    };
    let in_tuple = column((label("a"), optional(&shown), label("z")));
    let in_presence = column((label("a"), hidden, label("z")));
    let in_keyed = column(crate::ui::keyed_sequence([
        crate::ui::keyed(0, label("a").boxed()),
        crate::ui::keyed(1, optional(&shown).boxed()),
        crate::ui::keyed(2, label("z").boxed()),
    ]));
    let in_vec = column(vec![
        label("a").boxed(),
        optional(&shown).boxed(),
        label("z").boxed(),
    ]);

    let (mut el1, root1) = mount(&in_tuple, &mut ctx);
    let (mut el2, root2) = mount(&in_presence, &mut ctx);
    let (mut el3, root3) = mount(&in_keyed, &mut ctx);
    let (mut el4, root4) = mount(&in_vec, &mut ctx);

    shown.set(true);
    in_tuple.recompose(&mut el1, &mut ctx, None, None);
    in_presence.recompose(&mut el2, &mut ctx, None, None);
    in_keyed.recompose(&mut el3, &mut ctx, None, None);
    in_vec.recompose(&mut el4, &mut ctx, None, None);
    for root in [root1, root2, root3, root4] {
        assert_eq!(texts(&ctx, root), ["a", "mid", "z"]);
    }

    // Off and on again.
    shown.set(false);
    in_tuple.recompose(&mut el1, &mut ctx, None, None);
    assert_eq!(texts(&ctx, root1), ["a", "z"]);
    shown.set(true);
    in_tuple.recompose(&mut el1, &mut ctx, None, None);
    assert_eq!(texts(&ctx, root1), ["a", "mid", "z"]);
}

#[test]
fn test_scope_neighbours_mounted_together_keep_their_order() {
    let mut ctx = Context::new();
    let shown = signal(false);
    let view = column((optional(&shown), swapping(&shown), optional(&shown)));
    let (mut el, root) = mount(&view, &mut ctx);
    assert_eq!(texts(&ctx, root), ["<box>"]);

    shown.set(true);
    view.recompose(&mut el, &mut ctx, None, None);
    assert_eq!(texts(&ctx, root), ["mid", "left", "mid"]);
}

#[test]
fn test_scope_without_a_node_at_the_root() {
    let mut ctx = Context::new();
    let shown = signal(false);
    let view = optional(&shown);
    let (mut el, _) = mount(&view, &mut ctx);

    for _ in 0..2 {
        shown.set(true);
        view.recompose(&mut el, &mut ctx, None, None);
        let node = view.get_node(&el);
        assert_eq!(node.get_text(&ctx), Some("mid"));
        assert_eq!(ctx.layout.root, Some(node.0));

        shown.set(false);
        view.recompose(&mut el, &mut ctx, None, None);
    }
}

#[test]
fn test_recompose_reaches_scopes_in_resize_morph_scope_and_hidden_layer() {
    use crate::layer::ActiveLayerId;
    let mut ctx = Context::new();
    let n = signal(1);
    let counter = || {
        let n = n.clone();
        scope::<(), _, _>(move || text::<_, ()>(n.get().to_string()))
    };

    let resize = counter().on_resize(|_, _| None);
    let morph = column(crate::ui::morph_scope(counter()));
    let layered = crate::ui::layer(label("base"), false, counter()).layer_id(ActiveLayerId::Modal);
    let (mut resize_el, _) = mount(&resize, &mut ctx);
    let (mut morph_el, morph_root) = mount(&morph, &mut ctx);
    let (mut layer_el, _) = mount(&layered, &mut ctx);

    n.set(2);
    resize.recompose(&mut resize_el, &mut ctx, None, None);
    morph.recompose(&mut morph_el, &mut ctx, None, None);
    layered.recompose(&mut layer_el, &mut ctx, None, None);

    assert_eq!(resize.get_node(&resize_el).get_text(&ctx), Some("2"));
    assert_eq!(texts(&ctx, morph_root.children(&ctx)[0]), ["2"]);
    let content = ctx.modal_layer.state.root_node.unwrap();
    assert_eq!(content.get_text(&ctx), Some("2"));
}

#[test]
fn test_wrappers_follow_a_scope_that_replaces_its_node() {
    use crate::FocusableExt;
    use crate::accessibility::AccessibleViewExt;
    use crate::ui::{MorphViewExt, ViewStyleExt};
    let mut ctx = Context::new();
    let left = signal(true);
    let view = column((
        swapping(&left)
            .focusable()
            .accessible_label("name")
            .style(Style::new().width(Size::px(123.0))),
        swapping(&left).morph("hero"),
        crate::ui::presence::<_, ()>(true, swapping(&left)),
    ));
    let (mut el, root) = mount(&view, &mut ctx);
    let old = root.children(&ctx);

    left.set(false);
    view.recompose(&mut el, &mut ctx, None, None);
    let new = root.children(&ctx);
    assert_eq!(new.len(), 3);
    assert!(old.iter().all(|n| !new.contains(n)));

    assert_eq!(new[0].get_constraints(&ctx).unwrap().width, Size::px(123.0));
    assert!(new[0].get_accessible(&ctx).is_some());
    assert_eq!(ctx.focusable_nodes, [new[0]]);
    assert_eq!(ctx.morph_nodes_by_id[&"hero".into()], [new[1]]);
    assert_eq!(view.children.2.get_node(&el.1.2), new[2]);
}

#[test]
fn test_router_and_overlay_follow_a_scope_that_replaces_its_node() {
    let mut ctx = Context::new();
    let left = signal(true);

    let router = crate::ui::router::<_, _, ()>(0, swapping(&left));
    let (mut router_el, router_root) = mount(&router, &mut ctx);
    let overlay = crate::ui::overlay::<_, _, ()>(swapping(&left), swapping(&left)).is_open(true);
    let (mut overlay_el, overlay_root) = mount(&overlay, &mut ctx);
    let old_flyout = overlay_root.children(&ctx)[1];
    let lifted = old_flyout.get_constraints(&ctx).unwrap();

    left.set(false);
    router.recompose(&mut router_el, &mut ctx, None, None);
    overlay.recompose(&mut overlay_el, &mut ctx, None, None);

    assert_eq!(router_root.children(&ctx), [router_el.current_node]);

    let children = overlay_root.children(&ctx);
    assert_eq!(children.len(), 2);
    assert_ne!(children[1], old_flyout);
    let flyout = children[1].get_constraints(&ctx).unwrap();
    assert_eq!(flyout.z_index, lifted.z_index);
    assert!(flyout.unclipped);
    assert_eq!(ctx.overlay_layer.state.root_node, Some(children[1]));
}

/// Rebuilds `view(false)` into `view(true)` and back, from above, and
/// returns the texts under `inside` each time.
fn toggled<V: View<()>>(
    view: impl Fn(bool) -> V,
    inside: impl Fn(&Context, Node) -> Node,
) -> [Vec<String>; 3] {
    let mut ctx = Context::new();
    let (off, on) = (view(false), view(true));
    let (mut el, root) = mount(&off, &mut ctx);
    let before = texts(&ctx, inside(&ctx, root));
    on.rebuild(&off, &mut ctx, &mut el);
    let shown = texts(&ctx, inside(&ctx, root));
    off.rebuild(&on, &mut ctx, &mut el);
    [before, shown, texts(&ctx, inside(&ctx, root))]
}

#[test]
fn test_rebuild_mounts_content_that_starts_without_a_node_in_sequences() {
    use crate::accessibility::AccessibleViewExt;
    let expected = [vec!["a", "z"], vec!["a", "mid", "z"], vec!["a", "z"]];
    let mid = |on: bool| on.then(|| label("mid"));
    let root = |_: &Context, n: Node| n;

    let in_vec = toggled(
        |on| {
            column(vec![
                label("a").boxed(),
                mid(on).boxed(),
                label("z").boxed(),
            ])
        },
        root,
    );
    assert_eq!(in_vec, expected);
    let accessible = toggled(
        |on| column((label("a"), mid(on).accessible_label("m"), label("z"))),
        root,
    );
    assert_eq!(accessible, expected);
    let in_tooltip = toggled(
        |on| {
            let mid = crate::ui::widgets::tooltip(mid(on), "tip");
            column((label("a"), mid, label("z")))
        },
        root,
    );
    assert_eq!(in_tooltip, expected);
}

#[test]
fn test_rebuild_switches_either_away_from_a_side_without_a_node() {
    let either = |on: bool| {
        if on {
            Either::Right(label("right"))
        } else {
            Either::Left(None::<crate::ui::widgets::Text<()>>)
        }
    };
    let expected = [vec!["a", "z"], vec!["a", "right", "z"], vec!["a", "z"]];
    let in_tuple = toggled(|on| column((label("a"), either(on), label("z"))), |_, n| n);
    assert_eq!(in_tuple, expected);
    let in_vec = toggled(
        |on| {
            column(vec![
                label("a").boxed(),
                either(on).boxed(),
                label("z").boxed(),
            ])
        },
        |_, n| n,
    );
    assert_eq!(in_vec, expected);
    let alone = toggled(|on| column(either(on)), |_, n| n);
    assert_eq!(alone, [vec![], vec!["right"], vec![]]);
}

#[test]
fn test_rebuild_mounts_content_that_starts_without_a_node_in_containers() {
    use crate::ui::widgets::{csd_frame, safe_area, scroll_view};
    let expected = [vec![], vec!["mid"], vec![]];
    let mid = |on: bool| on.then(|| label("mid"));
    let root = |_: &Context, n: Node| n;
    let child = |i: usize| move |ctx: &Context, n: Node| n.children(ctx)[i];

    assert_eq!(toggled(|on| scroll_view(mid(on)), root), expected);
    assert_eq!(toggled(|on| safe_area(mid(on)), root), expected);
    assert_eq!(toggled(|on| csd_frame(mid(on)), child(0)), expected);
    assert_eq!(
        toggled(|on| crate::ui::router::<_, _, ()>(0, mid(on)), root),
        expected
    );
    let anchor = |on| crate::ui::overlay::<_, _, ()>(mid(on), label("fly")).is_open(true);
    assert_eq!(
        toggled(anchor, root),
        [vec!["fly"], vec!["mid", "fly"], vec!["fly"]]
    );
    let flyout = |on| crate::ui::overlay::<_, _, ()>(label("a"), mid(on)).is_open(true);
    assert_eq!(
        toggled(flyout, root),
        [vec!["a"], vec!["a", "mid"], vec!["a"]]
    );
    let base = |on| crate::ui::layer(mid(on), true, label("top"));
    assert_eq!(
        toggled(base, root),
        [vec!["<box>"], vec!["mid", "<box>"], vec!["<box>"]]
    );
    let content = |on| crate::ui::layer(label("base"), true, mid(on));
    let wrapper = |ctx: &Context, n: Node| n.children(ctx)[1].children(ctx)[1];
    assert_eq!(toggled(content, wrapper), expected);
}

#[test]
fn test_rebuild_attaches_content_that_starts_without_a_node_at_the_root() {
    let mut ctx = Context::new();
    let view = |on: bool| on.then(|| label("mid"));
    let (mut el, _) = mount(&view(false), &mut ctx);
    for _ in 0..2 {
        crate::ui::rebuild_root::<(), _>(&view(true), &view(false), &mut ctx, &mut el);
        let node = View::<()>::get_node(&view(true), &el);
        assert_eq!(node.get_text(&ctx), Some("mid"));
        assert_eq!(ctx.layout.root, Some(node.0));
        crate::ui::rebuild_root::<(), _>(&view(false), &view(true), &mut ctx, &mut el);
    }
}

#[test]
fn test_rebuild_mounts_virtual_list_rows_that_start_without_a_node() {
    let mut ctx = Context::new();
    let list = |on: bool| {
        crate::ui::widgets::virtual_list(vec![0, 1, 2], 20.0, move |i: usize, _: &i32| {
            (on || i == 2).then(|| label(&i.to_string()))
        })
    };
    let (off, on) = (list(false), list(true));
    let (mut el, root) = mount(&off, &mut ctx);
    View::<()>::rebuild(&on, &off, &mut ctx, &mut el);
    let content = root.children(&ctx)[0];
    assert_eq!(texts(&ctx, content), ["<box>", "0", "1", "2", "<box>"]);
}

#[test]
fn test_wrappers_follow_a_node_mounted_or_replaced_by_a_rebuild() {
    use crate::FocusableExt;
    use crate::accessibility::AccessibleViewExt;
    use crate::ui::{MorphViewExt, ViewStyleExt};
    let mut ctx = Context::new();
    let wrapped = |on: Option<bool>| {
        let side = on.map(|left| {
            if left {
                Either::Left(label("left"))
            } else {
                Either::Right(column((label("right"),)))
            }
        });
        column(vec![
            side.focusable()
                .accessible_label("name")
                .morph("hero")
                .style(Style::new().width(Size::px(123.0))),
        ])
    };
    let mut prev = wrapped(None);
    let (mut el, root) = mount(&prev, &mut ctx);
    assert!(ctx.focusable_nodes.is_empty());

    for on in [Some(true), Some(false), Some(true)] {
        let next = wrapped(on);
        next.rebuild(&prev, &mut ctx, &mut el);
        prev = next;
        let nodes = root.children(&ctx);
        assert_eq!(nodes.len(), 1);
        let width = nodes[0].get_constraints(&ctx).unwrap().width;
        assert_eq!(width, Size::px(123.0));
        assert!(nodes[0].get_accessible(&ctx).is_some());
        assert_eq!(ctx.focusable_nodes, nodes);
        assert_eq!(ctx.morph_nodes_by_id[&"hero".into()], nodes);
    }
}

#[test]
fn test_router_and_overlay_follow_a_node_replaced_by_a_rebuild() {
    let mut ctx = Context::new();
    let side = |left: bool| {
        if left {
            Either::Left(label("left"))
        } else {
            Either::Right(column((label("right"),)))
        }
    };
    let router = |left| crate::ui::router::<_, _, ()>(0, side(left));
    let (mut el, root) = mount(&router(true), &mut ctx);
    View::<()>::rebuild(&router(false), &router(true), &mut ctx, &mut el);
    assert_eq!(root.children(&ctx), [el.current_node]);

    let overlay = |left| crate::ui::overlay::<_, _, ()>(label("a"), side(left)).is_open(true);
    let (mut el, root) = mount(&overlay(true), &mut ctx);
    let lifted = root.children(&ctx)[1].get_constraints(&ctx).unwrap();
    View::<()>::rebuild(&overlay(false), &overlay(true), &mut ctx, &mut el);
    let flyout = root.children(&ctx)[1];
    let placed = flyout.get_constraints(&ctx).unwrap();
    assert_eq!(placed.z_index, lifted.z_index);
    assert!(placed.unclipped);
    assert_eq!(ctx.overlay_layer.state.root_node, Some(flyout));
}

#[test]
fn test_tooltip_survives_a_scope_that_replaces_its_node() {
    use crate::ui::widgets::tooltip;
    let mut ctx = Context::new();
    let left = signal(true);
    let view = tooltip(swapping(&left), "tip").delay_ms(0);
    let (mut el, node) = mount(&view, &mut ctx);
    let hover = |el: &mut _, node, ctx: &mut Context| {
        let event = Event::CursorMoved {
            x: 0.0,
            y: 0.0,
            delta_x: 0.0,
            delta_y: 0.0,
            hit_nodes: vec![node],
        };
        view.handle_event(el, &(), event, ctx);
    };
    hover(&mut el, node, &mut ctx);
    assert_eq!(texts(&ctx, node), ["tip"]);

    left.set(false);
    view.recompose(&mut el, &mut ctx, None, None);
    let node = view.get_node(&el);
    assert_eq!(texts(&ctx, node), ["right"]);
    hover(&mut el, node, &mut ctx);
    assert_eq!(texts(&ctx, node), ["right", "tip"]);
}

#[test]
fn test_derived_equal_result_stops_scopes_and_deriveds() {
    let mut ctx = Context::new();
    let n = signal(1);
    let runs = Arc::new([const { AtomicUsize::new(0) }; 3]);
    let count = |i: usize| runs[i].load(Ordering::Relaxed);

    let (n2, r) = (n.clone(), Arc::clone(&runs));
    let big = derived(move || {
        r[0].fetch_add(1, Ordering::Relaxed);
        n2.get() > 100
    });
    let r = Arc::clone(&runs);
    let name = derived(move || {
        r[1].fetch_add(1, Ordering::Relaxed);
        if big.get() { "big" } else { "small" }
    });
    let r = Arc::clone(&runs);
    let view = scope(move || {
        r[2].fetch_add(1, Ordering::Relaxed);
        label(name.get())
    });
    let (mut el, node) = mount(&view, &mut ctx);
    assert_eq!([count(0), count(1), count(2)], [1, 1, 1]);

    // Each write reaches the scope, and stops at the first equal result.
    for i in 2..5 {
        n.set(i);
        assert!(ctx.reactive.take_has_dirty());
        view.recompose(&mut el, &mut ctx, None, None);
        assert_eq!([count(0), count(1), count(2)], [i as usize, 1, 1]);
    }

    n.set(200);
    assert!(ctx.reactive.take_has_dirty());
    view.recompose(&mut el, &mut ctx, None, None);
    assert_eq!([count(0), count(1), count(2)], [5, 2, 2]);
    assert_eq!(node.get_text(&ctx), Some("big"));
}

#[test]
fn test_unchanged_scope_still_recomposes_the_scopes_inside() {
    let mut ctx = Context::new();
    let n = signal(1);
    let (outer, inner) = (n.clone(), n.clone());
    let positive = derived(move || outer.get() > 0);
    let view = scope(move || {
        positive.get();
        let n = inner.clone();
        column((scope(move || text::<_, ()>(n.get().to_string())),))
    });
    let (mut el, root) = mount(&view, &mut ctx);
    n.set(2);
    view.recompose(&mut el, &mut ctx, None, None);
    assert_eq!(texts(&ctx, root), ["2"]);
}

#[test]
fn test_derived_created_by_the_builder_keeps_the_scope_updating() {
    let mut ctx = Context::new();
    let n = signal(1);
    let n2 = n.clone();
    let view = scope(move || {
        let n = n2.clone();
        text::<_, ()>(derived(move || n.get() * 10).get().to_string())
    });
    let (mut el, node) = mount(&view, &mut ctx);
    for i in 2..4 {
        n.set(i);
        view.recompose(&mut el, &mut ctx, None, None);
        assert_eq!(node.get_text(&ctx), Some((i * 10).to_string().as_str()));
    }
}

#[test]
fn test_derived_read_waits_for_a_computation_on_another_thread() {
    use std::sync::mpsc;
    let n = signal(1);
    let (started_tx, started) = mpsc::channel();
    let (release, release_rx) = mpsc::channel::<()>();
    let gates = Mutex::new((started_tx, release_rx));
    let n2 = n.clone();
    let d = derived(move || {
        let v = n2.get();
        if v == 2 {
            let gates = gates.lock().unwrap();
            gates.0.send(()).unwrap();
            gates.1.recv().unwrap();
        }
        v
    });
    assert_eq!(d.get(), 1);
    n.set(2);

    let computing = std::thread::spawn({
        let d = d.clone();
        move || d.get()
    });
    started.recv().unwrap();
    let (read_tx, read) = mpsc::channel();
    let reading = std::thread::spawn(move || read_tx.send(d.get()).unwrap());
    // Nothing to read while the value is being computed.
    let early = read.recv_timeout(std::time::Duration::from_millis(50));
    release.send(()).unwrap();
    assert_eq!(early, Err(mpsc::RecvTimeoutError::Timeout));
    assert_eq!(read.recv().unwrap(), 2);
    assert_eq!(computing.join().unwrap(), 2);
    reading.join().unwrap();
}

#[test]
fn test_derived_panics_on_each_read_until_it_can_compute() {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    let n = signal(1);
    let n2 = n.clone();
    let d = derived(move || {
        let v = n2.get();
        assert_ne!(v, 2, "expected by the test");
        v
    });
    let d2 = d.clone();
    let doubled = derived(move || d2.get() * 2);
    assert_eq!(doubled.get(), 2);

    n.set(2);
    for _ in 0..2 {
        assert!(catch_unwind(AssertUnwindSafe(|| d.get())).is_err());
        assert!(catch_unwind(AssertUnwindSafe(|| doubled.get())).is_err());
    }
    n.set(3);
    assert_eq!(d.get(), 3);
    assert_eq!(doubled.get(), 6);
}

#[test]
fn test_derived_never_misses_a_write_from_another_thread() {
    let mut ctx = Context::new();
    for _ in 0..200 {
        let n = signal(0);
        let n2 = n.clone();
        let half = derived(move || n2.get() / 2);
        let half2 = half.clone();
        let view = scope(move || text::<_, ()>(half2.get().to_string()));
        let (mut el, node) = mount(&view, &mut ctx);
        let writer = std::thread::spawn(move || (1..=50).for_each(|i| n.set(i)));
        while !writer.is_finished() {
            half.get();
            view.recompose(&mut el, &mut ctx, None, None);
        }
        writer.join().unwrap();
        view.recompose(&mut el, &mut ctx, None, None);
        assert_eq!(node.get_text(&ctx), Some("25"));
    }
}

#[test]
fn test_memoize_runs_on_new_parameters_and_on_signals_it_read() {
    let mut ctx = Context::new();
    let (n, other) = (signal(1), signal(1));
    let runs = Arc::new(AtomicUsize::new(0));
    let make = |width: i32| {
        let (n, other, runs) = (n.clone(), other.clone(), Arc::clone(&runs));
        memoize(width, move |width| {
            runs.fetch_add(1, Ordering::Relaxed);
            // Read only when wide, so tracked only then.
            let other = if *width > 10 { other.get() } else { 0 };
            text::<_, ()>(format!("{width}:{}:{other}", n.get()))
        })
    };
    let v1 = make(5);
    let (mut el, node) = mount(&v1, &mut ctx);
    assert_eq!(runs.load(Ordering::Relaxed), 1);

    // Equal parameters: skipped. A signal it did not read: not even dirty.
    let v2 = make(5);
    View::<()>::rebuild(&v2, &v1, &mut ctx, &mut el);
    other.set(2);
    assert!(!ctx.reactive.take_has_dirty());
    assert_eq!(runs.load(Ordering::Relaxed), 1);

    n.set(2);
    assert!(ctx.reactive.take_has_dirty());
    View::<()>::recompose(&v2, &mut el, &mut ctx, None, None);
    assert_eq!(node.get_text(&ctx), Some("5:2:0"));

    // A write followed by a rebuild from above, equal parameters or not.
    n.set(3);
    let v3 = make(5);
    View::<()>::rebuild(&v3, &v2, &mut ctx, &mut el);
    assert_eq!(node.get_text(&ctx), Some("5:3:0"));
    let v4 = make(20);
    View::<()>::rebuild(&v4, &v3, &mut ctx, &mut el);
    assert_eq!(node.get_text(&ctx), Some("20:3:2"));
    assert_eq!(runs.load(Ordering::Relaxed), 4);

    // The rebuild took the write into account: nothing left to do.
    View::<()>::recompose(&v4, &mut el, &mut ctx, None, None);
    assert_eq!(runs.load(Ordering::Relaxed), 4);
    other.set(3);
    View::<()>::recompose(&v4, &mut el, &mut ctx, None, None);
    assert_eq!(node.get_text(&ctx), Some("20:3:3"));
}

#[test]
fn test_memoize_replaces_its_node_in_place() {
    let mut ctx = Context::new();
    let shown = signal(false);
    let s = shown.clone();
    let view = column((
        label("a"),
        memoize((), move |_| s.get().then(|| label("b"))),
        label("c"),
    ));
    let (mut el, root) = mount(&view, &mut ctx);
    assert_eq!(texts(&ctx, root), ["a", "c"]);
    shown.set(true);
    View::<()>::recompose(&view, &mut el, &mut ctx, None, None);
    assert_eq!(texts(&ctx, root), ["a", "b", "c"]);
    shown.set(false);
    View::<()>::recompose(&view, &mut el, &mut ctx, None, None);
    assert_eq!(texts(&ctx, root), ["a", "c"]);
}

#[test]
fn test_trace_tells_the_write_and_what_ran_again() {
    let mut ctx = Context::new();
    let n = signal(1i32);
    let (direct, through) = (n.clone(), n.clone());
    let is_big = derived(move || through.get() > 10);
    let view = column((
        scope(move || text::<_, ()>(direct.get().to_string())),
        scope(move || text::<_, ()>(is_big.get().to_string())),
    ));
    let mut el = View::<()>::build(&view, &mut ctx);
    let mut write = |ctx: &mut Context, value| {
        n.set(value);
        let line = line!() - 1;
        View::<()>::recompose(&view, &mut el, ctx, None, None);
        (ctx.reactive.take_trace(), line)
    };

    let (trace, _) = write(&mut ctx, 2);
    assert!(trace.writes.is_empty() && trace.scopes.is_empty());

    ctx.reactive.set_tracing(true);
    for (value, ran) in [(3, 1), (11, 2)] {
        let (trace, line) = write(&mut ctx, value);
        assert_eq!(trace.writes.len(), 1, "both scopes went stale by it");
        assert_eq!(trace.writes[0].file(), file!());
        assert_eq!(trace.writes[0].line(), line);
        let count: usize = trace.scopes.iter().map(|run| run.count).sum();
        assert_eq!(count, ran);
    }
}
