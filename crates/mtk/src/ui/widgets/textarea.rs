use std::time::Instant;

use crate::debugger::SourceLocation;
use crate::style::Overflow;
use crate::ui::event::EventResult;
use crate::ui::widgets::editor::Editor;
use crate::ui::{Event, View};
use crate::{AccessibleInfo, Context, Node, TextRenderInfo, TextStyle};
use winit::event::Ime;
use winit::keyboard::{Key, NamedKey};

/// How wide a text area is, without its padding, when nothing else says so.
const DEFAULT_WIDTH: f32 = 180.0;

/// A multi-line text area widget with full multiline cursor navigation, selection, line wrapping,
/// mouse-wheel & drag scrolling, automatic shadow overlay scrollbars, and IME composition support.
///
/// [TextArea] maps to a multi-line [String] state and emits updated [String] messages whenever the user types
/// or modifies the text.
pub struct TextArea {
    pub(crate) captures_tab: bool,
    pub(crate) custom_style: Option<crate::style::Style>,
    pub(crate) source_loc: Option<SourceLocation>,
}

/// Creates a new `TextArea` widget.
///
/// # Examples
/// ```no_run
/// # use mtk::*;
/// # use mtk::ui::*;
/// # use mtk::ui::widgets::*;
/// # #[derive(Lens)] struct AppState { bio: String }
/// # #[derive(Clone, Debug)] enum AppMsg { UpdateBio(String) }
/// # fn _doc() -> impl View<AppState, Message = AppMsg> {
/// adapt(
///     text_area().style(Style::new().width(Size::px(400.0)).height(Size::px(200.0))),
///     AppState::bio,
///     AppMsg::UpdateBio,
/// )
/// # }
/// ```
#[track_caller]
pub fn text_area() -> TextArea {
    TextArea {
        captures_tab: false,
        custom_style: None,
        source_loc: Some(SourceLocation::here("TextArea")),
    }
}

impl TextArea {
    /// Configures whether this text area captures the `Tab` key to insert 4 spaces.
    ///
    /// Defaults to `true` for [TextArea].
    pub fn captures_tab(mut self, captures: bool) -> Self {
        self.captures_tab = captures;
        self
    }

    /// Applies custom layout, visual effects, and typography styling to this text area.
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

    fn sync_render_nodes(&self, ctx: &mut Context, element: &mut TextAreaInner) {
        let text_style = if let Some(ref style) = self.custom_style {
            let is_focused = Some(element.node) == ctx.focused_node();
            // The focus style only overrides what it sets: a focus style that
            // changes the border keeps the base text colour.
            if is_focused && let Some(focus) = style.focus() {
                style.clone().merge(focus.clone()).base_text_style
            } else {
                style.base_text_style.clone()
            }
        } else if let Some(info) = element.node.get_text_userdata::<TextRenderInfo>(ctx) {
            info.style.clone()
        } else if let Some(style) = element.node.get_text_userdata::<TextStyle>(ctx) {
            style.clone()
        } else {
            TextStyle::default()
        };

        let is_focused = Some(element.node) == ctx.focused_node();

        let render_info = TextRenderInfo {
            // A text area scrolls to its caret: it is never shortened.
            style: TextStyle {
                ellipsis: None,
                ..text_style
            },
            cursor: if is_focused {
                Some(element.editor.display_cursor())
            } else {
                None
            },
            selection: if is_focused {
                element.editor.selection()
            } else {
                None
            },
            preedit_range: element.editor.preedit_range(),
            spans: Default::default(),
        };
        element
            .node
            .sync_text_info(ctx, &element.editor.display_text(), render_info);

        // Its text is all that changes: it is copied only then.
        if let Some(told) = ctx.get_accessible(element.node)
            && told.value.as_ref() == Some(element.editor.shared_text())
        {
            return;
        }
        let a11y_info = AccessibleInfo::new(accesskit::Role::MultilineTextInput)
            .with_shared_value(element.editor.shared_text())
            .with_action(accesskit::Action::Focus)
            .with_action(accesskit::Action::SetValue);
        ctx.set_accessible(element.node, a11y_info);
    }
}

