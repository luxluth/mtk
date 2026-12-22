use super::*;
use crate::animation::Spring;
use crate::ui::widgets::text;

#[test]
fn test_morph_id_and_transition_builder() {
    let id1: MorphId = "hero-image".into();
    let id2: MorphId = String::from("hero-image").into();
    let id3: MorphId = SmolStr::new("hero-image").into();
    assert_eq!(id1, id2);
    assert_eq!(id2, id3);

    let trans = MorphTransition::default()
        .spring(Spring::bouncy())
        .cross_fade_window(0.2, 0.8)
        .morph_effects(false);

    assert_eq!(trans.cross_fade_start, 0.2);
    assert_eq!(trans.cross_fade_end, 0.8);
    assert!(!trans.morph_effects);
}

#[test]
fn test_morphable_registration_and_pair_discovery() {
    let mut ctx = Context::new();

    let v1 = text::<_, ()>("Card").morph("shared-card");
    let v2 = text::<_, ()>("Other").morph("unique-1");
    let v3 = text::<_, ()>("Card Expanded").morph("shared-card");
    let v4 = text::<_, ()>("Another").morph("unique-2");

    let mut el1 = View::<()>::build(&v1, &mut ctx);
    let mut el2 = View::<()>::build(&v2, &mut ctx);
    let mut el3 = View::<()>::build(&v3, &mut ctx);
    let mut el4 = View::<()>::build(&v4, &mut ctx);

    let root_a = ctx.create_node();
    root_a.append(&mut ctx, el1.node);
    root_a.append(&mut ctx, el2.node);

    let root_b = ctx.create_node();
    root_b.append(&mut ctx, el3.node);
    root_b.append(&mut ctx, el4.node);

    let pairs = ctx.find_morph_pairs(root_a, root_b);
    assert_eq!(pairs.len(), 1);
    assert_eq!(pairs[0].id, MorphId::new("shared-card"));
    assert_eq!(pairs[0].source.node, el1.node);
    assert_eq!(pairs[0].target.node, el3.node);

    View::<()>::teardown(&v1, &mut ctx, &mut el1);
    View::<()>::teardown(&v2, &mut ctx, &mut el2);
    View::<()>::teardown(&v3, &mut ctx, &mut el3);
    View::<()>::teardown(&v4, &mut ctx, &mut el4);

    let pairs_after = ctx.find_morph_pairs(root_a, root_b);
    assert_eq!(pairs_after.len(), 0);
}

/// Pairs come out in tree order, so flights (all at the same z-index)
/// paint in the order the views declare them.
#[test]
fn test_morph_pairs_follow_tree_order() {
    let mut ctx = Context::new();
    let ids: Vec<String> = (0..8).map(|i| format!("m{i}")).collect();

    let root_a = ctx.create_node();
    let root_b = ctx.create_node();
    let mut built = Vec::new();
    for id in &ids {
        for root in [root_a, root_b] {
            let v = text::<_, ()>(id.clone()).morph(id.clone());
            let el = View::<()>::build(&v, &mut ctx);
            root.append(&mut ctx, el.node);
            built.push((v, el));
        }
    }

    let pairs = ctx.find_morph_pairs(root_a, root_b);
    let order: Vec<MorphId> = pairs.iter().map(|p| p.id.clone()).collect();
    let expected: Vec<MorphId> = ids.iter().map(|id| MorphId::new(id.as_str())).collect();
    assert_eq!(order, expected);

    for (v, mut el) in built {
        View::<()>::teardown(&v, &mut ctx, &mut el);
    }
}

/// A morph scope starts its flights in the tree order of their targets.
#[test]
fn test_morph_scope_flights_follow_tree_order() {
    use crate::ui::presence::presence;
    use crate::ui::widgets::column;

    let side = || {
        column((
            text::<_, ()>("bg").morph("bg"),
            text::<_, ()>("cover").morph("cover"),
            text::<_, ()>("title").morph("title"),
            text::<_, ()>("artist").morph("artist"),
            text::<_, ()>("time").morph("time"),
        ))
    };
    let scope = |show_b: bool| {
        morph_scope(column((
            presence(!show_b, side()).duration_ms(200.0),
            presence(show_b, side()).duration_ms(200.0),
        )))
    };

    let mut ctx = Context::new();
    let v1 = scope(false);
    let mut el = View::<()>::build(&v1, &mut ctx);
    let v2 = scope(true);
    View::<()>::rebuild(&v2, &v1, &mut ctx, &mut el);

    let order: Vec<String> = el.active_morphs.iter().map(|f| f.id.to_string()).collect();
    assert_eq!(order, ["bg", "cover", "title", "artist", "time"]);
    View::<()>::teardown(&v2, &mut ctx, &mut el);
}

