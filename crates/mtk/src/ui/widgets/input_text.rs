use std::time::Instant;

use crate::accessibility::AccessibleInfo;
use crate::debugger::SourceLocation;
use crate::ui::event::EventResult;
use crate::ui::widgets::editor::Editor;
use crate::ui::{Event, View};
use crate::{Context, Node, TextRenderInfo, TextStyle, rgb};
use winit::keyboard::{Key, NamedKey};

/// How wide an input is, without its padding, when nothing else says so.
const DEFAULT_WIDTH: f32 = 150.0;

/// A single-line text input widget with built-in cursor, selection, and auto-scroll support.
///
/// [InputText] maps to a [String] state and emits [String] messages whenever the user types
/// or modifies the text. It should typically be wrapped in an `adapt` call to map its local
/// string state to your global application state.
///
/// Its text does not size it: without a width, an input is 150 pixels wide and
/// its padding, and scrolls to the caret.
pub struct InputText {
    pub(crate) captures_tab: bool,
    pub(crate) placeholder: Option<String>,
    pub(crate) text_style: Option<TextStyle>,
    pub(crate) custom_style: Option<crate::style::Style>,
    pub(crate) source_loc: Option<SourceLocation>,
}

/// Creates a new `InputText` widget.
///
/// # Examples
/// ```no_run
/// # use mtk::*;
/// # use mtk::ui::*;
/// # use mtk::ui::widgets::*;
/// # #[derive(Lens)] struct AppState { username: String }
/// # #[derive(Clone, Debug)] enum AppMsg { UpdateUsername(String) }
/// # fn _doc() -> impl View<AppState, Message = AppMsg> {
/// adapt(
///     input_text().placeholder("Search...").style(Style::new().width(Size::px(300.0))),
///     AppState::username,
///     AppMsg::UpdateUsername,
/// )
/// # }
/// ```
#[track_caller]
pub fn input_text() -> InputText {
    InputText {
        captures_tab: false,
        placeholder: None,
        text_style: None,
        custom_style: None,
        source_loc: Some(SourceLocation::here("InputText")),
    }
}

impl InputText {
    /// Configures whether this input captures the `Tab` key to insert a tab character (4 spaces).
    ///
    /// If `false` (default), pressing `Tab` will bubble up and typically move focus to the
    /// next focusable widget. If `true`, pressing `Tab` inserts a tab character into the text.
    pub fn captures_tab(mut self, captures: bool) -> Self {
        self.captures_tab = captures;
        self
    }

    /// Sets placeholder prompt text displayed when the input field is empty.
    pub fn placeholder(mut self, placeholder: impl Into<String>) -> Self {
        self.placeholder = Some(placeholder.into());
        self
    }

    /// Configures explicit typography/text styling for this input field.
    pub fn text_style(mut self, text_style: TextStyle) -> Self {
        self.text_style = Some(text_style);
        self
    }

    /// Applies custom layout, visual effects, and typography styling to this input field.
    pub fn style(mut self, style: crate::style::Style) -> Self {
        self.custom_style = Some(style);
        self
    }

    fn apply_custom_style(&self, ctx: &mut Context, node: Node) {
        if let Some(style) = &self.custom_style {
            let is_focused = Some(node) == ctx.focused_node();
            let mut target = style.clone();
            if is_focused && let Some(focus) = style.focus() {
                target = target.merge(focus.clone());
            }
            target.apply_to_node(ctx, node);
        }
    }