pub struct TextAreaInner {
    node: Node,
    editor: Editor,
    caret: Node,
    /// Where the pointer is while it selects, in the window.
    drag: Option<(f32, f32)>,
    /// Where Up and Down aim for, and the caret they left: another caret
    /// starts from where it is.
    aim: Option<(usize, f32)>,
    last_click: Option<Instant>,
    click_count: u8,
}

impl TextAreaInner {
    pub fn new(node: Node, editor: Editor, caret: Node) -> Self {
        Self {
            node,
            editor,
            caret,
            drag: None,
            aim: None,
            last_click: None,
            click_count: 0,
        }
    }
}

impl TextAreaInner {
    /// The room for the text, in the window: left, top, width and height.
    fn viewport(&self, ctx: &Context) -> Option<[f32; 4]> {
        let c = self.node.get_computed(ctx)?;
        Some([
            c.x + c.padding.left,
            c.y + c.padding.top,
            (c.w - c.padding.left - c.padding.right).max(0.0),
            (c.h - c.padding.top - c.padding.bottom).max(0.0),
        ])
    }

    fn text_style(&self, ctx: &Context) -> TextStyle {
        if let Some(info) = self.node.get_text_userdata::<TextRenderInfo>(ctx) {
            info.style.clone()
        } else if let Some(style) = self.node.get_text_userdata::<TextStyle>(ctx) {
            style.clone()
        } else {
            TextStyle::default()
        }
    }

    /// The place in the text under a point of the window.
    fn index_at(&self, x: f32, y: f32, ctx: &Context) -> Option<usize> {
        let [left, top, w, h] = self.viewport(ctx)?;
        let scroll = self.node.get_constraints(ctx)?.scroll;
        Some(crate::text::hit_test_text(
            Some(self.node),
            &self.editor.display_text(),
            &self.text_style(ctx),
            w,
            h,
            x - left + scroll.x,
            y - top + scroll.y,
            &ctx.text_context,
            &[],
        ))
    }

    /// Moves the caret `lines` lines down, or up when negative, as they are
    /// drawn. Whether there was a line to go to.
    fn move_by_lines(&mut self, lines: isize, extend: bool, ctx: &Context) -> bool {
        let Some([_, _, w, _]) = self.viewport(ctx) else {
            return false;
        };
        let from = self.editor.cursor();
        let aim = self.aim.filter(|aim| aim.0 == from).map(|aim| aim.1);
        let to = crate::text::move_by_lines(
            Some(self.node),
            self.editor.text(),
            &self.text_style(ctx),
            w,
            from,
            aim,
            lines,
            &ctx.text_context,
            &[],
        );
        let anchor = self.editor.selection_anchor().unwrap_or(from);
        self.editor.set_selection_anchor(extend.then_some(anchor));
        let Some((index, x)) = to else {
            return false;
        };
        self.editor.set_cursor(index);
        self.aim = Some((index, x));
        true
    }

    /// Moves the caret by as many lines as show, or to the end of the text
    /// when it is on its last line.
    fn move_by_page(&mut self, down: bool, extend: bool, ctx: &Context) {
        let Some([_, _, w, h]) = self.viewport(ctx) else {
            return;
        };
        let (_, _, line) = crate::text::get_cursor_geometry(
            Some(self.node),
            self.editor.text(),
            &self.text_style(ctx),
            w,
            self.editor.cursor(),
            &ctx.text_context,
            &[],
        );
        let lines = (h / line.max(1.0)).floor().max(1.0) as isize;
        if !self.move_by_lines(if down { lines } else { -lines }, extend, ctx) {
            if down {
                self.editor.move_to_end(extend);
            } else {
                self.editor.move_to_start(extend);
            }
        }
    }

    /// Selects up to the pointer, or up to the edge it went past: what is
    /// hidden is reached by scrolling to it.
    fn select_to_pointer(&mut self, ctx: &Context) {
        let (Some((x, y)), Some([left, top, w, h])) = (self.drag, self.viewport(ctx)) else {
            return;
        };
        // Of the last pixel: the edge itself is already the next line's.
        let x = x.clamp(left, left + w);
        let y = y.clamp(top, top + (h - 1.0).max(0.0));
        let Some(index) = self.index_at(x, y, ctx) else {
            return;
        };
        if self.editor.selection_anchor().is_none() {
            self.editor.set_selection_anchor(Some(self.editor.cursor()));
        }
        self.editor.set_cursor(index);
    }

