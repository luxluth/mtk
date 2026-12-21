//! MTK widget gallery: a sidebar of categories, one page per category.
//!
//! Every colour comes from one [`Theme`], so the dark-mode switch in the
//! header restyles the whole gallery.

use mtk::animation::Curve;
use mtk::image::{ImageData, ObjectFit, SvgData};
use mtk::style::{
    AlignItems, BackgroundClip, Edges, GridPlacement, GridTrack, GridTrackMax, JustifyContent,
    Length, LengthEdges, Overflow, PositionStrategy, Size, Style, TextStyle,
};
use mtk::text::TextSpan;
use mtk::text_property::{Alignment, FontWeight};
use mtk::ui::adapter::adapt;
use mtk::ui::transition::PageTransition;
use mtk::ui::widgets::{
    PixelBuffer, ScrollAxis, async_image, badge, button, checkbox, chip, column, dropdown, image,
    input_text, pixel_canvas, progress_bar, radio_group, rich_text, router, row, scroll_view,
    slider, spacer, svg, switch, text, text_area, virtual_list_count,
};
use mtk::ui::{BoxedView, BoxedViewExt, View, ViewLayerExt, ViewStyleExt};
use mtk::windowing::{Window, WindowAttributes, WindowDimension};
use mtk::{
    BoxShadow, Color, Lens, LinearGradient, OsDraggableExt, TooltipAnimation, TooltipPlacement,
    clr, csd_frame, rgb, rgba,
};

// ==========================================
// Theme
// ==========================================

/// Every colour the gallery uses, in a light and a dark variant.
#[derive(Clone, Copy, Debug)]
struct Theme {
    dark: bool,
    app_bg: Color,
    sidebar_bg: Color,
    surface: Color,
    surface_alt: Color,
    border: Color,
    text: Color,
    muted: Color,
    accent: Color,
    accent_soft: Color,
    input_bg: Color,
    input_border: Color,
}

impl Theme {
    fn light() -> Self {
        Self {
            dark: false,
            app_bg: rgb!(250, 250, 250),
            sidebar_bg: rgb!(244, 244, 245),
            surface: clr!(white),
            surface_alt: rgb!(244, 244, 245),
            border: rgb!(228, 228, 231),
            text: rgb!(24, 24, 27),
            muted: rgb!(113, 113, 122),
            accent: rgb!(79, 70, 229),
            accent_soft: rgb!(238, 242, 255),
            input_bg: clr!(white),
            input_border: rgb!(212, 212, 216),
        }
    }

    fn dark() -> Self {
        Self {
            dark: true,
            app_bg: rgb!(9, 9, 11),
            sidebar_bg: rgb!(17, 17, 19),
            surface: rgb!(24, 24, 27),
            surface_alt: rgb!(39, 39, 42),
            border: rgb!(39, 39, 42),
            text: rgb!(250, 250, 250),
            muted: rgb!(161, 161, 170),
            accent: rgb!(129, 140, 248),
            accent_soft: rgba!(99, 102, 241, 46),
            input_bg: rgb!(9, 9, 11),
            input_border: rgb!(63, 63, 70),
        }
    }

    fn of(state: &GalleryState) -> Self {
        if state.dark_mode {
            Self::dark()
        } else {
            Self::light()
        }
    }
}

// ==========================================
// Pages
// ==========================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Buttons,
    Selection,
    Inputs,
    Feedback,
    Overlays,
    Typography,
    Media,
    Lists,
    Layout,
}

impl Page {
    /// Sidebar groups, in order.
    const GROUPS: [(&'static str, &'static [Page]); 3] = [
        ("Controls", &[Page::Buttons, Page::Selection, Page::Inputs]),
        ("Feedback", &[Page::Feedback, Page::Overlays]),
        (
            "Content",
            &[Page::Typography, Page::Media, Page::Lists, Page::Layout],
        ),
    ];

    fn title(self) -> &'static str {
        match self {
            Page::Buttons => "Buttons",
            Page::Selection => "Selection",
            Page::Inputs => "Text input",
            Page::Feedback => "Progress & status",
            Page::Overlays => "Overlays",
            Page::Typography => "Typography",
            Page::Media => "Media",
            Page::Lists => "Lists & scrolling",
            Page::Layout => "Layout",
        }
    }

    fn blurb(self) -> &'static str {
        match self {
            Page::Buttons => "Button variants, gradients and anchored tooltips.",
            Page::Selection => "Checkboxes, switches and radio groups.",
            Page::Inputs => "Single-line inputs and multi-line text areas with undo and redo.",
            Page::Feedback => "Sliders, progress bars, badges and removable chips.",
            Page::Overlays => "Sheets, modal dialogs, dropdowns and tooltip placements.",
            Page::Typography => "Type scale, rich text spans and gradient-clipped text.",
            Page::Media => "Raster images, SVG, async loading and a software pixel canvas.",
            Page::Lists => "A virtualised list of 10,000 rows and horizontal scrolling.",
            Page::Layout => "Flexbox and grid through taffy: tracks, spans, margins, percentages.",
        }
    }

    fn index(self) -> usize {
        Page::GROUPS
            .iter()
            .flat_map(|(_, pages)| pages.iter())
            .position(|p| *p == self)
            .unwrap_or(0)
    }
}

// ==========================================
// State
// ==========================================

#[derive(Clone, Debug, Lens)]
pub struct GalleryState {
    pub page: Page,
    pub dark_mode: bool,
    pub status: String,
    pub counter: i32,
    pub notifications: bool,
    pub analytics: bool,
    pub auto_save: bool,
    pub volume: f32,
    pub brightness: f32,
    pub username: String,
    pub bio: String,
    pub framework: usize,
    pub frequency: usize,
    pub modal_open: bool,
    pub player_open: bool,
    pub tags: Vec<String>,
    pub photo: ImageData,
    pub tiger: SvgData,
    pub icon: SvgData,
}

