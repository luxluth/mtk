use super::*;
use crate::clr;
use crate::style::LineHeight;
use parley::layout::PositionedLayoutItem;

struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }

    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.below(from.len())]
    }

    fn text(&mut self, words: &[&str], count: usize) -> String {
        (0..count).map(|_| self.pick(words)).collect()
    }

    /// A place between two letters.
    fn place(&mut self, text: &str) -> usize {
        let mut at = self.below(text.len() + 1);
        while !text.is_char_boundary(at) {
            at -= 1;
        }
        at
    }

    fn spans(&mut self, text: &str) -> Vec<TextSpan<()>> {
        (0..self.below(6))
            .map(|i| {
                let (a, b) = (self.place(text), self.place(text));
                let span = TextSpan::new(a.min(b)..a.max(b));
                match i % 3 {
                    0 => span.color(clr!(red)),
                    1 => span.bold(),
                    _ => span.font_size(23.0),
                }
            })
            .collect()
    }

    fn style(&mut self) -> TextStyle {
        use parley::Alignment::*;
        let alignment = [Start, Center, End, Justify][self.below(4)];
        let ratio = [1.0, 1.23, 1.5][self.below(3)];
        TextStyle::new()
            .alignment(alignment)
            .line_height(LineHeight::Relative(ratio))
    }
}

const WORDS: &[&str] = &[
    "word ", "été", "fi ", "a", " ", "\n", "\n", "\n\n", "\t", "長い", "🙂", "office ", "\r\n",
];
/// Each paragraph starts with a letter: without one it has no direction of its
/// own, and takes that of the whole text.
const HEBREW: &[&str] = &["שלום ", "עולם", " ", "\nאב", "אב "];

fn near(a: &[f32; 4], b: &[f32; 4]) -> bool {
    // Lines are on whole pixels, rounded from the start of their paragraph:
    // they can be one away from where the whole text has them.
    let by = [0.01, 1.01, 0.01, 1.01];
    (0..4).all(|i| (a[i] - b[i]).abs() <= by[i])
}

fn assert_near(a: &[[f32; 4]], b: &[[f32; 4]], what: &str) {
    let same = a.len() == b.len() && a.iter().zip(b).all(|(a, b)| near(a, b));
    assert!(same, "{what}\n{a:?}\n{b:?}");
}

/// A text laid out by parley in one piece.
fn whole(
    cx: &mut TextContext,
    text: &str,
    style: &TextStyle,
    room: Option<f32>,
    spans: &[TextSpan<()>],
) -> Layout<Color> {
    let units = cx.units;
    super::super::shaping::shape(
        &mut cx.font_cx,
        &mut cx.layout_cx,
        &units,
        text,
        style,
        room,
        spans,
    )
}

/// Each glyph with its place, and each line with its own.
type Drawn = (Vec<(u32, [f32; 4])>, Vec<(Range<usize>, [f32; 4])>);

fn drawn<'a>(lines: impl Iterator<Item = (Line<'a, Color>, f32, f32, usize)>) -> Drawn {
    let (mut glyphs, mut places) = (Vec::new(), Vec::new());
    for (line, x, y, start) in lines {
        let m = line.metrics();
        let range = line.text_range();
        let block = [m.block_min_coord + y, m.block_max_coord + y];
        let place = [m.advance, block[0], m.line_height, block[1]];
        places.push((range.start + start..range.end + start, place));
        for item in line.items() {
            let PositionedLayoutItem::GlyphRun(run) = item else {
                continue;
            };
            let size = run.run().font_size();
            for g in run.positioned_glyphs() {
                glyphs.push((g.id, [g.x + x, g.y + y, size, 0.0]));
            }
        }
    }
    (glyphs, places)
}

fn drawn_paragraphs(text: &Paragraphs) -> Drawn {
    drawn(text.lines().map(|l| {
        let p = l.paragraph;
        (l.line, p.x, p.y, p.range.start)
    }))
}