#[test]
fn test_morphable_zero_overhead_and_constraint_preservation() {
    use crate::ui::style::ViewStyleExt;
    use crate::{Size, Style};

    let mut ctx = Context::new();

    let styled_box = text::<_, ()>("Album Cover")
        .style(
            Style::new()
                .width(Size::Fill)
                .aspect_ratio(1.0)
                .bg_color(crate::rgb!(255, 0, 0)),
        )
        .morph("album-cover");

    let el = View::<()>::build(&styled_box, &mut ctx);
    let node = View::<()>::get_node(&styled_box, &el);

    // Morphable must return the inner node directly with its constraints and effects preserved.
    let cons = node.get_constraints(&ctx).unwrap();
    assert_eq!(cons.width, Size::Fill);
    assert_eq!(cons.aspect_ratio, 1.0);

    let eff = ctx.effects.get(&node).unwrap();
    assert_eq!(eff.background, crate::rgb!(255, 0, 0).into());
}

#[test]
fn test_morph_scope_pairs_dual_presences() {
    use crate::ui::presence::presence;
    use crate::ui::style::ViewStyleExt;
    use crate::ui::widgets::column;
    use crate::{Size, Style};

    let mut ctx = Context::new();

    let v1 = morph_scope(column((
        presence(
            true,
            text::<_, ()>("Compact")
                .style(Style::new().width(Size::px(100.0)).height(Size::px(50.0)))
                .morph("card"),
        )
        .duration_ms(200.0),
        presence(
            false,
            text::<_, ()>("Expanded")
                .style(Style::new().width(Size::px(300.0)).height(Size::px(150.0)))
                .morph("card"),
        )
        .duration_ms(200.0),
    )));

    let mut el = View::<()>::build(&v1, &mut ctx);
    let root = View::<()>::get_node(&v1, &el);
    ctx.root_attach(root);
    ctx.compute_layout(800.0, 600.0);

    // Initially: presence 1 is visible, presence 2 is hidden.
    assert_eq!(el.active_morphs.len(), 0);

    // Toggle: presence 1 false, presence 2 true
    let v2 = morph_scope(column((
        presence(
            false,
            text::<_, ()>("Compact")
                .style(Style::new().width(Size::px(100.0)).height(Size::px(50.0)))
                .morph("card"),
        )
        .duration_ms(200.0),
        presence(
            true,
            text::<_, ()>("Expanded")
                .style(Style::new().width(Size::px(300.0)).height(Size::px(150.0)))
                .morph("card"),
        )
        .duration_ms(200.0),
    )));

    View::<()>::rebuild(&v2, &v1, &mut ctx, &mut el);
    assert_eq!(el.active_morphs.len(), 1);
    assert_eq!(el.active_morphs[0].id, MorphId::new("card"));

    // Compute layout so target node bounds are resolved
    ctx.compute_layout(800.0, 600.0);

    // Step animation with a tick
    View::<()>::handle_event(&v2, &mut el, &(), Event::Tick { dt: 0.1 }, &mut ctx);
    assert!(el.active_morphs[0].shuttle_node.is_some());
    let shuttle = el.active_morphs[0].shuttle_node.unwrap();
    let shuttle_c = shuttle.get_constraints(&ctx).unwrap();
    assert_eq!(shuttle_c.z_index, 100);

    // Advance time past duration and tick to settle
    std::thread::sleep(std::time::Duration::from_millis(400));
    View::<()>::handle_event(&v2, &mut el, &(), Event::Tick { dt: 0.4 }, &mut ctx);

    assert!(el.active_morphs.is_empty());
    View::<()>::teardown(&v2, &mut ctx, &mut el);
}

