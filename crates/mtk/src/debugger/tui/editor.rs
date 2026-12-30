//! Editing the selected element's style: a list of properties, and a field
//! whose value shows in the window as it is typed.

use crossterm::event::KeyCode;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use crate::debugger::{
    DebugCommand, DebugCommander, NodeDetails, Property, PropertyValue, StyleEdit,
};
use crate::effects::Effects;

const EDITED: Color = Color::Yellow;

#[derive(Default)]
pub(super) struct Editor {
    /// Which of [`Property::ALL`] is selected.
    cursor: usize,
    field: Option<Field>,
}

struct Field {
    text: String,
    /// The first key replaces the whole value, rather than adding to it.
    is_untouched: bool,
    /// The edit to go back to on Escape.
    before: Option<PropertyValue>,
    error: Option<String>,
}

/// What a key asks of the debugger.
#[derive(Debug, PartialEq)]
pub(super) enum Outcome {
    Stay,
    Close,
    /// To put on the clipboard.
    Copy(String),
}

impl Editor {
    pub(super) fn is_typing(&self) -> bool {
        self.field.is_some()
    }

    /// Another element was selected.
    pub(super) fn stop_typing(&mut self) {
        self.field = None;
    }

    fn property(&self) -> Property {
        Property::ALL[self.cursor]
    }

    pub(super) fn on_key(
        &mut self,
        key: KeyCode,
        node: &NodeDetails,
        commander: &DebugCommander,
    ) -> Outcome {
        let property = self.property();
        let send = |value| {
            commander.send(DebugCommand::EditStyle {
                node: node.id,
                property,
                value,
            });
        };
        if let Some(field) = &mut self.field {
            match key {
                // A wrong value was never shown: the last right one stays.
                KeyCode::Enter => self.field = None,
                KeyCode::Esc => {
                    send(field.before.take());
                    self.field = None;
                }
                KeyCode::Backspace | KeyCode::Char(_) => {
                    if let KeyCode::Char(c) = key {
                        if field.is_untouched {
                            field.text.clear();
                        }
                        field.text.push(c);
                    } else {
                        field.text.pop();
                    }
                    field.is_untouched = false;
                    match property.parse(&field.text) {
                        Ok(value) => {
                            field.error = None;
                            send(Some(value));
                        }
                        Err(error) => field.error = Some(error),
                    }
                }
                // To add to the value rather than replace it.
                KeyCode::Right | KeyCode::End => field.is_untouched = false,
                _ => {}
            }
            return Outcome::Stay;
        }

        let last = Property::ALL.len() - 1;
        match key {
            KeyCode::Up | KeyCode::Char('k') => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.cursor = (self.cursor + 1).min(last),
            KeyCode::Enter => {
                self.field = Some(Field {
                    text: value_of(node, property).to_string(),
                    is_untouched: true,
                    before: edit_of(node, property).map(|edit| edit.value.clone()),
                    error: None,
                });
            }
            KeyCode::Char('d') | KeyCode::Delete | KeyCode::Backspace => send(None),
            KeyCode::Char('R') => commander.send(DebugCommand::ResetStyle(node.id)),
            KeyCode::Char('y') if !node.edits.is_empty() => return Outcome::Copy(code(node)),
            KeyCode::Char('e') | KeyCode::Esc => return Outcome::Close,
            _ => {}
        }
        Outcome::Stay
    }

    pub(super) fn lines(&self, node: &NodeDetails) -> Vec<Line<'static>> {
        let mut lines = Vec::new();
        for (i, property) in Property::ALL.into_iter().enumerate() {
            let is_selected = i == self.cursor;
            let edit = edit_of(node, property);
            let mut spans = vec![Span::styled(
                format!(
                    "{} {:<12}",
                    if is_selected { "▸" } else { " " },
                    property.name()
                ),
                if is_selected {
                    Style::default().add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(Color::DarkGray)
                },
            )];
            let field = self.field.as_ref().filter(|_| is_selected);
            if let Some(field) = field {
                let style = if field.is_untouched {
                    Style::default().add_modifier(Modifier::REVERSED)
                } else {
                    Style::default().add_modifier(Modifier::UNDERLINED)
                };
                spans.push(Span::styled(field.text.clone(), style));
                spans.push(Span::raw("▏"));
            } else {
                spans.push(Span::styled(
                    value_of(node, property).to_string(),
                    match edit {
                        Some(_) => Style::default().fg(EDITED),
                        None => Style::default(),
                    },
                ));
            }
            if let Some(error) = field.and_then(|field| field.error.clone()) {
                spans.push(Span::styled(
                    format!("  {error}"),
                    Style::default().fg(Color::Red),
                ));
            } else if let Some(edit) = edit {
                spans.push(Span::styled(
                    format!("  was {}", edit.original),
                    Style::default().fg(Color::DarkGray),
                ));
            }
            lines.push(Line::from(spans));
        }
        lines
    }

    /// The line of the selected property.
    pub(super) fn cursor(&self) -> usize {
        self.cursor
    }
}

