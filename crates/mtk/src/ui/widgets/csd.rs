//! Client-Side Decorations (CSD), composable window frames, and action button widgets.
//!
//! Provides [`csd_frame`], [`CsdFrame`], [`CsdFrameExt`], [`action_buttons`], [`ActionButtons`],
//! and [`ActionButton`].
//!
//! Designed for modern, borderless workstation applications where developers want complete
//! composability over window borders, shadows, and title/control placement.

use std::marker::PhantomData;

use crate::animation::Curve;
use crate::colors::Color;
use crate::debugger::SourceLocation;
use crate::effects::{BoxShadow, Corners, Radius};
use crate::image::{ObjectFit, SvgData};
use crate::style::{AlignItems, Edges, FlexDirection, JustifyContent, Overflow, Size, Style};
use crate::ui::event::EventResult;
use crate::ui::style::{StyledView, StyledViewState, ViewStyleExt};
use crate::ui::widgets::{Container, Svg, SvgElement, container, svg};
use crate::ui::{Event, View};
use crate::{Context, Node, ResizeDirection, TiledEdges, WindowFrame, clr, rgb, rgba};

/// Raw SVG markup for the window close icon.
pub const CLOSE_ICON_SVG: &str = include_str!("internal_icons/closeIcon.svg");
/// Raw SVG markup for the window minimize / hide icon.
pub const HIDE_ICON_SVG: &str = include_str!("internal_icons/hideIcon.svg");
/// Raw SVG markup for the window maximize / upsize icon.
pub const UPSIZE_ICON_SVG: &str = include_str!("internal_icons/upsizeIcon.svg");
/// Raw SVG markup for the window restore / downsize icon.
pub const DOWNSIZE_ICON_SVG: &str = include_str!("internal_icons/downsizeIcon.svg");

const WINDOWS_CLOSE_ICON_SVG: &str = include_str!("internal_icons/windowsCloseIcon.svg");
const WINDOWS_MINIMIZE_ICON_SVG: &str = include_str!("internal_icons/windowsMinimizeIcon.svg");
const WINDOWS_MAXIMIZE_ICON_SVG: &str = include_str!("internal_icons/windowsMaximizeIcon.svg");
const WINDOWS_RESTORE_ICON_SVG: &str = include_str!("internal_icons/windowsRestoreIcon.svg");

/// Width of a Windows caption button.
const WINDOWS_BUTTON_WIDTH: f32 = 46.0;

/// An action button that can be displayed in an [`ActionButtons`] group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionButton {
    /// Minimize / hide button.
    Hide,
    /// Maximize / restore button (toggles between upsize and downsize).
    Expand,
    /// Close button.
    Close,
}

/// The buttons at each end of a title bar, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ButtonLayout {
    pub left: Vec<ActionButton>,
    pub right: Vec<ActionButton>,
}

impl ButtonLayout {
    pub fn side(&self, side: ButtonSide) -> &[ActionButton] {
        match side {
            ButtonSide::Left => &self.left,
            ButtonSide::Right => &self.right,
        }
    }
}

impl Default for ButtonLayout {
    /// Where the operating system usually has them: on the left on macOS, on
    /// the right elsewhere.
    fn default() -> Self {
        use ActionButton::{Close, Expand, Hide};
        if cfg!(target_os = "macos") {
            Self {
                left: vec![Close, Hide, Expand],
                right: vec![],
            }
        } else {
            Self {
                left: vec![],
                right: vec![Hide, Expand, Close],
            }
        }
    }
}

/// An end of a title bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonSide {
    Left,
    Right,
}

/// The look of an [`ActionButtons`] group.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ActionButtonsStyle {
    /// Circular frosted-glass buttons.
    #[default]
    Circles,
    /// Windows caption buttons: square, 46px wide, as tall as the header and
    /// touching each other, with a close button that turns red on hover.
    Windows,
}

type ButtonView<Msg> = StyledView<Container<(StyledView<Svg<Msg>>,)>>;
type ButtonElement = ((Node, ((SvgElement, StyledViewState),)), StyledViewState);

/// A sleek, composable window action buttons widget matching modern desktop aesthetics.
///
/// Consists of up to three circular frosted-glass buttons ([`ActionButton::Hide`],
/// [`ActionButton::Expand`], and [`ActionButton::Close`]), or of Windows caption
/// buttons with [`ActionButtonsStyle::Windows`].
///
/// Each button leverages [`StyledView`] for hardware-accelerated animated transitions on hover and active click.
pub struct ActionButtons<Msg> {
    pub(crate) buttons: Vec<ActionButton>,
    /// The side of the desktop's layout to show, in place of `buttons`.
    pub(crate) system_side: Option<ButtonSide>,
    pub(crate) button_style: ActionButtonsStyle,
    pub(crate) circle_size: f32,
    pub(crate) icon_size: f32,
    pub(crate) stroke_width: f32,
    pub(crate) gap: f32,
    pub(crate) colors: Dominants,
    pub(crate) on_minimize: Option<Msg>,
    pub(crate) on_maximize: Option<Msg>,
    pub(crate) on_close: Option<Msg>,
    pub(crate) source_loc: Option<SourceLocation>,
    _marker: PhantomData<Msg>,
}

