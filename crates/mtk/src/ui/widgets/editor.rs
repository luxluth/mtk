use crate::text::{common_prefix, common_suffix};
use std::ops::Range;
use std::sync::Arc;

/// Undo steps kept.
const HISTORY: usize = 128;

/// Bytes of the text that were replaced with others.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Edit {
    at: usize,
    removed: String,
    inserted: String,
}

/// What changed since a checkpoint, and where the caret was at it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Step {
    edits: Vec<Edit>,
    cursor: usize,
    selection_anchor: Option<usize>,
}

/// A headless text editor abstraction that manages the state of a single-line or multi-line text input.
///
/// It handles UTF-8 safe cursor navigation, text selection via an anchor system, and text mutations
/// such as insertions and backspace/delete operations. It is completely decoupled from rendering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Editor {
    /// The underlying text buffer. What shows it shares it, and an edit copies
    /// it once while they do.
    text: Arc<String>,
    /// The current byte-index of the cursor within the text buffer.
    cursor: usize,
    /// The byte-index where a text selection began. If [None], no text is currently selected.
    /// When selecting text (e.g. holding Shift), this remains fixed while the `cursor` moves.
    selection_anchor: Option<usize>,
    /// Temporary text being composed by the OS Input Method Editor (IME).
    ime_preedit: Option<(String, Option<(usize, usize)>)>,
    /// Target column offset preserved when navigating vertically across lines of varying length.
    preferred_col: Option<usize>,
    /// Undo history stack.
    undo_stack: Vec<Step>,
    /// Redo history stack.
    redo_stack: Vec<Step>,
    /// Tracks if continuous typing is being grouped into a single undo step.
    in_typing_group: bool,
}

impl Default for Editor {
    fn default() -> Self {
        Self::new()
    }
}

impl Editor {
    /// Creates a new, empty `Editor` state.
    pub fn new() -> Self {
        Self {
            text: Arc::default(),
            cursor: 0,
            selection_anchor: None,
            ime_preedit: None,
            preferred_col: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            in_typing_group: false,
        }
    }

    /// Pushes an undo checkpoint before mutating state.
    fn push_undo_checkpoint(&mut self) {
        let step = self.step(Vec::new());
        // Nothing changed since the last one.
        if self.undo_stack.last() != Some(&step) {
            self.undo_stack.push(step);
            if self.undo_stack.len() > HISTORY {
                self.undo_stack.remove(0);
            }
            self.redo_stack.clear();
        }
    }

    /// A step with the caret as it is.
    fn step(&self, edits: Vec<Edit>) -> Step {
        Step {
            edits,
            cursor: self.cursor,
            selection_anchor: self.selection_anchor,
        }
    }

    /// Every change of the text goes through here, to be undone.
    fn replace(&mut self, range: Range<usize>, with: &str) {
        if range.is_empty() && with.is_empty() {
            return;
        }
        // What was undone is of a text that is no more.
        self.redo_stack.clear();
        if let Some(step) = self.undo_stack.last_mut() {
            match step.edits.last_mut() {
                // Typing goes on where it was.
                Some(last) if range.is_empty() && last.at + last.inserted.len() == range.start => {
                    last.inserted.push_str(with);
                }
                _ => step.edits.push(Edit {
                    at: range.start,
                    removed: self.text[range.clone()].to_string(),
                    inserted: with.to_string(),
                }),
            }
        }
        Arc::make_mut(&mut self.text).replace_range(range, with);
    }

    fn restore(&mut self, cursor: usize, selection_anchor: Option<usize>) {
        self.cursor = cursor.min(self.text.len());
        self.selection_anchor = selection_anchor.map(|a| a.min(self.text.len()));
        self.preferred_col = None;
        self.ime_preedit = None;
    }

    /// Reverts the text buffer to the previous undo checkpoint.
    /// Returns `true` if an undo was performed, or `false` if the undo stack was empty.
    pub fn undo(&mut self) -> bool {
        self.in_typing_group = false;
        let Some(step) = self.undo_stack.pop() else {
            return false;
        };
        let text = Arc::make_mut(&mut self.text);
        for edit in step.edits.iter().rev() {
            text.replace_range(edit.at..edit.at + edit.inserted.len(), &edit.removed);
        }
        self.redo_stack.push(self.step(step.edits));
        self.restore(step.cursor, step.selection_anchor);
        true
    }