    /// Scrolls toward a pointer held past an edge, faster the further it is.
    /// Whether it moved.
    fn scroll_to_pointer(&mut self, dt: f32, ctx: &mut Context) -> bool {
        /// How much of the distance past the edge is scrolled in a second.
        const SPEED: f32 = 10.0;
        const FASTEST: f32 = 3000.0;
        let (Some((x, y)), Some([left, top, w, h])) = (self.drag, self.viewport(ctx)) else {
            return false;
        };
        let Some(scroll) = self.node.get_constraints(ctx).map(|c| c.scroll) else {
            return false;
        };
        let measured = crate::text::measure_text(
            Some(self.node),
            &self.editor.display_text(),
            &self.text_style(ctx),
            w,
            h,
            &ctx.text_context,
            &[],
        );
        // The first tick after a rest counts the rest too.
        let dt = dt.min(0.05);
        let step = |at: f32, from: f32, room: f32, held: f32, held_in: f32| {
            let past = (at - from).min(0.0) + (at - from - room).max(0.0);
            let speed = (past * SPEED).clamp(-FASTEST, FASTEST);
            if past == 0.0 {
                held
            } else {
                (held + speed * dt).clamp(0.0, (held_in - room).max(0.0))
            }
        };
        let to_x = step(x, left, w, scroll.x, measured.computed_width);
        let to_y = step(y, top, h, scroll.y, measured.computed_height);
        if to_x == scroll.x && to_y == scroll.y {
            return false;
        }
        self.node.update_constraints(ctx, |c| {
            c.scroll.x = to_x;
            c.scroll.y = to_y;
        });
        true
    }
}