#[derive(Clone, Debug)]
pub enum GalleryMsg {
    Go(Page),
    SetDarkMode(bool),
    Increment,
    Decrement,
    Reset,
    SetNotifications(bool),
    SetAnalytics(bool),
    SetAutoSave(bool),
    SetVolume(f32),
    SetBrightness(f32),
    SetUsername(String),
    SetBio(String),
    SelectFramework(usize),
    SelectFrequency(usize),
    OpenModal(bool),
    OpenPlayer(bool),
    DeleteTag(String),
    ResetTags,
}

fn default_tags() -> Vec<String> {
    [
        "Rust",
        "wgpu",
        "taffy",
        "Parley",
        "Flex wrap",
        "Layer surfaces",
        "Cross-platform",
        "Sparse sets",
    ]
    .into_iter()
    .map(String::from)
    .collect()
}

fn on_off(v: bool) -> &'static str {
    if v { "on" } else { "off" }
}

fn update(state: &mut GalleryState, msg: GalleryMsg) {
    match msg {
        GalleryMsg::Go(page) => state.page = page,
        GalleryMsg::SetDarkMode(v) => {
            state.dark_mode = v;
            state.status = format!("Dark mode {}", on_off(v));
        }
        GalleryMsg::Increment => {
            state.counter += 1;
            state.status = format!("Counter: {}", state.counter);
        }
        GalleryMsg::Decrement => {
            state.counter -= 1;
            state.status = format!("Counter: {}", state.counter);
        }
        GalleryMsg::Reset => {
            state.counter = 0;
            state.status = "Counter reset".into();
        }
        GalleryMsg::SetNotifications(v) => {
            state.notifications = v;
            state.status = format!("Notifications {}", on_off(v));
        }
        GalleryMsg::SetAnalytics(v) => {
            state.analytics = v;
            state.status = format!("Analytics {}", on_off(v));
        }
        GalleryMsg::SetAutoSave(v) => {
            state.auto_save = v;
            state.status = format!("Auto-save {}", on_off(v));
        }
        GalleryMsg::SetVolume(v) => state.volume = v,
        GalleryMsg::SetBrightness(v) => state.brightness = v,
        GalleryMsg::SetUsername(v) => state.username = v,
        GalleryMsg::SetBio(v) => state.bio = v,
        GalleryMsg::SelectFramework(i) => {
            state.framework = i;
            state.status = format!("Preset {} selected", i + 1);
        }
        GalleryMsg::SelectFrequency(i) => {
            state.frequency = i;
            state.status = format!("Profile {} selected", i + 1);
        }
        GalleryMsg::OpenModal(open) => state.modal_open = open,
        GalleryMsg::OpenPlayer(open) => state.player_open = open,
        GalleryMsg::DeleteTag(tag) => {
            state.tags.retain(|t| t != &tag);
            state.status = format!("Removed '{tag}'");
        }
        GalleryMsg::ResetTags => {
            state.tags = default_tags();
            state.status = "Tags restored".into();
        }
    }
}

// ==========================================
// Building blocks
// ==========================================

fn label(
    s: &str,
    size: f32,
    weight: FontWeight,
    color: Color,
) -> impl View<GalleryState, Message = GalleryMsg> + use<> {
    text(s).style(Style::new().set_text_style(TextStyle {
        font_size: mtk::style::Length::Px(size),
        font_weight: weight,
        color,
        ..Default::default()
    }))
}

/// Wrapping body text that takes the full width of its container.
fn paragraph(s: &str, color: Color) -> impl View<GalleryState, Message = GalleryMsg> + use<> {
    text(s).style(Style::new().width(Size::Fill).set_text_style(TextStyle {
        font_size: mtk::style::Length::Px(13.0),
        color,
        wrap: true,
        ..Default::default()
    }))
}

/// Small uppercase-style caption above a group of controls.
fn caption(t: Theme, s: &str) -> impl View<GalleryState, Message = GalleryMsg> + use<> {
    label(s, 12.0, FontWeight::SEMI_BOLD, t.muted)
}

fn card_style(t: Theme) -> Style {
    Style::new()
        .width(Size::percent(1.0))
        .padding(Edges::all(20.0))
        .gap(16.0)
        .corner_radius(12.0)
        .bg_color(t.surface)
        .border(1.0, t.border)
        .box_shadow(
            BoxShadow::new(rgba!(0, 0, 0, if t.dark { 60 } else { 8 }))
                .blur(8.0)
                .offset(0.0, 2.0),
        )
}

/// A titled block of a page: heading, one-line description, then a card
/// holding the demo.
fn section<V>(
    t: Theme,
    title: &str,
    desc: &str,
    body: V,
) -> impl View<GalleryState, Message = GalleryMsg> + use<V>
where
    V: View<GalleryState, Message = GalleryMsg>,
{
    column((
        column((
            label(title, 15.0, FontWeight::SEMI_BOLD, t.text),
            paragraph(desc, t.muted),
        ))
        .style(Style::new().gap(2.0).width(Size::percent(1.0))),
        column((body,)).style(card_style(t)),
    ))
    .style(Style::new().gap(10.0).width(Size::percent(1.0)))
}

/// A wrapping row of controls.
fn cluster<V>(gap: f32, items: V) -> impl View<GalleryState, Message = GalleryMsg> + use<V>
where
    V: mtk::ui::ViewSequence<GalleryState, Message = GalleryMsg>,
{
    row(items).style(
        Style::new()
            .width(Size::percent(1.0))
            .gap(gap)
            .wrap()
            .align_items(AlignItems::Center),
    )
}

