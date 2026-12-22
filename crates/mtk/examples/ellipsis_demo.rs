//! Texts too long for their box, shortened with an ellipsis. Drag the slider
//! to change the room they have.

use mtk::ui::widgets::{column, rich_text, row, slider, text};
use mtk::ui::{View, ViewStyleExt};
use mtk::windowing::{Window, WindowAttributes};
use mtk::{AlignItems, Edges, Ellipsis, Size, Style, TextSpan, TextStyle, clr, rgb};

struct State {
    width: f32,
    clicked: String,
}

#[derive(Clone)]
enum Message {
    Width(f32),
    Clicked(&'static str),
}

const TITLE: &str = "When The Rain Stops Falling (Live in Abidjan)";
const PATH: &str = "/home/someone/Music/2026/When The Rain Stops Falling.flac";
const ARTISTS: [&str; 3] = ["Tyler, The Creator", "Kali Uchis", "Daniel Caesar"];

/// A text in the room there is, with its length to the right of it.
fn sample(
    s: &'static str,
    at: Option<Ellipsis>,
    width: f32,
) -> impl View<State, Message = Message> {
    let style = Style::new().font_size(16.);
    row((
        text(s).style(match at {
            Some(at) => style.ellipsis(at),
            None => style,
        }),
        text("3:42").style(Style::new().font_size(13.).text_color(rgb!(100, 116, 139))),
    ))
    .style(boxed(width))
}

fn boxed(width: f32) -> Style {
    Style::new()
        .width(Size::px(width))
        .padding(Edges::symmetric(12., 8.))
        .gap(12.)
        .align_items(AlignItems::Center)
        .corner_radius(8.)
        .bg_color(rgb!(226, 232, 240))
}

/// Names that can be clicked, even the one that is cut.
fn artists(width: f32) -> impl View<State, Message = Message> {
    let mut spans = Vec::new();
    let mut from = 0;
    for name in ARTISTS {
        spans.push(
            TextSpan::new(from..from + name.len())
                .id(name)
                .color(rgb!(79, 70, 229))
                .hover_underline(),
        );
        from += name.len() + 2;
    }
    row((rich_text(ARTISTS.join(", "))
        .spans(spans)
        .text_style(TextStyle::new().ellipsis(Ellipsis::End))
        .on_span_click(|name, _| Some(Message::Clicked(name)))
        .style(Style::new().flex_shrink(1.)),))
    .style(boxed(width))
}

fn main() {
    let window = Window::with(
        State {
            width: 300.,
            clicked: String::new(),
        },
        |state, msg| match msg {
            Message::Width(width) => state.width = width,
            Message::Clicked(name) => state.clicked = format!("Clicked {name}"),
        },
        |state| {
            let label = |s: &str| {
                text(s.to_string())
                    .style(Style::new().font_size(12.).text_color(rgb!(100, 116, 139)))
            };
            let w = state.width;
            column((
                slider(w, 60., 640.).on_change(Message::Width),
                label("End"),
                sample(TITLE, Some(Ellipsis::End), w),
                label("Middle"),
                sample(PATH, Some(Ellipsis::Middle), w),
                label("Start"),
                sample(PATH, Some(Ellipsis::Start), w),
                label("Rich text"),
                artists(w),
                label("None"),
                sample(TITLE, None, w),
                label(&state.clicked),
            ))
            .style(
                Style::new()
                    .width(Size::Fill)
                    .height(Size::Fill)
                    .padding(Edges::all(28.))
                    .gap(8.)
                    .bg_color(clr!(white)),
            )
        },
    );
    window.present_with(
        WindowAttributes::new()
            .with_title("Ellipsis")
            .with_size((720, 520).into()),
    );
}