/// A scope that swaps the shared elements by itself, with no rebuild from
/// above, starts the flight, and later runs of scopes do not disturb it.
#[test]
fn test_morph_scope_flies_when_a_scope_inside_swaps_the_elements() {
    use crate::ui::presence::presence;
    use crate::ui::widgets::column;
    use crate::{scope, signal};

    let (expanded, other) = (signal(false), signal(0));
    let (e, o) = (expanded.clone(), other.clone());
    let view = morph_scope(column((
        scope(move || {
            let on = e.get();
            column((
                presence(!on, text::<_, ()>("Compact").morph("card")).duration_ms(300.0),
                presence(on, text::<_, ()>("Expanded").morph("card")).duration_ms(300.0),
            ))
        }),
        scope(move || text::<_, ()>(o.get().to_string())),
    )));

    let mut ctx = Context::new();
    let mut el = View::<()>::build(&view, &mut ctx);
    ctx.root_attach(View::<()>::get_node(&view, &el));
    ctx.compute_layout(800.0, 600.0);
    let compact = el.known_nodes[&MorphId::new("card")];

    expanded.set(true);
    View::<()>::recompose(&view, &mut el, &mut ctx, None, None);
    assert_eq!(el.active_morphs.len(), 1);
    let target = el.active_morphs[0].target_node;
    assert_eq!(el.active_morphs[0].source_node, compact);
    assert_ne!(target, compact);
    ctx.compute_layout(800.0, 600.0);
    View::<()>::handle_event(&view, &mut el, &(), Event::Tick { dt: 0.016 }, &mut ctx);
    let shuttle = el.active_morphs[0].shuttle_node.unwrap();

    other.set(1);
    View::<()>::recompose(&view, &mut el, &mut ctx, None, None);
    ctx.compute_layout(800.0, 600.0);
    assert_eq!(el.active_morphs.len(), 1);
    assert_eq!(el.active_morphs[0].target_node, target);
    assert_eq!(el.active_morphs[0].shuttle_node, Some(shuttle));
    assert_eq!(target.parent(&ctx), el.active_morphs[0].shuttle_target_box);

    std::thread::sleep(std::time::Duration::from_millis(400));
    View::<()>::handle_event(&view, &mut el, &(), Event::Tick { dt: 0.4 }, &mut ctx);
    assert!(el.active_morphs.is_empty());
    assert!(ctx.layout.is_valid(target.0));
    View::<()>::teardown(&view, &mut ctx, &mut el);
}

/// An app rebuilds for unrelated reasons during a flight: the flight runs
/// on, from the compact node to the expanded one, and never turns back.
#[test]
fn test_morph_scope_flight_survives_rebuilds() {
    use crate::ui::presence::presence;
    use crate::ui::style::ViewStyleExt;
    use crate::ui::widgets::column;
    use crate::{Size, Style};

    let scope = |expanded: bool| {
        morph_scope(column((
            presence(
                !expanded,
                text::<_, ()>("Compact")
                    .style(Style::new().width(Size::px(100.0)).height(Size::px(50.0)))
                    .morph("card"),
            )
            .duration_ms(300.0),
            presence(
                expanded,
                text::<_, ()>("Expanded")
                    .style(Style::new().width(Size::px(300.0)).height(Size::px(150.0)))
                    .morph("card"),
            )
            .duration_ms(300.0),
        )))
    };

    let mut ctx = Context::new();
    let v1 = scope(false);
    let mut el = View::<()>::build(&v1, &mut ctx);
    ctx.root_attach(View::<()>::get_node(&v1, &el));
    ctx.compute_layout(800.0, 600.0);
    let compact = el.known_nodes[&MorphId::new("card")];

    let v2 = scope(true);
    View::<()>::rebuild(&v2, &v1, &mut ctx, &mut el);
    let expanded = el.known_nodes[&MorphId::new("card")];
    assert_ne!(compact, expanded);
    ctx.compute_layout(800.0, 600.0);
    View::<()>::handle_event(&v2, &mut el, &(), Event::Tick { dt: 0.016 }, &mut ctx);
    let shuttle = el.active_morphs[0].shuttle_node.unwrap();

    // Unrelated updates, mid-flight.
    for _ in 0..3 {
        let same = scope(true);
        View::<()>::rebuild(&same, &v2, &mut ctx, &mut el);
        ctx.compute_layout(800.0, 600.0);
        View::<()>::handle_event(&same, &mut el, &(), Event::Tick { dt: 0.016 }, &mut ctx);

        assert_eq!(el.active_morphs.len(), 1);
        let flight = &el.active_morphs[0];
        assert_eq!(flight.id, MorphId::new("card"));
        assert_eq!(flight.source_node, compact);
        assert_eq!(flight.target_node, expanded);
        assert_eq!(flight.shuttle_node, Some(shuttle));
        assert_eq!(compact.parent(&ctx), flight.shuttle_source_box);
        assert_eq!(expanded.parent(&ctx), flight.shuttle_target_box);
    }

    // Landing gives both nodes back to their views, alive.
    std::thread::sleep(std::time::Duration::from_millis(400));
    View::<()>::handle_event(&v2, &mut el, &(), Event::Tick { dt: 0.4 }, &mut ctx);
    assert!(el.active_morphs.is_empty());
    assert!(ctx.layout.is_valid(expanded.0));
    assert!(!ctx.layout.is_valid(shuttle.0));
    View::<()>::teardown(&v2, &mut ctx, &mut el);
}