/// A page: its sections stacked in a scrolling column. Pages are absolutely
/// positioned so the outgoing and incoming page overlap during transitions,
/// and opaque so they do not show through each other.
fn page<V>(t: Theme, sections: V) -> BoxedView<GalleryState, GalleryMsg>
where
    V: mtk::ui::ViewSequence<GalleryState, Message = GalleryMsg> + 'static,
    V::Elements: 'static,
{
    scroll_view(
        column(sections).style(
            Style::new()
                .width(Size::percent(1.0))
                .padding(Edges {
                    top: 8.0,
                    bottom: 40.0,
                    left: 32.0,
                    right: 32.0,
                })
                .gap(28.0),
        ),
    )
    .style(
        Style::new()
            .position(PositionStrategy::Absolute {
                top: Length::Px(0.0),
                left: Length::Px(0.0),
                bottom: Length::Px(0.0),
                right: Length::Px(0.0),
            })
            .width(Size::percent(1.0))
            .height(Size::percent(1.0))
            .bg_color(t.app_bg),
    )
    .boxed()
}

fn input_style(t: Theme, height: u32) -> Style {
    Style::new()
        .width(Size::percent(1.0))
        .height(Size::px(height as f32))
        .padding(Edges::symmetric(12.0, 8.0))
        .bg_color(t.input_bg)
        .border(1.0, t.input_border)
        .corner_radius(8.0)
        .set_text_style(TextStyle {
            font_size: mtk::style::Length::Px(14.0),
            color: t.text,
            caret_color: Some(t.accent),
            ..Default::default()
        })
        .on_focus(|s| s.border(1.0, t.accent))
}

// ==========================================
// Shell: sidebar, header, page router
// ==========================================

fn nav_item(
    t: Theme,
    p: Page,
    active: bool,
) -> impl View<GalleryState, Message = GalleryMsg> + use<> {
    let base = Style::new()
        .width(Size::percent(1.0))
        .padding(Edges::symmetric(12.0, 8.0))
        .corner_radius(8.0)
        .border(0.0, rgba!(0, 0, 0, 0))
        .transition_all(120.0, Curve::ease_out());
    let style = if active {
        base.bg_color(t.accent_soft).set_text_style(TextStyle {
            font_size: mtk::style::Length::Px(14.0),
            font_weight: FontWeight::SEMI_BOLD,
            color: t.accent,
            alignment: Alignment::Left,
            ..Default::default()
        })
    } else {
        base.bg_color(rgba!(0, 0, 0, 0))
            .set_text_style(TextStyle {
                font_size: mtk::style::Length::Px(14.0),
                font_weight: FontWeight::MEDIUM,
                color: t.muted,
                alignment: Alignment::Left,
                ..Default::default()
            })
            .on_hover(|s| s.bg_color(t.surface_alt).text_color(t.text))
    };
    button(p.title()).on_click(GalleryMsg::Go(p)).style(style)
}

fn sidebar(t: Theme, current: Page) -> impl View<GalleryState, Message = GalleryMsg> + use<> {
    let groups: Vec<_> = Page::GROUPS
        .iter()
        .map(|(name, pages)| {
            let items: Vec<_> = pages
                .iter()
                .map(|p| nav_item(t, *p, *p == current))
                .collect();
            column((
                label(name, 11.0, FontWeight::BOLD, t.muted).style(Style::new().padding(Edges {
                    top: 0.0,
                    bottom: 4.0,
                    left: 12.0,
                    right: 0.0,
                })),
                column(items).style(Style::new().width(Size::percent(1.0)).gap(2.0)),
            ))
            .style(Style::new().width(Size::percent(1.0)).gap(2.0))
        })
        .collect();

    column((
        row((
            column((spacer(),)).style(
                Style::new()
                    .width(Size::px(28.0))
                    .height(Size::px(28.0))
                    .corner_radius(8.0)
                    .bg_gradient(LinearGradient::new(
                        135.0,
                        vec![
                            mtk::colors::ColorStop {
                                position: 0.0,
                                color: rgb!(99, 102, 241),
                            },
                            mtk::colors::ColorStop {
                                position: 1.0,
                                color: rgb!(236, 72, 153),
                            },
                        ],
                    )),
            ),
            column((
                label("MTK", 15.0, FontWeight::BOLD, t.text),
                label("Widget gallery", 12.0, FontWeight::NORMAL, t.muted),
            )),
        ))
        .style(
            Style::new()
                .gap(10.0)
                .align_items(AlignItems::Center)
                .padding(Edges {
                    top: 4.0,
                    bottom: 12.0,
                    left: 8.0,
                    right: 0.0,
                }),
        ),
        column(groups).style(Style::new().width(Size::percent(1.0)).gap(20.0)),
        spacer(),
        paragraph(
            "Layout by taffy · rendering by wgpu · text by Parley",
            t.muted,
        )
        .style(Style::new().padding(Edges::symmetric(8.0, 0.0))),
    ))
    .style(
        Style::new()
            .width(Size::px(236.0))
            .height(Size::Fill)
            .flex_shrink(0.0)
            .padding(Edges::all(16.0))
            .gap(16.0)
            .bg_color(t.sidebar_bg)
            .border_right(1.0, t.border),
    )
}

fn header(t: Theme, state: &GalleryState) -> impl View<GalleryState, Message = GalleryMsg> + use<> {
    let p = state.page;
    row((
        column((
            label(p.title(), 26.0, FontWeight::BOLD, t.text),
            paragraph(p.blurb(), t.muted),
        ))
        .style(Style::new().gap(4.0).flex_grow(1.0).flex_shrink(1.0)),
        badge(&state.status).info(),
        switch(state.dark_mode)
            .label("Dark")
            .label_color(t.muted)
            .on_toggle(GalleryMsg::SetDarkMode),
    ))
    .style(
        Style::new()
            .width(Size::percent(1.0))
            .gap(16.0)
            .align_items(AlignItems::Center)
            .padding(Edges {
                top: 28.0,
                bottom: 20.0,
                left: 32.0,
                right: 32.0,
            }),
    )
}