    /// Reapplies a previously undone change from the redo stack.
    /// Returns `true` if a redo was performed, or `false` if the redo stack was empty.
    pub fn redo(&mut self) -> bool {
        self.in_typing_group = false;
        let Some(step) = self.redo_stack.pop() else {
            return false;
        };
        let text = Arc::make_mut(&mut self.text);
        for edit in &step.edits {
            text.replace_range(edit.at..edit.at + edit.removed.len(), &edit.inserted);
        }
        self.undo_stack.push(self.step(step.edits));
        self.restore(step.cursor, step.selection_anchor);
        true
    }

    /// Returns `true` if there are undo steps available in the history stack.
    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    /// Returns `true` if there are redo steps available in the history stack.
    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    /// Clears both the undo and redo history stacks.
    pub fn clear_history(&mut self) {
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.in_typing_group = false;
    }

    /// Explicitly breaks typing grouping and forces the next mutation to create a new undo step.
    pub fn push_checkpoint(&mut self) {
        self.push_undo_checkpoint();
        self.in_typing_group = false;
    }

    /// Returns the underlying text buffer without any temporary IME composition.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Returns the text to be displayed on screen, which includes any active IME preedit text
    /// temporarily inserted at the cursor position.
    pub fn display_text(&self) -> Arc<String> {
        let Some((preedit_text, _)) = &self.ime_preedit else {
            return self.text.clone();
        };
        let mut display = String::with_capacity(self.text.len() + preedit_text.len());
        display.push_str(&self.text[..self.cursor]);
        display.push_str(preedit_text);
        display.push_str(&self.text[self.cursor..]);
        display.into()
    }

    /// The text buffer, to share it without a copy.
    pub(crate) fn shared_text(&self) -> &Arc<String> {
        &self.text
    }

    /// Sets the active IME preedit state. If `text` is empty, the preedit state is cleared.
    /// If starting a new composition while text is selected, the selected text is deleted first.
    pub fn set_ime_preedit(&mut self, text: String, cursor_pos: Option<(usize, usize)>) {
        if text.is_empty() {
            self.ime_preedit = None;
        } else {
            if self.ime_preedit.is_none() {
                self.delete_selection();
            }
            self.ime_preedit = Some((text, cursor_pos));
        }
    }

    /// Commits the given text from the IME, inserting it into the buffer and clearing preedit.
    pub fn commit_ime(&mut self, text: &str) {
        self.ime_preedit = None;
        self.insert(text);
    }

    /// Returns the byte range `(start, end)` of the active IME preedit within the `display_text`.
    /// Returns `None` if there is no active IME composition.
    pub fn preedit_range(&self) -> Option<(usize, usize)> {
        self.ime_preedit
            .as_ref()
            .map(|(text, _)| (self.cursor, self.cursor + text.len()))
    }

    /// Returns the current byte-index position of the cursor relative to the underlying text buffer.
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// Returns the cursor index mapped to the `display_text` string, accounting for
    /// any active IME preedit and its internal cursor position.
    pub fn display_cursor(&self) -> usize {
        if let Some((text, cursor_pos)) = &self.ime_preedit {
            if let Some((start, end)) = cursor_pos {
                let offset = if *end > 0 {
                    *end
                } else if *start > 0 {
                    *start
                } else {
                    text.len()
                };
                self.cursor + offset.min(text.len())
            } else {
                self.cursor + text.len()
            }
        } else {
            self.cursor
        }
    }

    /// Returns the active text selection as a tuple of `(start, end)` byte indices.
    /// The `start` is guaranteed to be less than or equal to `end`.
    /// Returns `None` if no text is selected.
    pub fn selection(&self) -> Option<(usize, usize)> {
        self.selection_anchor.and_then(|anchor| {
            if anchor < self.cursor {
                Some((anchor, self.cursor))
            } else if anchor > self.cursor {
                Some((self.cursor, anchor))
            } else {
                None
            }
        })
    }

    /// Returns `true` if the text buffer is completely empty.
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// Replaces the entire text buffer with the given string, clearing any selection
    /// and moving the cursor to the end of the new text.
    pub fn set_text(&mut self, text: &str) {
        let (old, new) = (self.text.as_bytes(), text.as_bytes());
        let mut start = common_prefix(old, new);
        while !text.is_char_boundary(start) || !self.text.is_char_boundary(start) {
            start -= 1;
        }
        let mut same = common_suffix(&old[start..], &new[start..]);
        while !text.is_char_boundary(text.len() - same)
            || !self.text.is_char_boundary(self.text.len() - same)
        {
            same -= 1;
        }
        self.replace(
            start..self.text.len() - same,
            &text[start..text.len() - same],
        );
        self.cursor = self.text.len();
        self.selection_anchor = None;
    }

