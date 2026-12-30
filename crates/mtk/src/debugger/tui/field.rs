//! A line of text to type, edited as in the program's own text fields: both
//! keep it in an [`Editor`].

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;

use crate::ui::widgets::Editor;

#[derive(Default)]
pub(super) struct TextField {
    editor: Editor,
}

impl TextField {
    /// A field with all of `text` selected: typing replaces it.
    pub(super) fn new(text: &str) -> Self {
        let mut editor = Editor::new();
        editor.set_text(text);
        editor.select_all();
        Self { editor }
    }

    pub(super) fn text(&self) -> &str {
        self.editor.text()
    }

    /// Returns whether the text changed.
    pub(super) fn on_key(&mut self, key: KeyEvent) -> bool {
        let before = self.text().to_string();
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let ctrl = is_command(key);
        let editor = &mut self.editor;
        match key.code {
            KeyCode::Left if ctrl => editor.move_word_left(shift),
            KeyCode::Left => editor.move_left(shift),
            KeyCode::Right if ctrl => editor.move_word_right(shift),
            KeyCode::Right => editor.move_right(shift),
            KeyCode::Home => editor.move_to_start(shift),
            KeyCode::End => editor.move_to_end(shift),
            KeyCode::Backspace if ctrl => editor.delete_word_backward(),
            KeyCode::Backspace => editor.delete_backward(),
            KeyCode::Delete if ctrl => editor.delete_word_forward(),
            KeyCode::Delete => editor.delete_forward(),
            // Many terminals send Ctrl+Backspace as Ctrl+H.
            KeyCode::Char('h' | 'w') if ctrl => editor.delete_word_backward(),
            KeyCode::Char('a') if ctrl => editor.select_all(),
            // With Shift, terminals that tell of it send a capital.
            KeyCode::Char('Z' | 'y') if ctrl => {
                editor.redo();
            }
            KeyCode::Char('z') if ctrl => {
                if shift {
                    editor.redo();
                } else {
                    editor.undo();
                }
            }
            KeyCode::Char(c) if !ctrl => editor.insert_char(c),
            _ => {}
        }
        self.text() != before
    }

    /// Puts `text` in at once, on one line. Returns whether the text changed.
    pub(super) fn paste(&mut self, text: &str) -> bool {
        let before = self.text().to_string();
        let line: String = text
            .trim()
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        if !line.is_empty() {
            self.editor.insert(&line);
        }
        self.text() != before
    }

    /// The text with its selection and its cursor.
    pub(super) fn spans(&self) -> Vec<Span<'static>> {
        let text = self.text();
        let cursor = self.editor.cursor();
        let selection = self.editor.selection().unwrap_or((cursor, cursor));
        // The cursor covers the character after it, or a space at the end.
        let covered = text[cursor..].chars().next();
        let after = cursor + covered.map_or(0, char::len_utf8);

        let mut cuts = vec![0, selection.0, selection.1, cursor, after, text.len()];
        cuts.sort_unstable();
        cuts.dedup();
        let on_cursor = Style::default().fg(Color::Black).bg(Color::Cyan);
        let mut spans: Vec<_> = cuts
            .windows(2)
            .map(|cut| {
                let style = if cut[0] == cursor {
                    on_cursor
                } else if (selection.0..selection.1).contains(&cut[0]) {
                    Style::default().add_modifier(Modifier::REVERSED)
                } else {
                    Style::default().add_modifier(Modifier::UNDERLINED)
                };
                Span::styled(text[cut[0]..cut[1]].to_string(), style)
            })
            .collect();
        if covered.is_none() {
            spans.push(Span::styled(" ", on_cursor));
        }
        spans
    }
}