/// Settling a flight puts its source back where it was, instead of
/// destroying it with the shuttle under the view that owns it.
#[test]
fn test_settled_flight_returns_its_source() {
    use crate::ui::presence::presence;
    use crate::ui::widgets::column;

    let scope = |b: bool| {
        morph_scope(column((
            presence(!b, text::<_, ()>("A").morph("card")).duration_ms(300.0),
            presence(b, text::<_, ()>("B").morph("card")).duration_ms(300.0),
        )))
    };
    let mut ctx = Context::new();
    let v1 = scope(false);
    let mut el = View::<()>::build(&v1, &mut ctx);
    ctx.root_attach(View::<()>::get_node(&v1, &el));
    ctx.compute_layout(800.0, 600.0);
    let a = el.known_nodes[&MorphId::new("card")];
    let a_parent = a.parent(&ctx);

    let v2 = scope(true);
    View::<()>::rebuild(&v2, &v1, &mut ctx, &mut el);
    ctx.compute_layout(800.0, 600.0);
    View::<()>::handle_event(&v2, &mut el, &(), Event::Tick { dt: 0.016 }, &mut ctx);
    assert!(el.active_morphs[0].shuttle_node.is_some());

    settle_morphs(&mut ctx, &mut el.active_morphs);
    assert!(ctx.layout.is_valid(a.0));
    assert_eq!(a.parent(&ctx), a_parent);
    View::<()>::teardown(&v2, &mut ctx, &mut el);
}

#[test]
fn test_morph_scope_rapid_toggle_settles() {
    use crate::ui::presence::presence;
    use crate::ui::widgets::column;

    let mut ctx = Context::new();

    let v1 = morph_scope(column((
        presence(true, text::<_, ()>("Card A").morph("card")).duration_ms(300.0),
        presence(false, text::<_, ()>("Card B").morph("card")).duration_ms(300.0),
    )));

    let mut el = View::<()>::build(&v1, &mut ctx);
    let root = View::<()>::get_node(&v1, &el);
    ctx.root_attach(root);
    ctx.compute_layout(800.0, 600.0);

    // Toggle 1 -> 2
    let v2 = morph_scope(column((
        presence(false, text::<_, ()>("Card A").morph("card")).duration_ms(300.0),
        presence(true, text::<_, ()>("Card B").morph("card")).duration_ms(300.0),
    )));
    View::<()>::rebuild(&v2, &v1, &mut ctx, &mut el);
    assert_eq!(el.active_morphs.len(), 1);
    let card_b = el.active_morphs[0].target_node;

    ctx.compute_layout(800.0, 600.0);
    View::<()>::handle_event(&v2, &mut el, &(), Event::Tick { dt: 0.05 }, &mut ctx);

    // Toggle rapidly back before flight finishes (2 -> 1)
    let v3 = morph_scope(column((
        presence(true, text::<_, ()>("Card A").morph("card")).duration_ms(300.0),
        presence(false, text::<_, ()>("Card B").morph("card")).duration_ms(300.0),
    )));
    View::<()>::rebuild(&v3, &v2, &mut ctx, &mut el);
    assert_eq!(el.active_morphs.len(), 1);
    // The new flight goes from B to the A built again.
    assert_eq!(el.active_morphs[0].source_node, card_b);
    assert_eq!(
        el.active_morphs[0].target_node,
        el.known_nodes[&MorphId::new("card")]
    );
    assert_ne!(el.active_morphs[0].target_node, card_b);

    ctx.compute_layout(800.0, 600.0);
    View::<()>::handle_event(&v3, &mut el, &(), Event::Tick { dt: 0.05 }, &mut ctx);

    // Settle completely
    std::thread::sleep(std::time::Duration::from_millis(400));
    View::<()>::handle_event(&v3, &mut el, &(), Event::Tick { dt: 0.4 }, &mut ctx);
    assert!(el.active_morphs.is_empty());

    View::<()>::teardown(&v3, &mut ctx, &mut el);
}