/// Paragraph by paragraph, a text is as when it is laid out whole: its lines,
/// its glyphs, its carets, its clicks and its selections.
#[test]
fn paragraphs_are_as_the_whole_text() {
    let mut cx = TextContext::new();
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    for round in 0..400 {
        let words = if round % 8 == 7 { HEBREW } else { WORDS };
        let count = random.below(40);
        let mut text = random.text(words, count);
        if round % 8 == 7 {
            text.insert_str(0, "אב");
        }
        let spans = random.spans(&text);
        let style = random.style();
        let room = [None, Some(60.0), Some(150.0)][random.below(3)];
        let whole = whole(&mut cx, &text, &style, room, &spans);
        let split = cx.lay_out(&text, &style, room, &spans, &[]);
        let what = format!("round {round}, {room:?}, {:?}, {text:?}", style.alignment);

        assert!((whole.width() - split.width).abs() < 0.01, "{what}");
        assert!((whole.height() - split.height).abs() < 0.01, "{what}");
        assert_eq!(whole.len(), split.line_count(), "{what}");
        let (glyphs, lines) = drawn(whole.lines().map(|line| (line, 0.0, 0.0, 0)));
        let (own_glyphs, own_lines) = drawn_paragraphs(&split);
        let ids = |g: &[(u32, [f32; 4])]| g.iter().map(|g| g.0).collect::<Vec<_>>();
        let places = |g: &[(u32, [f32; 4])]| g.iter().map(|g| g.1).collect::<Vec<_>>();
        assert_eq!(ids(&glyphs), ids(&own_glyphs), "{what}");
        assert_near(&places(&glyphs), &places(&own_glyphs), &what);
        for (i, (line, own)) in lines.iter().zip(&own_lines).enumerate() {
            assert_eq!(line.0, own.0, "line {i}, {what}");
            assert_near(&[line.1], &[own.1], &what);
            assert_eq!(split.line(i).unwrap().text_range(), own.0, "{what}");
            let middle = (own.1[1] + own.1[3]) * 0.5;
            assert_eq!(split.line_at(middle), i, "{what}");

            // Clicks along the line, and past both ends.
            let whole_middle = (line.1[1] + line.1[3]) * 0.5;
            for step in -1..12 {
                let x = step as f32 * split.width.max(10.0) / 10.0 + 0.3;
                let clicked = Cursor::from_point(&whole, x, whole_middle).index();
                assert_eq!(
                    split.index_at(x, middle),
                    clicked,
                    "line {i} at {x}, {what}"
                );
            }
        }

        let mut misplaced = Vec::new();
        for (at, _) in text.char_indices().chain([(text.len(), ' ')]) {
            let caret = Cursor::from_byte_index(&whole, at, Affinity::Downstream);
            let b = caret.geometry(&whole, 1.0);
            let whole = [b.x0, b.y0, b.x1 - b.x0, b.y1 - b.y0].map(|v| v as f32);
            let own = split.caret(at);
            let what = format!("caret {at}, {what}");
            let on = |c: [f32; 4], lines: &[(Range<usize>, [f32; 4])]| {
                let y = c[1] + c[3] * 0.5;
                lines.iter().position(|(_, line)| y < line[3])
            };
            let line = own_lines.iter().rposition(|(range, _)| range.start <= at);
            assert_eq!(on(own, &own_lines), line, "{what}");
            // The start of a line that goes left can be given on another one
            // in the whole text.
            if words != HEBREW || on(whole, &lines) == line {
                assert_near(&[whole], &[own], &what);
            } else {
                misplaced.push(at);
            }
        }

        for _ in 0..12 {
            let (a, b) = (random.place(&text), random.place(&text));
            let range = a.min(b)..a.max(b);
            if misplaced.contains(&a) || misplaced.contains(&b) {
                continue;
            }
            let mut rects = Vec::new();
            Selection::new(
                Cursor::from_byte_index(&whole, range.start, Affinity::Downstream),
                Cursor::from_byte_index(&whole, range.end, Affinity::Upstream),
            )
            .geometry_with(&whole, |b, _| {
                rects.push([b.x0, b.y0, b.x1 - b.x0, b.y1 - b.y0].map(|v| v as f32));
            });
            let own = split.range_rects(range.clone(), 0..split.line_count());
            // Parley gives lines within a range the width they had before they
            // were justified.
            if style.alignment == parley::Alignment::Justify && rects.len() == own.len() {
                for (rect, own) in rects.iter_mut().zip(&own) {
                    rect[2] = own[2];
                }
            }
            assert_near(&rects, &own, &format!("selection {range:?}, {what}"));

            // Those of some lines are at least all that are on them.
            let (a, b) = (random.below(lines.len()), random.below(lines.len()));
            let among = a.min(b)..a.max(b) + 1;
            let some = split.range_rects(range.clone(), among.clone());
            let on_them = own.iter().filter(|r| {
                let line = split.line_at(r[1] + r[3] * 0.5);
                among.contains(&line)
            });
            for rect in on_them {
                assert!(some.contains(rect), "{range:?} among {among:?}, {what}");
            }
        }
    }
}

