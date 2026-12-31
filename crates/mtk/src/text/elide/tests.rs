use super::*;
use crate::text::{get_range_geometry, hit_test_text, measure_text};
use std::sync::{Arc, Mutex};

const ALL: [Ellipsis; 3] = [Ellipsis::Start, Ellipsis::Middle, Ellipsis::End];

/// `text` cut to `room`, each of its letters being 10 wide.
fn cut_to(text: &str, at: Ellipsis, room: f32) -> (String, Elision) {
    let letters: Vec<Letter> = text
        .char_indices()
        .map(|(i, c)| Letter {
            range: i..i + c.len_utf8(),
            advance: 10.0,
            space: c == ' ',
        })
        .collect();
    Elision::new(text, vec![cut(&letters, at, room)], at, MARK)
}

fn style(at: Ellipsis) -> TextStyle {
    TextStyle::new().ellipsis(at)
}

#[test]
fn each_position_keeps_its_side() {
    let shown = |at, room| cut_to("abcdefgh", at, room).0;
    assert_eq!(shown(Ellipsis::End, 45.0), "abcd…");
    assert_eq!(shown(Ellipsis::Start, 45.0), "…efgh");
    assert_eq!(shown(Ellipsis::Middle, 45.0), "ab…gh");
    assert_eq!(shown(Ellipsis::Middle, 50.0), "abc…gh");
    for at in ALL {
        assert_eq!(shown(at, 5.0), "…");
    }
}

#[test]
fn no_space_is_left_next_to_the_mark() {
    assert_eq!(cut_to("ab  cdef", Ellipsis::End, 40.0).0, "ab…");
    assert_eq!(cut_to("abcd  ef", Ellipsis::Start, 40.0).0, "…ef");
    assert_eq!(cut_to("a  cd  f", Ellipsis::Middle, 40.0).0, "a…f");
}

#[test]
fn places_translate_both_ways() {
    let (shown, e) = cut_to("abcdefgh", Ellipsis::Middle, 40.0);
    assert_eq!(shown, "ab…gh");
    // Around the mark, which is three bytes long.
    assert_eq!(e.shown(0..2), 0..2);
    assert_eq!(e.shown(6..8), 5..7);
    // What is hidden is shown by the mark.
    assert_eq!(e.shown(3..5), 2..5);
    assert_eq!(e.shown(0..8), 0..7);
    assert_eq!((e.full(1), e.full(2), e.full(5), e.full(6)), (1, 2, 6, 7));
}

#[test]
fn the_mark_belongs_to_one_span() {
    let spans = [
        TextSpan::new(0..3),
        TextSpan::new(3..5),
        TextSpan::new(5..8),
    ];
    let ranges = |at| {
        let (_, e) = cut_to("abcdefgh", at, 20.0);
        let spans = e.spans(&spans);
        spans.into_iter().map(|s| s.range).collect::<Vec<_>>()
    };
    // "ab…": the mark continues the first, and the others are gone.
    assert_eq!(ranges(Ellipsis::End), vec![0..5; 1]);
    // "…gh": it begins the last.
    assert_eq!(ranges(Ellipsis::Start), vec![0..5; 1]);
    // "a…h": it is where the first was cut.
    assert_eq!(ranges(Ellipsis::Middle), [0..4, 4..5]);
}

#[test]
fn it_fits_at_any_width() {
    let mut cx = TextContext::new();
    let spans = [TextSpan::new(3..12).font_size(30.0).bold()];
    for text in [
        "When The Rain Stops Falling",
        "Émilie 👩‍👩‍👧 naïve cafés e\u{301}te\u{301}",
        "مرحبا بالعالم mixed نص",
        "two\nlines, one of them long\n",
        "W",
    ] {
        let boundary = |i: usize| (i..).find(|&i| text.is_char_boundary(i) || i >= text.len());
        let mut spans = spans.clone();
        spans[0].range = boundary(3).unwrap()..boundary(12).unwrap();
        for at in ALL {
            for spans in [&[][..], &spans[..]] {
                let natural = cx.get_or_create_layout(None, text, &style(at), f32::INFINITY, spans);
                assert!(!natural.is_elided());
                let mut width = 0.0;
                while width < natural.actual_text_width + 3.0 {
                    let entry = cx.get_or_create_layout(None, text, &style(at), width, spans);
                    assert!(
                        entry.actual_text_width <= width + TOLERANCE,
                        "{text:?} {at:?} is {} wide in {width}",
                        entry.actual_text_width
                    );
                    if natural.actual_text_width <= width {
                        assert!(Arc::ptr_eq(&entry, &natural), "shortened for nothing");
                    }
                    for byte in 0..=text.len() {
                        if text.is_char_boundary(byte) {
                            assert!(text.is_char_boundary(
                                entry.full_index(entry.shown_range(byte..byte).start)
                            ));
                        }
                    }
                    width += 7.3;
                }
            }
        }
    }
}

#[test]
fn each_line_is_shortened_by_itself() {
    let mut cx = TextContext::new();
    let text = "Hi\nA line much too long for its box\nHo";
    let natural = cx.get_or_create_layout(None, text, &style(Ellipsis::End), f32::INFINITY, &[]);
    let entry = cx.get_or_create_layout(None, text, &style(Ellipsis::End), 80.0, &[]);
    let elision = entry.elision.as_ref().unwrap();
    assert_eq!(elision.cuts.len(), 1);
    assert_eq!(elision.cuts[0].hidden.end, text.len() - 3);
    assert_eq!(entry.layout.line_count(), 3);
    assert_eq!(entry.actual_text_height, natural.actual_text_height);
}