    fn sync_render_nodes(&self, ctx: &mut Context, element: &mut InputInner) {
        let display_text = element.editor.display_text();
        let show_placeholder = display_text.is_empty() && self.placeholder.is_some();

        let mut base_text_style = TextStyle {
            vertical_alignment: crate::style::VerticalAlignment::Center,
            font_size: crate::style::Length::Px(14.0),
            color: rgb!(15, 23, 42),
            wrap: false,
            ..Default::default()
        };
        if let Some(ref style) = self.custom_style {
            let is_focused = Some(element.node) == ctx.focused_node();
            // The focus style only overrides what it sets: a focus style that
            // changes the border keeps the base text colour.
            let focused_style;
            let custom_text_style = if is_focused && let Some(focus) = style.focus() {
                focused_style = style.clone().merge(focus.clone());
                &focused_style.base_text_style
            } else {
                &style.base_text_style
            };
            if custom_text_style != &TextStyle::default() {
                base_text_style.merge(custom_text_style);
                base_text_style.color = custom_text_style.color;
            }
        }
        if let Some(ref style) = self.text_style {
            base_text_style.merge(style);
            base_text_style.color = style.color;
        }
        element.base_text_style = base_text_style.clone();

        let is_focused = Some(element.node) == ctx.focused_node();

        let (text_to_render, final_text_style) = if show_placeholder {
            let ph = self.placeholder.as_ref().unwrap();
            let mut ph_style = base_text_style.clone();
            let base_alpha = if ph_style.color.a <= 0.0 {
                1.0
            } else {
                ph_style.color.a
            };
            ph_style.color.a = base_alpha * 0.45;
            (ph.clone(), ph_style)
        } else {
            (display_text, base_text_style)
        };

        let render_info = TextRenderInfo {
            // An input scrolls to its caret: it is never shortened.
            style: TextStyle {
                ellipsis: None,
                ..final_text_style
            },
            cursor: if is_focused && !show_placeholder {
                Some(element.editor.display_cursor())
            } else if is_focused && show_placeholder {
                Some(0)
            } else {
                None
            },
            selection: if is_focused && !show_placeholder {
                element.editor.selection()
            } else {
                None
            },
            preedit_range: if show_placeholder {
                None
            } else {
                element.editor.preedit_range()
            },
            spans: Vec::new(),
        };

        let current_text = element.node.get_text(ctx);
        let current_info = element.node.get_text_userdata::<TextRenderInfo>(ctx);

        let needs_update =
            current_text != Some(&text_to_render) || current_info != Some(&render_info);

        if needs_update {
            element
                .node
                .set_text_with_userdata(ctx, &text_to_render, render_info);
        }

        let mut a11y_info = AccessibleInfo::new(accesskit::Role::TextInput)
            .with_value(element.editor.text())
            .with_action(accesskit::Action::Focus)
            .with_action(accesskit::Action::SetValue);
        if let Some(ref ph) = self.placeholder {
            a11y_info = a11y_info.with_description(ph);
        }
        if ctx.get_accessible(element.node) != Some(&a11y_info) {
            ctx.set_accessible(element.node, a11y_info);
        }
    }
}

pub struct InputInner {
    node: Node,
    editor: Editor,
    caret: Node,
    base_text_style: TextStyle,
    is_dragging: bool,
    last_click: Option<Instant>,
    click_count: u8,
}

impl InputInner {
    pub fn new(node: Node, editor: Editor, caret: Node) -> Self {
        Self {
            node,
            editor,
            caret,
            base_text_style: TextStyle {
                vertical_alignment: crate::style::VerticalAlignment::Center,
                wrap: false,
                ..TextStyle::default()
            },
            is_dragging: false,
            last_click: None,
            click_count: 0,
        }
    }

    /// Returns a reference to the internal text editor.
    #[inline]
    pub fn editor(&self) -> &Editor {
        &self.editor
    }

    /// Returns a mutable reference to the internal text editor.
    #[inline]
    pub fn editor_mut(&mut self) -> &mut Editor {
        &mut self.editor
    }
}

impl View<String> for InputText {
    type Element = InputInner; // Node, Editor, Caret, IsDragging, LastClick, ClickCount
    type Message = String;

    fn build(&self, ctx: &mut Context) -> Self::Element {
        let node = ctx.create_node();
        if let Some(loc) = self.source_loc {
            ctx.set_node_source(node, loc);
        }
        let mut editor = Editor::new();
        editor.set_text("");

        ctx.register_focusable(node);
        // An I-beam over the field, like a browser's; a style's `cursor`
        // overrides it.
        ctx.set_widget_cursor(node, Some(crate::CursorIcon::Text));

        let caret = ctx.create_node();
        node.append(ctx, caret);

        node.update_constraints(ctx, |c| {
            c.overflow = crate::style::Overflow::Hidden;
        });
        ctx.layout.set_text_width(node.0, Some(DEFAULT_WIDTH));

        self.apply_custom_style(ctx, node);

        let mut inner = InputInner::new(node, editor, caret);
        self.sync_render_nodes(ctx, &mut inner);
        inner
    }

    fn rebuild(&self, _prev: &Self, ctx: &mut Context, element: &mut Self::Element) {
        self.apply_custom_style(ctx, element.node);
        self.sync_render_nodes(ctx, element);
    }

