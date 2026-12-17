use mtk::{
    AlignItems, Edges, JustifyContent, Lens, Size, Style, TextStyle, clr, rgb,
    ui::{
        View, ViewStyleExt,
        adapter::adapt,
        widgets::{column, input_text, text},
    },
    windowing::{Window, WindowAttributes},
};

#[derive(Lens)]
struct AppState {
    pub username: String,
}

enum AppMsg {
    UpdateUsername(String),
}

fn update(state: &mut AppState, msg: AppMsg) {
    match msg {
        AppMsg::UpdateUsername(username) => {
            state.username = username;
        }
    }
}

fn app(state: &AppState) -> impl View<AppState, Message = AppMsg> + use<> {
    column((
        text("Enter your username:").style(Style::new().width(Size::Fit).set_text_style(
            TextStyle {
                font_size: mtk::style::Length::Px(24.0),
                ..Default::default()
            },
        )),
        adapt(
            input_text().style(
                Style::new()
                    .width(Size::px(300.0))
                    .height(Size::px(40.0))
                    .padding(Edges::all(10.0))
                    .border(2.0, rgb!(100, 100, 255))
                    .corner_radius(8.0)
                    .overflow(mtk::Overflow::Hidden),
            ),
            AppState::username,
            AppMsg::UpdateUsername,
        ),
        adapt(
            input_text().style(
                Style::new()
                    .width(Size::px(300.0))
                    .height(Size::px(40.0))
                    .padding(Edges::all(10.0))
                    .border(2.0, rgb!(100, 255, 100))
                    .corner_radius(8.0)
                    .overflow(mtk::Overflow::Hidden),
            ),
            AppState::username,
            AppMsg::UpdateUsername,
        ),
        text(format!("Hello, {}!", state.username)).style(
            Style::new()
                .width(Size::Fit)
                .padding(Edges::all(20.0))
                .set_text_style(TextStyle {
                    font_size: mtk::style::Length::Px(24.0),
                    wrap: true,
                    ..Default::default()
                }),
        ),
    ))
    .style(
        Style::new()
            .gap(10.0)
            .align_items(AlignItems::Center)
            .justify_content(JustifyContent::Center)
            .width(Size::percent(1.))
            .height(Size::percent(1.))
            .bg_color(clr!(white)),
    )
}

fn main() {
    let state = AppState {
        username: "Luthor".to_string(),
    };

    let window = Window::with(state, update, app);

    window.present_with(
        WindowAttributes::default()
            .with_decorations(true)
            .with_title("MTK Text Input Demo")
            .with_size((800, 600).into()),
    );
}
