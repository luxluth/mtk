use super::*;
use crate::clr;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Token {
    Keyword,
    FunctionName,
}

#[derive(Clone, Debug, PartialEq)]
enum TestMsg {
    Hovered(Token, bool, SpanGeometry),
    Clicked(Token, SpanGeometry),
}

#[test]
fn test_rich_text_lifecycle_and_spans() {
    let mut ctx = Context::new();
    let widget = rich_text("fn calculate()")
        .spans(vec![
            TextSpan::new(0..2).color(clr!(blue)).id(Token::Keyword),
            TextSpan::new(3..12).bold().id(Token::FunctionName),
        ])
        .on_span_hover(|id, h, geom| Some(TestMsg::Hovered(id, h, geom)))
        .on_span_click(|id, geom| Some(TestMsg::Clicked(id, geom)));

    let mut element = View::<()>::build(&widget, &mut ctx);

    let info = element
        .node
        .get_text_userdata::<TextRenderInfo>(&ctx)
        .unwrap();
    assert_eq!(info.spans.len(), 2);
    assert_eq!(info.spans[0].range, 0..2);
    assert_eq!(info.spans[1].range, 3..12);

    // Rebuild with updated spans
    let updated_widget = rich_text("fn calculate()").spans(vec![
        TextSpan::new(0..2).color(clr!(red)).id(Token::Keyword),
    ]);
    View::<()>::rebuild(&updated_widget, &widget, &mut ctx, &mut element);

    let info_updated = element
        .node
        .get_text_userdata::<TextRenderInfo>(&ctx)
        .unwrap();
    assert_eq!(info_updated.spans.len(), 1);
    assert_eq!(info_updated.spans[0].style.color, Some(clr!(red)));
}

#[test]
fn test_rich_text_range_geometry() {
    let mut ctx = Context::new();
    let widget = rich_text::<_, ()>("pub fn calculate(x: i32) -> bool").spans(vec![
        TextSpan::new(0..3).color(clr!(blue)).id(Token::Keyword),
        TextSpan::new(7..16).bold().id(Token::FunctionName),
    ]);

    let element = View::<()>::build(&widget, &mut ctx);

    // Query geometry of the FunctionName span ("calculate")
    let rects = element.node.get_text_range_geometry(&ctx, 7..16);
    assert!(
        !rects.is_empty(),
        "Must produce bounding rects for token span"
    );
    assert!(rects[0][2] > 0.0, "Width of token must be positive");
    assert!(rects[0][3] > 0.0, "Height of token must be positive");
}

#[test]
fn test_span_style_merge() {
    use crate::text::SpanStyle;
    use crate::text_property::{FontStyle, FontWeight};

    let base = SpanStyle::default().color(clr!(blue));
    assert!(!base.affects_geometry());

    let hover = SpanStyle::default().color(clr!(red)).underline(true);
    let merged = base.merge(&hover);
    assert_eq!(merged.color, Some(clr!(red)));
    assert!(merged.underline);
    assert!(!merged.affects_geometry());

    let font_hover = SpanStyle::default()
        .font_size(24.0)
        .weight(FontWeight::BOLD)
        .font_style(FontStyle::Italic);
    assert!(font_hover.affects_geometry());

    let merged_font = base.merge(&font_hover);
    assert_eq!(merged_font.color, Some(clr!(blue)));
    assert_eq!(merged_font.font_size, Some(24.0));
    assert_eq!(merged_font.font_weight, Some(FontWeight::BOLD));
    assert_eq!(merged_font.font_style, Some(FontStyle::Italic));
    assert!(merged_font.affects_geometry());
}

#[test]
fn test_text_span_hover_builder() {
    use crate::text_property::{FontStyle, FontWeight};

    let span = TextSpan::new(0..5)
        .color(clr!(blue))
        .hover_color(clr!(red))
        .hover_underline()
        .hover_bold()
        .hover_italic()
        .hover_font_size(18.0)
        .hover_strikethrough()
        .id(Token::Keyword);

    assert!(span.hover_style.is_some());
    let hover = span.hover_style.as_ref().unwrap();
    assert_eq!(hover.color, Some(clr!(red)));
    assert!(hover.underline);
    assert!(hover.strikethrough);
    assert_eq!(hover.font_weight, Some(FontWeight::BOLD));
    assert_eq!(hover.font_style, Some(FontStyle::Italic));
    assert_eq!(hover.font_size, Some(18.0));

    let untyped = span.to_untyped();
    assert_eq!(untyped.range, 0..5);
    assert!(untyped.hover_style.is_some());
    assert_eq!(untyped.hover_style.as_ref().unwrap().color, Some(clr!(red)));
}

