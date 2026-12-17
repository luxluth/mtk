//! 2D transforms: rotate, scale, skew and translate, about an origin.
//!
//! Each tile shows one transform at rest and another on hover, eased with a
//! transition. The dial turns a quarter per click, the badge spins with
//! keyframes, and the tilted button is clicked where it is drawn.

use mtk::animation::{Curve, Keyframes, Repeat};
use mtk::style::{
    AlignItems, Edges, FlexDirection, JustifyContent, Size, Style, TextStyle, TransitionProperty,
};
use mtk::ui::{
    EventKind, View, ViewEventExt, ViewStyleExt,
    widgets::{column, row, text},
};
use mtk::windowing::{Window, WindowAttributes};
use mtk::{colors::Color, rgb};

const BG: Color = rgb!(245, 244, 241);
const INK: Color = rgb!(41, 37, 36);
const MUTED: Color = rgb!(120, 113, 108);
const CARD: Color = rgb!(255, 255, 255);
const LINE: Color = rgb!(231, 229, 228);
const ACCENT: Color = rgb!(79, 70, 229);
const ACCENT_SOFT: Color = rgb!(224, 231, 255);

#[derive(Clone, Default)]
struct State {
    quarter_turns: u32,
    clicks: u32,
}

#[derive(Clone)]
enum Msg {
    Turn,
    Click,
}

fn update(state: &mut State, msg: Msg) {
    match msg {
        Msg::Turn => state.quarter_turns += 1,
        Msg::Click => state.clicks += 1,
    }
}

fn label(content: impl Into<String>, size: f32, color: Color) -> impl View<State, Message = Msg> {
    text(content.into()).style(Style::new().set_text_style(TextStyle {
        font_size: mtk::style::Length::Px(size),
        color,
        ..Default::default()
    }))
}

/// The shape that moves: a solid square with a mark in one corner, so
/// mirroring and turning are visible.
fn swatch(
    at_rest: Style,
    hovered: impl FnOnce(Style) -> Style + 'static,
) -> impl View<State, Message = Msg> {
    row((text("A").style(Style::new().set_text_style(TextStyle {
        font_size: mtk::style::Length::Px(20.0),
        color: Color::white,
        font_weight: mtk::text_property::FontWeight::BOLD,
        ..Default::default()
    })),))
    .style(
        at_rest
            .width(Size::px(72.0))
            .height(Size::px(72.0))
            .padding(Edges::all(10.0))
            .bg_color(ACCENT)
            .corner_radius(14.0)
            .animate(TransitionProperty::Transform, 320.0, Curve::ease_out())
            .on_hover(hovered),
    )
}

fn tile(
    name: &'static str,
    code: &'static str,
    shape: impl View<State, Message = Msg>,
) -> impl View<State, Message = Msg> {
    column((
        row((shape,)).style(
            Style::new()
                .width(Size::Fill)
                .height(Size::px(150.0))
                .justify_content(JustifyContent::Center)
                .align_items(AlignItems::Center),
        ),
        label(name, 14.0, INK),
        label(code, 12.0, MUTED),
    ))
    .style(
        Style::new()
            .width(Size::px(200.0))
            .padding(Edges::all(16.0))
            .gap(4.0)
            .bg_color(CARD)
            .border(1.0, LINE)
            .corner_radius(16.0),
    )
}

