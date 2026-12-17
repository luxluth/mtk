//! Floating overlays: an anchored flyout that escapes a clipping container, and a
//! right-click context menu with nested sub-menus.

use mtk::BoxShadow;
use mtk::clr;
use mtk::colors::Color;
use mtk::rgb;
use mtk::rgba;
use mtk::style::{AlignItems, Edges, JustifyContent, Overflow, Size, Style, TextStyle};
use mtk::text_property::FontWeight;
use mtk::ui::widgets::{button, column, divider, row, spacer, text};
use mtk::ui::{
    MouseEventContext, OverlayPlacement, View, ViewEventExt, ViewOverlayExt, ViewStyleExt,
};
use mtk::windowing::{Window, WindowAttributes};

// Palette: warm neutrals with a single indigo accent.
const PAGE: Color = rgb!(245, 244, 241);
const SURFACE: Color = clr!(white);
const STAGE: Color = rgb!(250, 250, 249);
const LINE: Color = rgb!(231, 229, 228);
const INK: Color = rgb!(28, 25, 23);
const MUTED: Color = rgb!(120, 113, 108);
const FAINT: Color = rgb!(168, 162, 158);
const HOVER: Color = rgb!(245, 245, 244);
const ACCENT: Color = rgb!(79, 70, 229);
const ACCENT_TINT: Color = rgb!(238, 242, 255);
const DANGER: Color = rgb!(220, 38, 38);
const DANGER_TINT: Color = rgb!(254, 242, 242);
const MONO: &str = "JetBrains Mono, Maple Mono NF, monospace";

#[derive(Clone, Debug)]
struct AppState {
    popover_open: bool,
    context_menu_open: bool,
    context_menu_pos: Option<(f32, f32)>,
    last_action: String,
}

#[derive(Clone, Debug)]
enum AppMsg {
    TogglePopover,
    ClosePopover,
    OpenContextMenu((f32, f32)),
    CloseContextMenu,
    SelectOption(String),
}

fn label(
    content: impl ToString,
    size: f32,
    weight: FontWeight,
    color: Color,
) -> impl View<AppState, Message = AppMsg> {
    text::<_, AppMsg>(content).style(
        Style::new().set_text_style(
            TextStyle::new()
                .font_size(size)
                .font_weight(weight)
                .color(color),
        ),
    )
}

fn mono_tag(content: &'static str) -> impl View<AppState, Message = AppMsg> {
    text::<_, AppMsg>(content).style(
        Style::new()
            .font_family(MONO)
            .font_size(11.0)
            .text_color(ACCENT)
            .bg_color(ACCENT_TINT)
            .corner_radius(5.0)
            .padding(Edges::symmetric(7.0, 3.0)),
    )
}

// ---------------------------------------------------------------------------
// Menus
// ---------------------------------------------------------------------------

/// Panel shared by every menu level.
fn menu_panel(width: u32) -> Style {
    Style::new()
        .width(Size::px(width as f32))
        .padding(Edges::all(5.0))
        .corner_radius(10.0)
        .bg_color(SURFACE)
        .border(1.0, LINE)
        .unclipped(true)
        .box_shadow(
            BoxShadow::new(rgba!(28, 25, 23, 30))
                .blur(24.0)
                .offset(0.0, 10.0),
        )
}

fn menu_row(hover: Color) -> Style {
    Style::new()
        .width(Size::Fill)
        .padding(Edges::symmetric(10.0, 7.0))
        .corner_radius(6.0)
        .align_items(AlignItems::Center)
        .justify_content(JustifyContent::SpaceBetween)
        .on_hover(move |s| s.bg_color(hover))
}

fn menu_label(content: &'static str) -> impl View<AppState, Message = AppMsg> {
    label(content, 11.0, FontWeight::SEMI_BOLD, FAINT).style(Style::new().padding(Edges {
        top: 6.0,
        right: 10.0,
        bottom: 4.0,
        left: 10.0,
    }))
}

fn menu_separator() -> impl View<AppState, Message = AppMsg> {
    column((divider::<AppMsg>().background(LINE),)).style(
        Style::new()
            .width(Size::Fill)
            .padding(Edges::symmetric(4.0, 4.0)),
    )
}

/// An item that reports `action` when clicked, with an optional shortcut hint.
fn menu_item(
    name: &'static str,
    shortcut: &'static str,
    action: &'static str,
) -> impl View<AppState, Message = AppMsg> {
    row((
        label(name, 13.0, FontWeight::NORMAL, INK),
        label(shortcut, 12.0, FontWeight::NORMAL, FAINT),
    ))
    .style(menu_row(HOVER))
    .on_click(move |_, _| Some(AppMsg::SelectOption(action.to_string())))
}

