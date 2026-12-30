//! A window with the theme and the title bar buttons of the desktop: change
//! them in its settings to see it follow.

use mtk::{
    AlignItems, ButtonSide, Edges, Size, Style, TextStyle, Theme, clr, rgb,
    ui::{
        OsDraggableExt, View, ViewEventExt, ViewStyleExt,
        widgets::{action_buttons, column, csd_frame, row, spacer, text},
    },
    windowing::{Window, WindowAttributes},
};

fn update(theme: &mut Option<Theme>, new: Option<Theme>) {
    println!("theme: {new:?}");
    *theme = new;
}

fn view(theme: &Option<Theme>) -> impl View<Option<Theme>, Message = Option<Theme>> + use<> {
    let (fg, bg) = match theme {
        Some(Theme::Dark) => (clr!(white), rgb!(28, 28, 32)),
        _ => (clr!(black), rgb!(244, 244, 246)),
    };
    let buttons = |side| action_buttons().system_buttons(side).dominant_color(fg);
    let label = match theme {
        Some(Theme::Dark) => "Dark",
        Some(Theme::Light) => "Light",
        None => "No preference",
    };

    let header = row((
        buttons(ButtonSide::Left),
        spacer(),
        buttons(ButtonSide::Right),
    ))
    .style(
        Style::new()
            .width(Size::Fill)
            .height(Size::px(40.0))
            .padding(Edges::symmetric(12.0, 0.0))
            .align_items(AlignItems::Center),
    )
    .os_draggable();
    let body = text(label).style(
        Style::new()
            .padding(Edges::all(24.0))
            .set_text_style(TextStyle::new().font_size(24.0).color(fg)),
    );

    csd_frame(column((header, body)))
        .bg_color(bg)
        .on_theme_changed(|_, theme| Some(theme))
}

fn main() {
    let window = Window::with(None, update, view);
    mtk_platform::settings::watch(window.system_handle());
    window.present_with(
        WindowAttributes::new()
            .with_title("Settings")
            .with_size((360, 160).into())
            .with_csd(true),
    );
}
