use super::*;
use crate::Edges;
use crate::FlexDirection;
use crate::animation::{Curve, Spring};
use crate::ui::widgets::{column, row, text};

#[test]
fn test_row_flex_direction_preserved_when_styled() {
    let mut ctx = Context::new();
    let row_view = row((text::<_, ()>("Left"), text::<_, ()>("Right")))
        .style(Style::new().padding(Edges::all(10.0)));

    let element = View::<()>::build(&row_view, &mut ctx);
    let node = View::<()>::get_node(&row_view, &element);
    let constraints = node.get_constraints(&ctx).unwrap();

    assert_eq!(constraints.flex_direction, FlexDirection::Row);
}

#[test]
fn test_column_flex_direction_preserved_when_styled() {
    let mut ctx = Context::new();
    let col_view = column((text::<_, ()>("Top"), text::<_, ()>("Bottom")))
        .style(Style::new().padding(Edges::all(10.0)));

    let element = View::<()>::build(&col_view, &mut ctx);
    let node = View::<()>::get_node(&col_view, &element);
    let constraints = node.get_constraints(&ctx).unwrap();

    assert_eq!(constraints.flex_direction, FlexDirection::Column);
}

#[test]
fn test_row_flex_direction_explicit_override() {
    let mut ctx = Context::new();
    let row_view = row((text::<_, ()>("A"), text::<_, ()>("B")))
        .style(Style::new().flex_direction(FlexDirection::Column));

    let element = View::<()>::build(&row_view, &mut ctx);
    let node = View::<()>::get_node(&row_view, &element);
    let constraints = node.get_constraints(&ctx).unwrap();

    assert_eq!(constraints.flex_direction, FlexDirection::Column);
}

#[test]
fn test_style_merge_and_mixins() {
    let base = Style::new().padding(Edges::all(10.0)).corner_radius(12.0);
    let mixin = |s: Style| s.scale(1.2).opacity(0.8);
    let combined = base.apply(mixin).when(true, |s| s.gap(8.0));

    assert_eq!(
        combined.base_constraints.padding,
        crate::style::LengthEdges::all(10.0)
    );
    assert_eq!(combined.base_effects.transform.scale[0], 1.2);
    assert_eq!(combined.base_effects.opacity, 0.8);
    assert_eq!(
        combined.base_constraints.row_gap,
        crate::style::Length::Px(8.0)
    );
    assert_eq!(
        combined.base_constraints.column_gap,
        crate::style::Length::Px(8.0)
    );
}

#[test]
fn test_frosted_glass_layout() {
    use crate::rgb;
    use crate::style::{AlignItems, JustifyContent, Size, Style, TextStyle};
    use crate::text_property::FontWeight;
    use crate::ui::ViewStyleExt;
    use crate::ui::widgets::{column, row, text};

    let mut ctx = Context::new();
    ctx.set_text_sizing_func(move |ctx, _node, text, userdata, avail_w, avail_h| {
        let default_style = TextStyle::default();
        let (style, spans) =
            if let Some(info) = userdata.and_then(|u| u.downcast_ref::<crate::TextRenderInfo>()) {
                (&info.style, &info.spans[..])
            } else if let Some(style) = userdata.and_then(|u| u.downcast_ref::<TextStyle>()) {
                (style, &[][..])
            } else {
                (&default_style, &[][..])
            };

        let text_ctx = ctx.text_context.clone();
        crate::text::measure_text(None, text, style, avail_w, avail_h, &text_ctx, spans)
    });

    let view = row((column((
        // Window Top Title Bar
        row((
            text::<_, ()>("Frosted Acrylic Glass Inspector").style(Style::new().set_text_style(
                TextStyle {
                    font_size: crate::style::Length::Px(16.0),
                    color: rgb!(15, 23, 42),
                    font_weight: FontWeight::BOLD,
                    ..Default::default()
                },
            )),
            text::<_, ()>("Blur Active").style(
                Style::new()
                    .padding(Edges::symmetric(10.0, 4.0))
                    .set_text_style(TextStyle {
                        font_size: crate::style::Length::Px(11.5),
                        color: rgb!(5, 150, 105),
                        ..Default::default()
                    }),
            ),
        ))
        .style(
            Style::new()
                .width(Size::percent(1.0))
                .align_items(AlignItems::Center)
                .justify_content(JustifyContent::SpaceBetween),
        ),
    ))
    .style(
        Style::new()
            .width(Size::px(720.0))
            .padding(Edges::all(22.0))
            .backdrop_blur(28.0),
    ),));

    let element = View::<()>::build(&view, &mut ctx);
    let root_node = View::<()>::get_node(&view, &element);
    ctx.root_attach(root_node);
    ctx.compute_layout(900.0, 720.0);
    ctx.build_render_list(crate::style::Rect {
        x: 0.0,
        y: 0.0,
        w: 900.0,
        h: 720.0,
    });

    for (idx, cmd) in ctx.render_list().enumerate() {
        println!(
            "CMD {}: kind={:?}, node={:?}, computed={:?}, clip={:?}",
            idx,
            cmd.kind(),
            cmd.node(),
            cmd.computed(),
            cmd.clip()
        );
        if let Some(txt) = cmd.node().get_text(&ctx) {
            println!("   -> text: {:?}", txt);
        }
    }

    println!(
        "Node 3 text: {:?}",
        crate::Node(crate::layout::NodeId {
            index: 3,
            generation: 0
        })
        .get_text(&ctx)
    );
    println!(
        "Node 3 computed: {:?}",
        crate::Node(crate::layout::NodeId {
            index: 3,
            generation: 0
        })
        .get_computed(&ctx)
    );
}

#[test]
fn test_styled_view_focus_ring() {
    let mut ctx = Context::new();
    let view = crate::ui::widgets::input_text().style(
        Style::new()
            .border(1.0, crate::rgb!(100, 100, 100))
            .on_focus(|s| s.border(3.0, crate::rgb!(0, 120, 255))),
    );

    let mut el = view.build(&mut ctx);
    let node = view.get_node(&el);

    // Before focus: border is 1.0
    let cons_unfocused = node.get_constraints(&ctx).unwrap();
    assert_eq!(cons_unfocused.border.top, crate::style::Length::Px(1.0));

    // Request focus
    ctx.request_focus(node);
    view.rebuild(&view, &mut ctx, &mut el);

    // After focus: on_focus applied, border becomes 3.0
    let cons_focused = node.get_constraints(&ctx).unwrap();
    assert_eq!(cons_focused.border.top, crate::style::Length::Px(3.0));
}