#[test]
fn test_morph_scope_view_sequence_compatibility() {
    use crate::ui::presence::presence;
    use crate::ui::widgets::column;

    let mut ctx = Context::new();

    let v = column((
        text::<_, ()>("Header"),
        column((
            presence(true, text::<_, ()>("Item 1").morph("item")),
            presence(false, text::<_, ()>("Item 2").morph("item")),
        ))
        .morph_scope(),
        text::<_, ()>("Footer"),
    ));

    let mut el = View::<()>::build(&v, &mut ctx);
    let parent = View::<()>::get_node(&v, &el);
    assert_eq!(parent.children(&ctx).len(), 3);

    View::<()>::teardown(&v, &mut ctx, &mut el);
}

/// What does not fly in an outgoing presence plays its exit motion while
/// the flight leaves it, and the presence is torn down only once the
/// flight lands.
#[test]
fn test_outgoing_presence_exits_during_its_flight() {
    use crate::ui::presence::presence;
    use crate::ui::style::ViewStyleExt;
    use crate::ui::transition::Motion;
    use crate::ui::widgets::column;
    use crate::{Size, Style};

    let scope = |expanded: bool| {
        morph_scope(column((
            presence(
                !expanded,
                column((
                    text::<_, ()>("Compact")
                        .style(Style::new().width(Size::px(100.0)).height(Size::px(50.0)))
                        .morph("card"),
                    text::<_, ()>("Header"),
                )),
            )
            .exit(Motion::fade_out())
            .duration_ms(200.0)
            .curve(Curve::linear()),
            presence(
                expanded,
                text::<_, ()>("Expanded")
                    .style(Style::new().width(Size::px(300.0)).height(Size::px(150.0)))
                    .morph("card")
                    .transition(MorphTransition::new().duration_ms(600.0)),
            )
            .duration_ms(200.0),
        )))
    };

    let mut ctx = Context::new();
    let v1 = scope(false);
    let mut el = View::<()>::build(&v1, &mut ctx);
    ctx.root_attach(View::<()>::get_node(&v1, &el));
    ctx.compute_layout(800.0, 600.0);
    let compact = el.known_nodes[&MorphId::new("card")];
    let outgoing = compact.parent(&ctx).unwrap();
    assert!(!ctx.is_morph_active_for(outgoing));

    let v2 = scope(true);
    View::<()>::rebuild(&v2, &v1, &mut ctx, &mut el);
    ctx.compute_layout(800.0, 600.0);
    View::<()>::handle_event(&v2, &mut el, &(), Event::Tick { dt: 0.016 }, &mut ctx);
    assert!(el.active_morphs[0].shuttle_node.is_some());
    assert!(
        !compact.is_descendant_of(&ctx, outgoing) && ctx.is_morph_active_for(outgoing),
        "the flight is known to leave the outgoing view from its shuttle"
    );

    std::thread::sleep(std::time::Duration::from_millis(100));
    View::<()>::handle_event(&v2, &mut el, &(), Event::Tick { dt: 0.1 }, &mut ctx);
    assert_eq!(el.active_morphs.len(), 1, "the flight is still going");
    let opacity = outgoing.get_effects(&ctx).unwrap_or_default().opacity;
    assert!(
        opacity < 0.9,
        "the outgoing view fades during the flight: {opacity}"
    );

    // The fade ends before the flight: the outgoing view stays (faded
    // out) until the flight lands, for the source to return to it.
    std::thread::sleep(std::time::Duration::from_millis(150));
    View::<()>::handle_event(&v2, &mut el, &(), Event::Tick { dt: 0.15 }, &mut ctx);
    assert_eq!(el.active_morphs.len(), 1, "the flight is still going");
    assert!(
        ctx.layout.is_valid(outgoing.0),
        "held until the flight lands"
    );
    assert_eq!(outgoing.get_effects(&ctx).unwrap_or_default().opacity, 0.0);

    while !el.active_morphs.is_empty() {
        std::thread::sleep(std::time::Duration::from_millis(50));
        View::<()>::handle_event(&v2, &mut el, &(), Event::Tick { dt: 0.05 }, &mut ctx);
    }
    View::<()>::handle_event(&v2, &mut el, &(), Event::Tick { dt: 0.016 }, &mut ctx);
    assert!(!ctx.layout.is_valid(outgoing.0), "torn down once landed");
    assert!(ctx.morph_flight_nodes.is_empty());
    View::<()>::teardown(&v2, &mut ctx, &mut el);
}

