use super::*;
use crate::ui::{Event, View, widgets::text};

#[derive(Clone, Debug, PartialEq)]
enum TestResizeMsg {
    Resized(f32, f32),
}

#[test]
fn test_on_resize_event_flow() {
    let mut ctx = Context::new();
    let view = text::<_, TestResizeMsg>("Resize Target")
        .on_resize(|_state, computed| Some(TestResizeMsg::Resized(computed.w, computed.h)));

    let mut element = view.build(&mut ctx);
    let node = view.get_node(&element);
    ctx.root_attach(node);

    ctx.compute_layout(300.0, 150.0);
    let comp = node.get_computed(&ctx).unwrap();

    view.on_layout(&mut element, comp, &mut ctx);

    let (res, msg) = view.handle_event(&mut element, &(), Event::Tick { dt: 0.016 }, &mut ctx);
    assert_eq!(res, EventResult::Handled);
    assert_eq!(msg, Some(TestResizeMsg::Resized(comp.w, comp.h)));

    // Second tick with no layout change does not re-emit
    let (res2, msg2) = view.handle_event(&mut element, &(), Event::Tick { dt: 0.016 }, &mut ctx);
    assert_eq!(res2, EventResult::Ignored);
    assert_eq!(msg2, None);
}

/// A 100 × 50 spacer that reports its width when resized.
fn sized_target() -> impl View<(), Message = f32> {
    use crate::style::{Size, Style};
    use crate::ui::style::ViewStyleExt;
    crate::ui::widgets::spacer::<f32>()
        .style(Style::new().width(Size::px(100.)).height(Size::px(50.)))
        .on_resize(|_, c| Some(c.w))
}

/// Lays `view` out as the root, runs the layout callbacks and one tick,
/// and returns the message the tick produced.
fn resize_message<V: View<(), Message = f32>>(view: V) -> Option<f32> {
    let mut ctx = Context::new();
    let mut element = view.build(&mut ctx);
    let node = view.get_node(&element);
    ctx.root_attach(node);
    ctx.compute_layout(300.0, 300.0);
    let comp = node.get_computed(&ctx).unwrap();
    view.on_layout(&mut element, comp, &mut ctx);
    let (_, msg) = view.handle_event(&mut element, &(), Event::Tick { dt: 0.016 }, &mut ctx);
    view.teardown(&mut ctx, &mut element);
    msg
}

/// Every wrapper passes layout results on to its child, so an
/// `on_resize` under it still fires.
#[test]
fn test_wrappers_forward_on_layout() {
    use crate::ui::morph::morph_scope;
    use crate::ui::widgets::{container, csd_frame, safe_area, scroll_view, tooltip};

    let wrap = |v| container((v,));
    let cases: Vec<(&str, Option<f32>)> = vec![
        ("bare", resize_message(wrap(sized_target()))),
        (
            "on_click",
            resize_message(wrap(sized_target()).on_click(|_, _| None)),
        ),
        (
            "on_event",
            resize_message(wrap(sized_target()).on_event(EventKind::Click, |_| None)),
        ),
        (
            "on_drag",
            resize_message(wrap(sized_target()).on_drag(|_, _| None)),
        ),
        (
            "on_key_down",
            resize_message(wrap(sized_target()).on_key_down(|_, _| None)),
        ),
        (
            "on_global_key_down",
            resize_message(wrap(sized_target()).on_global_key_down(|_, _| None)),
        ),
        (
            "on_tick",
            resize_message(wrap(sized_target()).on_tick(|_, _| None)),
        ),
        (
            "on_scroll",
            resize_message(wrap(sized_target()).on_scroll(|_, _| None)),
        ),
        (
            "on_wheel",
            resize_message(wrap(sized_target()).on_wheel(|_, _| None)),
        ),
        (
            "on_thumb_scroll",
            resize_message(wrap(sized_target()).on_thumb_scroll(|_, _| None)),
        ),
        (
            "on_theme_changed",
            resize_message(wrap(sized_target()).on_theme_changed(|_, _| None)),
        ),
        (
            "accessible_label",
            resize_message(
                crate::accessibility::view_ext::AccessibleViewExt::accessible_label(
                    wrap(sized_target()),
                    "target",
                ),
            ),
        ),
        (
            "tooltip",
            resize_message(tooltip(wrap(sized_target()), "tip")),
        ),
        (
            "morph_scope",
            resize_message(morph_scope(wrap(sized_target()))),
        ),
        (
            "scroll_view",
            resize_message(scroll_view(wrap(sized_target()))),
        ),
        ("safe_area", resize_message(safe_area(wrap(sized_target())))),
        ("csd_frame", resize_message(csd_frame(wrap(sized_target())))),
    ];
    for (name, msg) in cases {
        assert_eq!(msg, Some(100.0), "{name}");
    }
}