#[test]
fn test_nested_styled_view_active_suppression() {
    use crate::ui::widgets::button;

    let mut ctx = Context::new();

    let inner_btn = button::<_, ()>("Inner Button");
    let parent_card = row((inner_btn,)).style(Style::new().scale(1.0).on_active(|s| s.scale(0.8)));

    let mut el = View::<()>::build(&parent_card, &mut ctx);
    let parent_node = View::<()>::get_node(&parent_card, &el);
    let child_node = View::<()>::get_node(&parent_card.inner.children.0, &el.0.1.0);

    // 1. Click child button: both child and parent are in hit_nodes
    // Press on child button (button consumes press -> Handled)
    let _ = View::<()>::handle_event(
        &parent_card,
        &mut el,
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

    // Parent active state must be suppressed (scale remains 1.0)
    assert!(!el.1.is_active);
    let parent_eff = ctx.effects.get(&parent_node).cloned().unwrap_or_default();
    assert_eq!(parent_eff.transform.scale[0], 1.0);

    // Release on child button
    let _ = View::<()>::handle_event(
        &parent_card,
        &mut el,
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

    // 2. Click directly on parent (child not in hit_nodes)
    let _ = View::<()>::handle_event(
        &parent_card,
        &mut el,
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

    // Parent active state MUST trigger (scale becomes 0.8)
    assert!(el.1.is_active);
    let parent_eff = ctx.effects.get(&parent_node).cloned().unwrap_or_default();
    assert_eq!(parent_eff.transform.scale[0], 0.8);
}

#[test]
fn test_calculator_button_hover_and_layout_stability() {
    use crate::Color;
    use crate::style::{AlignItems, JustifyContent, Size};
    use crate::ui::widgets::text;

    let mut ctx = Context::new();

    let btn0 = text::<_, ()>("7").style(
        Style::new()
            .padding(Edges::all(20.0))
            .width(Size::Fill)
            .height(Size::Fill)
            .justify_content(JustifyContent::Center)
            .align_items(AlignItems::Center)
            .on_hover(|s| s.bg_color(Color::white)),
    );
    let btn1 = text::<_, ()>("8").style(
        Style::new()
            .padding(Edges::all(20.0))
            .width(Size::Fill)
            .height(Size::Fill)
            .justify_content(JustifyContent::Center)
            .align_items(AlignItems::Center)
            .on_hover(|s| s.bg_color(Color::white)),
    );
    let btn2 = text::<_, ()>("9").style(
        Style::new()
            .padding(Edges::all(20.0))
            .width(Size::Fill)
            .height(Size::Fill)
            .justify_content(JustifyContent::Center)
            .align_items(AlignItems::Center)
            .on_hover(|s| s.bg_color(Color::white)),
    );
    let btn3 = text::<_, ()>("/").style(
        Style::new()
            .padding(Edges::all(20.0))
            .width(Size::Fill)
            .height(Size::Fill)
            .justify_content(JustifyContent::Center)
            .align_items(AlignItems::Center)
            .on_hover(|s| s.bg_color(Color::white)),
    );

    let row_view = row((btn0, btn1, btn2, btn3)).style(
        Style::new()
            .width(Size::percent(1.0))
            .height(Size::Fill)
            .gap(10.0)
            .flex_direction(FlexDirection::Row),
    );

    let root_view = column((row_view,)).style(
        Style::new()
            .width(Size::px(400.0))
            .height(Size::px(400.0))
            .flex_direction(FlexDirection::Column),
    );

    let mut el = View::<()>::build(&root_view, &mut ctx);
    let root_node = View::<()>::get_node(&root_view, &el);
    ctx.root_attach(root_node);
    // Exact flex geometry: no snapping to device pixels.
    ctx.layout.set_pixel_snapping(false);

    ctx.compute_layout(400.0, 400.0);

    let row_el = &el.0.1.0;
    let b0_node = View::<()>::get_node(&root_view.inner.children.0.inner.children.0, &row_el.0.1.0);
    let b1_node = View::<()>::get_node(&root_view.inner.children.0.inner.children.1, &row_el.0.1.1);

    let comp0 = b0_node.get_computed(&ctx).unwrap();
    let comp1 = b1_node.get_computed(&ctx).unwrap();
    assert!((comp0.w - 92.5).abs() < 1e-3, "comp0.w = {}", comp0.w);
    assert!((comp1.w - 92.5).abs() < 1e-3, "comp1.w = {}", comp1.w);

    // Hover over b0
    let _ = View::<()>::handle_event(
        &root_view,
        &mut el,
        &(),
        Event::CursorMoved {
            x: 10.0,
            y: 10.0,
            delta_x: 0.0,
            delta_y: 0.0,
            hit_nodes: vec![b0_node],
        },
        &mut ctx,
    );

    ctx.compute_layout(400.0, 400.0);

    let comp0_after = b0_node.get_computed(&ctx).unwrap();
    let comp1_after = b1_node.get_computed(&ctx).unwrap();
    assert!(
        (comp0_after.w - 92.5).abs() < 1e-3,
        "comp0_after.w = {}",
        comp0_after.w
    );
    assert!(
        (comp1_after.w - 92.5).abs() < 1e-3,
        "comp1_after.w = {}",
        comp1_after.w
    );

    // Hover over b1
    let _ = View::<()>::handle_event(
        &root_view,
        &mut el,
        &(),
        Event::CursorMoved {
            x: 110.0,
            y: 10.0,
            delta_x: 0.0,
            delta_y: 0.0,
            hit_nodes: vec![b1_node],
        },
        &mut ctx,
    );

    ctx.compute_layout(400.0, 400.0);

    let comp0_after2 = b0_node.get_computed(&ctx).unwrap();
    let comp1_after2 = b1_node.get_computed(&ctx).unwrap();
    assert!(
        (comp0_after2.w - 92.5).abs() < 1e-3,
        "comp0_after2.w = {}",
        comp0_after2.w
    );
    assert!(
        (comp1_after2.w - 92.5).abs() < 1e-3,
        "comp1_after2.w = {}",
        comp1_after2.w
    );
}

#[test]
fn test_effects_merge_explicit_opacity_one() {
    let base = Style::new().opacity(0.7);
    let hover = Style::new().opacity(1.0);
    let merged = base.merge(hover);
    assert_eq!(merged.base_effects.opacity, 1.0);

    // When other did not explicitly set opacity, base opacity is preserved
    let base2 = Style::new().opacity(0.7);
    let active = Style::new().scale(0.95);
    let merged2 = base2.merge(active);
    assert_eq!(merged2.base_effects.opacity, 0.7);
    assert_eq!(merged2.base_effects.transform.scale[0], 0.95);
}

/// A view's pressed style shows when its own click handler takes the
/// press: `on_click` under `.style(..on_active..)` still looks pressed.
#[test]
fn test_own_click_handler_keeps_the_pressed_style() {
    use crate::ui::event::{EventKind, ViewEventExt};
    let mut ctx = Context::new();
    let view = text::<_, ()>("Go")
        .on_event(EventKind::Click, |_| None)
        .style(Style::new().scale(1.0).on_active(|s| s.scale(0.9)));
    let mut el = View::<()>::build(&view, &mut ctx);
    let node = View::<()>::get_node(&view, &el);
    let (res, _) = View::<()>::handle_event(
        &view,
        &mut el,
        &(),
        Event::MouseInput {
            button: winit::event::MouseButton::Left,
            pressed: true,
            hit_nodes: vec![node],
            x: 0.0,
            y: 0.0,
        },
        &mut ctx,
    );
    assert_eq!(res, crate::ui::event::EventResult::Handled);
    assert!(el.1.is_active);
    View::<()>::teardown(&view, &mut ctx, &mut el);
}

#[test]
fn test_opacity_hover_and_active_composition() {
    let mut ctx = Context::new();
    let styled = crate::ui::widgets::container((crate::ui::widgets::text::<_, ()>("test"),)).style(
        Style::new()
            .opacity(0.7)
            .on_hover(|s| s.opacity(1.0))
            .on_active(|s| s.scale(0.98))
            .transition(TransitionProperty::Opacity, 150.0, Curve::ease_in_out()),
    );

    let mut el = View::<()>::build(&styled, &mut ctx);
    let node = View::<()>::get_node(&styled, &el);

    // Initial state: opacity is 0.7
    let initial_effects = node.get_effects(&ctx).unwrap();
    assert_eq!(initial_effects.opacity, 0.7);
    assert_eq!(initial_effects.transform.scale[0], 1.0);

    // Hover event
    let _ = View::<()>::handle_event(
        &styled,
        &mut el,
        &(),
        Event::CursorMoved {
            x: 0.0,
            y: 0.0,
            delta_x: 0.0,
            delta_y: 0.0,
            hit_nodes: vec![node],
        },
        &mut ctx,
    );

    assert!(el.1.is_hovered);
    let target = styled.compute_target_style(&el.1);
    assert_eq!(target.base_effects.opacity, 1.0);
    assert_eq!(target.base_effects.transform.scale[0], 1.0);

    // Press down (Active + Hovered)
    let _ = View::<()>::handle_event(
        &styled,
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

    assert!(el.1.is_hovered);
    assert!(el.1.is_active);
    let target_active = styled.compute_target_style(&el.1);
    assert_eq!(target_active.base_effects.opacity, 1.0);
    assert_eq!(target_active.base_effects.transform.scale[0], 0.98);

    // Release mouse (Hovered, no longer Active)
    let _ = View::<()>::handle_event(
        &styled,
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

    assert!(el.1.is_hovered);
    assert!(!el.1.is_active);
    let target_hover_only = styled.compute_target_style(&el.1);
    assert_eq!(target_hover_only.base_effects.opacity, 1.0);
    assert_eq!(target_hover_only.base_effects.transform.scale[0], 1.0);

    // Move cursor away (neither Hovered nor Active)
    let _ = View::<()>::handle_event(
        &styled,
        &mut el,
        &(),
        Event::CursorMoved {
            x: 500.0,
            y: 500.0,
            delta_x: 0.0,
            delta_y: 0.0,
            hit_nodes: vec![],
        },
        &mut ctx,
    );

    assert!(!el.1.is_hovered);
    assert!(!el.1.is_active);
    let target_reset = styled.compute_target_style(&el.1);
    assert_eq!(target_reset.base_effects.opacity, 0.7);
    assert_eq!(target_reset.base_effects.transform.scale[0], 1.0);
}

#[test]
fn test_property_specific_transition_matching() {
    let mut ctx = Context::new();
    let styled = crate::ui::widgets::container((crate::ui::widgets::text::<_, ()>("test"),)).style(
        Style::new()
            .opacity(0.7)
            .on_hover(|s| s.opacity(1.0))
            .transition(TransitionProperty::Opacity, 150.0, Curve::ease_in_out()),
    );

    let mut el = View::<()>::build(&styled, &mut ctx);
    let node = View::<()>::get_node(&styled, &el);

    let _ = View::<()>::handle_event(
        &styled,
        &mut el,
        &(),
        Event::CursorMoved {
            x: 0.0,
            y: 0.0,
            delta_x: 0.0,
            delta_y: 0.0,
            hit_nodes: vec![node],
        },
        &mut ctx,
    );

    assert!(el.1.is_hovered);
    assert_eq!(el.1.transitions.len(), 1);
    let tr = &el.1.transitions[0];
    assert_eq!(tr.duration(), 150.0);
    assert_eq!(tr.curve(), Curve::ease_in_out());
}

fn hover<V: View<()>>(view: &V, el: &mut V::Element, ctx: &mut Context) {
    let node = view.get_node(el);
    let _ = view.handle_event(
        el,
        &(),
        Event::CursorMoved {
            x: 0.0,
            y: 0.0,
            delta_x: 0.0,
            delta_y: 0.0,
            hit_nodes: vec![node],
        },
        ctx,
    );
}

/// A content blur eases with `TransitionProperty::Blur`, jumps without
/// it, and a hover style that sets no blur keeps the base one.
#[test]
fn test_blur_transitions() {
    let styled = |rule: bool| {
        let mut style = Style::new().blur(1.0).on_hover(|s| s.blur(6.0));
        if rule {
            style = style.transition(TransitionProperty::Blur, 4000.0, Curve::linear());
        }
        crate::ui::widgets::container((text::<_, ()>("test"),)).style(style)
    };

    let mut ctx = Context::new();
    let eased = styled(true);
    let mut el = View::<()>::build(&eased, &mut ctx);
    let node = View::<()>::get_node(&eased, &el);
    assert_eq!(node.get_effects(&ctx).unwrap().blur, 1.0);
    hover(&eased, &mut el, &mut ctx);
    let blur = node.get_effects(&ctx).unwrap().blur;
    assert!((1.0..6.0).contains(&blur), "blur {blur}");
    assert!(el.1.is_animating);

    let mut ctx = Context::new();
    let jumps = styled(false);
    let mut el = View::<()>::build(&jumps, &mut ctx);
    let node = View::<()>::get_node(&jumps, &el);
    hover(&jumps, &mut el, &mut ctx);
    assert_eq!(node.get_effects(&ctx).unwrap().blur, 6.0);

    let kept = Style::new().blur(3.0).merge(Style::new().opacity(0.5));
    assert_eq!(kept.base_effects.blur, 3.0);
}

/// Two rules, two clocks: a 4 s fade and a 350 ms spring changed
/// together each keep their own duration and curve, and a property no
/// rule names jumps to its target.
#[test]
fn test_each_transition_keeps_its_own_duration_and_curve() {
    let spring = Spring::new(1.0, 140.0, 21.0);
    let mut ctx = Context::new();
    let styled = crate::ui::widgets::container((text::<_, ()>("test"),)).style(
        Style::new()
            .opacity(0.2)
            .bg_color(crate::Color::from_rgba8(0, 0, 0, 255))
            .on_hover(|s| {
                s.opacity(1.0)
                    .scale(1.5)
                    .bg_color(crate::Color::from_rgba8(255, 255, 255, 255))
            })
            .transition(TransitionProperty::Opacity, 4000.0, Curve::ease_out())
            .transition(TransitionProperty::Transform, 350.0, Curve::spring(spring)),
    );
    let mut el = View::<()>::build(&styled, &mut ctx);
    let node = View::<()>::get_node(&styled, &el);
    hover(&styled, &mut el, &mut ctx);

    let lane = |el: &(_, StyledViewState), p| {
        let l: &StyleTransition = el.1.transitions.iter().find(|l| l.property == p).unwrap();
        (l.duration(), l.curve(), l.start_time())
    };
    let (d, c, _) = lane(&el, TransitionProperty::Opacity);
    assert_eq!((d, c), (4000.0, Curve::ease_out()));
    let (d, c, started) = lane(&el, TransitionProperty::Transform);
    assert_eq!((d, c), (350.0, Curve::spring(spring)));

    // Background has no rule: it is already white, not fading in.
    let e = node.get_effects(&ctx).unwrap();
    assert_eq!(
        e.background,
        crate::Color::from_rgba8(255, 255, 255, 255).into()
    );
    // Both are still on their way.
    assert!(e.opacity < 1.0);
    assert!(el.1.is_animating);

    // A rebuild that changes only the opacity restarts the fade and
    // leaves the spring's clock alone.
    std::thread::sleep(std::time::Duration::from_millis(5));
    let refaded = crate::ui::widgets::container((text::<_, ()>("test"),)).style(
        Style::new()
            .opacity(0.2)
            .bg_color(crate::Color::from_rgba8(0, 0, 0, 255))
            .on_hover(|s| {
                s.opacity(0.6)
                    .scale(1.5)
                    .bg_color(crate::Color::from_rgba8(255, 255, 255, 255))
            })
            .transition(TransitionProperty::Opacity, 4000.0, Curve::ease_out())
            .transition(TransitionProperty::Transform, 350.0, Curve::spring(spring)),
    );
    let (_, _, faded) = lane(&el, TransitionProperty::Opacity);
    View::<()>::rebuild(&refaded, &styled, &mut ctx, &mut el);
    assert_eq!(lane(&el, TransitionProperty::Transform).2, started);
    assert!(lane(&el, TransitionProperty::Opacity).2 > faded);
}

#[test]
fn test_sizing_transition_width_and_height() {
    use crate::style::{Length, Size};
    let mut ctx = Context::new();
    let styled = crate::ui::widgets::container((crate::ui::widgets::text::<_, ()>("test"),)).style(
        Style::new()
            .width(Size::px(100.0))
            .height(Size::px(50.0))
            .on_hover(|s| s.width(Size::px(200.0)).height(Size::px(100.0)))
            .transition(TransitionProperty::Size, 200.0, Curve::ease_out()),
    );

    let mut el = View::<()>::build(&styled, &mut ctx);
    let node = View::<()>::get_node(&styled, &el);

    let cons_initial = node.get_constraints(&ctx).unwrap();
    assert_eq!(cons_initial.width, Size::px(100.0));
    assert_eq!(cons_initial.height, Size::px(50.0));

    // Hover over the container
    let _ = View::<()>::handle_event(
        &styled,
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

    assert!(el.1.is_hovered);
    assert!(el.1.is_animating);
    assert_eq!(el.1.transitions.len(), 1);

    // Advance animation by tick
    let _ = View::<()>::handle_event(&styled, &mut el, &(), Event::Tick { dt: 0.05 }, &mut ctx);

    let cons_mid = node.get_constraints(&ctx).unwrap();
    if let (Some(w), Some(h)) = (
        cons_mid.width.length().and_then(Length::as_px),
        cons_mid.height.length().and_then(Length::as_px),
    ) {
        assert!(
            (100.0..=200.0).contains(&w),
            "w={w} should be between 100 and 200"
        );
        assert!(
            (50.0..=100.0).contains(&h),
            "h={h} should be between 50 and 100"
        );
    } else {
        panic!("Expected pixel sizes during interpolation");
    }
}

/// The pointer's shape comes from the topmost hovered view that sets
/// one, stays with a view holding pointer capture, gives way to
/// `set_cursor_icon`, and goes away with its node.
/// Over a scroll container's scrollbar the pointer is an arrow: the
/// bar is drawn over the container's content, so neither the container
/// (an I-beam, like a text area) nor its content (a hand) decides.
#[test]
fn test_scrollbar_shows_the_arrow() {
    use crate::{CursorIcon, Size};
    let mut ctx = Context::new();
    let area = ctx.create_node();
    area.update_constraints(&mut ctx, |c| {
        c.width = Size::px(100.0);
        c.height = Size::px(40.0);
        c.overflow = crate::Overflow::Scroll;
    });
    let content = ctx.create_node();
    content.update_constraints(&mut ctx, |c| {
        c.width = Size::px(100.0);
        c.height = Size::px(200.0);
    });
    area.append(&mut ctx, content);
    ctx.root_attach(area);
    ctx.compute_layout(800.0, 600.0);
    ctx.set_widget_cursor(area, Some(CursorIcon::Text));
    ctx.set_node_cursor(content, Some(CursorIcon::Pointer));
    let hits = [content, area];

    assert_eq!(ctx.resolve_cursor(&hits, (20.0, 20.0)), CursorIcon::Pointer);
    assert_eq!(ctx.resolve_cursor(&[area], (20.0, 20.0)), CursorIcon::Text);
    // The vertical bar, along the right edge.
    assert_eq!(ctx.resolve_cursor(&hits, (95.0, 20.0)), CursorIcon::Default);
    assert_eq!(
        ctx.resolve_cursor(&[area], (95.0, 20.0)),
        CursorIcon::Default
    );
    // The content fits the width: no horizontal bar at the bottom.
    assert_eq!(ctx.resolve_cursor(&hits, (20.0, 38.0)), CursorIcon::Pointer);

    // Without overflow there is no bar.
    content.update_constraints(&mut ctx, |c| c.height = Size::px(20.0));
    ctx.compute_layout(800.0, 600.0);
    assert_eq!(ctx.resolve_cursor(&hits, (95.0, 10.0)), CursorIcon::Pointer);
    assert_eq!(ctx.resolve_cursor(&[area], (95.0, 30.0)), CursorIcon::Text);
}

#[test]
fn test_style_cursor_resolution() {
    use crate::{CursorGrabPolicy, CursorIcon};
    let mut ctx = Context::new();
    let view = crate::ui::widgets::container((crate::ui::widgets::spacer::<()>()
        .style(Style::new().on_hover(|s| s.cursor(CursorIcon::ColResize))),))
    .style(Style::new().cursor(CursorIcon::Pointer));

    let mut el = View::<()>::build(&view, &mut ctx);
    let parent = View::<()>::get_node(&view, &el);
    let child = parent.children(&ctx)[0];
    let hits = [child, parent];

    // Nothing hovered yet: the child sets no shape, the parent does.
    assert_eq!(ctx.resolve_cursor(&hits, (1.0, 1.0)), CursorIcon::Pointer);
    assert_eq!(ctx.resolve_cursor(&[], (1.0, 1.0)), CursorIcon::Default);

    // Hovering the child gives it its hover shape.
    let _ = View::<()>::handle_event(
        &view,
        &mut el,
        &(),
        Event::CursorMoved {
            x: 1.0,
            y: 1.0,
            delta_x: 0.0,
            delta_y: 0.0,
            hit_nodes: hits.to_vec(),
        },
        &mut ctx,
    );
    assert_eq!(ctx.resolve_cursor(&hits, (1.0, 1.0)), CursorIcon::ColResize);

    // While the child holds capture, its shape stays wherever the pointer is.
    ctx.capture_pointer(child, CursorGrabPolicy::Normal);
    assert_eq!(ctx.resolve_cursor(&[], (1.0, 1.0)), CursorIcon::ColResize);
    ctx.release_pointer();

    // An override wins, and clearing it hands the pointer back.
    ctx.set_cursor_icon(Some(CursorIcon::Wait));
    assert_eq!(ctx.resolve_cursor(&hits, (1.0, 1.0)), CursorIcon::Wait);
    ctx.set_cursor_icon(None);
    assert_eq!(ctx.resolve_cursor(&hits, (1.0, 1.0)), CursorIcon::ColResize);

    View::<()>::teardown(&view, &mut ctx, &mut el);
    assert!(ctx.node_cursors.is_empty());
}

/// A rebuild that moves an absolute box starts a transition of its
/// insets instead of jumping to the new place.
#[test]
fn test_absolute_position_transitions() {
    let placed = |x: f32| {
        crate::ui::widgets::spacer::<()>().style(
            Style::new()
                .position(PositionStrategy::absolute().left(x).top(0.0))
                .transition(TransitionProperty::Position, 60_000.0, Curve::linear()),
        )
    };
    let left = |ctx: &Context, node: Node| match node.get_constraints(ctx).unwrap().positioning {
        PositionStrategy::Absolute { left, .. } => left.as_px().unwrap(),
        PositionStrategy::Inflow => panic!("in flow"),
    };

    let mut ctx = Context::new();
    let a = placed(0.0);
    let mut el = View::<()>::build(&a, &mut ctx);
    let node = View::<()>::get_node(&a, &el);
    assert_eq!(left(&ctx, node), 0.0);

    let b = placed(100.0);
    View::<()>::rebuild(&b, &a, &mut ctx, &mut el);
    assert!(el.1.is_animating);
    let x = left(&ctx, node);
    assert!(x < 50.0, "left = {x}: the box jumped");
}

/// A view styled with `.style(...)` gets the style's grid template, which
/// follows the style on rebuild and is removed when the style drops it.
#[test]
fn test_styled_view_syncs_grid_template() {
    use crate::style::GridTrack;
    use crate::ui::widgets::container;

    let grid_view = |columns: Option<Vec<GridTrack>>| {
        let style = match columns {
            Some(columns) => Style::new().grid_columns(columns).column_gap(10.0),
            None => Style::new(),
        };
        container((text::<_, ()>("A"), text::<_, ()>("B"))).style(style)
    };

    let mut ctx = Context::new();
    let two = grid_view(Some(GridTrack::repeat(2, GridTrack::Fr(1.0))));
    let mut el = View::<()>::build(&two, &mut ctx);
    let node = View::<()>::get_node(&two, &el);
    assert_eq!(
        ctx.layout.get_grid(node.0).map(|g| g.columns.clone()),
        Some(GridTrack::repeat(2, GridTrack::Fr(1.0)))
    );

    let three = grid_view(Some(GridTrack::repeat(3, GridTrack::Fr(1.0))));
    View::<()>::rebuild(&three, &two, &mut ctx, &mut el);
    assert_eq!(
        ctx.layout.get_grid(node.0).map(|g| g.columns.clone()),
        Some(GridTrack::repeat(3, GridTrack::Fr(1.0)))
    );

    let none = grid_view(None);
    View::<()>::rebuild(&none, &three, &mut ctx, &mut el);
    assert!(ctx.layout.get_grid(node.0).is_none());
}

/// `.style(a).style(b)` merges `b` over `a` instead of replacing `a`.
#[test]
fn test_chained_style_calls_merge() {
    use crate::ui::widgets::container;

    let view = container((text::<_, ()>("A"),))
        .style(
            Style::new()
                .bg_color(crate::rgb!(200, 0, 0))
                .padding(Edges::all(4.0)),
        )
        .style(Style::new().margin_left(crate::style::Length::Auto));
    let mut ctx = Context::new();
    let el = View::<()>::build(&view, &mut ctx);
    let node = View::<()>::get_node(&view, &el);

    let cons = node.get_constraints(&ctx).unwrap();
    assert_eq!(cons.margin.left, crate::style::Length::Auto);
    assert_eq!(cons.padding, crate::style::LengthEdges::all(4.0));
    let effects = ctx.effects.get(&node).cloned().unwrap();
    assert_eq!(
        effects.background,
        crate::Background::Color(crate::rgb!(200, 0, 0))
    );
}

#[test]
fn test_paint_only_transition_skips_layout() {
    let make_lyrics = |active: usize| {
        let lines: Vec<_> = (0usize..80)
            .map(|i| {
                let dist = i.abs_diff(active) as f32;
                text::<_, ()>(format!("Lyric line number {i} across the harbour water")).style(
                    Style::new()
                        .font_size(22.0)
                        .text_color(crate::rgb!(241, 245, 249))
                        .opacity((1.0_f32 - dist * 0.15).max(0.2))
                        .blur((dist * 1.1).min(4.0))
                        .transition(TransitionProperty::Opacity, 320.0, Curve::ease_out())
                        .transition(TransitionProperty::Blur, 320.0, Curve::ease_out()),
                )
            })
            .collect();
        column(lines)
    };

    let mut ctx = Context::new();
    let v1 = make_lyrics(10);
    let mut el = View::<()>::build(&v1, &mut ctx);
    ctx.root_attach(View::<()>::get_node(&v1, &el));
    ctx.compute_layout(800.0, 2000.0);
    assert!(!ctx.has_dirties());

    // Start a 320 ms opacity + blur + text-color transition across the lines.
    let v2 = make_lyrics(40);
    View::<()>::rebuild(&v2, &v1, &mut ctx, &mut el);
    assert!(
        !ctx.has_dirties(),
        "paint-only rebuild on styled text must not dirty layout"
    );

    let mut tick_total = std::time::Duration::ZERO;
    let mut layout_total = std::time::Duration::ZERO;
    for _ in 0..20 {
        std::thread::sleep(std::time::Duration::from_millis(2));
        let t0 = std::time::Instant::now();
        let _ = View::<()>::handle_event(&v2, &mut el, &(), Event::Tick { dt: 0.016 }, &mut ctx);
        tick_total += t0.elapsed();
        assert!(
            !ctx.has_dirties(),
            "paint-only transition tick on styled text must leave layout.dirties empty"
        );
        let t1 = std::time::Instant::now();
        ctx.compute_layout(800.0, 2000.0);
        layout_total += t1.elapsed();
    }
    eprintln!(
        "[bench 80-line opacity+blur 20 frames] tick avg {:.3}ms | layout avg {:.3}ms | dirtied_layout=false",
        tick_total.as_secs_f64() * 1000.0 / 20.0,
        layout_total.as_secs_f64() * 1000.0 / 20.0,
    );

    // Single styled text animating opacity + text color + shadow leaves has_dirties() false.
    let mut single_ctx = Context::new();
    let s1 = text::<_, ()>("Chorus").style(
        Style::new()
            .font_size(20.0)
            .text_color(crate::Color::white)
            .opacity(1.0)
            .blur(0.0)
            .box_shadow(crate::BoxShadow::new(crate::Color::black).blur(8.0))
            .on_hover(|s| {
                s.opacity(0.3)
                    .blur(3.0)
                    .text_color(crate::rgb!(120, 180, 255))
                    .box_shadow(crate::BoxShadow::new(crate::Color::black).blur(16.0))
            })
            .transition(TransitionProperty::Opacity, 300.0, Curve::ease_out())
            .transition(TransitionProperty::Blur, 300.0, Curve::ease_out())
            .transition(TransitionProperty::TextColor, 300.0, Curve::ease_out())
            .transition(TransitionProperty::BoxShadow, 300.0, Curve::ease_out()),
    );
    let mut s_el = View::<()>::build(&s1, &mut single_ctx);
    let s_node = View::<()>::get_node(&s1, &s_el);
    single_ctx.root_attach(s_node);
    single_ctx.compute_layout(400.0, 200.0);
    assert!(!single_ctx.has_dirties());

    let _ = View::<()>::handle_event(
        &s1,
        &mut s_el,
        &(),
        Event::CursorMoved {
            x: 5.0,
            y: 5.0,
            delta_x: 0.0,
            delta_y: 0.0,
            hit_nodes: vec![s_node],
        },
        &mut single_ctx,
    );
    assert!(!single_ctx.has_dirties());
    std::thread::sleep(std::time::Duration::from_millis(5));
    let _ = View::<()>::handle_event(
        &s1,
        &mut s_el,
        &(),
        Event::Tick { dt: 0.016 },
        &mut single_ctx,
    );
    assert!(!single_ctx.has_dirties());
}

#[test]
fn test_stacked_styled_views_keep_inner_text_style_on_hover() {
    let mut ctx = Context::new();
    let inner =
        text::<_, ()>("WORKSPACE").style(Style::new().font_size(11.0).text_color(Color::white));
    let view = ViewStyleExt::style(inner, Style::new().padding(Edges::all(4.0)));

    let mut el = View::<()>::build(&view, &mut ctx);
    let node = View::<()>::get_node(&view, &el);

    let ts = node.get_text_userdata::<TextStyle>(&ctx).unwrap();
    assert_eq!(ts.font_size, Length::Px(11.0));
    assert_eq!(ts.color, Color::white);
    let cons = node.get_constraints(&ctx).unwrap();
    assert_eq!(cons.padding.top, Length::Px(4.0));

    let _ = View::<()>::handle_event(
        &view,
        &mut el,
        &(),
        Event::CursorMoved {
            x: 0.0,
            y: 0.0,
            delta_x: 0.0,
            delta_y: 0.0,
            hit_nodes: vec![node],
        },
        &mut ctx,
    );

    let ts = node.get_text_userdata::<TextStyle>(&ctx).unwrap();
    assert_eq!(ts.font_size, Length::Px(11.0));
    assert_eq!(ts.color, Color::white);
    let cons = node.get_constraints(&ctx).unwrap();
    assert_eq!(cons.padding.top, Length::Px(4.0));
}

#[test]
fn test_stacked_inner_hover_text_color_reverts() {
    let mut ctx = Context::new();
    let inner = text::<_, ()>("Item").style(
        Style::new()
            .font_size(11.0)
            .on_hover(|s| s.text_color(Color::white)),
    );
    let view = ViewStyleExt::style(inner, Style::new().padding(Edges::all(4.0)));

    let mut el = View::<()>::build(&view, &mut ctx);
    let node = View::<()>::get_node(&view, &el);

    let _ = View::<()>::handle_event(
        &view,
        &mut el,
        &(),
        Event::CursorMoved {
            x: 0.0,
            y: 0.0,
            delta_x: 0.0,
            delta_y: 0.0,
            hit_nodes: vec![node],
        },
        &mut ctx,
    );

    let ts = node.get_text_userdata::<TextStyle>(&ctx).unwrap();
    assert_eq!(ts.font_size, Length::Px(11.0));
    assert_eq!(ts.color, Color::white);

    let _ = View::<()>::handle_event(
        &view,
        &mut el,
        &(),
        Event::CursorMoved {
            x: 0.0,
            y: 0.0,
            delta_x: 0.0,
            delta_y: 0.0,
            hit_nodes: vec![],
        },
        &mut ctx,
    );

    let ts = node.get_text_userdata::<TextStyle>(&ctx).unwrap();
    assert_eq!(ts.font_size, Length::Px(11.0));
    assert_eq!(ts.color, TextStyle::default().color);
}

#[test]
fn test_stacked_outer_layer_wins_on_conflict() {
    let mut ctx = Context::new();
    let inner = text::<_, ()>("Item").style(Style::new().padding(Edges::all(2.0)));
    let view = ViewStyleExt::style(inner, Style::new().padding(Edges::all(8.0)));

    let mut el = View::<()>::build(&view, &mut ctx);
    let node = View::<()>::get_node(&view, &el);

    let cons = node.get_constraints(&ctx).unwrap();
    assert_eq!(cons.padding.top, Length::Px(8.0));

    let _ = View::<()>::handle_event(
        &view,
        &mut el,
        &(),
        Event::CursorMoved {
            x: 0.0,
            y: 0.0,
            delta_x: 0.0,
            delta_y: 0.0,
            hit_nodes: vec![node],
        },
        &mut ctx,
    );

    let cons = node.get_constraints(&ctx).unwrap();
    assert_eq!(cons.padding.top, Length::Px(8.0));
}

#[test]
fn test_styled_keyframed_view_rebuild_after_finish_is_noop() {
    let mut ctx = Context::new();
    let inner_style = Style::new()
        .width(Size::px(120.0))
        .bg_color(crate::rgb!(20, 30, 40));

    // 1. Final keyframe matching inner style (Orchestre's isle entrance pattern).
    let kf_same = Keyframes::new()
        .keyframe(0.0, inner_style.clone().opacity(0.0).scale(0.97))
        .keyframe(1.0, inner_style.clone().opacity(1.0).scale(1.0))
        .duration_ms(100.0);
    let view1 = column((text::<_, ()>("Row"),))
        .style(inner_style.clone())
        .animate_keyframes(kf_same.clone());

    let mut el1 = View::<()>::build(&view1, &mut ctx);
    let node1 = View::<()>::get_node(&view1, &el1);
    el1.1.start_time -= 500.0;

    let view1_next = column((text::<_, ()>("Row"),))
        .style(inner_style.clone())
        .animate_keyframes(kf_same);
    View::<()>::rebuild(&view1_next, &view1, &mut ctx, &mut el1);
    ctx.dirty_effects.clear();
    ctx.dirty_text.clear();

    View::<()>::rebuild(&view1_next, &view1_next, &mut ctx, &mut el1);
    assert!(ctx.dirty_effects.is_empty());
    assert!(ctx.dirty_text.is_empty());
    assert_eq!(ctx.style_layer_count(node1), 2);

    // 2. Final keyframe with a different opacity from inner style.
    let kf_fade = Keyframes::new()
        .keyframe(0.0, Style::new().opacity(0.0))
        .keyframe(1.0, Style::new().opacity(0.6))
        .duration_ms(100.0);
    let view2 = column((text::<_, ()>("Row"),))
        .style(inner_style.clone())
        .animate_keyframes(kf_fade.clone());
    let mut el2 = View::<()>::build(&view2, &mut ctx);
    let node2 = View::<()>::get_node(&view2, &el2);
    el2.1.start_time -= 500.0;

    let view2_next = column((text::<_, ()>("Row"),))
        .style(inner_style.clone())
        .animate_keyframes(kf_fade);
    View::<()>::rebuild(&view2_next, &view2, &mut ctx, &mut el2);
    ctx.dirty_effects.clear();
    ctx.dirty_text.clear();

    View::<()>::rebuild(&view2_next, &view2_next, &mut ctx, &mut el2);
    assert!(ctx.dirty_effects.is_empty());
    assert!(ctx.dirty_text.is_empty());
    assert!((ctx.effects.get(&node2).unwrap().opacity - 0.6).abs() < 1e-6);

    // 3. Partial keyframe preserves inner StyledView width and background.
    let kf_rot = Keyframes::new()
        .keyframe(0.0, Style::new().rotate_deg(0.0))
        .keyframe(1.0, Style::new().rotate_deg(45.0))
        .duration_ms(100.0);
    let view3 = column((text::<_, ()>("Row"),))
        .style(inner_style)
        .animate_keyframes(kf_rot);
    let mut el3 = View::<()>::build(&view3, &mut ctx);
    let node3 = View::<()>::get_node(&view3, &el3);
    el3.1.start_time -= 500.0;
    View::<()>::rebuild(&view3, &view3, &mut ctx, &mut el3);
    assert_eq!(node3.get_constraints(&ctx).unwrap().width, Size::px(120.0));
    assert_eq!(
        ctx.effects.get(&node3).unwrap().background,
        crate::Background::Color(crate::rgb!(20, 30, 40))
    );
    assert!((ctx.effects.get(&node3).unwrap().transform.rotate - 45.0).abs() < 1e-4);

    View::<()>::teardown(&view3, &mut ctx, &mut el3);
    assert_eq!(ctx.style_layer_count(node3), 0);
}

#[test]
fn a_focus_ring_can_be_recolored() {
    use crate::effects::FocusRing;

    let grey = crate::rgb!(90, 90, 90);
    let view = crate::ui::widgets::input_text().style(Style::new().focus_ring(1.0, grey));
    let mut ctx = Context::new();
    let el = view.build(&mut ctx);
    let ring = |ctx: &Context| view.get_node(&el).get_effects(ctx).unwrap().focus_ring;
    assert_eq!(ring(&ctx), FocusRing::new(1.0, grey));

    let ring = |style: Style| style.base_effects.focus_ring;
    let own = || Style::new().focus_ring(0.0, grey);
    assert_eq!(ring(Style::new()), FocusRing::DEFAULT);
    assert_eq!(ring(own().merge(Style::new().opacity(0.5))).width, 0.0);
    // Going back to the default is a choice like another.
    let blue = FocusRing::DEFAULT;
    let back = Style::new().focus_ring(blue.width, blue.color);
    assert_eq!(ring(own().merge(back)), blue);
}

/// Its padding is counted once: a wrapped text has nothing to the side, and
/// one that is short has nothing below.
#[test]
fn a_padded_text_area_scrolls_no_further_than_its_text() {
    let view = crate::ui::widgets::text_area().style(
        Style::new()
            .width(Size::px(200.0))
            .height(Size::px(100.0))
            .padding(Edges::all(12.0))
            .set_text_style(crate::TextStyle::new().wrap(true)),
    );
    for (text, overflows) in [("words to wrap ".repeat(40), true), ("Short".into(), false)] {
        let mut ctx = Context::new();
        let mut el = view.build(&mut ctx);
        let node = view.get_node(&el);
        ctx.root_attach(node);
        view.handle_event(&mut el, &text, Event::FocusLost { node }, &mut ctx);
        ctx.compute_layout(400.0, 400.0);
        let computed = node.get_computed(&ctx).unwrap();
        assert_eq!(computed.content_w, computed.w);
        assert_eq!(computed.content_h > computed.h, overflows);
    }
}

/// A rebuild with the same style writes nothing, unless something else wrote to
/// the node since: then the style goes back on top.
#[test]
fn test_an_unchanged_style_is_applied_again_only_over_other_writes() {
    use crate::Effects;
    use crate::style::{ScrollbarStyle, Size};
    let view = |size: f32| {
        text::<_, ()>("label").style(
            Style::new()
                .width(Size::px(size))
                .bg_color(Color::red)
                .text_color(Color::blue)
                .cursor(crate::CursorIcon::Pointer)
                .scrollbar(ScrollbarStyle::default())
                .on_hover(|s| s.bg_color(Color::green)),
        )
    };
    type Look = (
        Option<crate::style::Constraints>,
        Option<Effects>,
        Option<TextStyle>,
        Option<crate::CursorIcon>,
        Option<ScrollbarStyle>,
    );
    let look = |ctx: &Context, node: Node| -> Look {
        (
            node.get_constraints(ctx),
            node.get_effects(ctx),
            node.get_text_userdata::<TextStyle>(ctx).cloned(),
            ctx.node_cursors.get(&node).copied(),
            node.get_scrollbar_style(ctx),
        )
    };

    let mut ctx = Context::new();
    let mut element = View::<()>::build(&view(50.0), &mut ctx);
    let node = element.0;
    let expected = look(&ctx, node);
    assert!(expected.4.is_some());
    let mut rebuild = |ctx: &mut Context, from: f32, to: f32| {
        View::<()>::rebuild(&view(to), &view(from), ctx, &mut element);
    };

    let writes = ctx.layout.style_writes(node.0);
    ctx.layout.dirties.clear();
    ctx.dirty_effects.clear();
    rebuild(&mut ctx, 50.0, 50.0);
    assert_eq!(ctx.layout.style_writes(node.0), writes);
    assert!(!ctx.has_dirties() && ctx.dirty_effects.is_empty());

    let others: [(&str, fn(&mut Context, Node)); 6] = [
        ("constraints", |ctx, n| {
            n.update_constraints(ctx, |c| c.width = Size::px(7.0));
        }),
        ("effects", |ctx, n| {
            n.update_effects(ctx, |e| e.background = Color::black.into());
        }),
        ("all effects", |ctx, n| {
            n.set_effects(ctx, Effects::default());
        }),
        ("text", |ctx, n| {
            n.set_text_with_userdata(ctx, "label", TextStyle::new().font_size(40.0));
        }),
        ("cursor", |ctx, n| ctx.set_node_cursor(n, None)),
        ("scrollbar", |ctx, n| {
            n.update_scrollbar_style(ctx, |s| s.width += 5.0);
        }),
    ];
    for (name, write) in others {
        write(&mut ctx, node);
        assert!(look(&ctx, node) != expected, "{name}");
        rebuild(&mut ctx, 50.0, 50.0);
        assert!(look(&ctx, node) == expected, "{name}");
    }

    rebuild(&mut ctx, 50.0, 60.0);
    let width = |ctx: &Context| node.get_constraints(ctx).unwrap().width;
    assert_eq!(width(&ctx), Size::px(60.0));
}