#[test]
fn test_rich_text_hover_style_lifecycle() {
    let mut ctx = Context::new();
    let widget = rich_text("fn calculate()")
        .spans(vec![
            TextSpan::new(0..2)
                .color(clr!(blue))
                .hover_underline()
                .hover_color(clr!(red))
                .id(Token::Keyword),
            TextSpan::new(3..12).bold().id(Token::FunctionName),
        ])
        .on_span_hover(|id, h, geom| Some(TestMsg::Hovered(id, h, geom)));

    let mut element = View::<()>::build(&widget, &mut ctx);
    ctx.root_attach(element.node);
    ctx.compute_layout(800.0, 600.0);

    // Before hover: base styles
    let info = element
        .node
        .get_text_userdata::<TextRenderInfo>(&ctx)
        .unwrap();
    assert!(!info.spans[0].style.underline);
    assert_eq!(info.spans[0].style.color, Some(clr!(blue)));
    assert_eq!(element.hovered_span_idx, None);

    // Query geometry of span 0 ("fn")
    let rects = element.node.get_text_range_geometry(&ctx, 0..2);
    assert!(!rects.is_empty());
    let target_x = rects[0][0] + rects[0][2] * 0.5;
    let target_y = rects[0][1] + rects[0][3] * 0.5;

    // Move cursor over span 0
    let target_node = element.node;
    let (res, msg) = widget.handle_event(
        &mut element,
        &(),
        Event::CursorMoved {
            x: target_x,
            y: target_y,
            delta_x: 0.0,
            delta_y: 0.0,
            hit_nodes: vec![target_node],
        },
        &mut ctx,
    );

    assert_eq!(res, EventResult::Handled);
    assert!(matches!(
        msg,
        Some(TestMsg::Hovered(Token::Keyword, true, _))
    ));
    assert_eq!(element.hovered_span_idx, Some(0));

    // After hover: effective hover styles applied to TextRenderInfo
    let info_hover = element
        .node
        .get_text_userdata::<TextRenderInfo>(&ctx)
        .unwrap();
    assert!(info_hover.spans[0].style.underline);
    assert_eq!(info_hover.spans[0].style.color, Some(clr!(red)));

    // Move cursor outside the widget node
    let (res_leave, msg_leave) = widget.handle_event(
        &mut element,
        &(),
        Event::CursorMoved {
            x: 900.0,
            y: 900.0,
            delta_x: 0.0,
            delta_y: 0.0,
            hit_nodes: vec![],
        },
        &mut ctx,
    );

    assert_eq!(res_leave, EventResult::Handled);
    assert!(matches!(
        msg_leave,
        Some(TestMsg::Hovered(Token::Keyword, false, _))
    ));
    assert_eq!(element.hovered_span_idx, None);

    // After leave: styles restored to default
    let info_restored = element
        .node
        .get_text_userdata::<TextRenderInfo>(&ctx)
        .unwrap();
    assert!(!info_restored.spans[0].style.underline);
    assert_eq!(info_restored.spans[0].style.color, Some(clr!(blue)));
}

#[test]
fn only_the_left_button_clicks_a_span() {
    use winit::event::MouseButton;
    let mut ctx = Context::new();
    let widget = rich_text("open me")
        .spans(vec![TextSpan::new(0..4).id("open")])
        .on_span_click(|id, _| Some(id));
    let mut element = View::<()>::build(&widget, &mut ctx);
    element.hovered_span = Some("open");
    element.hovered_span_geom = Some(SpanGeometry::default());

    let mut let_go = |button| {
        let event = Event::MouseInput {
            button,
            pressed: false,
            hit_nodes: vec![element.node],
            x: 0.,
            y: 0.,
        };
        widget.handle_event(&mut element, &(), event, &mut ctx)
    };
    // Left to the view around it, for its menu.
    assert_eq!(let_go(MouseButton::Right), (EventResult::Ignored, None));
    assert_eq!(let_go(MouseButton::Middle), (EventResult::Ignored, None));
    assert_eq!(
        let_go(MouseButton::Left),
        (EventResult::Handled, Some("open"))
    );
}