fn view(state: &State) -> impl View<State, Message = Msg> + use<> {
    let spin = Keyframes::new()
        .keyframe(0.0, Style::new().rotate_deg(0.0))
        .keyframe(1.0, Style::new().rotate_deg(360.0))
        .duration_ms(2400.0)
        .repeat(Repeat::Infinite)
        .curve(Curve::linear());

    let tiles = row((
        tile(
            "Rotate",
            ".rotate_deg(12.0)",
            swatch(Style::new().rotate_deg(12.0), |s| s.rotate_deg(-30.0)),
        ),
        tile(
            "Scale",
            ".scale(0.8)",
            swatch(Style::new().scale(0.8), |s| s.scale(1.25)),
        ),
        tile(
            "Skew",
            ".skew_deg(-12.0, 0.0)",
            swatch(Style::new().skew_deg(-12.0, 0.0), |s| s.skew_deg(12.0, 0.0)),
        ),
        tile(
            "Mirror",
            ".scale_xy(-1.0, 1.0)",
            swatch(Style::new().scale_xy(-1.0, 1.0), |s| s.scale_xy(1.0, 1.0)),
        ),
        tile(
            "Origin",
            ".transform_origin(0, 0)",
            swatch(Style::new().transform_origin(0.0, 0.0), |s| {
                s.rotate_deg(20.0)
            }),
        ),
    ))
    .style(Style::new().gap(16.0));

    let dial = row((label("Turn me", 15.0, INK),))
        .style(
            Style::new()
                .width(Size::px(120.0))
                .height(Size::px(120.0))
                .justify_content(JustifyContent::Center)
                .align_items(AlignItems::Center)
                .bg_color(ACCENT_SOFT)
                .border(2.0, ACCENT)
                .corner_radius(24.0)
                .rotate_deg(90.0 * state.quarter_turns as f32)
                .animate(TransitionProperty::Transform, 450.0, Curve::ease_in_out()),
        )
        .on_event(EventKind::Click, |_| Some(Msg::Turn));

    let spinner = row((label("✦", 28.0, Color::white),))
        .style(
            Style::new()
                .width(Size::px(64.0))
                .height(Size::px(64.0))
                .justify_content(JustifyContent::Center)
                .align_items(AlignItems::Center)
                .bg_color(INK)
                .corner_radius(18.0),
        )
        .animate_keyframes(spin);

    let tilted = row((label(
        format!("Clicked {} times", state.clicks),
        14.0,
        Color::white,
    ),))
    .style(
        Style::new()
            .padding(Edges::symmetric(12.0, 22.0))
            .bg_color(ACCENT)
            .corner_radius(10.0)
            .rotate_deg(-8.0)
            .on_hover(|s| s.bg_color(rgb!(67, 56, 202)).rotate_deg(-4.0).scale(1.05))
            .animate(TransitionProperty::Transform, 200.0, Curve::ease_out()),
    )
    .on_event(EventKind::Click, |_| Some(Msg::Click));

    let stage = row((
        column((dial, label("Click: +90°", 12.0, MUTED)))
            .style(Style::new().gap(14.0).align_items(AlignItems::Center)),
        column((spinner, label("Keyframes, 0° → 360°", 12.0, MUTED)))
            .style(Style::new().gap(14.0).align_items(AlignItems::Center)),
        column((tilted, label("Hit where it is drawn", 12.0, MUTED)))
            .style(Style::new().gap(24.0).align_items(AlignItems::Center)),
    ))
    .style(
        Style::new()
            .width(Size::Fill)
            .padding(Edges::all(28.0))
            .gap(56.0)
            .justify_content(JustifyContent::Center)
            .align_items(AlignItems::Center)
            .bg_color(CARD)
            .border(1.0, LINE)
            .corner_radius(16.0),
    );

    column((
        label("Transforms", 26.0, INK),
        label(
            "Hover a tile to ease into its second transform.",
            14.0,
            MUTED,
        ),
        tiles,
        stage,
    ))
    .style(
        Style::new()
            .width(Size::Fill)
            .height(Size::Fill)
            .flex_direction(FlexDirection::Column)
            .padding(Edges::all(32.0))
            .gap(16.0)
            .bg_color(BG),
    )
}

fn main() {
    Window::with(State::default(), update, view).present_with(
        WindowAttributes::default()
            .with_title("Transforms")
            .with_size((1140, 640).into())
            .with_app_id("dev.luxluth.transform_demo"),
    );
}
