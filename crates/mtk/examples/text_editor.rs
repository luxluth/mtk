//! A small text editor, and a bench for a lot of text.
//!
//! ```bash
//! cargo run --release --example text_editor -- some/file.txt
//! cargo run --release --example text_editor -- --lines 20000
//! ```
//!
//! Ctrl+S saves. The status bar tells how long the last frame took, and the
//! slowest of the last hundred.

use mtk::style::{
    Edges, FlexDirection, Overflow, PositionStrategy, Size, Style, VerticalAlignment,
};
use mtk::ui::event::EventResult;
use mtk::ui::widgets::{TextArea, column, row, text, text_area};
use mtk::ui::{Event, View, ViewEventExt, ViewStyleExt};
use mtk::windowing::{Window, WindowAttributes};
use mtk::winit::keyboard::Key;
use mtk::{Color, Command, Computed, Context, Node, TextRenderInfo, TextStyle, rgb};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};

const PAD: f32 = 10.0;
/// A demanding font: thousands of glyphs, and ligatures to look for.
const FONT: &str = "IosevkaTerm NF, monospace";
const INK: Color = rgb!(212, 212, 216);
const FAINT: Color = rgb!(113, 113, 122);
const PAPER: Color = rgb!(24, 24, 27);
const BAR: Color = rgb!(39, 39, 42);

struct Doc {
    path: Option<PathBuf>,
    text: String,
    saved: bool,
    lines: usize,
    caret: Caret,
    /// What went wrong, or was done, last.
    note: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Caret {
    line: usize,
    column: usize,
}

impl Caret {
    fn at(text: &str, byte: usize) -> Self {
        let before = &text[..byte];
        let start = before.rfind('\n').map_or(0, |i| i + 1);
        Self {
            line: count_lines(before),
            column: before[start..].chars().count() + 1,
        }
    }
}

fn count_lines(text: &str) -> usize {
    // By as many as a byte can count: many are then compared at once.
    let ends = |part: &[u8]| part.iter().map(|&b| (b == b'\n') as u8).sum::<u8>() as usize;
    text.as_bytes().chunks(255).map(ends).sum::<usize>() + 1
}

#[derive(Clone, Debug)]
enum Msg {
    Edited(String, Caret),
    Moved(Caret),
    Save,
}

impl Doc {
    fn open(path: &Path) -> Self {
        let (text, note) = match std::fs::read_to_string(path) {
            // The widget only knows one kind of line end.
            Ok(text) => (text.replace("\r\n", "\n"), String::new()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                (String::new(), "New file".to_string())
            }
            Err(e) => {
                eprintln!("{}: {e}", path.display());
                std::process::exit(1);
            }
        };
        Self {
            path: Some(path.to_path_buf()),
            note,
            ..Self::new(text)
        }
    }

    fn new(text: String) -> Self {
        Self {
            path: None,
            lines: count_lines(&text),
            caret: Caret::at(&text, text.len()),
            text,
            saved: true,
            note: String::new(),
        }
    }

    fn name(&self) -> String {
        let name = self.path.as_ref().and_then(|path| path.file_name());
        name.map_or("Untitled".into(), |name| name.to_string_lossy().into())
    }

    fn save(&mut self) {
        let Some(path) = &self.path else {
            self.note = "Start the editor with a file name to save".into();
            return;
        };
        match std::fs::write(path, &self.text) {
            Ok(()) => {
                self.saved = true;
                self.note = "Saved".into();
            }
            Err(e) => self.note = format!("Not saved: {e}"),
        }
    }
}

fn update(doc: &mut Doc, msg: Msg) -> Command<Msg> {
    let was_saved = doc.saved;
    match msg {
        Msg::Edited(text, caret) => {
            doc.lines = count_lines(&text);
            doc.text = text;
            doc.caret = caret;
            doc.saved = false;
            doc.note.clear();
        }
        Msg::Moved(caret) => doc.caret = caret,
        Msg::Save => doc.save(),
    }
    if was_saved == doc.saved {
        return Command::none();
    }
    Command::set_title(title(doc))
}

fn title(doc: &Doc) -> String {
    format!("{}{}", if doc.saved { "" } else { "● " }, doc.name())
}

fn letters() -> TextStyle {
    TextStyle::new()
        .font_family(FONT)
        .font_size(14.0)
        .color(INK)
}

fn app(doc: &Doc) -> impl View<Doc, Message = Msg> + use<> {
    let small = || Style::new().font_size(12.0).text_color(FAINT);
    let place = format!("Ln {}, Col {}", doc.caret.line, doc.caret.column);
    let size = format!("{} lines, {:.1} KB", doc.lines, doc.text.len() as f32 / 1e3);
    column((
        NumberedText {
            area: text_area().captures_tab(true).style(
                Style::new()
                    .flex_grow(1.0)
                    .flex_basis(Size::px(0.0))
                    .height(Size::percent(1.0))
                    .padding(Edges::all(PAD))
                    // The caret says enough.
                    .focus_ring(0.0, Color::transparent)
                    .set_text_style(letters()),
            ),
        },
        row((
            text(place).style(small().width(Size::px(130.0))),
            text(size).style(small().width(Size::px(180.0))),
            text(doc.note.clone()).style(small().flex_grow(1.0)),
            FrameTime,
        ))
        .style(
            Style::new()
                .width(Size::percent(1.0))
                .padding(Edges::symmetric(PAD, 5.0))
                .bg_color(BAR),
        ),
    ))
    .style(
        Style::new()
            .width(Size::percent(1.0))
            .height(Size::percent(1.0))
            .bg_color(PAPER),
    )
    .on_global_key_down(|_, key| {
        let ctrl = key.modifiers.control_key() || key.modifiers.meta_key();
        let is_s = matches!(&key.logical_key, Key::Character(c) if c.eq_ignore_ascii_case("s"));
        (ctrl && is_s).then_some(Msg::Save)
    })
}

/// A text area with the number of each line on its left.
struct NumberedText {
    area: TextArea,
}

struct NumberedElement {
    row: Node,
    gutter: Node,
    /// The numbers of the lines on screen only, moved with the text.
    numbers: Node,
    area: <TextArea as View<String>>::Element,
    caret: Caret,
    cursor: Option<usize>,
    lines: usize,
    line_height: f32,
    digit_width: f32,
    shown: Option<std::ops::Range<usize>>,
}

impl NumberedText {
    fn area_node(&self, element: &NumberedElement) -> Node {
        View::<String>::get_node(&self.area, &element.area)
    }