/// After any edit, a text that takes the paragraphs of the one before is as if
/// it were laid out anew.
#[test]
fn an_edit_is_as_a_new_text() {
    let mut cx = TextContext::new();
    let mut random = Random(0x1234_5678_9abc_def1);
    for round in 0..80 {
        let style = random.style();
        let room = [None, Some(100.0)][random.below(2)];
        let mut text = random.text(WORDS, 60);
        // Half of them without spans: both ends are then taken at once.
        let has_spans = round % 2 == 0;
        let mut spans = Vec::new();
        let mut kept = cx.lay_out(&text, &style, room, &spans, &[]);
        for edit in 0..25 {
            let before = text.clone();
            let spans_before = spans.clone();
            let (a, b) = (random.place(&text), random.place(&text));
            // Mostly small ones.
            let next = text[a.min(b)..].chars().next().map_or(0, char::len_utf8);
            let end = match edit % 5 {
                0 => a.max(b),
                1 | 2 => a.min(b) + next,
                _ => a.min(b),
            };
            let count = if edit % 5 == 1 { 0 } else { random.below(4) };
            let with = random.text(WORDS, count);
            text.replace_range(a.min(b)..end, &with);
            // Those after the edit move with it, as a highlighter would have
            // it; at times without, or all of them are others.
            let by = |at: usize| {
                if at >= end {
                    at + with.len() - (end - a.min(b))
                } else {
                    at
                }
            };
            if edit % 4 != 3 {
                for span in &mut spans {
                    span.range = by(span.range.start)..by(span.range.end).max(by(span.range.start));
                }
            }
            if has_spans && edit % 6 == 0 {
                spans = random.spans(&text);
            }
            spans.retain(|s| text.get(s.range.clone()).is_some());
            kept = {
                let old = Old {
                    text: &before,
                    spans: &spans_before,
                    layout: &kept,
                    same_room: true,
                };
                cx.lay_out(&text, &style, room, &spans, &[old])
            };
            let anew = cx.lay_out(&text, &style, room, &spans, &[]);
            assert_eq!(kept.width, anew.width, "{before:?} -> {text:?}");
            assert_eq!(kept.height, anew.height, "{before:?} -> {text:?}");
            assert_eq!(
                drawn_paragraphs(&kept),
                drawn_paragraphs(&anew),
                "{before:?} -> {text:?}"
            );
        }
    }
}

/// A letter only shapes its own paragraph, and so does a line break.
#[test]
fn an_edit_shapes_its_own_paragraph() {
    let mut ctx = crate::Context::new();
    let node = ctx.create_node();
    let style = TextStyle::default();
    let mut cx = ctx.text_context.lock().unwrap();
    let text: String = (0..200).map(|i| format!("line {i:03}\n")).collect();
    let mut at = |text: &str, width| cx.get_or_create_layout(Some(node), text, &style, width, &[]);
    // At both widths that a text area asks for.
    let before = [at(&text, f32::INFINITY), at(&text, 300.0)];
    let mut edited = text.clone();
    edited.insert_str(9 * 100, "x\ny");
    let after = [at(&edited, f32::INFINITY), at(&edited, 300.0)];
    for (before, after) in before.iter().zip(&after) {
        for i in 0..200 {
            let shift = if i > 100 { 3 } else { 0 };
            let same = after.layout.shares(&before.layout, i * 9 + shift, i * 9);
            assert_eq!(same, i != 100, "line {i}");
        }
    }
}

/// Each paragraph goes the way of its own first letter.
#[test]
fn paragraphs_have_their_own_direction() {
    let mut cx = TextContext::new();
    let style = TextStyle::default();
    let text = "a long line of latin letters\nשלום";
    let split = cx.lay_out(text, &style, None, &[], &[]);
    let [x, ..] = split.caret(29);
    assert!((x - split.width).abs() < 1.0, "{x} of {}", split.width);
    assert_eq!(split.caret(0)[0], 0.0);
}

/// At another width, the shapes are taken and only the lines are found again:
/// it is as if the text were laid out anew.
#[test]
fn another_width_is_as_a_new_text() {
    let mut cx = TextContext::new();
    let mut random = Random(0x0dd_ba11);
    for round in 0..60 {
        let style = random.style();
        let words = if round % 6 == 5 { HEBREW } else { WORDS };
        let text = random.text(words, 80);
        let spans = random.spans(&text);
        let mut room = None;
        let mut kept = cx.lay_out(&text, &style, room, &spans, &[]);
        for _ in 0..12 {
            room = [None, Some(20.0 + random.below(300) as f32)][random.below(4).min(1)];
            let old = Old {
                text: &text,
                spans: &spans,
                layout: &kept,
                same_room: false,
            };
            kept = cx.lay_out(&text, &style, room, &spans, &[old]);
            let anew = cx.lay_out(&text, &style, room, &spans, &[]);
            let what = format!("{room:?}, {:?}, {text:?}", style.alignment);
            assert_eq!(
                (kept.width, kept.height),
                (anew.width, anew.height),
                "{what}"
            );
            assert_eq!(drawn_paragraphs(&kept), drawn_paragraphs(&anew), "{what}");
        }
    }
}