impl View<String> for TextArea {
    type Element = TextAreaInner;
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
            c.overflow = Overflow::Scroll;
        });
        ctx.layout.set_text_width(node.0, Some(DEFAULT_WIDTH));

        self.apply_custom_style(ctx, node);

        let mut inner = TextAreaInner::new(node, editor, caret);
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
        let mut emitted_msg: Option<String> = None;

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
                // Its scrollbar is over the text, and selects nothing.
                let is_hit = hit_nodes.contains(&element.node)
                    && ctx.scrollbar_at(element.node, x, y).is_none();

                if pressed {
                    if is_hit {
                        ctx.request_focus(element.node);
                        handled = EventResult::Handled;

                        if let Some(index) = element.index_at(x, y, ctx) {
                            let shift = ctx.modifiers().shift_key();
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
                                element.editor.select_all();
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
                        element.drag = Some((x, y));
                        ctx.drag_claimed = true;
                    }
                } else {
                    element.drag = None;
                }
            }
            Event::CursorMoved { x, y, .. } if element.drag.is_some() => {
                element.drag = Some((x, y));
                element.select_to_pointer(ctx);
                ctx.request_frame();
            }
            Event::Tick { dt } if element.drag.is_some() => {
                if element.scroll_to_pointer(dt, ctx) {
                    element.select_to_pointer(ctx);
                    ctx.request_frame();
                }
            }
            Event::Ime(ref ime) => {
                let is_focused = Some(element.node) == ctx.focused_node();
                if is_focused {
                    match ime {
                        Ime::Enabled => {}
                        Ime::Preedit(text, cursor) => {
                            element.editor.set_ime_preedit(text.clone(), *cursor);
                            ctx.request_frame();
                            handled = EventResult::Handled;
                        }
                        Ime::Commit(text) => {
                            element.editor.commit_ime(text);
                            emitted_msg = Some(element.editor.text().to_string());
                            ctx.request_frame();
                            handled = EventResult::Handled;
                        }
                        Ime::Disabled => {
                            element.editor.set_ime_preedit(String::new(), None);
                            ctx.request_frame();
                        }
                        Ime::DeleteSurrounding { .. } => {
                            eprintln!("[mtk(ime)]: Not supported yet {ime:?}")
                        }
                    }
                }
            }
            Event::Paste {
                ref text,
                focused_node,
            } => {
                let is_focused = focused_node.as_ref() == Some(&element.node)
                    || (focused_node.is_none() && Some(element.node) == ctx.focused_node());
                if is_focused {
                    element.editor.insert(text);
                    emitted_msg = Some(element.editor.display_text().to_string());
                    handled = EventResult::Handled;
                    ctx.request_frame();
                }
            }
            Event::KeyboardInput { ref event, .. } => {
                let is_focused = Some(element.node) == ctx.focused_node();
                if is_focused && event.state.is_pressed() {
                    let shift = ctx.modifiers().shift_key();
                    let ctrl_alt = ctx.modifiers().control_key()
                        || ctx.modifiers().alt_key()
                        || ctx.modifiers().meta_key();

                    match event.logical_key.as_ref() {
                        Key::Named(NamedKey::ArrowLeft) => {
                            if ctrl_alt {
                                element.editor.move_word_left(shift);
                            } else {
                                element.editor.move_left(shift);
                            }
                            handled = EventResult::Handled;
                            ctx.request_frame();
                        }
                        Key::Named(NamedKey::ArrowRight) => {
                            if ctrl_alt {
                                element.editor.move_word_right(shift);
                            } else {
                                element.editor.move_right(shift);
                            }
                            handled = EventResult::Handled;
                            ctx.request_frame();
                        }
                        Key::Named(NamedKey::ArrowUp) => {
                            element.move_by_lines(-1, shift, ctx);
                            handled = EventResult::Handled;
                            ctx.request_frame();
                        }
                        Key::Named(NamedKey::ArrowDown) => {
                            element.move_by_lines(1, shift, ctx);
                            handled = EventResult::Handled;
                            ctx.request_frame();
                        }
                        Key::Named(NamedKey::Home) => {
                            if ctrl_alt {
                                element.editor.move_to_start(shift);
                            } else {
                                element.editor.move_line_start(shift);
                            }
                            handled = EventResult::Handled;
                            ctx.request_frame();
                        }
                        Key::Named(NamedKey::End) => {
                            if ctrl_alt {
                                element.editor.move_to_end(shift);
                            } else {
                                element.editor.move_line_end(shift);
                            }
                            handled = EventResult::Handled;
                            ctx.request_frame();
                        }
                        Key::Named(NamedKey::PageUp) => {
                            element.move_by_page(false, shift, ctx);
                            handled = EventResult::Handled;
                            ctx.request_frame();
                        }
                        Key::Named(NamedKey::PageDown) => {
                            element.move_by_page(true, shift, ctx);
                            handled = EventResult::Handled;
                            ctx.request_frame();
                        }
                        Key::Named(NamedKey::Backspace) => {
                            if ctrl_alt {
                                element.editor.delete_word_backward();
                            } else {
                                element.editor.delete_backward();
                            }
                            emitted_msg = Some(element.editor.display_text().to_string());
                            handled = EventResult::Handled;
                            ctx.request_frame();
                        }
                        Key::Named(NamedKey::Delete) => {
                            if ctrl_alt {
                                element.editor.delete_word_forward();
                            } else {
                                element.editor.delete_forward();
                            }
                            emitted_msg = Some(element.editor.display_text().to_string());
                            handled = EventResult::Handled;
                            ctx.request_frame();
                        }
                        Key::Named(NamedKey::Enter) => {
                            element.editor.insert("\n");
                            emitted_msg = Some(element.editor.display_text().to_string());
                            handled = EventResult::Handled;
                            ctx.request_frame();
                        }
                        Key::Named(NamedKey::Tab) => {
                            if ctrl_alt {
                                handled = EventResult::Ignored;
                            } else if self.captures_tab {
                                element.editor.insert("    ");
                                emitted_msg = Some(element.editor.display_text().to_string());
                                handled = EventResult::Handled;
                                ctx.request_frame();
                            } else {
                                if shift {
                                    ctx.focus_prev();
                                } else {
                                    ctx.focus_next();
                                }
                                handled = EventResult::Handled;
                            }
                        }
                        Key::Character(s) if ctrl_alt && (s == "a" || s == "A") => {
                            element.editor.select_all();
                            handled = EventResult::Handled;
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
                            handled = EventResult::Handled;
                        }
                        Key::Character(s) if ctrl_alt && (s == "x" || s == "X") => {
                            if let Some((start, end)) = element.editor.selection() {
                                let display_str = element.editor.display_text();
                                if start < display_str.len() && end <= display_str.len() {
                                    ctx.clipboard_copy(crate::ClipboardData::Text(
                                        display_str[start..end].to_string(),
                                    ));
                                    element.editor.delete_backward();
                                    emitted_msg = Some(element.editor.display_text().to_string());
                                }
                            }
                            handled = EventResult::Handled;
                            ctx.request_frame();
                        }
                        Key::Character(s) if ctrl_alt && (s == "z" || s == "Z") => {
                            if shift {
                                if element.editor.redo() {
                                    emitted_msg = Some(element.editor.display_text().to_string());
                                }
                            } else if element.editor.undo() {
                                emitted_msg = Some(element.editor.display_text().to_string());
                            }
                            handled = EventResult::Handled;
                            ctx.request_frame();
                        }
                        Key::Character(s) if ctrl_alt && (s == "y" || s == "Y") => {
                            if element.editor.redo() {
                                emitted_msg = Some(element.editor.display_text().to_string());
                            }
                            handled = EventResult::Handled;
                            ctx.request_frame();
                        }
                        Key::Character(s) if ctrl_alt && (s == "v" || s == "V") => {
                            ctx.request_clipboard_text();
                            if ctx.window.is_none()
                                && let Some(crate::ClipboardData::Text(pasted)) =
                                    ctx.clipboard_get()
                            {
                                element.editor.insert(&pasted);
                                emitted_msg = Some(element.editor.display_text().to_string());
                            }
                            handled = EventResult::Handled;
                            ctx.request_frame();
                        }
                        _ => {
                            if let Some(ref text) = event.text
                                && !text.is_empty()
                                && !ctrl_alt
                                && text.chars().all(|c| !c.is_control())
                            {
                                element.editor.insert(text.as_str());
                                emitted_msg = Some(element.editor.display_text().to_string());
                                handled = EventResult::Handled;
                                ctx.request_frame();
                            }
                        }
                    }
                }
            }
            Event::FocusLost { node } => {
                if node == element.node {
                    if ctx.focused_node() == Some(element.node) {
                        ctx.clear_focus();
                    }
                    element.editor.set_selection_anchor(None);
                    element.drag = None;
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
        // While the pointer selects, it alone says where to scroll.
        if element.drag.is_none()
            && (cursor_before != cursor_after || emitted_msg.is_some())
            && let Some(computed) = element.node.get_computed(ctx)
            && computed.w > 0.0
        {
            let constraints = element.node.get_constraints(ctx).unwrap_or_default();
            let inner_w = (computed.w - computed.padding.left - computed.padding.right).max(0.0);
            let inner_h = (computed.h - computed.padding.top - computed.padding.bottom).max(0.0);

            let text_style_for_scroll = element.text_style(ctx);

            let (cx, cy, ch) = crate::text::get_cursor_geometry(
                Some(element.node),
                &element.editor.display_text(),
                &text_style_for_scroll,
                inner_w,
                cursor_after,
                &ctx.text_context,
                &[],
            );

            let measured = crate::text::measure_text(
                Some(element.node),
                &element.editor.display_text(),
                &text_style_for_scroll,
                inner_w,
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
    use crate::style::{Edges, LineHeight, Size, Style};

    const HEIGHT: f32 = 120.0;
    const PAD: f32 = 10.0;

    struct Area {
        view: TextArea,
        element: TextAreaInner,
        text: String,
        ctx: Context,
    }

    impl Area {
        /// Forty lines, scrolled to the middle.
        fn new(line_height: LineHeight) -> Area {
            let text_style = TextStyle::new().line_height(line_height).wrap(true);
            let view = text_area().style(
                Style::new()
                    .width(Size::px(300.0))
                    .height(Size::px(HEIGHT))
                    .padding(Edges::all(PAD))
                    .set_text_style(text_style),
            );
            let text: String = (0..40).map(|i| format!("Line number {i}\n")).collect();
            let mut ctx = Context::new();
            let element = view.build(&mut ctx);
            ctx.root_attach(element.node);
            let mut area = Area {
                view,
                element,
                text,
                ctx,
            };
            area.send(Event::Tick { dt: 0.01 });
            area.element
                .node
                .update_constraints(&mut area.ctx, |c| c.scroll.y = 300.0);
            area.layout();
            area
        }

        fn layout(&mut self) {
            self.ctx.compute_layout(400.0, 400.0);
        }

        fn send(&mut self, event: Event) {
            let (view, element) = (&self.view, &mut self.element);
            view.handle_event(element, &self.text, event, &mut self.ctx);
            self.layout();
        }

        fn press(&mut self, y: f32) {
            self.send(Event::MouseInput {
                button: winit::event::MouseButton::Left,
                pressed: true,
                x: 60.0,
                y,
                hit_nodes: vec![self.element.node],
            });
        }

        fn drag_to(&mut self, y: f32) {
            self.send(Event::CursorMoved {
                x: 60.0,
                y,
                delta_x: 0.0,
                delta_y: 0.0,
                hit_nodes: vec![self.element.node],
            });
        }

        fn scroll(&self) -> f32 {
            let constraints = self.element.node.get_constraints(&self.ctx);
            constraints.unwrap().scroll.y
        }
    }

    #[test]
    fn a_drag_inside_does_not_scroll() {
        for line_height in [LineHeight::Auto, LineHeight::Relative(1.8)] {
            let mut area = Area::new(line_height);
            area.press(60.0);
            let start = area.scroll();
            for y in [50.0, 40.0, 70.0, 45.0, PAD + 1.0, 80.0] {
                area.drag_to(y);
                assert_eq!(area.scroll(), start, "{line_height:?} at {y}");
            }
        }
    }

    #[test]
    fn a_drag_past_an_edge_scrolls_steadily() {
        for line_height in [LineHeight::Auto, LineHeight::Relative(1.8)] {
            let mut area = Area::new(line_height);
            area.press(60.0);
            let start = area.scroll();
            // The time it is held there counts, not how much it moves.
            for y in [-20.0, -21.0, -20.0, -22.0] {
                area.drag_to(y);
            }
            assert_eq!(area.scroll(), start);

            let mut steps = Vec::new();
            let mut last = start;
            for _ in 0..10 {
                area.send(Event::Tick { dt: 0.016 });
                steps.push(last - area.scroll());
                last = area.scroll();
            }
            assert!(steps[0] > 0.0, "{steps:?}");
            assert!(
                steps.iter().all(|s| (s - steps[0]).abs() < 0.01),
                "{steps:?}"
            );
            let up = area.element.editor.cursor();

            // As far as the text goes, both ways.
            for _ in 0..400 {
                area.send(Event::Tick { dt: 0.05 });
            }
            assert_eq!(area.scroll(), 0.0);
            assert!(area.element.editor.cursor() < up);
            area.drag_to(HEIGHT + 40.0);
            for _ in 0..400 {
                area.send(Event::Tick { dt: 0.05 });
            }
            let computed = area.element.node.get_computed(&area.ctx).unwrap();
            let end = computed.content_h - computed.h;
            assert!((area.scroll() - end).abs() < 1.5, "{} {end}", area.scroll());
            assert_eq!(area.element.editor.cursor(), area.text.len());
        }
    }

    /// However a text area is sized, a long line leaves its width alone: it
    /// scrolls in it, or wraps.
    #[test]
    fn a_long_line_does_not_widen_it() {
        use crate::style::FlexDirection::{self, Column, Row};
        let base = || Style::new().padding(Edges::symmetric(6.0, 0.0));
        let setups: [(&str, FlexDirection, Style, f32); 5] = [
            ("unset", Row, base(), 192.0),
            ("unset", Column, base(), 192.0),
            ("grow", Row, base().flex_grow(1.0), 260.0),
            ("fill", Column, base().width(Size::Fill), 260.0),
            ("fixed", Row, base().width(Size::px(80.0)), 80.0),
        ];
        let text = "words that go on and on ".repeat(10);
        for (name, direction, style, width) in setups {
            for wrap in [false, true] {
                let mut ctx = Context::new();
                let root = ctx.create_node();
                Style::new()
                    .width(Size::px(260.0))
                    .height(Size::px(400.0))
                    .align_items(crate::style::AlignItems::Start)
                    .flex_direction(direction)
                    .apply_to_node(&mut ctx, root);
                ctx.root_attach(root);
                let style = style.clone().set_text_style(TextStyle::new().wrap(wrap));
                let view = text_area().style(style);
                let mut element = view.build(&mut ctx);
                root.append(&mut ctx, element.node);
                view.handle_event(&mut element, &text, Event::Tick { dt: 0.01 }, &mut ctx);
                ctx.compute_layout(400.0, 400.0);
                let c = element.node.get_computed(&ctx).unwrap();
                let case = format!("{name}, {direction:?}, wrap {wrap}");
                assert_eq!(c.w, width, "{case}");
                if wrap {
                    // As tall as its lines at that width.
                    assert!(c.h > 40.0 && c.content_h <= c.h + 1.0, "{case}: {c:?}");
                } else {
                    assert!(c.content_w > c.w + 100.0, "{case}: {c:?}");
                }
                view.teardown(&mut ctx, &mut element);
            }
        }
    }

    /// A box around wrapped text is as tall as the text at the width inside its
    /// padding and border.
    #[test]
    fn padded_wrapped_text_is_as_tall_as_its_lines() {
        use crate::style::FlexDirection::{Column, Row};
        let style = TextStyle::new().wrap(true);
        for direction in [Row, Column] {
            for (width, padding, border) in [(80.0, 0.0, 0.0), (80.0, 20.0, 0.0), (192.0, 6.0, 3.0)]
            {
                let mut ctx = Context::new();
                let root = ctx.create_node();
                Style::new()
                    .width(Size::px(260.0))
                    .height(Size::px(2000.0))
                    .align_items(crate::style::AlignItems::Start)
                    .flex_direction(direction)
                    .apply_to_node(&mut ctx, root);
                ctx.root_attach(root);
                let node = ctx.create_node();
                let text = "words that go on and on ".repeat(10);
                node.set_text_with_userdata(&mut ctx, &text, style.clone());
                Style::new()
                    .width(Size::px(width))
                    .padding(Edges::all(padding))
                    .border(border, crate::rgb!(0, 0, 0))
                    .set_text_style(style.clone())
                    .apply_to_node(&mut ctx, node);
                root.append(&mut ctx, node);
                ctx.compute_layout(400.0, 2000.0);
                let around = 2.0 * (padding + border);
                let lines = crate::text::measure_text(
                    None,
                    &text,
                    &style,
                    width - around,
                    f32::INFINITY,
                    &ctx.text_context,
                    &[],
                );
                let h = node.get_computed(&ctx).unwrap().h;
                let needed = lines.computed_height + around;
                assert!((h - needed).abs() < 2.0, "{width} {padding}: {h} {needed}");
            }
        }
    }

    /// A frame, a caret that moves and a selection do not lay the page out
    /// again; a letter does.
    #[test]
    fn test_only_edits_lay_out() {
        let mut ctx = Context::new();
        let view = text_area();
        let mut element = view.build(&mut ctx);
        let node = element.node;
        ctx.root_attach(node);
        ctx.request_focus(node);
        let state = "some words\nand more".to_string();
        let mut send = |event, ctx: &mut Context| {
            let edited = view.handle_event(&mut element, &state, event, ctx).1;
            let lays_out = ctx.has_dirties();
            let draws = ctx.dirty_text.contains(&node);
            ctx.compute_layout(300.0, 200.0);
            ctx.dirty_text.clear();
            (edited.is_some(), lays_out, draws)
        };
        let key = |key| Event::KeyboardInput {
            event: crate::ui::KeyEvent::new(key, winit::event::ElementState::Pressed),
            is_synthetic: false,
        };
        let tick = || Event::Tick { dt: 0.016 };
        send(tick(), &mut ctx);
        assert_eq!(send(tick(), &mut ctx), (false, false, false));
        let left = key(Key::Named(NamedKey::ArrowLeft));
        assert_eq!(send(left, &mut ctx), (false, false, true));
        ctx.modifiers = winit::keyboard::ModifiersState::CONTROL;
        let all = key(Key::Character("a".into()));
        assert_eq!(send(all, &mut ctx), (false, false, true));
        ctx.modifiers = Default::default();
        let typed = Event::Ime(Ime::Commit("x".into()));
        assert_eq!(send(typed, &mut ctx), (true, true, true));
    }

    /// Up and Down go through every line as it is drawn, one at a time, and
    /// come back the same way; a page is several.
    #[test]
    fn test_the_caret_moves_by_drawn_lines() {
        let text = "one two three four five six seven eight nine ten\n\n\
            \u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9} accents here\n\
            averyveryverylongwordthatdoesnotfitatall and more\nend";
        for wrap in [true, false] {
            for width in [70.0, 130.0, 400.0] {
                let mut ctx = Context::new();
                let style = TextStyle::new().wrap(wrap);
                let view = text_area().style(
                    Style::new()
                        .width(Size::px(width))
                        .height(Size::px(60.0))
                        .set_text_style(style.clone()),
                );
                let mut element = view.build(&mut ctx);
                let node = element.node;
                ctx.root_attach(node);
                ctx.request_focus(node);
                let state = text.to_string();
                view.handle_event(&mut element, &state, Event::Tick { dt: 0.01 }, &mut ctx);
                ctx.compute_layout(500.0, 500.0);
                let place = |element: &TextAreaInner, ctx: &Context| {
                    let at = element.editor.cursor();
                    crate::text::get_cursor_geometry(
                        Some(node),
                        text,
                        &style,
                        width,
                        at,
                        &ctx.text_context,
                        &[],
                    )
                };
                let lines = {
                    let mut cx = ctx.text_context.lock().unwrap();
                    let entry = cx.get_or_create_layout(Some(node), text, &style, width, &[]);
                    entry.layout.line_count()
                };
                let press = |key, element: &mut TextAreaInner, ctx: &mut Context| {
                    let event = Event::KeyboardInput {
                        event: crate::ui::KeyEvent::new(
                            Key::Named(key),
                            winit::event::ElementState::Pressed,
                        ),
                        is_synthetic: false,
                    };
                    view.handle_event(element, &state, event, ctx);
                    ctx.compute_layout(500.0, 500.0);
                };
                let name = format!("wrap {wrap}, {width}");
                for start in [0, 4] {
                    element.editor.set_cursor(start);
                    let (x, mut y, h) = place(&element, &ctx);
                    let mut stops = vec![start];
                    for line in 1..lines {
                        press(NamedKey::ArrowDown, &mut element, &mut ctx);
                        let (to_x, to_y, _) = place(&element, &ctx);
                        assert!((to_y - y - h).abs() < 1.5, "{name}: {line} {y} {to_y}");
                        assert!(to_x < x + 8.0, "{name}: {line} {x} {to_x}");
                        y = to_y;
                        stops.push(element.editor.cursor());
                    }
                    press(NamedKey::ArrowDown, &mut element, &mut ctx);
                    assert_eq!(element.editor.cursor(), stops[lines - 1], "{name}");
                    for stop in stops.iter().rev().skip(1) {
                        press(NamedKey::ArrowUp, &mut element, &mut ctx);
                        assert_eq!(element.editor.cursor(), *stop, "{name}: {stops:?}");
                    }
                    let page = (60.0 / h) as usize;
                    press(NamedKey::PageDown, &mut element, &mut ctx);
                    assert_eq!(
                        element.editor.cursor(),
                        stops[page.min(lines - 1)],
                        "{name}"
                    );
                }
                for _ in 0..lines + 1 {
                    press(NamedKey::PageDown, &mut element, &mut ctx);
                }
                assert_eq!(element.editor.cursor(), text.len(), "{name}");
                ctx.modifiers = winit::keyboard::ModifiersState::SHIFT;
                for _ in 0..lines + 1 {
                    press(NamedKey::PageUp, &mut element, &mut ctx);
                }
                assert_eq!(element.editor.selection(), Some((0, text.len())), "{name}");
            }
        }
    }
}