    fn teardown(&self, ctx: &mut Context, element: &mut Self::Element) {
        ctx.remove_accessible(element.node);
        ctx.unregister_focusable(element.node);
        element.caret.remove(ctx);
        ctx.destroy_node(element.caret);
        element.node.remove(ctx);
        ctx.destroy_node(element.node);
    }

    fn get_node(&self, element: &Self::Element) -> Node {
        element.node
    }

    fn handle_event(
        &self,
        element: &mut Self::Element,
        state: &String,
        event: Event,
        ctx: &mut Context,
    ) -> (EventResult, Option<Self::Message>) {
        let cursor_before = element.editor.cursor();

        let mut handled = EventResult::Ignored;
        let mut emitted_msg = None;

        // Immediately sync editor state from incoming state if external state changed
        if element.editor.text() != *state {
            element.editor.set_text(state);
            element.node.update_constraints(ctx, |c| {
                c.scroll.x = 0.0;
                c.scroll.y = 0.0;
            });
            self.sync_render_nodes(ctx, element);
        }

        match event {
            Event::MouseInput {
                pressed,
                x,
                y,
                hit_nodes,
                ..
            } => {
                let is_hit = hit_nodes.contains(&element.node);

                if pressed {
                    if is_hit {
                        ctx.request_focus(element.node);
                        handled = EventResult::Handled;

                        if let Some(computed) = element.node.get_computed(ctx) {
                            let constraints = element.node.get_constraints(ctx).unwrap_or_default();
                            let rel_x =
                                x - computed.x - computed.padding.left + constraints.scroll.x;
                            let rel_y =
                                y - computed.y - computed.padding.top + constraints.scroll.y;
                            let shift = ctx.modifiers().shift_key();

                            let _inner_w =
                                (computed.w - computed.padding.left - computed.padding.right)
                                    .max(0.0);
                            let inner_h =
                                (computed.h - computed.padding.top - computed.padding.bottom)
                                    .max(0.0);

                            let mut text_style = TextStyle::default();
                            if let Some(info) =
                                element.node.get_text_userdata::<TextRenderInfo>(ctx)
                            {
                                text_style = info.style.clone();
                            } else if let Some(style) =
                                element.node.get_text_userdata::<TextStyle>(ctx)
                            {
                                text_style = style.clone();
                            }

                            let index = crate::text::hit_test_text(
                                Some(element.node),
                                &element.editor.display_text(),
                                &text_style,
                                f32::INFINITY,
                                inner_h,
                                rel_x,
                                rel_y,
                                &ctx.text_context,
                                &[],
                            );

                            let now = Instant::now();
                            let mut click_count = 1;
                            if let Some(last_click) = element.last_click
                                && now.duration_since(last_click).as_millis() < 500
                            {
                                click_count = element.click_count + 1;
                            }
                            element.last_click = Some(now);
                            element.click_count = click_count;

                            if click_count == 2 {
                                element.editor.set_cursor(index);
                                element.editor.set_selection_anchor(Some(index));
                                element.editor.move_word_left(false);
                                let start = element.editor.cursor();
                                element.editor.move_word_right(true);
                                let end = element.editor.cursor();
                                element.editor.set_selection_anchor(Some(start));
                                element.editor.set_cursor(end);
                            } else if click_count >= 3 {
                                element.editor.select_all(); // For single line text input, select all is fine
                            } else {
                                if shift {
                                    if element.editor.selection_anchor().is_none() {
                                        element
                                            .editor
                                            .set_selection_anchor(Some(element.editor.cursor()));
                                    }
                                    element.editor.set_cursor(index);
                                } else {
                                    element.editor.set_selection_anchor(None);
                                    element.editor.set_cursor(index);
                                }
                            }
                            ctx.request_frame();
                        }
                    }
                    if is_hit {
                        element.is_dragging = true;
                        ctx.drag_claimed = true;
                    }
                } else {
                    element.is_dragging = false;
                }
            }
            Event::CursorMoved { x, y, .. } => {
                if element.is_dragging
                    && let Some(computed) = element.node.get_computed(ctx)
                {
                    let constraints = element.node.get_constraints(ctx).unwrap_or_default();
                    let rel_x = x - computed.x - computed.padding.left + constraints.scroll.x;
                    let rel_y = y - computed.y - computed.padding.top + constraints.scroll.y;

                    let _inner_w =
                        (computed.w - computed.padding.left - computed.padding.right).max(0.0);
                    let inner_h =
                        (computed.h - computed.padding.top - computed.padding.bottom).max(0.0);

                    let mut text_style = TextStyle::default();
                    if let Some(info) = element.node.get_text_userdata::<TextRenderInfo>(ctx) {
                        text_style = info.style.clone();
                    } else if let Some(style) = element.node.get_text_userdata::<TextStyle>(ctx) {
                        text_style = style.clone();
                    }

                    let index = crate::text::hit_test_text(
                        Some(element.node),
                        &element.editor.display_text(),
                        &text_style,
                        f32::INFINITY,
                        inner_h,
                        rel_x,
                        rel_y,
                        &ctx.text_context,
                        &[],
                    );

                    if element.editor.selection_anchor().is_none() {
                        element
                            .editor
                            .set_selection_anchor(Some(element.editor.cursor()));
                    }
                    element.editor.set_cursor(index);
                    ctx.request_frame();
                }
            }
            Event::KeyboardInput {
                event: key_event,
                is_synthetic: _,
            } => {
                if ctx.focused_node() == Some(element.node) && key_event.state.is_pressed() {
                    handled = EventResult::Handled;
                    let shift = ctx.modifiers().shift_key();
                    let ctrl_alt = ctx.modifiers().control_key() || ctx.modifiers().alt_key();

                    let mut text_changed = false;

                    match key_event.logical_key.as_ref() {
                        Key::Named(NamedKey::ArrowLeft) => {
                            if ctrl_alt {
                                element.editor.move_word_left(shift);
                            } else {
                                element.editor.move_left(shift);
                            }
                            ctx.request_frame();
                        }
                        Key::Named(NamedKey::ArrowRight) => {
                            if ctrl_alt {
                                element.editor.move_word_right(shift);
                            } else {
                                element.editor.move_right(shift);
                            }
                            ctx.request_frame();
                        }
                        Key::Named(NamedKey::Backspace) => {
                            if ctrl_alt {
                                element.editor.delete_word_backward();
                            } else {
                                element.editor.delete_backward();
                            }
                            text_changed = true;
                        }
                        Key::Named(NamedKey::Delete) => {
                            if ctrl_alt {
                                element.editor.delete_word_forward();
                            } else {
                                element.editor.delete_forward();
                            }
                            text_changed = true;
                        }
                        Key::Named(NamedKey::Home) => {
                            element.editor.move_to_start(shift);
                            ctx.request_frame();
                        }
                        Key::Named(NamedKey::End) => {
                            element.editor.move_to_end(shift);
                            ctx.request_frame();
                        }
                        Key::Named(NamedKey::Tab) => {
                            if ctrl_alt {
                                // Ignore Ctrl+Tab so it bubbles (or just do nothing here)
                                handled = EventResult::Ignored;
                            } else if self.captures_tab {
                                element.editor.insert("    ");
                                text_changed = true;
                            } else {
                                if shift {
                                    ctx.focus_prev();
                                } else {
                                    ctx.focus_next();
                                }
                            }
                        }
                        Key::Character(s) if ctrl_alt && (s == "a" || s == "A") => {
                            element.editor.select_all();
                            ctx.request_frame();
                        }
                        Key::Character(s) if ctrl_alt && (s == "c" || s == "C") => {
                            if let Some((start, end)) = element.editor.selection() {
                                let display_str = element.editor.display_text();
                                if start < display_str.len() && end <= display_str.len() {
                                    ctx.clipboard_copy(crate::ClipboardData::Text(
                                        display_str[start..end].to_string(),
                                    ));
                                }
                            }
                        }
                        Key::Character(s) if ctrl_alt && (s == "x" || s == "X") => {
                            if let Some((start, end)) = element.editor.selection() {
                                let display_str = element.editor.display_text();
                                if start < display_str.len() && end <= display_str.len() {
                                    ctx.clipboard_copy(crate::ClipboardData::Text(
                                        display_str[start..end].to_string(),
                                    ));
                                    element.editor.delete_backward();
                                    text_changed = true;
                                }
                            }
                        }
                        Key::Character(s) if ctrl_alt && (s == "z" || s == "Z") => {
                            if shift {
                                if element.editor.redo() {
                                    text_changed = true;
                                }
                            } else if element.editor.undo() {
                                text_changed = true;
                            }
                            ctx.request_frame();
                        }
                        Key::Character(s) if ctrl_alt && (s == "y" || s == "Y") => {
                            if element.editor.redo() {
                                text_changed = true;
                            }
                            ctx.request_frame();
                        }
                        Key::Character(s) if ctrl_alt && (s == "v" || s == "V") => {
                            ctx.request_clipboard_text();
                            if ctx.window.is_none()
                                && let Some(crate::ClipboardData::Text(pasted)) =
                                    ctx.clipboard_get()
                            {
                                let sanitized =
                                    pasted.replace("\r\n", " ").replace(['\n', '\r'], " ");
                                element.editor.insert(&sanitized);
                                text_changed = true;
                            }
                        }
                        _ => {
                            if let Some(text) = &key_event.text
                                && !text.is_empty()
                                && !ctrl_alt
                            {
                                // NOTE: we avoid inserting control chars and newlines in single-line input
                                if text
                                    .chars()
                                    .all(|c| !c.is_control() && c != '\n' && c != '\r')
                                {
                                    element.editor.insert(text.as_str());
                                    text_changed = true;
                                }
                            }
                        }
                    }

                    if text_changed {
                        emitted_msg = Some(element.editor.display_text().to_string());
                        ctx.request_frame();
                    }
                }
            }
            Event::Ime(ime) => {
                if ctx.focused_node() == Some(element.node) {
                    use winit::event::Ime;
                    match ime {
                        Ime::Enabled => {}
                        Ime::Preedit(text, cursor_pos) => {
                            element.editor.set_ime_preedit(text, cursor_pos);
                            ctx.request_frame();
                            handled = EventResult::Handled;
                        }
                        Ime::Commit(text) => {
                            let sanitized = text.replace("\r\n", " ").replace(['\n', '\r'], " ");
                            element.editor.commit_ime(&sanitized);
                            emitted_msg = Some(element.editor.display_text().to_string());
                            ctx.request_frame();
                            handled = EventResult::Handled;
                        }
                        Ime::Disabled => {
                            element.editor.set_ime_preedit(String::new(), None);
                            ctx.request_frame();
                        }
                        Ime::DeleteSurrounding { .. } => {
                            eprintln!("[mtk(ime)]: Not supported {ime:?}")
                        }
                    }
                }
            }
            Event::Paste { text, focused_node } => {
                let is_focused = focused_node == Some(element.node)
                    || (focused_node.is_none() && ctx.focused_node() == Some(element.node));
                if is_focused {
                    let sanitized = text.replace("\r\n", " ").replace(['\n', '\r'], " ");
                    element.editor.insert(&sanitized);
                    emitted_msg = Some(element.editor.display_text().to_string());
                    handled = EventResult::Handled;
                    ctx.request_frame();
                }
            }
            Event::FocusLost { node } => {
                if node == element.node {
                    if ctx.focused_node() == Some(element.node) {
                        ctx.clear_focus();
                    }
                    element.editor.set_selection_anchor(None);
                    element.is_dragging = false;
                    self.apply_custom_style(ctx, element.node);
                    ctx.request_frame();
                    handled = EventResult::Handled;
                }
            }
            Event::Action { node, action, data } if node == element.node => match action {
                accesskit::Action::Focus => {
                    ctx.request_focus(element.node);
                    handled = EventResult::Handled;
                }
                accesskit::Action::SetValue => {
                    if let Some(accesskit::ActionData::Value(val)) = data {
                        element.editor.set_text(&val);
                        emitted_msg = Some(val.to_string());
                        ctx.request_frame();
                        handled = EventResult::Handled;
                    }
                }
                _ => {}
            },
            _ => {}
        }

        self.sync_render_nodes(ctx, element);

        let cursor_after = element.editor.cursor();
        if (cursor_before != cursor_after || emitted_msg.is_some())
            && let Some(computed) = element.node.get_computed(ctx)
            && computed.w > 0.0
        {
            let constraints = element.node.get_constraints(ctx).unwrap_or_default();
            let inner_w = (computed.w - computed.padding.left - computed.padding.right).max(0.0);
            let inner_h = (computed.h - computed.padding.top - computed.padding.bottom).max(0.0);

            // We need to fetch text_style again since it was moved above.
            let mut text_style_for_scroll = TextStyle::default();
            if let Some(info) = element.node.get_text_userdata::<TextRenderInfo>(ctx) {
                text_style_for_scroll = info.style.clone();
            } else if let Some(style) = element.node.get_text_userdata::<TextStyle>(ctx) {
                text_style_for_scroll = style.clone();
            }

            let (cx, cy, ch) = crate::text::get_cursor_geometry(
                Some(element.node),
                &element.editor.display_text(),
                &text_style_for_scroll,
                f32::INFINITY,
                cursor_after,
                &ctx.text_context,
            );

            let measured = crate::text::measure_text(
                Some(element.node),
                &element.editor.display_text(),
                &text_style_for_scroll,
                f32::INFINITY,
                inner_h,
                &ctx.text_context,
                &[],
            );

            let mut scroll_x = constraints.scroll.x;
            let mut scroll_y = constraints.scroll.y;

            let cursor_w = 1.0;

            if cx < scroll_x {
                scroll_x = cx;
            } else if cx + cursor_w > scroll_x + inner_w {
                scroll_x = cx + cursor_w - inner_w;
            }

            if cy < scroll_y {
                scroll_y = cy;
            } else if cy + ch > scroll_y + inner_h {
                scroll_y = cy + ch - inner_h;
            }

            // Clamp to max bounds to prevent empty space when deleting text
            let max_scroll_x = (measured.computed_width + cursor_w - inner_w).max(0.0);
            let max_scroll_y = (measured.computed_height - inner_h).max(0.0);

            scroll_x = scroll_x.clamp(0.0, max_scroll_x);
            scroll_y = scroll_y.clamp(0.0, max_scroll_y);

            if scroll_x != constraints.scroll.x || scroll_y != constraints.scroll.y {
                element.node.update_constraints(ctx, |c| {
                    c.scroll.x = scroll_x;
                    c.scroll.y = scroll_y;
                });
                ctx.request_frame();
            }
        }

        self.apply_custom_style(ctx, element.node);
        self.sync_render_nodes(ctx, element);

        (handled, emitted_msg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::{Edges, Size, Style, VerticalAlignment};

    /// Text fields show an I-beam, through any style that sets no pointer
    /// shape (the widget's own `style` or a `StyledView` around it); a
    /// style's shape wins.
    #[test]
    fn test_text_fields_show_an_i_beam() {
        use crate::CursorIcon;
        use crate::ui::ViewStyleExt;
        use crate::ui::widgets::text_area;

        fn shape<V: View<String>>(view: V) -> CursorIcon {
            let mut ctx = Context::new();
            let mut el = view.build(&mut ctx);
            let node = view.get_node(&el);
            let icon = ctx.resolve_cursor(&[node], (1.0, 1.0));
            view.teardown(&mut ctx, &mut el);
            assert!(ctx.widget_cursors.is_empty() && ctx.node_cursors.is_empty());
            icon
        }
        let padded = || Style::new().padding(Edges::all(8.0));

        assert_eq!(shape(input_text()), CursorIcon::Text);
        assert_eq!(shape(text_area()), CursorIcon::Text);
        assert_eq!(shape(input_text().style(padded())), CursorIcon::Text);
        assert_eq!(
            shape(ViewStyleExt::style(input_text(), padded())),
            CursorIcon::Text
        );
        assert_eq!(
            shape(ViewStyleExt::style(text_area(), padded())),
            CursorIcon::Text
        );
        assert_eq!(
            shape(input_text().style(padded().cursor(CursorIcon::Pointer))),
            CursorIcon::Pointer
        );
        assert_eq!(
            shape(ViewStyleExt::style(
                text_area(),
                padded().cursor(CursorIcon::NotAllowed)
            )),
            CursorIcon::NotAllowed
        );
    }

    #[test]
    fn test_input_text_vertical_alignment_preservation() {
        let mut ctx = Context::new();
        let widget =
            input_text().style(Style::new().height(Size::px(40.0)).padding(Edges::all(8.0)));

        let mut element = widget.build(&mut ctx);
        assert_eq!(
            element.base_text_style.vertical_alignment,
            VerticalAlignment::Center
        );

        let info = element
            .node
            .get_text_userdata::<TextRenderInfo>(&ctx)
            .unwrap();
        assert_eq!(info.style.vertical_alignment, VerticalAlignment::Center);

        widget.teardown(&mut ctx, &mut element);
    }

    #[test]
    fn test_input_text_newline_sanitization() {
        let mut ctx = Context::new();
        let widget = input_text();
        let mut element = widget.build(&mut ctx);
        let state = String::new();

        // Focus node
        ctx.request_focus(element.node);

        // Simulate committing multiline text
        let paste_event = Event::Ime(winit::event::Ime::Commit("Hello\nWorld\r\nFoo".to_string()));

        let (_handled, emitted) = widget.handle_event(&mut element, &state, paste_event, &mut ctx);
        assert_eq!(emitted, Some("Hello World Foo".to_string()));
        assert!(!element.editor.text().contains('\n'));
        assert!(!element.editor.text().contains('\r'));

        widget.teardown(&mut ctx, &mut element);
    }

    #[test]
    fn test_input_text_state_sync_while_focused() {
        let mut ctx = Context::new();
        let widget = input_text();
        let mut element = widget.build(&mut ctx);

        // Focus node and simulate having typed text
        ctx.request_focus(element.node);
        element.editor.set_text("buy milk");
        assert_eq!(element.editor.text(), "buy milk");

        // Simulate external state clearing (e.g. state.new_input.clear() on submit)
        let cleared_state = String::new();
        let _ = widget.handle_event(
            &mut element,
            &cleared_state,
            Event::Tick { dt: 0.016 },
            &mut ctx,
        );

        // Editor MUST sync and clear even though it remains focused
        assert_eq!(element.editor.text(), "");

        widget.teardown(&mut ctx, &mut element);
    }

    /// A focus style that only changes the border keeps the base text colour.
    #[test]
    fn test_focus_style_keeps_base_text_color() {
        let white = crate::rgb!(250, 250, 250);
        let widget = input_text().style(
            Style::new()
                .text_color(white)
                .on_focus(|s| s.border(1.0, crate::rgb!(0, 0, 255))),
        );
        let mut ctx = Context::new();
        let mut element = widget.build(&mut ctx);
        ctx.request_focus(element.node);
        widget.rebuild(&widget, &mut ctx, &mut element);

        let info = element
            .node
            .get_text_userdata::<TextRenderInfo>(&ctx)
            .unwrap();
        assert_eq!(info.style.color, white);
        widget.teardown(&mut ctx, &mut element);
    }

    /// However an input is sized, a long text scrolls in it and leaves its
    /// width alone.
    #[test]
    fn test_input_scrolls_instead_of_growing() {
        use crate::style::FlexDirection::{self, Column, Row};
        let base = || Style::new().padding(Edges::symmetric(6.0, 0.0));
        let setups: [(&str, FlexDirection, Style, f32); 8] = [
            ("unset", Row, base(), 162.0),
            ("unset", Column, base(), 162.0),
            ("grow", Row, base().flex_grow(1.0), 200.0),
            ("shrink", Column, base().flex_shrink(1.0), 162.0),
            ("fill", Row, base().width(Size::Fill), 200.0),
            ("percent", Column, base().width(Size::percent(1.0)), 200.0),
            ("max", Row, base().max_width(100.0), 100.0),
            ("fixed", Row, base().width(Size::px(80.0)), 80.0),
        ];
        for (name, direction, style, width) in setups {
            let mut ctx = Context::new();
            let root = ctx.create_node();
            Style::new()
                .width(Size::px(200.0))
                .height(Size::px(60.0))
                .flex_direction(direction)
                .apply_to_node(&mut ctx, root);
            ctx.root_attach(root);
            let view = input_text().style(style);
            let mut element = view.build(&mut ctx);
            let node = element.node;
            root.append(&mut ctx, node);
            ctx.request_focus(node);
            ctx.compute_layout(400.0, 200.0);
            let mut state = String::new();
            for _ in 0..8 {
                let typed = Event::Ime(winit::event::Ime::Commit("wide words ".to_string()));
                let (_, text) = view.handle_event(&mut element, &state, typed, &mut ctx);
                state = text.unwrap();
                ctx.compute_layout(400.0, 200.0);
            }
            let computed = node.get_computed(&ctx).unwrap();
            assert_eq!(computed.w, width, "{name}, {direction:?}");
            // To the end, where the caret is.
            let scroll = node.get_constraints(&ctx).unwrap().scroll.x;
            let end = computed.content_w - computed.w;
            assert!(end > 100.0, "{name}, {direction:?}: {end}");
            assert!(
                (scroll - end).abs() < 1.5,
                "{name}, {direction:?}: {scroll} {end}"
            );
            view.teardown(&mut ctx, &mut element);
        }
    }
}