fn danger_item(name: &'static str, action: &'static str) -> impl View<AppState, Message = AppMsg> {
    row((label(name, 13.0, FontWeight::NORMAL, DANGER),))
        .style(menu_row(DANGER_TINT))
        .on_click(move |_, _| Some(AppMsg::SelectOption(action.to_string())))
}

/// A row that opens `menu` beside it on hover.
fn submenu_item<MenuV>(name: &'static str, menu: MenuV) -> impl View<AppState, Message = AppMsg>
where
    MenuV: View<AppState, Message = AppMsg>,
{
    row((
        label(name, 13.0, FontWeight::NORMAL, INK),
        label("›", 14.0, FontWeight::NORMAL, FAINT),
    ))
    .style(menu_row(HOVER))
    .submenu(menu)
    .offset(6.0)
}

fn workspace_menu() -> impl View<AppState, Message = AppMsg> {
    column((
        menu_label("WORKSPACE"),
        menu_item("Profile", "Ctrl+P", "Profile"),
        menu_item("Preferences", "Ctrl+,", "Preferences"),
        menu_item("Keyboard Shortcuts", "Ctrl+/", "Keyboard Shortcuts"),
        menu_separator(),
        menu_item("Export Project…", "", "Export Project"),
        menu_separator(),
        danger_item("Sign Out", "Sign Out"),
    ))
    .style(menu_panel(232))
}

fn file_menu() -> impl View<AppState, Message = AppMsg> {
    let export_as = column((
        menu_item("PNG", "", "Share › Export As › PNG"),
        menu_item("SVG", "", "Share › Export As › SVG"),
        menu_item("PDF", "", "Share › Export As › PDF"),
    ))
    .style(menu_panel(150));

    let share = column((
        menu_item("Copy Link", "Ctrl+L", "Share › Copy Link"),
        menu_item("Email…", "", "Share › Email"),
        menu_separator(),
        submenu_item("Export As", export_as),
    ))
    .style(menu_panel(190));

    column((
        menu_item("New File", "Ctrl+N", "New File"),
        menu_item("Duplicate", "Ctrl+D", "Duplicate"),
        menu_separator(),
        submenu_item("Share", share),
        menu_item("Inspect", "Ctrl+I", "Inspect"),
        menu_separator(),
        danger_item("Delete", "Delete"),
    ))
    .style(menu_panel(210))
}

// ---------------------------------------------------------------------------
// Layout
// ---------------------------------------------------------------------------

/// A demo card: what it shows on the left, a stage to try it on the right.
fn card<StageV>(
    tag: &'static str,
    title: &'static str,
    body: &'static str,
    stage: StageV,
) -> impl View<AppState, Message = AppMsg>
where
    StageV: View<AppState, Message = AppMsg>,
{
    row((
        column((
            mono_tag(tag),
            label(title, 16.0, FontWeight::SEMI_BOLD, INK),
            text::<_, AppMsg>(body).style(
                Style::new()
                    .width(Size::Fill)
                    .font_size(13.0)
                    .text_color(MUTED)
                    .text_wrap(true),
            ),
        ))
        .style(Style::new().width(Size::px(260.0)).gap(10.0)),
        stage,
    ))
    .style(
        Style::new()
            .width(Size::Fill)
            .padding(Edges::all(24.0))
            .gap(28.0)
            .corner_radius(14.0)
            .bg_color(SURFACE)
            .border(1.0, LINE)
            .box_shadow(
                BoxShadow::new(rgba!(28, 25, 23, 8))
                    .blur(6.0)
                    .offset(0.0, 2.0),
            ),
    )
}

fn stage_style() -> Style {
    Style::new()
        .width(Size::Fill)
        .height(Size::px(168.0))
        .corner_radius(10.0)
        .bg_color(STAGE)
        .border(1.0, LINE)
}

fn status_chip(action: String) -> impl View<AppState, Message = AppMsg> {
    row((
        column((spacer::<AppMsg>(),)).style(
            Style::new()
                .width(Size::px(7.0))
                .height(Size::px(7.0))
                .corner_radius(4.0)
                .bg_color(ACCENT),
        ),
        label(action, 12.0, FontWeight::MEDIUM, INK),
    ))
    .style(
        Style::new()
            .padding(Edges::symmetric(12.0, 7.0))
            .gap(8.0)
            .align_items(AlignItems::Center)
            .corner_radius(999.0)
            .bg_color(SURFACE)
            .border(1.0, LINE),
    )
}

fn main() {
    let initial_state = AppState {
        popover_open: false,
        context_menu_open: false,
        context_menu_pos: None,
        last_action: "Ready".to_string(),
    };

    let window = Window::with(
        initial_state,
        |state: &mut AppState, msg: AppMsg| match msg {
            AppMsg::TogglePopover => {
                state.popover_open = !state.popover_open;
                state.last_action = if state.popover_open {
                    "Opened flyout".to_string()
                } else {
                    "Closed flyout".to_string()
                };
            }
            AppMsg::ClosePopover => {
                if state.popover_open {
                    state.popover_open = false;
                    state.last_action = "Dismissed flyout".to_string();
                }
            }
            AppMsg::OpenContextMenu(pos) => {
                state.context_menu_open = true;
                state.context_menu_pos = Some(pos);
                state.last_action = format!("Context menu at {:.0}, {:.0}", pos.0, pos.1);
            }
            AppMsg::CloseContextMenu => {
                if state.context_menu_open {
                    state.context_menu_open = false;
                    state.last_action = "Dismissed context menu".to_string();
                }
            }
            AppMsg::SelectOption(opt) => {
                state.last_action = opt;
                state.popover_open = false;
                state.context_menu_open = false;
            }
        },
        |state: &AppState| {
            let header = row((
                column((
                    label("Overlays", 22.0, FontWeight::BOLD, INK),
                    label(
                        "Anchored flyouts, context menus and nested sub-menus",
                        13.0,
                        FontWeight::NORMAL,
                        MUTED,
                    ),
                ))
                .style(Style::new().gap(4.0)),
                spacer(),
                status_chip(state.last_action.clone()),
            ))
            .style(
                Style::new()
                    .width(Size::Fill)
                    .align_items(AlignItems::Center),
            );

            // The stage clips its content; the flyout still renders whole.
            let flyout_stage = column((
                text::<_, AppMsg>("overflow: hidden").style(
                    Style::new()
                        .font_family(MONO)
                        .font_size(11.0)
                        .text_color(FAINT),
                ),
                button(if state.popover_open {
                    "Options  ▴"
                } else {
                    "Options  ▾"
                })
                .style(
                    Style::new()
                        .padding(Edges::symmetric(14.0, 8.0))
                        .corner_radius(8.0)
                        .bg_color(SURFACE)
                        .border(1.0, LINE)
                        .on_hover(|s| s.bg_color(HOVER))
                        .set_text_style(
                            TextStyle::new()
                                .font_size(13.0)
                                .font_weight(FontWeight::MEDIUM)
                                .color(INK),
                        ),
                )
                .on_click(AppMsg::TogglePopover)
                .overlay(workspace_menu())
                .is_open(state.popover_open)
                .placement(OverlayPlacement::BottomStart)
                .offset(6.0)
                .on_dismiss(|| AppMsg::ClosePopover),
            ))
            .style(
                stage_style()
                    .overflow(Overflow::Hidden)
                    .padding(Edges::all(16.0))
                    .gap(14.0),
            );

            let context_stage = column((
                label("Right-click anywhere here", 13.0, FontWeight::MEDIUM, MUTED),
                label(
                    "Hover Share to open its sub-menu",
                    12.0,
                    FontWeight::NORMAL,
                    FAINT,
                ),
            ))
            .style(
                stage_style()
                    .gap(4.0)
                    .align_items(AlignItems::Center)
                    .justify_content(JustifyContent::Center),
            )
            .on_right_click(|_state, mouse: MouseEventContext| {
                Some(AppMsg::OpenContextMenu(mouse.pos()))
            })
            .context_menu(state.context_menu_open, state.context_menu_pos, file_menu())
            .on_dismiss(|| AppMsg::CloseContextMenu);

            column((
                header,
                card(
                    ".overlay()",
                    "Anchored flyout",
                    "The stage clips its children, yet the menu opens in full: \
                     flyouts escape ancestor clipping and flip near window edges.",
                    flyout_stage,
                ),
                card(
                    ".context_menu()  .submenu()",
                    "Context menu",
                    "Opens at the cursor. Rows with a chevron open a nested menu \
                     on hover, and the whole tree closes together.",
                    context_stage,
                ),
            ))
            .style(
                Style::new()
                    .width(Size::percent(1.0))
                    .height(Size::percent(1.0))
                    .bg_color(PAGE)
                    .padding(Edges::all(32.0))
                    .gap(20.0),
            )
        },
    );

    let attrs = WindowAttributes::new()
        .with_title("Overlays")
        .with_size((960, 640).into());

    window.present_with(attrs);
}