/// On several threads, a text is the same as on one, in the same fonts.
#[test]
fn threads_shape_alike() {
    let mut random = Random(0xfeed_beef);
    let style = TextStyle::default();
    let text = random.text(WORDS, 60_000);
    let fonts = |text: &Paragraphs| {
        let mut fonts = Vec::new();
        for line in text.lines() {
            for run in line.line.runs() {
                let id = run.font().data.id();
                if !fonts.contains(&id) {
                    fonts.push(id);
                }
            }
        }
        fonts
    };
    let mut cx = TextContext::new();
    let many = cx.lay_out(&text, &style, Some(200.0), &[], &[]);
    // Few enough at a time to stay on this thread.
    let mut start = 0;
    let mut glyphs = Vec::new();
    while start < text.len() {
        let end = text[start..]
            .char_indices()
            .filter(|(i, c)| *c == '\n' && *i > 10_000)
            .map(|(i, _)| start + i + 1)
            .next()
            .unwrap_or(text.len());
        let part = cx.lay_out(&text[start..end], &style, Some(200.0), &[], &[]);
        assert!(fonts(&part).iter().all(|f| fonts(&many).contains(f)));
        glyphs.extend(drawn_paragraphs(&part).0.iter().map(|g| (g.0, g.1[0])));
        start = end;
    }
    let all: Vec<_> = drawn_paragraphs(&many)
        .0
        .iter()
        .map(|g| (g.0, g.1[0]))
        .collect();
    assert!(all == glyphs);
}

/// The empty line at the end of a text is only there while nothing follows.
#[test]
fn typing_at_the_end_is_as_a_new_text() {
    let mut cx = TextContext::new();
    let style = TextStyle::default();
    let steps = [
        "", "\n", "a\n", "a\nb", "a\nb\n", "a\nb\n\n", "a\nb\n", "a\n",
    ];
    let mut kept = cx.lay_out(steps[0], &style, None, &[], &[]);
    for step in steps.windows(2) {
        let old = Old {
            text: step[0],
            spans: &[],
            layout: &kept,
            same_room: true,
        };
        kept = cx.lay_out(step[1], &style, None, &[], &[old]);
        let anew = cx.lay_out(step[1], &style, None, &[], &[]);
        assert_eq!(kept.line_count(), anew.line_count(), "{step:?}");
        assert_eq!(kept.height, anew.height, "{step:?}");
        assert_eq!(drawn_paragraphs(&kept), drawn_paragraphs(&anew), "{step:?}");
    }
}

/// Spans that change without the text, or not as it does, are seen; the
/// paragraphs they do not touch are kept.
#[test]
fn changed_spans_are_as_a_new_text() {
    let mut cx = TextContext::new();
    let style = TextStyle::default();
    let red = |range| TextSpan::new(range).color(clr!(red));
    let big = |range| TextSpan::new(range).font_size(30.0);
    let text = "aaa\nbbb\nccc\nddd\n";
    let longer = "aaa\nbbb\ncxxcc\nddd\n";
    // The text and spans before, those after, and the paragraphs kept.
    let cases = [
        // Another style, at the same place.
        (text, vec![red(5..7)], text, vec![big(5..7)], [0, 2, 3]),
        // It moves with the text, but starts before the edit.
        (text, vec![big(4..12)], longer, vec![big(6..14)], [0, 3, 3]),
        // One comes, and one goes.
        (text, vec![], text, vec![big(9..10)], [0, 1, 3]),
        (text, vec![big(1..2)], text, vec![], [1, 2, 3]),
        // Others stay where they are.
        (
            text,
            vec![red(0..2), red(13..14)],
            longer,
            vec![red(0..2), red(15..16)],
            [0, 1, 3],
        ),
    ];
    for (i, (before, old_spans, after, spans, kept)) in cases.into_iter().enumerate() {
        let layout = cx.lay_out(before, &style, None, &old_spans, &[]);
        let old = Old {
            text: before,
            spans: &old_spans,
            layout: &layout,
            same_room: true,
        };
        let edited = cx.lay_out(after, &style, None, &spans, &[old]);
        let anew = cx.lay_out(after, &style, None, &spans, &[]);
        assert_eq!(
            drawn_paragraphs(&edited),
            drawn_paragraphs(&anew),
            "case {i}"
        );
        let brushes = |text: &Paragraphs| -> Vec<Color> {
            let lines = text
                .lines()
                .flat_map(|l| l.line.items().collect::<Vec<_>>());
            lines
                .filter_map(|item| match item {
                    PositionedLayoutItem::GlyphRun(run) => Some(run.style().brush),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(brushes(&edited), brushes(&anew), "case {i}");
        for at in kept {
            let same = Arc::ptr_eq(&edited.all[at].layout, &layout.all[at].layout);
            assert!(same, "case {i}: paragraph {at} is shaped again");
        }
    }
}