/// A presence whose node flies itself leaves its motion to the shuttle
/// while it flies, and the entering node ends fully shown.
#[test]
fn test_presence_of_a_flying_node_leaves_it_to_the_shuttle() {
    use crate::ui::presence::presence;
    use crate::ui::style::ViewStyleExt;
    use crate::ui::transition::Motion;
    use crate::ui::widgets::column;
    use crate::{Size, Style};

    let scope = |expanded: bool| {
        morph_scope(column((
            presence(
                !expanded,
                text::<_, ()>("Compact")
                    .style(Style::new().width(Size::px(100.0)).height(Size::px(50.0)))
                    .morph("card"),
            )
            .exit(Motion::fade_out())
            .duration_ms(100.0),
            presence(
                expanded,
                text::<_, ()>("Expanded")
                    .style(Style::new().width(Size::px(300.0)).height(Size::px(150.0)))
                    .morph("card")
                    .transition(MorphTransition::new().duration_ms(300.0)),
            )
            .enter(Motion::fade_in())
            .duration_ms(100.0),
        )))
    };

    let mut ctx = Context::new();
    let v1 = scope(false);
    let mut el = View::<()>::build(&v1, &mut ctx);
    ctx.root_attach(View::<()>::get_node(&v1, &el));
    ctx.compute_layout(800.0, 600.0);
    let compact = el.known_nodes[&MorphId::new("card")];

    let v2 = scope(true);
    View::<()>::rebuild(&v2, &v1, &mut ctx, &mut el);
    let expanded = el.known_nodes[&MorphId::new("card")];
    ctx.compute_layout(800.0, 600.0);
    View::<()>::handle_event(&v2, &mut el, &(), Event::Tick { dt: 0.016 }, &mut ctx);
    assert!(ctx.is_morph_flying(compact) && ctx.is_morph_flying(expanded));

    std::thread::sleep(std::time::Duration::from_millis(60));
    View::<()>::handle_event(&v2, &mut el, &(), Event::Tick { dt: 0.06 }, &mut ctx);
    assert_eq!(el.active_morphs.len(), 1);
    // The shuttle's boxes cross-fade them: no fade of their own on top.
    assert_eq!(compact.get_effects(&ctx).unwrap_or_default().opacity, 1.0);

    while !el.active_morphs.is_empty() {
        std::thread::sleep(std::time::Duration::from_millis(50));
        View::<()>::handle_event(&v2, &mut el, &(), Event::Tick { dt: 0.05 }, &mut ctx);
    }
    View::<()>::handle_event(&v2, &mut el, &(), Event::Tick { dt: 0.016 }, &mut ctx);
    assert!(!ctx.layout.is_valid(compact.0), "the outgoing node is gone");
    assert_eq!(expanded.get_effects(&ctx).unwrap_or_default().opacity, 1.0);
    View::<()>::teardown(&v2, &mut ctx, &mut el);
}