fn current_page(t: Theme, state: &GalleryState) -> BoxedView<GalleryState, GalleryMsg> {
    match state.page {
        Page::Buttons => buttons_page(t, state),
        Page::Selection => selection_page(t, state),
        Page::Inputs => inputs_page(t, state),
        Page::Feedback => feedback_page(t, state),
        Page::Overlays => overlays_page(t, state),
        Page::Typography => typography_page(t),
        Page::Media => media_page(t, state),
        Page::Lists => lists_page(t),
        Page::Layout => layout_page(t),
    }
}

fn app(state: &GalleryState) -> impl View<GalleryState, Message = GalleryMsg> + use<> {
    let t = Theme::of(state);

    let main = column((
        header(t, state),
        column((router(state.page, current_page(t, state)).transition_spec(
            |from: &Page, to: &Page| {
                if to.index() > from.index() {
                    PageTransition::push().duration_ms(220.0)
                } else {
                    PageTransition::pop().duration_ms(220.0)
                }
            },
        ),))
        .style(
            Style::new()
                .width(Size::percent(1.0))
                .height(Size::Fill)
                // Keep sliding pages off the sidebar and header.
                .overflow(Overflow::Hidden),
        ),
    ))
    .style(Style::new().width(Size::Fill).height(Size::Fill));

    csd_frame(
        row((sidebar(t, state.page).os_draggable(), main))
            .style(
                Style::new()
                    .width(Size::percent(1.0))
                    .height(Size::percent(1.0))
                    .bg_color(t.app_bg)
                    .transition_all(200.0, Curve::ease_out()),
            )
            .sheet(state.player_open, player_sheet(t))
            .on_dismiss(|| GalleryMsg::OpenPlayer(false))
            .modal(state.modal_open, modal_dialog(t))
            .on_close(|| GalleryMsg::OpenModal(false)),
    )
    .resizable(true)
}

// ==========================================
// Pages
// ==========================================

fn buttons_page(t: Theme, state: &GalleryState) -> BoxedView<GalleryState, GalleryMsg> {
    page(
        t,
        (
            section(
                t,
                "Variants",
                "Primary, secondary, danger, custom background and disabled. Hover each for its tooltip.",
                column((
                    cluster(
                        10.0,
                        (
                            button("Increment")
                                .on_click(GalleryMsg::Increment)
                                .tooltip("Adds one to the counter"),
                            button("Decrement")
                                .secondary()
                                .on_click(GalleryMsg::Decrement)
                                .tooltip("Subtracts one"),
                            button("Reset")
                                .danger()
                                .on_click(GalleryMsg::Reset)
                                .tooltip("Back to zero")
                                .placement(TooltipPlacement::Bottom)
                                .animation(TooltipAnimation::FadeAndScale)
                                .delay_ms(400),
                            button("Gradient")
                                .background(LinearGradient::horizontal(
                                    rgb!(99, 102, 241),
                                    rgb!(236, 72, 153),
                                ))
                                .tooltip("LinearGradient background")
                                .placement(TooltipPlacement::Bottom),
                            button("Disabled").disabled(true).tooltip("Not clickable"),
                        ),
                    ),
                    row((
                        label("Counter", 13.0, FontWeight::MEDIUM, t.muted),
                        label(&state.counter.to_string(), 28.0, FontWeight::BOLD, t.accent),
                    ))
                    .style(Style::new().gap(12.0).align_items(AlignItems::Center)),
                ))
                .style(Style::new().gap(18.0).width(Size::percent(1.0))),
            ),
            section(
                t,
                "Custom styles",
                "Any button takes a full Style: hover and pressed states animate with transitions.",
                cluster(
                    10.0,
                    (
                        button("Outline").style(
                            Style::new()
                                .padding(Edges::symmetric(16.0, 9.0))
                                .corner_radius(8.0)
                                .bg_color(rgba!(0, 0, 0, 0))
                                .border(1.0, t.accent)
                                .text_color(t.accent)
                                .transition_all(150.0, Curve::ease_out())
                                .on_hover(|s| s.bg_color(t.accent_soft)),
                        ),
                        button("Pill").style(
                            Style::new()
                                .padding(Edges::symmetric(20.0, 9.0))
                                .corner_radius(999.0)
                                .bg_color(t.text)
                                .text_color(t.surface)
                                .transition_all(150.0, Curve::ease_out())
                                .on_active(|s| s.scale(0.96)),
                        ),
                        button("Ghost").style(
                            Style::new()
                                .padding(Edges::symmetric(16.0, 9.0))
                                .corner_radius(8.0)
                                .bg_color(rgba!(0, 0, 0, 0))
                                .text_color(t.muted)
                                .transition_all(150.0, Curve::ease_out())
                                .on_hover(|s| s.bg_color(t.surface_alt).text_color(t.text)),
                        ),
                    ),
                ),
            ),
        ),
    )
}

fn selection_page(t: Theme, state: &GalleryState) -> BoxedView<GalleryState, GalleryMsg> {
    let profiles = vec![
        "High performance (120 fps)".to_string(),
        "Balanced (60 fps)".to_string(),
        "Power saver (30 fps)".to_string(),
    ];
    page(
        t,
        (
            section(
                t,
                "Checkboxes",
                "Independent on/off choices, with a disabled example.",
                cluster(
                    24.0,
                    (
                        checkbox(state.notifications)
                            .label("Push notifications")
                            .label_color(t.text)
                            .on_toggle(GalleryMsg::SetNotifications),
                        checkbox(state.analytics)
                            .label("Usage analytics")
                            .label_color(t.text)
                            .on_toggle(GalleryMsg::SetAnalytics),
                        checkbox(true)
                            .label("Required (disabled)")
                            .label_color(t.muted)
                            .disabled(true),
                    ),
                ),
            ),
            section(
                t,
                "Switches",
                "Animated toggles for settings that apply immediately.",
                cluster(
                    28.0,
                    (
                        switch(state.auto_save)
                            .label("Auto-save")
                            .label_color(t.text)
                            .on_toggle(GalleryMsg::SetAutoSave),
                        switch(state.dark_mode)
                            .label("Dark theme")
                            .label_color(t.text)
                            .on_toggle(GalleryMsg::SetDarkMode),
                        switch(false)
                            .label("Locked (disabled)")
                            .label_color(t.muted)
                            .disabled(true),
                    ),
                ),
            ),
            section(
                t,
                "Radio group",
                "One choice out of several.",
                radio_group(state.frequency, profiles, GalleryMsg::SelectFrequency)
                    .label_color(t.text)
                    .active_color(t.accent),
            ),
        ),
    )
}