    /// Sets the cursor position directly.
    pub fn set_cursor(&mut self, cursor: usize) {
        self.cursor = cursor.min(self.text.len());
    }

    /// Gets the selection anchor directly.
    pub fn selection_anchor(&self) -> Option<usize> {
        self.selection_anchor
    }

    /// Sets the selection anchor directly.
    pub fn set_selection_anchor(&mut self, anchor: Option<usize>) {
        if let Some(a) = anchor {
            self.selection_anchor = Some(a.min(self.text.len()));
        } else {
            self.selection_anchor = None;
        }
    }

    /// Inserts a string at the current cursor position.
    /// If there is an active selection, the selected text is deleted first.
    pub fn insert(&mut self, text: &str) {
        self.push_undo_checkpoint();
        self.in_typing_group = false;
        self.delete_selection();
        self.replace(self.cursor..self.cursor, text);
        self.cursor += text.len();
    }

    /// Inserts a single character at the current cursor position.
    /// If there is an active selection, the selected text is deleted first.
    pub fn insert_char(&mut self, ch: char) {
        if self.selection_anchor.is_some() {
            self.push_undo_checkpoint();
            self.in_typing_group = false;
            self.delete_selection();
        } else if ch.is_alphanumeric() {
            if !self.in_typing_group {
                self.push_undo_checkpoint();
                self.in_typing_group = true;
            }
        } else {
            self.push_undo_checkpoint();
            self.in_typing_group = false;
        }
        self.replace(self.cursor..self.cursor, ch.encode_utf8(&mut [0; 4]));
        self.cursor += ch.len_utf8();
    }

    /// Deletes the character immediately preceding the cursor (Backspace).
    /// If there is an active selection, deletes the selection instead.
    pub fn delete_backward(&mut self) {
        self.push_undo_checkpoint();
        self.in_typing_group = false;
        if self.delete_selection() {
            return;
        }
        if self.cursor > 0 {
            let prev_char = self.text[..self.cursor].chars().next_back().unwrap();
            let len = prev_char.len_utf8();
            self.replace(self.cursor - len..self.cursor, "");
            self.cursor -= len;
        }
    }

    /// Deletes the character immediately following the cursor (Delete).
    /// If there is an active selection, deletes the selection instead.
    pub fn delete_forward(&mut self) {
        self.push_undo_checkpoint();
        self.in_typing_group = false;
        if self.delete_selection() {
            return;
        }
        if let Some(next) = self.text[self.cursor..].chars().next() {
            self.replace(self.cursor..self.cursor + next.len_utf8(), "");
        }
    }

    /// Deletes the word immediately preceding the cursor (Ctrl+Backspace).
    /// If there is an active selection, deletes the selection instead.
    pub fn delete_word_backward(&mut self) {
        self.push_undo_checkpoint();
        self.in_typing_group = false;
        if self.delete_selection() {
            return;
        }
        let end = self.cursor;
        self.step_word_left();
        let start = self.cursor;
        if start < end {
            self.replace(start..end, "");
        }
    }

    /// Deletes the word immediately following the cursor (Ctrl+Delete).
    /// If there is an active selection, deletes the selection instead.
    pub fn delete_word_forward(&mut self) {
        self.push_undo_checkpoint();
        self.in_typing_group = false;
        if self.delete_selection() {
            return;
        }
        let start = self.cursor;
        self.step_word_right();
        let end = self.cursor;
        if start < end {
            self.replace(start..end, "");
            self.cursor = start; // Cursor stays at start, text shrinks
        }
    }

    /// Deletes the currently selected text.
    /// Returns `true` if text was actually deleted, or `false` if there was no selection.
    pub fn delete_selection(&mut self) -> bool {
        if let Some((start, end)) = self.selection()
            && start != end
        {
            self.replace(start..end, "");
            self.cursor = start;
            self.selection_anchor = None;
            return true;
        }
        self.selection_anchor = None;
        false
    }

    /// Selects the entire text buffer.
    pub fn select_all(&mut self) {
        self.in_typing_group = false;
        self.selection_anchor = Some(0);
        self.cursor = self.text.len();
    }

    /// Moves the cursor one character to the left.
    /// If `shift` is true, extends the selection.
    /// If `shift` is false and there is a selection, jumps to the start of the selection.
    pub fn move_left(&mut self, shift: bool) {
        self.in_typing_group = false;
        if shift {
            if self.selection_anchor.is_none() {
                self.selection_anchor = Some(self.cursor);
            }
            self.step_left();
        } else {
            if let Some((start, end)) = self.selection()
                && start != end
            {
                self.cursor = start;
                self.selection_anchor = None;
                return;
            }
            self.selection_anchor = None;
            self.step_left();
        }
    }