#[test]
fn test_stacked_double_click_and_drag_emit_both_and_release_capture() {
    use crate::style::Style;
    use crate::ui::style::ViewStyleExt;
    use crate::ui::widgets::text;
    use mtk_layout::Size;

    fn dispatch<V: View<(), Message = &'static str>>(
        view: &V,
        el: &mut V::Element,
        ctx: &mut Context,
        event: Event,
    ) -> Vec<&'static str> {
        ctx.event_handled_node = None;
        let (_, primary) = view.handle_event(el, &(), event, ctx);
        let mut msgs = Vec::new();
        if let Some(m) = primary {
            msgs.push(m);
        }
        msgs.extend(ctx.drain_extra_messages::<&'static str>());
        msgs
    }

    fn run_case<V: View<(), Message = &'static str>>(view: V) -> Vec<&'static str> {
        let mut ctx = Context::new();
        let mut el = view.build(&mut ctx);
        let node = view.get_node(&el);
        let t0 = std::time::Instant::now();

        let press = |ctx: &mut Context, offset_ms: u64| {
            ctx.register_press(
                winit::event::MouseButton::Left,
                (20.0, 20.0),
                t0 + std::time::Duration::from_millis(offset_ms),
            );
            Event::MouseInput {
                button: winit::event::MouseButton::Left,
                pressed: true,
                x: 20.0,
                y: 20.0,
                hit_nodes: vec![node],
            }
        };
        let release = Event::MouseInput {
            button: winit::event::MouseButton::Left,
            pressed: false,
            x: 20.0,
            y: 20.0,
            hit_nodes: vec![node],
        };

        let ev1 = press(&mut ctx, 0);
        let _ = dispatch(&view, &mut el, &mut ctx, ev1);
        let _ = dispatch(&view, &mut el, &mut ctx, release.clone());
        assert!(!ctx.has_pointer_capture());

        let ev2 = press(&mut ctx, 150);
        let _ = dispatch(&view, &mut el, &mut ctx, ev2);
        let second_release_msgs = dispatch(&view, &mut el, &mut ctx, release);
        assert!(
            !ctx.has_pointer_capture(),
            "pointer capture must be released after second release"
        );

        view.teardown(&mut ctx, &mut el);
        second_release_msgs
    }

    let sized = || {
        text::<_, &'static str>("tile")
            .style(Style::new().width(Size::px(100.)).height(Size::px(100.)))
    };

    let msgs_a = run_case(
        sized()
            .on_double_click(|_, _| Some("double"))
            .on_drag(|_, d| (d.phase == DragPhase::End).then_some("end")),
    );
    assert!(msgs_a.contains(&"double"), "msgs_a={msgs_a:?}");
    assert!(msgs_a.contains(&"end"), "msgs_a={msgs_a:?}");

    let msgs_b = run_case(
        sized()
            .on_drag(|_, d| (d.phase == DragPhase::End).then_some("end"))
            .on_double_click(|_, _| Some("double")),
    );
    assert!(msgs_b.contains(&"double"), "msgs_b={msgs_b:?}");
    assert!(msgs_b.contains(&"end"), "msgs_b={msgs_b:?}");
}