    /// Puts the numbers beside their lines, wherever the text has scrolled.
    fn place_numbers(&self, element: &mut NumberedElement, lines: usize, ctx: &mut Context) {
        let node = self.area_node(element);
        let (Some(constraints), Some(computed)) =
            (node.get_constraints(ctx), node.get_computed(ctx))
        else {
            return;
        };
        let scroll = constraints.scroll.y;
        let height = element.line_height;
        let digits = lines.to_string().len().max(3);
        if element.lines != lines {
            element.lines = lines;
            element.shown = None;
            let width = digits as f32 * element.digit_width + 2.0 * PAD;
            element.gutter.update_constraints(ctx, |c| {
                c.width = Size::px(width);
            });
        }
        let first = ((scroll - PAD) / height).floor().max(0.0) as usize;
        let last = (((scroll + computed.h) / height).ceil() as usize).min(lines);
        // Some more on each side, not to write them again at each step.
        let shown = match &element.shown {
            Some(shown) if shown.start <= first && last <= shown.end => shown.clone(),
            _ => first.saturating_sub(20)..(last + 20).min(lines),
        };
        if element.shown.as_ref() != Some(&shown) {
            let mut numbers = String::new();
            for line in shown.clone() {
                numbers += &format!("{:>digits$}\n", line + 1);
            }
            let style = letters().color(FAINT);
            element
                .numbers
                .set_text_with_userdata(ctx, &numbers, TextRenderInfo::new(style));
        }
        // The gutter scrolls like the text does.
        let down = scroll - shown.start as f32 * height;
        element.shown = Some(shown);
        let at = element.gutter.get_constraints(ctx).map(|c| c.scroll.y);
        if at != Some(down) {
            element
                .gutter
                .update_constraints(ctx, |c| c.scroll.y = down);
        }
    }
}

impl View<Doc> for NumberedText {
    type Element = NumberedElement;
    type Message = Msg;

    fn build(&self, ctx: &mut Context) -> NumberedElement {
        let row = ctx.create_node();
        Style::new()
            .flex_direction(FlexDirection::Row)
            .width(Size::percent(1.0))
            .flex_grow(1.0)
            .flex_basis(Size::px(0.0))
            .apply_to_node(ctx, row);
        let gutter = ctx.create_node();
        Style::new()
            .height(Size::percent(1.0))
            .overflow(Overflow::Hidden)
            .apply_to_node(ctx, gutter);
        let numbers = ctx.create_node();
        Style::new()
            .position(PositionStrategy::Absolute {
                top: PAD.into(),
                left: 0.0.into(),
                right: PAD.into(),
                bottom: mtk::style::Length::Auto,
            })
            .apply_to_node(ctx, numbers);
        gutter.append(ctx, numbers);
        row.append(ctx, gutter);
        let area = View::<String>::build(&self.area, ctx);
        let node = View::<String>::get_node(&self.area, &area);
        row.append(ctx, node);
        ctx.request_focus(node);

        // Good for a text that fits: past it, `on_layout` has the exact one.
        let text_context = ctx.text_context();
        let size = mtk::text::measure_text(
            None,
            &("0".repeat(100) + &"\n0".repeat(99)),
            &letters(),
            f32::INFINITY,
            f32::INFINITY,
            &text_context,
            &[],
        );
        NumberedElement {
            row,
            gutter,
            numbers,
            area,
            caret: Caret::default(),
            cursor: None,
            lines: 0,
            line_height: size.computed_height / 100.0,
            digit_width: size.computed_width / 100.0,
            shown: None,
        }
    }