#[test]
fn text_that_wraps_is_not_shortened() {
    let mut cx = TextContext::new();
    let style = style(Ellipsis::End).wrap(true);
    let entry = cx.get_or_create_layout(None, "some words to wrap", &style, 50.0, &[]);
    assert!(!entry.is_elided());
    assert!(entry.layout.line_count() > 1);
}

#[test]
fn clicks_and_places_speak_of_the_full_text() {
    let cx = Arc::new(Mutex::new(TextContext::new()));
    let text = "Tyler, The Creator, Kali Uchis";
    let hit = |at, x| hit_test_text(None, text, &style(at), 100.0, 20.0, x, 8.0, &cx, &[]);
    assert_eq!(hit(Ellipsis::End, 1.0), 0);
    // The last letters shown at the start are the last of the text.
    assert!(hit(Ellipsis::Start, 90.0) > 25);
    assert!(hit(Ellipsis::Middle, 90.0) > 25);
    // The whole mark is part of the text it cuts.
    assert!(hit(Ellipsis::End, 95.0) < 18);

    let place = |range: Range<usize>| {
        get_range_geometry(
            None,
            text,
            &style(Ellipsis::End),
            100.0,
            20.0,
            range,
            &cx,
            &[],
        )[0]
    };
    let [x, _, w, _] = place(0..text.len());
    assert_eq!(x, 0.0);
    assert!(w <= 100.0 + TOLERANCE);
    // A name that is hidden is where the mark is.
    let [x, _, w, _] = place(20..30);
    assert!(x > 70.0 && x + w <= 100.0 + TOLERANCE, "{x} {w}");
}

#[test]
fn it_asks_for_its_full_width_up_to_what_there_is() {
    let cx = Arc::new(Mutex::new(TextContext::new()));
    let wide = |w| {
        let style = style(Ellipsis::End);
        measure_text(
            None,
            "A fairly long title",
            &style,
            w,
            f32::INFINITY,
            &cx,
            &[],
        )
        .computed_width
    };
    let full = wide(f32::INFINITY);
    assert_eq!(wide(full + 40.0), full);
    assert_eq!(wide(50.0), 50.0);
}

mod in_a_layout {
    use crate::ui::{View, ViewStyleExt, widgets::*};
    use crate::*;

    /// The widths of the children of `view`'s root, in a window 200 wide.
    fn widths(view: impl View<(), Message = ()>) -> Vec<f32> {
        let mut ctx = Context::new();
        ctx.set_text_sizing_func(|ctx, node, text, userdata, w, h| {
            let (style, spans) = match userdata {
                Some(u) => match u.downcast_ref::<TextRenderInfo>() {
                    Some(info) => (info.style.clone(), &info.spans[..]),
                    None => (u.downcast_ref::<TextStyle>().unwrap().clone(), &[][..]),
                },
                None => (TextStyle::default(), &[][..]),
            };
            measure_text(
                Some(node),
                text,
                &style,
                w,
                h,
                &ctx.text_context.clone(),
                spans,
            )
        });
        let element = view.build(&mut ctx);
        let root = view.get_node(&element);
        ctx.root_attach(root);
        ctx.compute_layout(200.0, 100.0);
        root.children(&ctx)
            .iter()
            .map(|n| n.get_computed(&ctx).unwrap().w)
            .collect()
    }

    const LONG: &str = "A title that is much too long to fit in there";

    fn long(style: Style) -> impl View<(), Message = ()> {
        text(LONG).style(style)
    }

    #[test]
    fn it_gives_way_to_its_neighbours() {
        let fixed = || spacer().style(Style::new().width(Size::px(60.)));
        let root = || Style::new().width(Size::Fill);
        let end = || Style::new().ellipsis(Ellipsis::End);
        assert_eq!(
            widths(row((long(end()), fixed())).style(root())),
            [140.0, 60.0]
        );
        assert_eq!(widths(column((long(end()),)).style(root())), [200.0]);
        // The same through a text style.
        let ts = || Style::new().set_text_style(TextStyle::new().ellipsis(Ellipsis::Start));
        assert_eq!(
            widths(row((long(ts()), fixed())).style(root())),
            [140.0, 60.0]
        );
        // Unless told not to, in either order.
        for style in [
            end().flex_shrink(0.),
            Style::new().flex_shrink(0.).ellipsis(Ellipsis::End),
        ] {
            assert!(widths(row((long(style), fixed())).style(root()))[0] > 200.0);
        }
        // Rich text has to be told to.
        let rich = rich_text::<_, ()>(LONG)
            .text_style(TextStyle::new().ellipsis(Ellipsis::End))
            .style(Style::new().flex_shrink(1.));
        assert_eq!(widths(row((rich, fixed())).style(root())), [140.0, 60.0]);
    }

    #[test]
    fn a_short_one_keeps_its_size() {
        let plain = widths(row((text::<_, ()>("Hi"),)).style(Style::new().width(Size::Fill)));
        let shortened = text("Hi").style(Style::new().ellipsis(Ellipsis::End));
        let shortened = widths(row((shortened,)).style(Style::new().width(Size::Fill)));
        assert_eq!(plain, shortened);
    }
}