fn inputs_page(t: Theme, state: &GalleryState) -> BoxedView<GalleryState, GalleryMsg> {
    let preview = if state.username.is_empty() {
        "Type a handle above.".to_string()
    } else {
        format!("Signed in as @{}", state.username)
    };
    page(
        t,
        (
            section(
                t,
                "Text field",
                "Single line, with placeholder, selection, clipboard and IME support.",
                column((
                    caption(t, "Handle"),
                    adapt(
                        input_text()
                            .placeholder("Enter a username…")
                            .style(input_style(t, 40)),
                        GalleryState::username,
                        GalleryMsg::SetUsername,
                    ),
                    paragraph(&preview, t.muted),
                ))
                .style(Style::new().gap(8.0).width(Size::percent(1.0))),
            ),
            section(
                t,
                "Text area",
                "Multi-line editing with undo (Ctrl+Z) and redo (Ctrl+Shift+Z).",
                column((
                    caption(t, "Bio"),
                    adapt(
                        text_area().style(input_style(t, 120)),
                        GalleryState::bio,
                        GalleryMsg::SetBio,
                    ),
                    label(
                        &format!("{} characters", state.bio.chars().count()),
                        12.0,
                        FontWeight::NORMAL,
                        t.muted,
                    ),
                ))
                .style(Style::new().gap(8.0).width(Size::percent(1.0))),
            ),
        ),
    )
}

fn feedback_page(t: Theme, state: &GalleryState) -> BoxedView<GalleryState, GalleryMsg> {
    let value_row = |name: &str, value: String| {
        row((
            label(name, 13.0, FontWeight::MEDIUM, t.text),
            spacer(),
            label(&value, 13.0, FontWeight::SEMI_BOLD, t.muted),
        ))
        .style(Style::new().width(Size::percent(1.0)))
    };
    let tags: Vec<_> = state
        .tags
        .iter()
        .map(|tag| {
            let name = tag.clone();
            chip(tag)
                .background(t.surface_alt)
                .text_color(t.text)
                .on_delete(move || GalleryMsg::DeleteTag(name.clone()))
        })
        .collect();

    page(
        t,
        (
            section(
                t,
                "Sliders & progress",
                "A slider drives the progress bar below it; the last bar is indeterminate.",
                column((
                    value_row("Volume", format!("{:.0}%", state.volume)),
                    slider(state.volume, 0.0, 100.0).on_change(GalleryMsg::SetVolume),
                    progress_bar(state.volume / 100.0).fill_color(t.accent),
                    value_row("Brightness", format!("{:.0}%", state.brightness)),
                    slider(state.brightness, 0.0, 100.0).on_change(GalleryMsg::SetBrightness),
                    progress_bar(state.brightness / 100.0).fill_color(rgb!(245, 158, 11)),
                    value_row("Background sync", "running".into()),
                    progress_bar(0.0)
                        .indeterminate(true)
                        .fill_color(rgb!(168, 85, 247)),
                ))
                .style(Style::new().gap(10.0).width(Size::percent(1.0))),
            ),
            section(
                t,
                "Badges",
                "Status pills in four tones.",
                cluster(
                    8.0,
                    (
                        badge("Healthy").success(),
                        badge("Syncing").info(),
                        badge("Degraded").warning(),
                        badge("Offline").error(),
                    ),
                ),
            ),
            section(
                t,
                "Chips",
                "Removable tags in a wrapping row. Click × to remove one.",
                column((
                    row(tags).style(
                        Style::new()
                            .width(Size::percent(1.0))
                            .gap(8.0)
                            .wrap()
                            .align_items(AlignItems::Center),
                    ),
                    button("Restore tags")
                        .secondary()
                        .on_click(GalleryMsg::ResetTags),
                ))
                .style(Style::new().gap(14.0).width(Size::percent(1.0))),
            ),
        ),
    )
}

fn overlays_page(t: Theme, state: &GalleryState) -> BoxedView<GalleryState, GalleryMsg> {
    let presets = vec![
        "MTK (native engine)".to_string(),
        "wgpu (GPU backend)".to_string(),
        "taffy (layout)".to_string(),
        "Parley (text)".to_string(),
    ];
    page(
        t,
        (
            section(
                t,
                "Layers",
                "A full-height sheet and a centred modal, each on its own layer with a scrim.",
                cluster(
                    10.0,
                    (
                        button("Open sheet").on_click(GalleryMsg::OpenPlayer(true)),
                        button("Open modal")
                            .secondary()
                            .on_click(GalleryMsg::OpenModal(true)),
                    ),
                ),
            ),
            section(
                t,
                "Dropdown",
                "A select menu drawn in an overlay above the page.",
                dropdown(Some(state.framework), presets)
                    .background(t.input_bg)
                    .text_color(t.text)
                    .border_color(t.input_border)
                    .on_select(GalleryMsg::SelectFramework),
            ),
            section(
                t,
                "Tooltip placement",
                "Tooltips anchor to any side of their target.",
                cluster(
                    10.0,
                    (
                        button("Top")
                            .secondary()
                            .tooltip("Above")
                            .placement(TooltipPlacement::Top),
                        button("Bottom")
                            .secondary()
                            .tooltip("Below")
                            .placement(TooltipPlacement::Bottom),
                        button("Left")
                            .secondary()
                            .tooltip("To the left")
                            .placement(TooltipPlacement::Left),
                        button("Right")
                            .secondary()
                            .tooltip("To the right")
                            .placement(TooltipPlacement::Right),
                    ),
                ),
            ),
        ),
    )
}