/// Whether Ctrl is held for a command. AltGr, which types characters such as
/// `#`, reads as Ctrl and Alt together on Windows.
pub(super) fn is_command(key: KeyEvent) -> bool {
    key.modifiers.contains(KeyModifiers::CONTROL) && !key.modifiers.contains(KeyModifiers::ALT)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: KeyModifiers = KeyModifiers::NONE;
    const SHIFT: KeyModifiers = KeyModifiers::SHIFT;
    const CTRL: KeyModifiers = KeyModifiers::CONTROL;

    fn press(field: &mut TextField, code: KeyCode, modifiers: KeyModifiers) -> bool {
        field.on_key(KeyEvent::new(code, modifiers))
    }

    /// The text as drawn, with the cursor between brackets.
    fn drawn(field: &TextField) -> String {
        let show = |span: Span<'static>| match span.style.bg {
            Some(_) => format!("[{}]", span.content),
            None => span.content.into_owned(),
        };
        field.spans().into_iter().map(show).collect()
    }

    #[test]
    fn test_typing_replaces_then_edits_anywhere() {
        let mut field = TextField::new("50%");
        assert!(press(&mut field, KeyCode::Char('1'), NONE));
        assert!(press(&mut field, KeyCode::Char('x'), NONE));
        assert_eq!(drawn(&field), "1x[ ]");
        assert!(!press(&mut field, KeyCode::Left, NONE), "only moves");
        assert!(press(&mut field, KeyCode::Char('é'), NONE));
        assert_eq!(drawn(&field), "1é[x]");
        assert!(press(&mut field, KeyCode::Delete, NONE));
        press(&mut field, KeyCode::Left, NONE);
        assert_eq!(drawn(&field), "1[é]");
        press(&mut field, KeyCode::Home, NONE);
        assert!(!press(&mut field, KeyCode::Backspace, NONE));
        assert_eq!(drawn(&field), "[1]é");
    }

    #[test]
    fn test_an_arrow_keeps_the_value_to_edit_it() {
        let mut field = TextField::new("12px");
        press(&mut field, KeyCode::Left, NONE);
        press(&mut field, KeyCode::Char('3'), NONE);
        assert_eq!(field.text(), "312px");
        let mut field = TextField::new("12px");
        press(&mut field, KeyCode::Right, NONE);
        press(&mut field, KeyCode::Backspace, NONE);
        assert_eq!(field.text(), "12p");
    }

    #[test]
    fn test_words_selection_and_undo() {
        let mut field = TextField::new("8px 12px");
        press(&mut field, KeyCode::End, NONE);
        press(&mut field, KeyCode::Left, CTRL);
        assert_eq!(drawn(&field), "8px [1]2px");
        press(&mut field, KeyCode::End, SHIFT);
        assert!(press(&mut field, KeyCode::Char('4'), NONE));
        assert_eq!(field.text(), "8px 4");
        for delete in [
            KeyEvent::new(KeyCode::Backspace, CTRL),
            KeyEvent::new(KeyCode::Char('h'), CTRL),
        ] {
            assert!(field.on_key(delete));
            assert_eq!(field.text(), "8px ");
            assert!(press(&mut field, KeyCode::Char('z'), CTRL));
            assert_eq!(field.text(), "8px 4");
        }
        assert!(press(&mut field, KeyCode::Char('y'), CTRL));
        assert_eq!(field.text(), "8px ");
        press(&mut field, KeyCode::Char('a'), CTRL);
        assert!(press(&mut field, KeyCode::Backspace, NONE));
        assert_eq!(field.text(), "");
        assert!(
            !press(&mut field, KeyCode::Char('k'), CTRL),
            "no such command"
        );
        assert!(press(
            &mut field,
            KeyCode::Char('#'),
            CTRL | KeyModifiers::ALT
        ));
        assert_eq!(field.text(), "#");
    }

    #[test]
    fn test_pasting_makes_one_line() {
        let mut field = TextField::new("old");
        assert!(field.paste("  1px\n2px\n"));
        assert_eq!(field.text(), "1px 2px");
        assert!(!field.paste("\n"));
    }
}