impl<Msg> ActionButtons<Msg> {
    pub fn new(color: Color) -> Self {
        ActionButtons {
            buttons: vec![
                ActionButton::Hide,
                ActionButton::Expand,
                ActionButton::Close,
            ],
            system_side: None,
            button_style: ActionButtonsStyle::default(),
            circle_size: 20.0,
            icon_size: 10.0,
            stroke_width: 1.0,
            gap: 6.0,
            colors: Dominants::new(color),
            on_minimize: None,
            on_maximize: None,
            on_close: None,
            source_loc: Some(SourceLocation::here("ActionButtons")),
            _marker: PhantomData,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Dominants {
    bg_color: Color,
    border_color: Color,
    icon_color: Color,
    hover_bg: Color,
}

impl Dominants {
    fn new(color: Color) -> Self {
        let is_dark = color.is_dark();
        Self {
            bg_color: color.darker(0.2).with_alpha(if is_dark { 40 } else { 10 }),
            border_color: color.with_alpha(if is_dark { 10 } else { 5 }),
            icon_color: color,
            hover_bg: if is_dark {
                color.darker(0.2)
            } else {
                color.lighter(0.2)
            }
            .with_alpha(if is_dark { 100 } else { 20 }),
        }
    }
}

/// Creates a new `ActionButtons` component with default frosted glass styling (20px circles, 6px gap).
///
/// Displays `[ActionButton::Hide, ActionButton::Expand, ActionButton::Close]` by default.
#[track_caller]
pub fn action_buttons<Msg>() -> ActionButtons<Msg> {
    ActionButtons::new(clr!(white))
}

/// Alias for [`action_buttons`].
#[inline]
pub fn window_controls<Msg>() -> ActionButtons<Msg> {
    action_buttons()
}

/// Backward compatibility alias.
pub type WindowControls<Msg> = ActionButtons<Msg>;

impl<Msg: Clone> ActionButtons<Msg> {
    /// Sets the list of buttons to display and their order (maximum of 3 buttons).
    ///
    /// # Examples
    /// ```no_run
    /// # use mtk::*;
    /// # use mtk::ui::*;
    /// # use mtk::ui::widgets::*;
    /// # fn _doc() -> impl View<(), Message = ()> {
    /// // Only show Close and Minimize:
    /// action_buttons().buttons(&[ActionButton::Hide, ActionButton::Close])
    /// # }
    /// ```
    pub fn buttons(mut self, buttons: &[ActionButton]) -> Self {
        self.buttons = buttons.iter().copied().take(3).collect();
        self.system_side = None;
        self
    }

    /// Shows the buttons the desktop has on this `side` of its title bars, in place of
    /// [`buttons`](Self::buttons), and follows it when they move. Put a group at each end of the
    /// header: one of them is often empty.
    ///
    /// On Linux, only the settings of the `mtk-platform` crate tell where the desktop has them.
    /// Without it, and on the other systems, they are where [`ButtonLayout::default`] says.
    ///
    /// # Examples
    /// ```no_run
    /// # use mtk::*;
    /// # use mtk::ui::*;
    /// # use mtk::ui::widgets::*;
    /// # fn _doc() -> impl View<(), Message = ()> {
    /// row((
    ///     action_buttons().system_buttons(ButtonSide::Left),
    ///     spacer(),
    ///     action_buttons().system_buttons(ButtonSide::Right),
    /// ))
    /// # }
    /// ```
    pub fn system_buttons(mut self, side: ButtonSide) -> Self {
        self.system_side = Some(side);
        self
    }

    fn shown_buttons(&self, ctx: &Context) -> Vec<ActionButton> {
        match self.system_side {
            Some(side) => ctx.button_layout().side(side).to_vec(),
            None => self.buttons.clone(),
        }
    }

    /// Makes the buttons of `element` anew.
    fn replace_slots(
        &self,
        buttons: &[ActionButton],
        ctx: &mut Context,
        element: &mut ActionButtonsElement<Msg>,
    ) where
        Msg: 'static,
    {
        for mut slot in element.slots.drain(..) {
            View::<()>::teardown(&slot.view, ctx, &mut slot.element);
        }
        for &kind in buttons {
            let view = self.create_button_view(kind, element.is_maximized, false);
            let btn_element = View::<()>::build(&view, ctx);
            let btn_node = View::<()>::get_node(&view, &btn_element);
            element.container_node.append(ctx, btn_node);
            element.slots.push(ButtonSlot {
                kind,
                view,
                element: btn_element,
            });
        }
    }

    /// Sets the look of the buttons (defaults to [`ActionButtonsStyle::Circles`]).
    ///
    /// The Windows buttons fill the height of their parent: give the header a
    /// height, and no right padding for them to touch the edge of the window.
    ///
    /// # Examples
    /// ```no_run
    /// # use mtk::*;
    /// # use mtk::ui::*;
    /// # use mtk::ui::widgets::*;
    /// # fn _doc() -> impl View<(), Message = ()> {
    /// row((
    ///     text("My app"),
    ///     spacer(),
    ///     action_buttons()
    ///         .button_style(ActionButtonsStyle::Windows)
    ///         .dominant_color(clr!(black)),
    /// ))
    /// .style(Style::new().width(Size::Fill).height(Size::px(32.0)))
    /// # }
    /// ```
    pub fn button_style(mut self, style: ActionButtonsStyle) -> Self {
        self.button_style = style;
        self
    }

    /// Sets the diameter of each circular button (defaults to 20px).
    /// Windows buttons ignore it.
    pub fn circle_size(mut self, size: f32) -> Self {
        self.circle_size = size;
        self
    }

    /// Sets the size of the inner SVG icons (defaults to 10px).
    pub fn icon_size(mut self, size: f32) -> Self {
        self.icon_size = size;
        self
    }

    /// Sets the SVG line stroke width (defaults to 1.0).
    pub fn stroke_width(mut self, width: f32) -> Self {
        self.stroke_width = width;
        self
    }

    /// Sets the horizontal spacing between circular buttons (defaults to 6px).
    /// Windows buttons ignore it.
    pub fn gap(mut self, gap: f32) -> Self {
        self.gap = gap;
        self
    }

    /// Sets the dominant color of the icons. Every other part of the colors will
    /// be derived from it
    pub fn dominant_color(mut self, color: Color) -> Self {
        self.colors = Dominants::new(color);
        self
    }

    /// Sets a custom message to emit when the close button is clicked.
    pub fn on_close(mut self, msg: Msg) -> Self {
        self.on_close = Some(msg);
        self
    }

    /// Sets a custom message to emit when the minimize button is clicked.
    pub fn on_minimize(mut self, msg: Msg) -> Self {
        self.on_minimize = Some(msg);
        self
    }

    /// Sets a custom message to emit when the maximize / restore button is clicked.
    pub fn on_maximize(mut self, msg: Msg) -> Self {
        self.on_maximize = Some(msg);
        self
    }

    fn apply_container_style(&self, ctx: &mut Context, node: Node) {
        let (gap, height) = match self.button_style {
            ActionButtonsStyle::Circles => (self.gap, Size::px(self.circle_size)),
            ActionButtonsStyle::Windows => (0.0, Size::percent(1.0)),
        };
        Style::new()
            .flex_direction(FlexDirection::Row)
            .align_items(AlignItems::Center)
            .gap(gap)
            .height(height)
            .apply_to_node(ctx, node);
    }

    fn create_button_view(
        &self,
        kind: ActionButton,
        is_maximized: bool,
        is_hovered: bool,
    ) -> ButtonView<Msg> {
        match self.button_style {
            ActionButtonsStyle::Circles => self.create_circle_view(kind, is_maximized),
            ActionButtonsStyle::Windows => self.create_windows_view(kind, is_maximized, is_hovered),
        }
    }

    fn create_windows_view(
        &self,
        kind: ActionButton,
        is_maximized: bool,
        is_hovered: bool,
    ) -> ButtonView<Msg> {
        let svg_markup = match kind {
            ActionButton::Hide => WINDOWS_MINIMIZE_ICON_SVG,
            ActionButton::Expand if is_maximized => WINDOWS_RESTORE_ICON_SVG,
            ActionButton::Expand => WINDOWS_MAXIMIZE_ICON_SVG,
            ActionButton::Close => WINDOWS_CLOSE_ICON_SVG,
        };
        let color = self.colors.icon_color;
        let (icon_color, hover_bg, active_bg) = match kind {
            ActionButton::Close => (
                if is_hovered { clr!(white) } else { color },
                rgb!(196, 43, 28),
                rgb!(200, 64, 49),
            ),
            _ => (color, color.with_alpha(15), color.with_alpha(30)),
        };

        let svg_data = SvgData::from_str(svg_markup).expect("Valid internal SVG");
        // The icons are outlines: a fill would make a block of the square.
        let icon_widget = svg::<Msg>(svg_data)
            .color(icon_color)
            .stroke_width(self.stroke_width)
            .fit(ObjectFit::Contain)
            .style(
                Style::new()
                    .width(Size::px(self.icon_size))
                    .height(Size::px(self.icon_size)),
            );

        container((icon_widget,)).style(
            Style::new()
                .width(Size::px(WINDOWS_BUTTON_WIDTH))
                .height(Size::percent(1.0))
                .justify_content(JustifyContent::Center)
                .align_items(AlignItems::Center)
                .on_hover(|s| s.bg_color(hover_bg))
                .on_active(|s| s.bg_color(active_bg)),
        )
    }

    fn create_circle_view(&self, kind: ActionButton, is_maximized: bool) -> ButtonView<Msg> {
        let svg_markup = match kind {
            ActionButton::Hide => HIDE_ICON_SVG,
            ActionButton::Expand => {
                if is_maximized {
                    DOWNSIZE_ICON_SVG
                } else {
                    UPSIZE_ICON_SVG
                }
            }
            ActionButton::Close => CLOSE_ICON_SVG,
        };

        let svg_data = SvgData::from_str(svg_markup).expect("Valid internal SVG");

        let icon_widget = svg::<Msg>(svg_data)
            .color(self.colors.icon_color)
            .fill(self.colors.icon_color)
            .stroke(self.colors.icon_color)
            .stroke_width(self.stroke_width)
            .fit(ObjectFit::Contain)
            .style(
                Style::new()
                    .width(Size::px(self.icon_size))
                    .height(Size::px(self.icon_size)),
            );

        let radius = self.circle_size * 0.5;

        let btn_style = Style::new()
            .width(Size::px(self.circle_size))
            .height(Size::px(self.circle_size))
            .corner_radius(radius)
            .justify_content(JustifyContent::Center)
            .align_items(AlignItems::Center)
            .bg_color(self.colors.bg_color)
            .border(1.0, self.colors.border_color)
            .on_hover(|s| s.bg_color(self.colors.hover_bg))
            .on_active(|s| s.scale(0.92))
            .transition_all(200.0, Curve::ease_out());

        container((icon_widget,)).style(btn_style)
    }
}

/// Represents an instantiated button slot backed by [`StyledView`].
pub(crate) struct ButtonSlot<Msg> {
    pub(crate) kind: ActionButton,
    pub(crate) view: ButtonView<Msg>,
    pub(crate) element: ButtonElement,
}

/// Persistent DOM element state for [`ActionButtons`].
pub struct ActionButtonsElement<Msg> {
    container_node: Node,
    pub(crate) slots: Vec<ButtonSlot<Msg>>,
    is_maximized: bool,
}

impl<Msg> ActionButtonsElement<Msg> {
    fn shows(&self, buttons: &[ActionButton]) -> bool {
        self.slots.iter().map(|slot| &slot.kind).eq(buttons)
    }
}

/// Backward compatibility alias.
pub type WindowControlsElement<Msg> = ActionButtonsElement<Msg>;

impl<State, Msg: Clone + 'static> View<State> for ActionButtons<Msg> {
    type Element = ActionButtonsElement<Msg>;
    type Message = Msg;

    fn build(&self, ctx: &mut Context) -> Self::Element {
        let container_node = ctx.create_node();
        if let Some(loc) = self.source_loc {
            ctx.set_node_source(container_node, loc);
        }

        self.apply_container_style(ctx, container_node);

        let is_maximized = ctx.is_window_maximized();
        let mut element = ActionButtonsElement {
            container_node,
            slots: Vec::new(),
            is_maximized,
        };
        self.replace_slots(&self.shown_buttons(ctx), ctx, &mut element);
        element
    }

    fn rebuild(&self, prev: &Self, ctx: &mut Context, element: &mut Self::Element) {
        let style_changed = self.button_style != prev.button_style;
        if style_changed || self.gap != prev.gap || self.circle_size != prev.circle_size {
            self.apply_container_style(ctx, element.container_node);
        }

        let current_max = ctx.is_window_maximized();
        element.is_maximized = current_max;

        let buttons = self.shown_buttons(ctx);
        if style_changed || !element.shows(&buttons) {
            self.replace_slots(&buttons, ctx, element);
        } else {
            for slot in &mut element.slots {
                let is_hovered = slot.element.1.is_hovered;
                let new_view = self.create_button_view(slot.kind, current_max, is_hovered);
                View::<State>::rebuild(&new_view, &slot.view, ctx, &mut slot.element);
                slot.view = new_view;
            }
        }
    }

    fn teardown(&self, ctx: &mut Context, element: &mut Self::Element) {
        for slot in &mut element.slots {
            View::<State>::teardown(&slot.view, ctx, &mut slot.element);
        }
        element.container_node.remove(ctx);
        ctx.destroy_node(element.container_node);
    }

    fn get_node(&self, element: &Self::Element) -> Node {
        element.container_node
    }

    fn handle_event(
        &self,
        element: &mut Self::Element,
        state: &State,
        event: Event,
        ctx: &mut Context,
    ) -> (EventResult, Option<Self::Message>) {
        // Not left to a rebuild, which a memoized view would not pass on.
        if let Event::ButtonLayoutChanged = event {
            let buttons = self.shown_buttons(ctx);
            if !element.shows(&buttons) {
                self.replace_slots(&buttons, ctx, element);
                ctx.request_frame();
            }
            return (EventResult::Ignored, None);
        }

        for slot in &mut element.slots {
            let slot_node = View::<State>::get_node(&slot.view, &slot.element);
            let was_active = slot.element.1.is_active;
            let was_hovered = slot.element.1.is_hovered;

            let (res, msg) = View::<State>::handle_event(
                &slot.view,
                &mut slot.element,
                state,
                event.clone(),
                ctx,
            );
            if msg.is_some() {
                return (res, msg);
            }

            // A hover style reaches the button, not the icon inside it.
            let is_hovered = slot.element.1.is_hovered;
            if is_hovered != was_hovered
                && slot.kind == ActionButton::Close
                && self.button_style == ActionButtonsStyle::Windows
            {
                let new_view =
                    self.create_button_view(slot.kind, ctx.is_window_maximized(), is_hovered);
                View::<State>::rebuild(&new_view, &slot.view, ctx, &mut slot.element);
                slot.view = new_view;
            }

            if let Event::MouseInput {
                button: winit::event::MouseButton::Left,
                pressed,
                hit_nodes,
                ..
            } = &event
            {
                if *pressed {
                    if hit_nodes.contains(&slot_node) {
                        return (EventResult::Handled, None);
                    }
                } else if was_active && hit_nodes.contains(&slot_node) {
                    match slot.kind {
                        ActionButton::Close => {
                            if let Some(m) = self.on_close.clone() {
                                return (EventResult::Handled, Some(m));
                            } else {
                                ctx.request_window_close();
                                return (EventResult::Handled, None);
                            }
                        }
                        ActionButton::Expand => {
                            if let Some(m) = self.on_maximize.clone() {
                                return (EventResult::Handled, Some(m));
                            } else {
                                ctx.toggle_maximize_window();
                                let current_max = ctx.is_window_maximized();
                                element.is_maximized = current_max;
                                for s in &mut element.slots {
                                    if s.kind == ActionButton::Expand {
                                        let is_hovered = s.element.1.is_hovered;
                                        let new_view = self.create_button_view(
                                            s.kind,
                                            current_max,
                                            is_hovered,
                                        );
                                        View::<State>::rebuild(
                                            &new_view,
                                            &s.view,
                                            ctx,
                                            &mut s.element,
                                        );
                                        s.view = new_view;
                                    }
                                }
                                ctx.request_frame();
                                return (EventResult::Handled, None);
                            }
                        }
                        ActionButton::Hide => {
                            if let Some(m) = self.on_minimize.clone() {
                                return (EventResult::Handled, Some(m));
                            } else {
                                ctx.minimize_window();
                                return (EventResult::Handled, None);
                            }
                        }
                    }
                }
            }

            if res == EventResult::Handled {
                return (res, None);
            }
        }

        (EventResult::Ignored, None)
    }
}

/// A composable outer window frame widget that decorates an application view with
/// custom borders, rounded corners, box shadows, and 8-direction interactive resize borders.
///
/// Automatically reserves transparent outer buffer margin when floating so analytical drop shadows
/// are never clipped by the OS surface, and automatically collapses margin and corner radii to `0`
/// when the window is maximized.
///
/// On Windows, the window is opaque unless asked otherwise: the frame is then a
/// plain box, and Windows 11 draws the corners, the border and the shadow. See
/// [`with_csd`](crate::windowing::WindowAttributes::with_csd).
pub struct CsdFrame<V> {
    pub(crate) inner: V,
    pub(crate) shadow_margin: f32,
    pub(crate) resize_border_width: f32,
    pub(crate) resizable: bool,
    pub(crate) custom_style: Option<Style>,
    pub(crate) source_loc: Option<SourceLocation>,
}

/// Wraps `inner` in a fully stylable CSD window frame with non-clipped drop shadows and resize borders.
///
/// # Examples
/// ```no_run
/// # fn _doc() -> impl mtk::ui::View<(), Message = ()> {
/// # let app_body = mtk::ui::widgets::text("App");
/// use mtk::ui::widgets::csd_frame;
/// use mtk::{BoxShadow, Style, rgb, rgba};
///
/// csd_frame(app_body)
///     .corner_radius(12.0)
///     .border(1.0, rgba!(255, 255, 255, 20))
///     .shadow(BoxShadow::drop(rgba!(0, 0, 0, 160)).offset(0.0, 8.0).blur(24.0))
/// # }
/// ```
#[track_caller]
pub fn csd_frame<V>(inner: V) -> CsdFrame<V> {
    CsdFrame {
        inner,
        shadow_margin: 0.0,
        resize_border_width: 8.0,
        resizable: true,
        custom_style: None,
        source_loc: Some(SourceLocation::here("CsdFrame")),
    }
}

impl<V> CsdFrame<V> {
    /// Sets the transparent margin reserved for outer drop shadows when floating (defaults to 0px for clean zero-gap edge snapping).
    pub fn shadow_margin(mut self, margin: f32) -> Self {
        self.shadow_margin = margin;
        self
    }

    /// Sets the width of the interactive resize border strip (defaults to 8px).
    pub fn resize_border_width(mut self, width: f32) -> Self {
        self.resize_border_width = width;
        self
    }

    /// Enables or disables 8-direction interactive window edge resizing (defaults to `true`).
    pub fn resizable(mut self, resizable: bool) -> Self {
        self.resizable = resizable;
        self
    }

    /// Applies custom [`Style`] overrides to the outer window frame.
    pub fn style(mut self, style: Style) -> Self {
        self.custom_style = Some(style);
        self
    }

    /// Sets the corner radius of the window frame when floating (defaults to 12px).
    pub fn corner_radius(mut self, radius: f32) -> Self {
        let mut st = self.custom_style.unwrap_or_default();
        st = st.corner_radius(radius);
        self.custom_style = Some(st);
        self
    }

    /// Sets the outer border width and color of the window frame.
    pub fn border(mut self, width: f32, color: Color) -> Self {
        let mut st = self.custom_style.unwrap_or_default();
        st = st.border(width, color);
        self.custom_style = Some(st);
        self
    }

    /// Adds an analytical drop shadow to the window frame.
    pub fn shadow(mut self, shadow: BoxShadow) -> Self {
        let mut st = self.custom_style.unwrap_or_default();
        st = st.box_shadow(shadow);
        self.custom_style = Some(st);
        self
    }

    /// Sets the background color of the window frame.
    pub fn bg_color(mut self, color: Color) -> Self {
        let mut st = self.custom_style.unwrap_or_default();
        st = st.bg_color(color);
        self.custom_style = Some(st);
        self
    }

    /// Sets internal padding for the window frame.
    pub fn padding(mut self, padding: Edges) -> Self {
        let mut st = self.custom_style.unwrap_or_default();
        st = st.padding(padding);
        self.custom_style = Some(st);
        self
    }

    fn root_padding(&self, tiled_or_max: bool, frame: WindowFrame) -> Edges {
        if tiled_or_max || self.shadow_margin <= 0.0 || frame != WindowFrame::Drawn {
            Edges::all(0.0)
        } else {
            Edges::all(self.shadow_margin)
        }
    }

    fn resolve_frame_style(
        &self,
        is_max_or_fullscreen: bool,
        tiled: TiledEdges,
        frame: WindowFrame,
    ) -> Style {
        let base_radius = 12.0;
        let base_border_width = 1.0;
        let border_color = rgba!(0, 0, 0, 80);

        let (radius, border_edges, shadow) = if is_max_or_fullscreen || tiled.is_all() {
            (Radius::all(0.0), Edges::all(0.0), BoxShadow::default())
        } else if !tiled.is_empty() {
            // Windows squares every corner of a snapped window, even those
            // that meet no edge of the screen.
            let base_radius = if cfg!(windows) { 0.0 } else { base_radius };
            let r: Radius = Corners {
                tl: if tiled.contains(TiledEdges::TOP) || tiled.contains(TiledEdges::LEFT) {
                    0.0
                } else {
                    base_radius
                },
                tr: if tiled.contains(TiledEdges::TOP) || tiled.contains(TiledEdges::RIGHT) {
                    0.0
                } else {
                    base_radius
                },
                bl: if tiled.contains(TiledEdges::BOTTOM) || tiled.contains(TiledEdges::LEFT) {
                    0.0
                } else {
                    base_radius
                },
                br: if tiled.contains(TiledEdges::BOTTOM) || tiled.contains(TiledEdges::RIGHT) {
                    0.0
                } else {
                    base_radius
                },
            }
            .into();
            let b = Edges {
                top: if tiled.contains(TiledEdges::TOP) {
                    0.0
                } else {
                    base_border_width
                },
                right: if tiled.contains(TiledEdges::RIGHT) {
                    0.0
                } else {
                    base_border_width
                },
                bottom: if tiled.contains(TiledEdges::BOTTOM) {
                    0.0
                } else {
                    base_border_width
                },
                left: if tiled.contains(TiledEdges::LEFT) {
                    0.0
                } else {
                    base_border_width
                },
            };
            (r, b, BoxShadow::default())
        } else {
            (
                Radius::all(base_radius),
                Edges::all(base_border_width),
                BoxShadow::inset(rgba!(255, 255, 255, 18))
                    .offset(0.0, 1.0)
                    .blur(0.0),
            )
        };

        let base_style = Style::new()
            .width(Size::percent(1.0))
            .height(Size::percent(1.0))
            .corner_radius_precise(radius.clone())
            .border_edges(border_edges, border_color)
            .bg_color(rgb!(15, 23, 42))
            .box_shadow(shadow)
            .overflow(Overflow::Hidden);

        let mut st = if let Some(ref custom) = self.custom_style {
            base_style.merge(custom.clone())
        } else {
            base_style
        };

        if is_max_or_fullscreen || tiled.is_all() {
            st = st.corner_radius(0.0);
            st = st.border(0.0, Color::transparent);
            st.base_effects.box_shadow = BoxShadow::default();
            st.base_effects.additional_shadows.clear();
        } else if !tiled.is_empty() {
            st = st.corner_radius_precise(radius);
            st = st.border_edges(border_edges, border_color);
            st.base_effects.box_shadow = BoxShadow::default();
            st.base_effects.additional_shadows.clear();
        }

        // Nothing shows through an opaque window, around round corners.
        if frame != WindowFrame::Drawn {
            st = st.corner_radius(0.0);
        }
        if frame == WindowFrame::System {
            st = st.border(0.0, Color::transparent);
        }

        st
    }
}

/// Extension trait providing `.csd_frame()` on any view.
pub trait CsdFrameExt: Sized {
    /// Wraps this view in a [`CsdFrame`].
    fn csd_frame(self) -> CsdFrame<Self> {
        csd_frame(self)
    }
}

impl<V> CsdFrameExt for V {}

/// Persistent DOM element state for [`CsdFrame`].
pub struct CsdFrameElement<VEl> {
    root_node: Node,
    frame_node: Node,
    inner_element: VEl,
    is_max_or_fullscreen: bool,
    tiled_edges: TiledEdges,
    window_frame: WindowFrame,
    hovered_resize: Option<ResizeDirection>,
}

impl<State, V: View<State>> View<State> for CsdFrame<V> {
    type Element = CsdFrameElement<V::Element>;
    type Message = V::Message;

    fn build(&self, ctx: &mut Context) -> Self::Element {
        let root_node = ctx.create_node();
        let frame_node = ctx.create_node();

        if let Some(loc) = self.source_loc {
            ctx.set_node_source(frame_node, loc);
        }

        let inner_element = self.inner.build(ctx);
        let inner_node = self.inner.get_node(&inner_element);

        let is_max_or_fullscreen = ctx.is_window_maximized() || ctx.is_window_fullscreen();
        let tiled_edges = ctx.window_tiled_edges();
        let is_tiled_or_max = is_max_or_fullscreen || !tiled_edges.is_empty();
        let window_frame = ctx.window_frame;
        let root_padding = self.root_padding(is_tiled_or_max, window_frame);

        Style::new()
            .width(Size::percent(1.0))
            .height(Size::percent(1.0))
            .padding(root_padding)
            .apply_to_node(ctx, root_node);

        let active_style =
            self.resolve_frame_style(is_max_or_fullscreen, tiled_edges, window_frame);
        active_style.apply_to_node(ctx, frame_node);

        frame_node.append(ctx, inner_node);
        root_node.append(ctx, frame_node);

        CsdFrameElement {
            root_node,
            frame_node,
            inner_element,
            is_max_or_fullscreen,
            tiled_edges,
            window_frame,
            hovered_resize: None,
        }
    }

    fn rebuild(&self, prev: &Self, ctx: &mut Context, element: &mut Self::Element) {
        let is_max_or_fullscreen = ctx.is_window_maximized() || ctx.is_window_fullscreen();
        let current_tiled_edges = ctx.window_tiled_edges();
        let current_tiled_or_max = is_max_or_fullscreen || !current_tiled_edges.is_empty();

        if is_max_or_fullscreen != element.is_max_or_fullscreen
            || current_tiled_edges != element.tiled_edges
            || ctx.window_frame != element.window_frame
            || self.shadow_margin != prev.shadow_margin
            || self.custom_style != prev.custom_style
        {
            element.is_max_or_fullscreen = is_max_or_fullscreen;
            element.tiled_edges = current_tiled_edges;
            element.window_frame = ctx.window_frame;

            let root_padding = self.root_padding(current_tiled_or_max, ctx.window_frame);

            Style::new()
                .width(Size::percent(1.0))
                .height(Size::percent(1.0))
                .padding(root_padding)
                .apply_to_node(ctx, element.root_node);

            let active_style = self.resolve_frame_style(
                is_max_or_fullscreen,
                current_tiled_edges,
                ctx.window_frame,
            );
            active_style.apply_to_node(ctx, element.frame_node);
        }

        self.inner.rebuild_with_parent(
            &prev.inner,
            ctx,
            &mut element.inner_element,
            element.frame_node,
            None,
        );
    }

    fn teardown(&self, ctx: &mut Context, element: &mut Self::Element) {
        self.inner.teardown(ctx, &mut element.inner_element);
        element.root_node.remove(ctx);
        ctx.destroy_node(element.root_node);
    }

    fn get_node(&self, element: &Self::Element) -> Node {
        element.root_node
    }

    fn handle_event(
        &self,
        element: &mut Self::Element,
        state: &State,
        event: Event,
        ctx: &mut Context,
    ) -> (EventResult, Option<Self::Message>) {
        let is_max_or_fullscreen = ctx.is_window_maximized() || ctx.is_window_fullscreen();
        if !is_max_or_fullscreen && !element.tiled_edges.is_all() && self.resizable {
            match event {
                Event::CursorMoved {
                    x,
                    y,
                    delta_x,
                    delta_y,
                    ref hit_nodes,
                } => {
                    // With nothing under it, the pointer is outside the window.
                    let resize_dir = if hit_nodes.is_empty() {
                        None
                    } else {
                        self.detect_resize_direction(
                            ctx,
                            element.frame_node,
                            element.tiled_edges,
                            x,
                            y,
                        )
                    };
                    let enters_edge = resize_dir.is_some() && element.hovered_resize.is_none();

                    if element.hovered_resize != resize_dir {
                        element.hovered_resize = resize_dir;
                        // Over a resize edge the edge's shape wins over any
                        // style; elsewhere the styles decide again.
                        ctx.set_cursor_icon(resize_dir.map(Into::into));
                    }

                    if enters_edge {
                        // The edge is over the content: the pointer leaves it.
                        let left = Event::CursorMoved {
                            x,
                            y,
                            delta_x,
                            delta_y,
                            hit_nodes: Vec::new(),
                        };
                        let (_, msg) =
                            self.inner
                                .handle_event(&mut element.inner_element, state, left, ctx);
                        return (EventResult::Handled, msg);
                    }
                    if resize_dir.is_some() {
                        return (EventResult::Handled, None);
                    }
                }
                Event::MouseInput {
                    button: winit::event::MouseButton::Left,
                    pressed: true,
                    ..
                } => {
                    if let Some(dir) = element.hovered_resize {
                        let _ = ctx.drag_resize_window(dir);
                        return (EventResult::Handled, None);
                    }
                }
                _ => {}
            }
        }

        self.inner
            .handle_event(&mut element.inner_element, state, event, ctx)
    }

    fn on_layout(
        &self,
        element: &mut Self::Element,
        _computed: crate::layout::Computed,
        ctx: &mut Context,
    ) {
        // The child has a node of its own: hand it its own box.
        let child = self
            .inner
            .get_node(&element.inner_element)
            .get_computed(ctx)
            .unwrap_or_default();
        self.inner.on_layout(&mut element.inner_element, child, ctx);
    }

    fn recompose(
        &self,
        element: &mut Self::Element,
        ctx: &mut Context,
        _parent: Option<Node>,
        _next_sibling: Option<Node>,
    ) {
        self.inner.recompose(
            &mut element.inner_element,
            ctx,
            Some(element.frame_node),
            None,
        );
    }
}

impl<V> CsdFrame<V> {
    fn detect_resize_direction(
        &self,
        ctx: &mut Context,
        frame_node: Node,
        tiled: TiledEdges,
        x: f32,
        y: f32,
    ) -> Option<ResizeDirection> {
        let computed = frame_node.get_computed(ctx)?;
        let fx = computed.x;
        let fy = computed.y;
        let fw = computed.w;
        let fh = computed.h;

        if fw <= 0.0 || fh <= 0.0 {
            return None;
        }

        let bw = self.resize_border_width;

        let in_outer = x >= fx - bw && x <= fx + fw + bw && y >= fy - bw && y <= fy + fh + bw;
        if !in_outer {
            return None;
        }

        let near_left = !tiled.contains(TiledEdges::LEFT) && x <= fx + bw;
        let near_right = !tiled.contains(TiledEdges::RIGHT) && x >= fx + fw - bw;
        let near_top = !tiled.contains(TiledEdges::TOP) && y <= fy + bw;
        let near_bottom = !tiled.contains(TiledEdges::BOTTOM) && y >= fy + fh - bw;

        match (near_top, near_bottom, near_left, near_right) {
            (true, _, true, _) => Some(ResizeDirection::NorthWest),
            (true, _, _, true) => Some(ResizeDirection::NorthEast),
            (_, true, true, _) => Some(ResizeDirection::SouthWest),
            (_, true, _, true) => Some(ResizeDirection::SouthEast),
            (true, _, _, _) => Some(ResizeDirection::North),
            (_, true, _, _) => Some(ResizeDirection::South),
            (_, _, true, _) => Some(ResizeDirection::West),
            (_, _, _, true) => Some(ResizeDirection::East),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests;