fn typography_page(t: Theme) -> BoxedView<GalleryState, GalleryMsg> {
    let scale = column((
        label("Display 32", 32.0, FontWeight::BOLD, t.text),
        label("Title 24", 24.0, FontWeight::SEMI_BOLD, t.text),
        label("Heading 18", 18.0, FontWeight::SEMI_BOLD, t.text),
        label(
            "Body 14 — the quick brown fox jumps over the lazy dog.",
            14.0,
            FontWeight::NORMAL,
            t.text,
        ),
        label("Caption 12", 12.0, FontWeight::MEDIUM, t.muted),
    ))
    .style(Style::new().gap(10.0));

    let code = "fn area(radius: f64) -> f64 {\n    let pi = 3.14159;\n    pi * radius * radius\n}";
    let (kw, func, ty, num) = if t.dark {
        (
            rgb!(129, 140, 248),
            rgb!(250, 204, 21),
            rgb!(45, 212, 191),
            rgb!(251, 146, 60),
        )
    } else {
        (
            rgb!(79, 70, 229),
            rgb!(161, 98, 7),
            rgb!(13, 148, 136),
            rgb!(194, 65, 12),
        )
    };
    let spans: Vec<TextSpan<()>> = vec![
        TextSpan::new(0..2).color(kw).bold(),
        TextSpan::new(3..7).color(func).hover_underline(),
        TextSpan::new(16..19).color(ty),
        TextSpan::new(24..27).color(ty),
        TextSpan::new(34..37).color(kw).bold(),
        TextSpan::new(43..50).color(num),
    ];
    let code_block = column((rich_text(code).spans(spans).text_style(TextStyle {
        font_size: mtk::style::Length::Px(13.0),
        font_family: "monospace".into(),
        color: t.text,
        ..Default::default()
    }),))
    .style(
        Style::new()
            .width(Size::percent(1.0))
            .padding(Edges::all(16.0))
            .corner_radius(8.0)
            .bg_color(t.surface_alt),
    );

    page(
        t,
        (
            section(
                t,
                "Type scale",
                "Sizes and weights used through the gallery.",
                scale,
            ),
            section(
                t,
                "Rich text",
                "Coloured, bold and hoverable spans over one text run.",
                code_block,
            ),
            section(
                t,
                "Gradient text",
                "A background gradient clipped to the glyphs.",
                text("Native, fast, and pretty").style(
                    Style::new()
                        .bg_gradient(LinearGradient::horizontal(
                            rgb!(99, 102, 241),
                            rgb!(236, 72, 153),
                        ))
                        .bg_clip(BackgroundClip::Text)
                        .set_text_style(TextStyle {
                            font_size: mtk::style::Length::Px(30.0),
                            font_weight: FontWeight::EXTRA_BOLD,
                            ..Default::default()
                        }),
                ),
            ),
        ),
    )
}

fn media_page(t: Theme, state: &GalleryState) -> BoxedView<GalleryState, GalleryMsg> {
    let tile = |title: &str, body: BoxedView<GalleryState, GalleryMsg>| {
        column((
            column((body,)).style(
                Style::new()
                    .width(Size::percent(1.0))
                    .height(Size::px(170.0))
                    .corner_radius(8.0)
                    .bg_color(t.surface_alt)
                    .align_items(AlignItems::Center)
                    .justify_content(JustifyContent::Center),
            ),
            label(title, 13.0, FontWeight::MEDIUM, t.text),
        ))
        // Fill stretches the tile across its grid column; a Fit item would
        // shrink to its content, and images have no content width.
        .style(Style::new().width(Size::Fill).gap(8.0))
    };
    let fill = Style::new()
        .width(Size::percent(1.0))
        .height(Size::percent(1.0))
        .corner_radius(8.0);

    let photo_path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/examples/assets/Lenna_(test_image).png"
    );

    let grid = column((
        tile(
            "image · cover",
            image(state.photo.clone())
                .fit(ObjectFit::Cover)
                .style(fill.clone())
                .boxed(),
        ),
        tile(
            "svg · contain",
            svg(state.tiger.clone())
                .fit(ObjectFit::Contain)
                .style(fill.clone().padding(Edges::all(12.0)))
                .boxed(),
        ),
        tile(
            "svg · recoloured",
            svg(state.icon.clone())
                .color(t.accent)
                .style(Style::new().width(Size::px(72.0)).height(Size::px(72.0)))
                .boxed(),
        ),
        tile(
            "async_image · loaded off-thread",
            async_image(photo_path)
                .fit(ObjectFit::Cover)
                .style(fill.clone())
                .boxed(),
        ),
        tile(
            "pixel_canvas",
            pixel_canvas(|buf: &mut PixelBuffer| {
                let (w, h) = (buf.width.max(1), buf.height.max(1));
                for y in 0..buf.height {
                    for x in 0..buf.width {
                        let r = (x * 255 / w) as u8;
                        let g = (y * 255 / h) as u8;
                        buf.set_pixel(x, y, rgb!(r, g, 200).into());
                    }
                }
            })
            .style(fill.clone())
            .boxed(),
        ),
    ))
    .style(
        Style::new()
            .width(Size::percent(1.0))
            .grid()
            .grid_columns(GridTrack::repeat(
                3,
                GridTrack::minmax(0.0, GridTrackMax::Fr(1.0)),
            ))
            .gap(16.0),
    );

    page(
        t,
        (section(
            t,
            "Images, SVG and canvas",
            "Each tile is one widget; the grid uses three equal minmax(0, 1fr) columns.",
            grid,
        ),),
    )
}