    /// Moves the cursor one character to the right.
    /// If `shift` is true, extends the selection.
    /// If `shift` is false and there is a selection, jumps to the end of the selection.
    pub fn move_right(&mut self, shift: bool) {
        if shift {
            if self.selection_anchor.is_none() {
                self.selection_anchor = Some(self.cursor);
            }
            self.step_right();
        } else {
            if let Some((start, end)) = self.selection()
                && start != end
            {
                self.cursor = end;
                self.selection_anchor = None;
                return;
            }
            self.selection_anchor = None;
            self.step_right();
        }
    }

    /// Moves the cursor left by one word boundary.
    /// Skips over trailing non-alphanumeric characters, then skips all alphanumeric characters.
    pub fn move_word_left(&mut self, shift: bool) {
        if shift {
            if self.selection_anchor.is_none() {
                self.selection_anchor = Some(self.cursor);
            }
            self.step_word_left();
        } else {
            if let Some((start, end)) = self.selection()
                && start != end
            {
                self.cursor = start;
                self.selection_anchor = None;
                return;
            }
            self.selection_anchor = None;
            self.step_word_left();
        }
    }

    /// Moves the cursor right by one word boundary.
    /// Skips all alphanumeric characters, then stops before the next alphanumeric character.
    pub fn move_word_right(&mut self, shift: bool) {
        if shift {
            if self.selection_anchor.is_none() {
                self.selection_anchor = Some(self.cursor);
            }
            self.step_word_right();
        } else {
            if let Some((start, end)) = self.selection()
                && start != end
            {
                self.cursor = end;
                self.selection_anchor = None;
                return;
            }
            self.selection_anchor = None;
            self.step_word_right();
        }
    }

    /// Internal helper to step the cursor one character to the left.
    fn step_left(&mut self) {
        if self.cursor > 0 {
            let prev_char = self.text[..self.cursor].chars().next_back().unwrap();
            self.cursor -= prev_char.len_utf8();
        }
    }

    /// Internal helper to step the cursor one character to the right.
    fn step_right(&mut self) {
        if self.cursor < self.text.len() {
            let next_char = self.text[self.cursor..].chars().next().unwrap();
            self.cursor += next_char.len_utf8();
        }
    }

    /// Internal helper to step the cursor one word to the left.
    fn step_word_left(&mut self) {
        let mut chars = self.text[..self.cursor].chars().rev();
        let mut skipped_any = false;

        // Skip trailing non-alphanumeric chars
        for c in chars.by_ref() {
            if c.is_alphanumeric() {
                // The word's last character; the rest is skipped below.
                self.cursor -= c.len_utf8();
                skipped_any = true;
                break;
            } else {
                self.cursor -= c.len_utf8();
                skipped_any = true;
            }
        }

        // Now skip all alphanumeric chars
        for c in chars {
            if c.is_alphanumeric() {
                self.cursor -= c.len_utf8();
                skipped_any = true;
            } else {
                break;
            }
        }

        if !skipped_any {
            self.step_left(); // fallback
        }
    }

    /// Internal helper to step the cursor one word to the right.
    fn step_word_right(&mut self) {
        let mut chars = self.text[self.cursor..].chars();
        let mut skipped_any = false;

        // Skip alphanumeric chars first
        while let Some(c) = chars.next() {
            if c.is_alphanumeric() {
                self.cursor += c.len_utf8();
                skipped_any = true;
            } else {
                // If we found a non-alphanumeric, we stop and leave cursor before it
                // UNLESS we haven't skipped anything yet, in which case we skip non-alphanumeric
                if !skipped_any {
                    self.cursor += c.len_utf8();
                    skipped_any = true;
                    for next_c in chars.by_ref() {
                        if !next_c.is_alphanumeric() {
                            self.cursor += next_c.len_utf8();
                        } else {
                            break;
                        }
                    }
                }
                break;
            }
        }

        if !skipped_any {
            self.step_right(); // fallback
        }
    }

    /// Returns the total number of lines in the text buffer.
    pub fn line_count(&self) -> usize {
        self.text.split('\n').count()
    }