#[test]
fn test_sequences_deliver_every_child_on_resize_in_one_tick() {
    use crate::style::Style;
    use crate::ui::adapter::ViewAdaptExt;
    use crate::ui::keyed::{keyed, keyed_sequence};
    use crate::ui::layer::ViewLayerExt;
    use crate::ui::overlay::ViewOverlayExt;
    use crate::ui::style::ViewStyleExt;
    use crate::ui::widgets::{column, row, text, virtual_list_count};
    use mtk_layout::Size;

    fn one_tick_messages<V: View<(), Message = usize>>(view: V) -> Vec<usize> {
        let mut ctx = Context::new();
        let mut el = view.build(&mut ctx);
        let root = view.get_node(&el);
        ctx.root_attach(root);
        ctx.compute_layout(800.0, 2000.0);
        let comp = root.get_computed(&ctx).unwrap_or_default();
        view.on_layout(&mut el, comp, &mut ctx);

        let (_, primary) = view.handle_event(&mut el, &(), Event::Tick { dt: 0.016 }, &mut ctx);
        let mut msgs: Vec<usize> = primary.into_iter().collect();
        msgs.extend(ctx.drain_extra_messages::<usize>());
        assert_eq!(ctx.extra_messages_len(), 0);

        // A second tick without layout changes emits nothing.
        let (_, second) = view.handle_event(&mut el, &(), Event::Tick { dt: 0.016 }, &mut ctx);
        assert!(second.is_none());
        assert!(ctx.drain_extra_messages::<usize>().is_empty());

        view.teardown(&mut ctx, &mut el);
        msgs
    }

    let item = |i: usize| {
        text::<_, usize>(format!("line {i}"))
            .style(Style::new().width(Size::px(100.)).height(Size::px(20.)))
            .on_resize(move |_, c| (c.h > 0.0).then_some(i))
    };

    // 1. Keyed sequence of 50 items (the repro from BUGS.md).
    let keyed_msgs = one_tick_messages(column(keyed_sequence((0..50).map(|i| keyed(i, item(i))))));
    assert_eq!(keyed_msgs, (0..50).collect::<Vec<_>>());

    // 2. Vec sequence of 50 items.
    let vec_items: Vec<_> = (0..50).map(item).collect();
    assert_eq!(
        one_tick_messages(column(vec_items)),
        (0..50).collect::<Vec<_>>()
    );

    // 3. Nested tuple + adapted child sequence keeps strict pre-order and maps queued types.
    let adapted_sub = column(
        [10u32, 20u32]
            .into_iter()
            .map(|v| {
                text::<_, u32>("sub")
                    .style(Style::new().width(Size::px(50.)).height(Size::px(20.)))
                    .on_resize(move |_, _| Some(v))
            })
            .collect::<Vec<_>>(),
    )
    .adapt((|s: &()| s) as fn(&()) -> &(), |m: u32| m as usize);

    let nested = row((item(1), adapted_sub, column((item(30), item(40)))));
    assert_eq!(one_tick_messages(nested), vec![1, 10, 20, 30, 40]);

    // 4. Virtual list visible items all report in one tick.
    let vl = virtual_list_count(5, 20.0, item)
        .style(Style::new().width(Size::px(200.)).height(Size::px(200.)));
    assert_eq!(one_tick_messages(vl), vec![0, 1, 2, 3, 4]);

    // 5. Open overlay delivers tick to both flyout and anchor.
    let ov = item(2).overlay(item(1)).is_open(true);
    assert_eq!(one_tick_messages(ov), vec![1, 2]);

    // 6. Active modal layer delivers tick to both modal and base view.
    let modal = item(2).modal(true, item(1));
    assert_eq!(one_tick_messages(modal), vec![1, 2]);

    // 7. Non-Tick events still stop at the first handler in a sequence.
    let mut ctx = Context::new();
    let key_seq = column((
        text::<_, usize>("first").on_global_key_down(|_, _| Some(1)),
        text::<_, usize>("second").on_global_key_down(|_, _| Some(2)),
    ));
    let mut el = key_seq.build(&mut ctx);
    let key_ev = Event::KeyboardInput {
        event: crate::ui::KeyEvent::new(
            winit::keyboard::Key::Named(winit::keyboard::NamedKey::Enter),
            winit::event::ElementState::Pressed,
        ),
        is_synthetic: true,
    };
    let (_, primary) = key_seq.handle_event(&mut el, &(), key_ev, &mut ctx);
    assert_eq!(primary, Some(1));
    assert!(ctx.drain_extra_messages::<usize>().is_empty());
    key_seq.teardown(&mut ctx, &mut el);
}