fn lists_page(t: Theme) -> BoxedView<GalleryState, GalleryMsg> {
    let levels = ["INFO", "DEBUG", "WARN", "INFO", "ERROR", "INFO", "DEBUG"];
    let list = virtual_list_count(10_000, 40.0, move |i| {
        let level = levels[i % levels.len()];
        let badge_view = match level {
            "ERROR" => badge(level).error(),
            "WARN" => badge(level).warning(),
            "INFO" => badge(level).info(),
            _ => badge(level),
        };
        row((
            label(&format!("#{:05}", i + 1), 12.0, FontWeight::MEDIUM, t.muted)
                .style(Style::new().width(Size::px(64.0))),
            badge_view,
            label(
                &format!(
                    "Request {} handled in {} ms",
                    i * 7 % 9973,
                    4 + i * 13 % 220
                ),
                13.0,
                FontWeight::NORMAL,
                t.text,
            ),
        ))
        .style(
            Style::new()
                .width(Size::percent(1.0))
                .height(Size::px(40.0))
                .gap(12.0)
                .padding(Edges::symmetric(12.0, 0.0))
                .align_items(AlignItems::Center)
                .bg_color(if i % 2 == 0 { t.surface } else { t.surface_alt }),
        )
    })
    .style(
        Style::new()
            .width(Size::percent(1.0))
            .height(Size::px(360.0))
            .corner_radius(8.0)
            .border(1.0, t.border),
    );

    let swatches: Vec<_> = (0..16)
        .map(|i| {
            let hue = i as f32 / 16.0;
            let (r, g, b) = hue_to_rgb(hue);
            column((label(
                &format!("{:02}", i + 1),
                13.0,
                FontWeight::BOLD,
                clr!(white),
            ),))
            .style(
                Style::new()
                    .width(Size::px(120.0))
                    .height(Size::px(80.0))
                    .flex_shrink(0.0)
                    .corner_radius(10.0)
                    .bg_color(rgb!(r, g, b))
                    .align_items(AlignItems::Center)
                    .justify_content(JustifyContent::Center),
            )
        })
        .collect();

    page(
        t,
        (
            section(
                t,
                "Virtual list",
                "10,000 rows; only the visible ones exist as nodes.",
                list,
            ),
            section(
                t,
                "Horizontal scroll",
                "A scroll view locked to the x axis. Shift + wheel, or drag the scrollbar.",
                scroll_view(
                    row(swatches).style(Style::new().gap(12.0).padding(Edges::symmetric(0.0, 4.0))),
                )
                .axis(ScrollAxis::Horizontal)
                .style(Style::new().width(Size::percent(1.0))),
            ),
        ),
    )
}

fn hue_to_rgb(h: f32) -> (u8, u8, u8) {
    let f = |n: f32| {
        let k = (n + h * 6.0) % 6.0;
        let v = 1.0 - (k.min(4.0 - k).clamp(0.0, 1.0));
        (55.0 + 170.0 * (1.0 - v)) as u8
    };
    (f(5.0), f(3.0), f(1.0))
}

fn layout_page(t: Theme) -> BoxedView<GalleryState, GalleryMsg> {
    let block = |name: &str, color: Color| {
        column((label(name, 12.0, FontWeight::SEMI_BOLD, clr!(white)),)).style(
            Style::new()
                .padding(Edges::symmetric(12.0, 10.0))
                .corner_radius(8.0)
                .bg_color(color)
                .justify_content(JustifyContent::Center),
        )
    };
    let (c1, c2, c3) = (rgb!(99, 102, 241), rgb!(14, 165, 233), rgb!(236, 72, 153));

    let grid = column((
        block("span 2 columns", c1).style(Style::new().grid_column(GridPlacement::span(2))),
        block("1fr", c2),
        block("1fr", c2),
        block("span 2 rows", c3).style(Style::new().grid_row(GridPlacement::span(2))),
        block("1fr", c2),
        block("1fr", c2),
        block("1fr", c2),
    ))
    .style(
        Style::new()
            .width(Size::percent(1.0))
            .grid()
            .grid_columns(GridTrack::repeat(3, GridTrack::Fr(1.0)))
            .gap(10.0),
    );

    let toolbar = row((
        block("Back", c2),
        block("Title", c1),
        block("pushed by margin-left: auto", c3).style(Style::new().margin_left(Length::Auto)),
    ))
    .style(
        Style::new()
            .width(Size::percent(1.0))
            .gap(8.0)
            .padding(Edges::all(8.0))
            .corner_radius(10.0)
            .bg_color(t.surface_alt),
    );
    let centred = row((
        block("margin: 0 auto", c1).style(Style::new().margin(LengthEdges::lr(Length::Auto))),
    ))
    .style(
        Style::new()
            .width(Size::percent(1.0))
            .padding(Edges::all(8.0))
            .corner_radius(10.0)
            .bg_color(t.surface_alt),
    );

    let percent = column((column((paragraph(
        "This box has padding: 6% and width: 60%. Resize the window and both follow it.",
        clr!(white),
    ),))
    .style(
        Style::new()
            .width(Size::percent(0.6))
            .padding(LengthEdges::all(Length::Percent(0.06)))
            .corner_radius(10.0)
            .bg_color(c1),
    ),))
    .style(Style::new().width(Size::percent(1.0)));

    let clip_box = |name: &str, clip: BackgroundClip| {
        column((label(name, 12.0, FontWeight::SEMI_BOLD, clr!(white)),)).style(
            Style::new()
                .padding(Edges::symmetric(14.0, 8.0))
                .corner_radius(8.0)
                .border(4.0, rgba!(255, 255, 255, 120))
                .bg_color(c1)
                .bg_clip(clip),
        )
    };

    page(
        t,
        (
            section(
                t,
                "Grid",
                "Three 1fr columns with column and row spans, placed automatically.",
                grid,
            ),
            section(
                t,
                "Auto margins",
                "An auto margin takes the free space on its side: push to the end, or centre.",
                column((toolbar, centred)).style(Style::new().gap(10.0).width(Size::percent(1.0))),
            ),
            section(
                t,
                "Percentages",
                "Padding, gaps, min/max sizes and offsets accept percentages of the parent.",
                percent,
            ),
            section(
                t,
                "Background clip",
                "Where the background stops: border box, padding box, content box.",
                cluster(
                    12.0,
                    (
                        clip_box("border-box", BackgroundClip::BorderBox),
                        clip_box("padding-box", BackgroundClip::PaddingBox),
                        clip_box("content-box", BackgroundClip::ContentBox),
                    ),
                ),
            ),
        ),
    )
}

