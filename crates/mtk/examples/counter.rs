use mtk::{
    AlignItems, Color, Edges, JustifyContent, Length, Lens, Size, Style, TextStyle,
    TransitionProperty, ViewStyleExt,
    animation::{Curve, Spring},
    clr, rgba,
    ui::{
        View, adapt,
        widgets::{button, column, input_text, row, text},
    },
    windowing::{Window, WindowAttributes},
};

#[derive(Debug, Clone)]
enum CounterMessage {
    Increment,
    Decrement,

    Filename(String),
}

#[derive(Lens)]
struct CounterState {
    max: i32,
    min: i32,
    current: i32,

    filename: String,
}

impl CounterState {
    pub fn new(max: i32, min: i32, filename: &str) -> Self {
        Self {
            max,
            min,
            current: 0,
            filename: filename.to_string(),
        }
    }
}

fn update(state: &mut CounterState, msg: CounterMessage) {
    match msg {
        CounterMessage::Increment => {
            state.current = state.max.min(state.current + 1);
        }
        CounterMessage::Decrement => {
            state.current = state.min.max(state.current - 1);
        }
        CounterMessage::Filename(s) => {
            state.filename = s;
        }
    }
}

fn action_button_style(base: Style) -> Style {
    base.on_active(|s| s.scale(0.9)).transition(
        TransitionProperty::All,
        90.0,
        Curve::spring(Spring::gentle()),
    )
}

fn action_button(
    label: &str,
    msg: CounterMessage,
) -> impl View<CounterState, Message = CounterMessage> + use<> {
    button(label)
        .on_click(msg)
        .style(Style::new().apply(action_button_style))
}

fn counter(state: &CounterState) -> impl View<CounterState, Message = CounterMessage> + use<> {
    row((
        action_button("-", CounterMessage::Decrement),
        text(format!("{}", state.current)).style(
            Style::new().set_text_style(
                TextStyle::new()
                    .font_family("IosevkaTerm NFM")
                    .font_size(48.0),
            ),
        ),
        action_button("+", CounterMessage::Increment),
    ))
    .style(
        Style::new()
            .background(clr!(white))
            .align_items(AlignItems::Center)
            .gap(Length::Rem(1.2))
            .justify_content(JustifyContent::Center),
    )
}

fn input_style(s: Style) -> Style {
    s.width(Size::px(300.0))
        .height(Size::px(40.0))
        .width(Size::Fill)
        .padding(Edges::all(10.0))
        .border(2.0, rgba!(24, 24, 24, 128))
        .corner_radius(8.0)
        .overflow(mtk::Overflow::Hidden)
}

fn app(state: &CounterState) -> impl View<CounterState, Message = CounterMessage> + use<> {
    // String -> [adapt] -> CounterMessage::Filename
    let error_msg = (state.filename.trim().len() < 3)
        .then_some(Some(text("Trimmed length must be >=3").style(
            Style::new().set_text_style(TextStyle::new().color(Color::red)),
        )));
    // text<Msg>(s) -> View<Message = Msg>
    // let b = f(12, 34.);
    column((
        adapt(
            input_text()
                .placeholder("Give the filename...")
                .style(Style::new().apply(input_style)),
            CounterState::filename,
            CounterMessage::Filename,
        ),
        error_msg,
        counter(state),
    ))
    .style(
        Style::new()
            .background(clr!(white))
            .padding(Edges::all(10.0))
            .width(Size::Fill)
            .height(Size::Fill)
            .justify_content(JustifyContent::Center)
            .align_items(AlignItems::Center)
            .gap(Length::Rem(1.2)),
    )
}

fn main() {
    let initial_state = CounterState::new(3, -3, "Filename #0");

    #[cfg(feature = "debugger")]
    let mut window = Window::with(initial_state, update, app);

    #[cfg(not(feature = "debugger"))]
    let window = Window::with(initial_state, update, app);

    #[cfg(feature = "debugger")]
    window.enable_terminal_debugger();

    window.present_with(
        WindowAttributes::new()
            .with_title("Counter")
            .with_app_id("dev.mtk.counter"),
    );
}