/// Which elements an edit changes, given how many come from the same line.
pub(super) fn title(node: &NodeDetails, made_there: usize) -> String {
    let who = match (node.source, made_there) {
        (None, _) => "this element only, as its line is not known".into(),
        (Some(_), 0 | 1) => "the only element of its line".into(),
        (Some(_), n) => format!("all {n} elements of its line"),
    };
    format!(" Edit {who} ")
}

fn edit_of(node: &NodeDetails, property: Property) -> Option<&StyleEdit> {
    node.edits.iter().find(|edit| edit.property == property)
}

fn value_of(node: &NodeDetails, property: Property) -> PropertyValue {
    match &node.effects {
        Some(effects) => property.of(&node.constraints, effects),
        None => property.of(&node.constraints, &Effects::default()),
    }
}

/// The edits as code, below the line they are for.
fn code(node: &NodeDetails) -> String {
    let mut code = match node.source {
        Some(source) => format!("// {}\n", source.link()),
        None => format!("// {}\n", node.name),
    };
    for edit in &node.edits {
        code += &edit.property.code(&edit.value);
        code += "\n";
    }
    code
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Context, Node};
    use std::sync::mpsc::{Receiver, channel};

    struct Window {
        ctx: Context,
        node: Node,
        editor: Editor,
        commander: DebugCommander,
        commands: Receiver<DebugCommand>,
    }

    impl Window {
        fn new() -> Self {
            let mut ctx = Context::new();
            let node = ctx.create_node();
            let (tx, commands) = channel();
            Self {
                ctx,
                node,
                editor: Editor::default(),
                commander: DebugCommander::new(tx, || {}),
                commands,
            }
        }

        /// Presses `key`, and has the window answer.
        fn press(&mut self, key: KeyCode) -> Outcome {
            let details = self.ctx.debug_node_details(self.node).unwrap();
            let outcome = self.editor.on_key(key, &details, &self.commander);
            for command in self.commands.try_iter() {
                match command {
                    DebugCommand::EditStyle {
                        node,
                        property,
                        value,
                    } => self.ctx.edit_style(node, property, value),
                    DebugCommand::ResetStyle(node) => self.ctx.reset_style(node),
                    _ => panic!("{command:?}"),
                }
            }
            outcome
        }

        fn typed(&mut self, text: &str) {
            for c in text.chars() {
                assert_eq!(self.press(KeyCode::Char(c)), Outcome::Stay);
            }
        }

        fn width(&self) -> String {
            self.node
                .get_constraints(&self.ctx)
                .unwrap()
                .width
                .to_string()
        }

        fn line(&self, i: usize) -> String {
            let details = self.ctx.debug_node_details(self.node).unwrap();
            self.editor.lines(&details)[i].to_string()
        }
    }

    #[test]
    fn test_a_value_shows_as_it_is_typed() {
        let mut window = Window::new();
        window.press(KeyCode::Enter);
        // Letters that are commands elsewhere are only text here.
        window.typed("50%");
        assert_eq!(window.width(), "50%");
        window.typed("e");
        assert_eq!(window.width(), "50%", "the last right value stays");
        assert!(window.line(0).contains("needs a length"));
        window.press(KeyCode::Backspace);
        window.press(KeyCode::Enter);
        assert!(!window.editor.is_typing());
        assert!(window.line(0).contains("50%  was fit"));

        // Changing one's mind goes back to the edit, not to the program's.
        window.press(KeyCode::Enter);
        window.typed("9");
        assert_eq!(window.width(), "9px");
        window.press(KeyCode::Esc);
        assert_eq!(window.width(), "50%");

        window.press(KeyCode::Char('d'));
        assert_eq!(window.width(), "fit");
        assert_eq!(window.press(KeyCode::Esc), Outcome::Close);
    }

    #[test]
    fn test_a_value_can_be_added_to() {
        let mut window = Window::new();
        window.press(KeyCode::Enter);
        window.typed("1");
        window.press(KeyCode::Enter);
        window.press(KeyCode::Enter);
        window.press(KeyCode::Backspace);
        window.press(KeyCode::Backspace);
        window.typed("2px");
        assert_eq!(window.width(), "12px");
    }

    #[test]
    fn test_edits_are_copied_as_code_and_reset() {
        let mut window = Window::new();
        assert_eq!(window.press(KeyCode::Char('y')), Outcome::Stay);
        window.press(KeyCode::Enter);
        window.typed("fill");
        window.press(KeyCode::Enter);
        window.press(KeyCode::Down);
        window.press(KeyCode::Enter);
        window.typed("20");
        window.press(KeyCode::Enter);
        assert_eq!(
            window.press(KeyCode::Char('y')),
            Outcome::Copy("// Node\n.width(Size::Fill)\n.height(20.0)\n".into())
        );
        window.press(KeyCode::Char('R'));
        assert_eq!(window.width(), "fit");
        assert_eq!(window.press(KeyCode::Char('y')), Outcome::Stay);
    }
}