// ==========================================
// Layers
// ==========================================

fn player_sheet(t: Theme) -> impl View<GalleryState, Message = GalleryMsg> + use<> {
    column((
        row((
            badge("Now playing").info(),
            spacer(),
            button("Close")
                .secondary()
                .on_click(GalleryMsg::OpenPlayer(false)),
        ))
        .style(
            Style::new()
                .width(Size::percent(1.0))
                .align_items(AlignItems::Center),
        ),
        spacer(),
        column((
            column((spacer(),)).style(
                Style::new()
                    .width(Size::px(240.0))
                    .height(Size::px(240.0))
                    .corner_radius(20.0)
                    .bg_gradient(LinearGradient::horizontal(
                        rgb!(99, 102, 241),
                        rgb!(236, 72, 153),
                    ))
                    .box_shadow(BoxShadow::new(rgba!(99, 102, 241, 110)).blur(40.0)),
            ),
            label("Synthesis & Serenade", 26.0, FontWeight::BOLD, t.text),
            label(
                "The Rustacean Symphony · 2026",
                15.0,
                FontWeight::NORMAL,
                t.muted,
            ),
            column((
                progress_bar(0.45).fill_color(t.accent),
                row((
                    label("1:42", 12.0, FontWeight::NORMAL, t.muted),
                    spacer(),
                    label("3:48", 12.0, FontWeight::NORMAL, t.muted),
                ))
                .style(Style::new().width(Size::percent(1.0))),
            ))
            .style(Style::new().width(Size::px(420.0)).gap(6.0)),
            row((
                button("Previous").secondary(),
                button("Pause"),
                button("Next").secondary(),
            ))
            .style(Style::new().gap(12.0)),
        ))
        .style(
            Style::new()
                .width(Size::percent(1.0))
                .gap(14.0)
                .align_items(AlignItems::Center),
        ),
        spacer(),
    ))
    .style(
        Style::new()
            .width(Size::percent(1.0))
            .height(Size::percent(1.0))
            .padding(Edges::all(32.0))
            .bg_color(t.app_bg),
    )
}

fn modal_dialog(t: Theme) -> impl View<GalleryState, Message = GalleryMsg> + use<> {
    column((
        label("Discard changes?", 18.0, FontWeight::SEMI_BOLD, t.text),
        paragraph(
            "Modals sit on their own layer, trap keyboard focus, and close on Escape or a click on the backdrop.",
            t.muted,
        ),
        row((
            spacer(),
            button("Cancel")
                .secondary()
                .on_click(GalleryMsg::OpenModal(false)),
            button("Discard")
                .danger()
                .on_click(GalleryMsg::OpenModal(false)),
        ))
        .style(
            Style::new()
                .width(Size::percent(1.0))
                .gap(8.0)
                .align_items(AlignItems::Center),
        ),
    ))
    .style(
        Style::new()
            .width(Size::px(420.0))
            .padding(Edges::all(24.0))
            .gap(14.0)
            .corner_radius(14.0)
            .bg_color(t.surface)
            .border(1.0, t.border)
            .box_shadow(BoxShadow::new(rgba!(0, 0, 0, 80)).blur(32.0).offset(0.0, 12.0)),
    )
}

// ==========================================
// Entry point
// ==========================================

const ICON_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 2l3.09 6.26L22 9.27l-5 4.87 1.18 6.88L12 17.77l-6.18 3.25L7 14.14 2 9.27l6.91-1.01L12 2z"/></svg>"#;

fn main() {
    let assets = concat!(env!("CARGO_MANIFEST_DIR"), "/examples/assets");
    let photo = ImageData::from_file(format!("{assets}/Lenna_(test_image).png"))
        .expect("examples/assets/Lenna_(test_image).png");
    let tiger = SvgData::from_file(format!("{assets}/Ghostscript_Tiger.svg"))
        .expect("examples/assets/Ghostscript_Tiger.svg");
    let icon = SvgData::from_str(ICON_SVG).expect("inline star icon");

    let initial_state = GalleryState {
        page: Page::Buttons,
        dark_mode: false,
        status: "Ready".into(),
        counter: 0,
        notifications: true,
        analytics: false,
        auto_save: true,
        volume: 75.0,
        brightness: 50.0,
        username: "alex_dev".into(),
        bio: "Building fast native interfaces with MTK.".into(),
        framework: 0,
        frequency: 1,
        modal_open: false,
        player_open: false,
        tags: default_tags(),
        photo,
        tiger,
        icon,
    };

    #[cfg(feature = "debugger")]
    let mut window = Window::with(initial_state, update, app);

    #[cfg(not(feature = "debugger"))]
    let window = Window::with(initial_state, update, app);

    #[cfg(feature = "debugger")]
    window.enable_terminal_debugger();

    window.present_with(
        WindowAttributes::default()
            .with_title("MTK widget gallery")
            .with_size(WindowDimension {
                width: 1180,
                height: 820,
            })
            .with_csd(true),
    );
}