    /// Returns `(line_index, column_byte_offset)` for the current cursor position.
    pub fn current_line_info(&self) -> (usize, usize) {
        let mut line_idx = 0;
        let mut last_line_start = 0;

        for (i, b) in self.text[..self.cursor].bytes().enumerate() {
            if b == b'\n' {
                line_idx += 1;
                last_line_start = i + 1;
            }
        }

        let col_offset = self.cursor - last_line_start;
        (line_idx, col_offset)
    }

    /// Returns `(start_byte, end_byte)` for the specified line index (0-indexed).
    /// `end_byte` excludes the trailing newline `\n` if present.
    pub fn line_range(&self, line_idx: usize) -> Option<(usize, usize)> {
        let mut current_idx = 0;
        let mut start = 0;

        for (i, b) in self.text.bytes().enumerate() {
            if current_idx == line_idx {
                if b == b'\n' {
                    return Some((start, i));
                }
            } else if b == b'\n' {
                current_idx += 1;
                start = i + 1;
            }
        }

        if current_idx == line_idx {
            Some((start, self.text.len()))
        } else {
            None
        }
    }

    /// Inserts a newline `\n` at the current cursor position.
    pub fn insert_newline(&mut self) {
        self.preferred_col = None;
        self.insert_char('\n');
    }

    /// Moves the cursor to the beginning of the current line (Home key).
    pub fn move_line_start(&mut self, shift: bool) {
        self.preferred_col = None;
        let start = self.text[..self.cursor].rfind('\n').map_or(0, |at| at + 1);
        if shift {
            if self.selection_anchor.is_none() {
                self.selection_anchor = Some(self.cursor);
            }
        } else {
            self.selection_anchor = None;
        }
        self.cursor = start;
    }

    /// Moves the cursor to the end of the current line (End key).
    pub fn move_line_end(&mut self, shift: bool) {
        self.preferred_col = None;
        let end = self.text[self.cursor..]
            .find('\n')
            .map_or(self.text.len(), |at| self.cursor + at);
        if shift {
            if self.selection_anchor.is_none() {
                self.selection_anchor = Some(self.cursor);
            }
        } else {
            self.selection_anchor = None;
        }
        self.cursor = end;
    }

    /// Moves the cursor up to the previous line (Up Arrow key), preserving preferred column width.
    pub fn move_up(&mut self, shift: bool) {
        let (cur_line, cur_col) = self.current_line_info();
        if cur_line == 0 {
            return;
        }

        let pref_col = *self.preferred_col.get_or_insert(cur_col);

        if shift {
            if self.selection_anchor.is_none() {
                self.selection_anchor = Some(self.cursor);
            }
        } else {
            self.selection_anchor = None;
        }

        let target_line = cur_line - 1;
        if let Some((start, end)) = self.line_range(target_line) {
            let line_text = &self.text[start..end];
            let mut col_bytes = 0;
            for c in line_text.chars() {
                if col_bytes + c.len_utf8() > pref_col {
                    break;
                }
                col_bytes += c.len_utf8();
            }
            self.cursor = start + col_bytes;
        }
    }

    /// Moves the cursor down to the next line (Down Arrow key), preserving preferred column width.
    pub fn move_down(&mut self, shift: bool) {
        let (cur_line, cur_col) = self.current_line_info();
        let total_lines = self.line_count();
        if cur_line + 1 >= total_lines {
            return;
        }

        let pref_col = *self.preferred_col.get_or_insert(cur_col);

        if shift {
            if self.selection_anchor.is_none() {
                self.selection_anchor = Some(self.cursor);
            }
        } else {
            self.selection_anchor = None;
        }

        let target_line = cur_line + 1;
        if let Some((start, end)) = self.line_range(target_line) {
            let line_text = &self.text[start..end];
            let mut col_bytes = 0;
            for c in line_text.chars() {
                if col_bytes + c.len_utf8() > pref_col {
                    break;
                }
                col_bytes += c.len_utf8();
            }
            self.cursor = start + col_bytes;
        }
    }

    /// Moves the cursor to the very beginning of the text buffer.
    pub fn move_to_start(&mut self, shift: bool) {
        self.preferred_col = None;
        if shift {
            if self.selection_anchor.is_none() {
                self.selection_anchor = Some(self.cursor);
            }
        } else {
            self.selection_anchor = None;
        }
        self.cursor = 0;
    }

    /// Moves the cursor to the very end of the text buffer.
    pub fn move_to_end(&mut self, shift: bool) {
        self.preferred_col = None;
        if shift {
            if self.selection_anchor.is_none() {
                self.selection_anchor = Some(self.cursor);
            }
        } else {
            self.selection_anchor = None;
        }
        self.cursor = self.text.len();
    }
}

#[cfg(test)]
mod tests;