    fn rebuild(&self, prev: &Self, ctx: &mut Context, element: &mut NumberedElement) {
        View::<String>::rebuild(&self.area, &prev.area, ctx, &mut element.area);
    }

    fn teardown(&self, ctx: &mut Context, element: &mut NumberedElement) {
        View::<String>::teardown(&self.area, ctx, &mut element.area);
        element.row.remove(ctx);
        ctx.destroy_node(element.row);
    }

    fn get_node(&self, element: &NumberedElement) -> Node {
        element.row
    }

    fn handle_event(
        &self,
        element: &mut NumberedElement,
        doc: &Doc,
        event: Event,
        ctx: &mut Context,
    ) -> (EventResult, Option<Msg>) {
        let (result, edited) = self
            .area
            .handle_event(&mut element.area, &doc.text, event, ctx);
        let text = edited.as_ref().unwrap_or(&doc.text);
        let lines = edited.as_deref().map_or(doc.lines, count_lines);
        self.place_numbers(element, lines, ctx);

        let info = self.area_node(element);
        let info = info.get_text_userdata::<TextRenderInfo>(ctx);
        let cursor = info.and_then(|info| info.cursor);
        if edited.is_some() || cursor != element.cursor {
            element.cursor = cursor;
            if let Some(cursor) = cursor {
                element.caret = Caret::at(text, cursor.min(text.len()));
            }
        }
        let message = match edited {
            Some(text) => Some(Msg::Edited(text, element.caret)),
            None if element.caret != doc.caret => Some(Msg::Moved(element.caret)),
            None => None,
        };
        (result, message)
    }

    fn on_layout(&self, element: &mut NumberedElement, _: Computed, ctx: &mut Context) {
        let lines = element.lines.max(1);
        // Of the whole text: a rounded line would drift over many.
        if let Some(computed) = self.area_node(element).get_computed(ctx)
            && computed.content_h > computed.h + 0.5
        {
            element.line_height = (computed.content_h - 2.0 * PAD).max(1.0) / lines as f32;
        }
        self.place_numbers(element, lines, ctx);
    }
}

/// How long frames take.
struct FrameTime;

struct FrameTimeElement {
    node: Node,
    last: VecDeque<f32>,
    /// Something happened: a frame more is drawn, to tell how long the one
    /// that shows it took.
    is_busy: bool,
}

impl<S> View<S> for FrameTime {
    type Element = FrameTimeElement;
    type Message = Msg;

    fn build(&self, ctx: &mut Context) -> FrameTimeElement {
        let node = ctx.create_node();
        Style::new().width(Size::px(230.0)).apply_to_node(ctx, node);
        FrameTimeElement {
            node,
            last: VecDeque::new(),
            is_busy: false,
        }
    }

    fn rebuild(&self, _: &Self, _: &mut Context, _: &mut FrameTimeElement) {}

    fn teardown(&self, ctx: &mut Context, element: &mut FrameTimeElement) {
        element.node.remove(ctx);
        ctx.destroy_node(element.node);
    }

    fn get_node(&self, element: &FrameTimeElement) -> Node {
        element.node
    }

    fn handle_event(
        &self,
        element: &mut FrameTimeElement,
        _: &S,
        event: Event,
        ctx: &mut Context,
    ) -> (EventResult, Option<Msg>) {
        if !matches!(event, Event::Tick { .. }) {
            element.is_busy = true;
            return (EventResult::Ignored, None);
        }
        let took = ctx.last_frame_time().as_secs_f32() * 1e3;
        element.last.push_back(took);
        if element.last.len() > 100 {
            element.last.pop_front();
        }
        let slowest = element.last.iter().copied().fold(0.0, f32::max);
        let style = TextStyle::new()
            .font_size(12.0)
            .color(if slowest > 16.6 {
                rgb!(251, 146, 60)
            } else {
                FAINT
            })
            .vertical_alignment(VerticalAlignment::Center)
            .alignment(mtk::text_property::Alignment::Right);
        element.node.set_text_with_userdata(
            ctx,
            &format!("frame {took:.1} ms, slowest {slowest:.1} ms"),
            TextRenderInfo::new(style),
        );
        if std::mem::take(&mut element.is_busy) {
            ctx.request_frame();
        }
        (EventResult::Ignored, None)
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let doc = match args.next().as_deref() {
        Some("--lines") => {
            let count = args.next().and_then(|n| n.parse().ok()).unwrap_or(20_000);
            let line = |i| format!("{i}: the quick brown fox jumps over the lazy dog\n");
            Doc::new((1..=count).map(line).collect())
        }
        Some(path) => Doc::open(Path::new(path)),
        None => Doc::new(String::new()),
    };
    let title = title(&doc);
    Window::with(doc, update, app).present_with(
        WindowAttributes::default()
            .with_title(title)
            .with_size((900, 640).into()),
    );
}
