//! Content blur (`Style::blur`) and the raw wheel (`on_wheel`): lines away
//! from the sung one are drawn out of focus, and ease in and out of it as the
//! wheel (or a click) moves the focus. The card at the bottom blurs as a
//! whole, its children and shadow included.

use mtk::animation::Curve;
use mtk::style::{AlignItems, Edges, Size, Style, TransitionProperty};
use mtk::ui::widgets::{column, container, text};
use mtk::ui::{ViewEventExt, ViewStyleExt};
use mtk::windowing::{Window, WindowAttributes};
use mtk::{BoxShadow, rgb, rgba};

const LINES: [&str; 9] = [
    "The light came in low across the water",
    "and every window held a little of it",
    "we counted boats until the harbour emptied",
    "then counted stars until the stars ran out",
    "Hold on, hold on, the tide is turning",
    "the night is long but it is ours",
    "and if the morning finds us sleeping",
    "let it find us here, let it find us here",
    "(wheel or click to move the focus)",
];

/// Wheel distance, in logical pixels, that moves the focus by one line.
const STEP: f32 = 60.0;

struct State {
    active: usize,
    /// Wheel travel not yet turned into a line change.
    travel: f32,
    card_blurred: bool,
}

enum Msg {
    Focus(usize),
    Wheel(f32),
    ToggleCard,
}

fn update(state: &mut State, msg: Msg) {
    match msg {
        Msg::Focus(i) => state.active = i,
        Msg::Wheel(delta_y) => {
            // A positive delta moves the content down: back to earlier lines.
            state.travel -= delta_y;
            while state.travel >= STEP {
                state.travel -= STEP;
                state.active = (state.active + 1).min(LINES.len() - 1);
            }
            while state.travel <= -STEP {
                state.travel += STEP;
                state.active = state.active.saturating_sub(1);
            }
        }
        Msg::ToggleCard => state.card_blurred = !state.card_blurred,
    }
}

fn main() {
    let window = Window::with(
        State {
            active: 3,
            travel: 0.0,
            card_blurred: true,
        },
        update,
        |state: &State| {
            let lines: Vec<_> = LINES
                .iter()
                .enumerate()
                .map(|(i, line)| {
                    let distance = i.abs_diff(state.active) as f32;
                    text(*line)
                        .style(
                            Style::new()
                                .font_size(if distance == 0.0 { 26.0 } else { 22.0 })
                                .text_color(rgb!(241, 245, 249))
                                .opacity((1.0 - distance * 0.2).max(0.25))
                                .blur((distance * 1.2).min(4.0))
                                .transition(TransitionProperty::Blur, 350.0, Curve::ease_out())
                                .transition(TransitionProperty::Opacity, 350.0, Curve::ease_out()),
                        )
                        .on_click(move |_, _| Some(Msg::Focus(i)))
                })
                .collect();

            let card = container((
                text("A card, blurred whole")
                    .style(Style::new().font_size(18.0).text_color(rgb!(15, 23, 42))),
                text("click it to toggle")
                    .style(Style::new().font_size(14.0).text_color(rgb!(71, 85, 105))),
            ))
            .style(
                Style::new()
                    .padding(Edges::all(18.0))
                    .gap(6.0)
                    .corner_radius(14.0)
                    .bg_color(rgb!(253, 224, 71))
                    .box_shadow(
                        BoxShadow::new(rgba!(0, 0, 0, 120))
                            .offset(0.0, 8.0)
                            .blur(24.0),
                    )
                    .blur(if state.card_blurred { 6.0 } else { 0.0 })
                    .transition(TransitionProperty::Blur, 500.0, Curve::ease_out()),
            )
            .on_click(|_, _| Some(Msg::ToggleCard));

            column((
                column(lines)
                    .style(Style::new().gap(14.0).align_items(AlignItems::Center))
                    .on_wheel(|_, wheel| Some(Msg::Wheel(wheel.delta_y))),
                card,
            ))
            .style(
                Style::new()
                    .width(Size::percent(1.0))
                    .height(Size::percent(1.0))
                    .padding(Edges::all(40.0))
                    .gap(40.0)
                    .align_items(AlignItems::Center)
                    .bg_color(rgb!(30, 27, 75)),
            )
        },
    );

    let attrs = WindowAttributes::new()
        .with_title("Content blur")
        .with_size((900, 760).into());

    window.present_with(attrs);
}
