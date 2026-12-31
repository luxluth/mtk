use super::*;

#[test]
fn test_editor_insert() {
    let mut editor = Editor::new();
    editor.insert("hello");
    assert_eq!(editor.text(), "hello");
    assert_eq!(editor.cursor(), 5);
}

#[test]
fn test_editor_movements() {
    let mut editor = Editor::new();
    editor.insert("abc");
    editor.move_left(false);
    assert_eq!(editor.cursor(), 2); // after 'b'
    editor.move_left(false);
    assert_eq!(editor.cursor(), 1); // after 'a'
    editor.move_right(false);
    assert_eq!(editor.cursor(), 2);
}

#[test]
fn test_editor_delete() {
    let mut editor = Editor::new();
    editor.insert("hello");
    editor.delete_backward();
    assert_eq!(editor.text(), "hell");
    editor.move_left(false); // cursor after 'l'
    editor.move_left(false); // cursor after 'e'
    editor.delete_forward(); // deletes 'l'
    assert_eq!(editor.text(), "hel");
}

#[test]
fn test_editor_selection() {
    let mut editor = Editor::new();
    editor.insert("hello");
    editor.move_left(true);
    editor.move_left(true);
    assert_eq!(editor.selection(), Some((3, 5)));
    editor.delete_backward();
    assert_eq!(editor.text(), "hel");
    assert_eq!(editor.cursor(), 3);
    assert_eq!(editor.selection(), None);
}

#[test]
fn test_unicode_boundaries() {
    let mut editor = Editor::new();
    editor.insert("🦀rust");
    assert_eq!(editor.cursor(), 8); // 🦀 is 4 bytes + rust is 4 bytes
    editor.move_to_start(false);
    assert_eq!(editor.cursor(), 0);
    editor.move_right(false);
    assert_eq!(editor.cursor(), 4);
    editor.delete_forward();
    assert_eq!(editor.text(), "🦀ust");
}

#[test]
fn test_word_boundaries() {
    let mut editor = Editor::new();
    editor.insert("hello, world!");

    // cursor is at the end (13)
    editor.move_word_left(false);
    // jumps back over "world!" -> stops before "world!"
    assert_eq!(editor.cursor(), 7);

    editor.move_word_left(false);
    // jumps back over "hello, " -> stops before "hello"
    assert_eq!(editor.cursor(), 0);

    editor.move_word_right(false);
    // jumps over "hello", stops before ","
    assert_eq!(editor.cursor(), 5);

    editor.move_word_right(false);
    // jumps over ", ", stops before "world"
    assert_eq!(editor.cursor(), 7);

    editor.move_word_right(false);
    // jumps over "world", stops before "!"
    assert_eq!(editor.cursor(), 12);
}

#[test]
fn test_editor_ime() {
    let mut editor = Editor::new();
    editor.insert("hello ");
    assert_eq!(editor.cursor(), 6);

    // Start composing "world"
    editor.set_ime_preedit("worl".to_string(), None);
    assert_eq!(*editor.display_text(), "hello worl");
    assert_eq!(editor.preedit_range(), Some((6, 10)));
    assert_eq!(editor.text(), "hello "); // Underlying text unchanged
    assert_eq!(editor.cursor(), 6); // Cursor unchanged

    // Commit the composition
    editor.commit_ime("world");
    assert_eq!(*editor.display_text(), "hello world");
    assert_eq!(editor.text(), "hello world");
    assert_eq!(editor.preedit_range(), None);
    assert_eq!(editor.cursor(), 11);
}

#[test]
fn test_editor_selection_replacement() {
    let mut editor = Editor::new();
    editor.insert("hello world");
    editor.select_all(); // Selects 0..11
    assert_eq!(editor.selection(), Some((0, 11)));

    // Type 'a' over selection
    editor.insert("a");
    assert_eq!(editor.text(), "a");
    assert_eq!(editor.cursor(), 1);
    assert_eq!(editor.selection(), None);

    // Select 'a' and start IME composition
    editor.select_all();
    assert_eq!(editor.selection(), Some((0, 1)));
    editor.set_ime_preedit("ni".to_string(), None);
    assert_eq!(editor.text(), ""); // Selected text 'a' deleted immediately
    assert_eq!(*editor.display_text(), "ni");
    assert_eq!(editor.selection(), None);
}

#[test]
fn test_editor_multiline() {
    let mut editor = Editor::new();
    editor.insert("first line\nsecond line\nthird line");

    assert_eq!(editor.line_count(), 3);
    assert_eq!(editor.line_range(0), Some((0, 10)));
    assert_eq!(editor.line_range(1), Some((11, 22)));
    assert_eq!(editor.line_range(2), Some((23, 33)));

    // Cursor is at end of third line (33)
    assert_eq!(editor.current_line_info(), (2, 10));

    // Move to line start
    editor.move_line_start(false);
    assert_eq!(editor.cursor(), 23);
    assert_eq!(editor.current_line_info(), (2, 0));

    // Move to line end
    editor.move_line_end(false);
    assert_eq!(editor.cursor(), 33);

    // Move Up to second line
    editor.move_up(false);
    assert_eq!(editor.current_line_info(), (1, 10));
    assert_eq!(editor.cursor(), 21); // after 'e' of "second line"

    // Move Up to first line
    editor.move_up(false);
    assert_eq!(editor.current_line_info(), (0, 10));
    assert_eq!(editor.cursor(), 10); // after 'e' of "first line"

    // Move Down to second line
    editor.move_down(false);
    assert_eq!(editor.current_line_info(), (1, 10));
    assert_eq!(editor.cursor(), 21);
}

#[test]
fn test_editor_undo_redo_basic() {
    let mut editor = Editor::new();
    assert!(!editor.can_undo());
    assert!(!editor.can_redo());

    editor.insert("hello");
    assert_eq!(editor.text(), "hello");
    assert!(editor.can_undo());
    assert!(!editor.can_redo());

    editor.insert(" world");
    assert_eq!(editor.text(), "hello world");

    assert!(editor.undo());
    assert_eq!(editor.text(), "hello");
    assert!(editor.can_redo());

    assert!(editor.undo());
    assert_eq!(editor.text(), "");
    assert!(!editor.can_undo());

    assert!(editor.redo());
    assert_eq!(editor.text(), "hello");

    assert!(editor.redo());
    assert_eq!(editor.text(), "hello world");
    assert!(!editor.can_redo());
}

#[test]
fn test_editor_undo_typing_grouping() {
    let mut editor = Editor::new();
    for ch in "hello".chars() {
        editor.insert_char(ch);
    }
    assert_eq!(editor.text(), "hello");

    // Single undo should revert the entire alphanumeric continuous word "hello"
    assert!(editor.undo());
    assert_eq!(editor.text(), "");

    assert!(editor.redo());
    assert_eq!(editor.text(), "hello");

    // Type space and another word
    editor.insert_char(' ');
    for ch in "world".chars() {
        editor.insert_char(ch);
    }
    assert_eq!(editor.text(), "hello world");

    // Undo "world"
    assert!(editor.undo());
    assert_eq!(editor.text(), "hello ");

    // Undo space
    assert!(editor.undo());
    assert_eq!(editor.text(), "hello");
}

#[test]
fn test_editor_undo_deletion() {
    let mut editor = Editor::new();
    editor.insert("testing");
    editor.delete_backward();
    assert_eq!(editor.text(), "testin");

    assert!(editor.undo());
    assert_eq!(editor.text(), "testing");
}

#[test]
fn test_a_word_of_one_letter_is_stepped_over_alone() {
    let mut editor = Editor::new();
    editor.set_text("ab c");
    editor.move_word_left(false);
    assert_eq!(editor.cursor(), 3);
    editor.move_word_left(false);
    assert_eq!(editor.cursor(), 0);

    editor.set_text("ab c");
    editor.delete_word_backward();
    assert_eq!(editor.text(), "ab ");
}

/// Undoing goes back through every state there was, whatever changed it, and
/// redoing comes back the same way.
#[test]
fn test_undo_goes_back_through_every_state() {
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut below = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    for _ in 0..200 {
        let mut editor = Editor::new();
        let mut states = vec![String::new()];
        for _ in 0..100 {
            match below(14) {
                0 => editor.insert("été 🙂\n"),
                1 => editor.delete_backward(),
                2 => editor.delete_forward(),
                3 => editor.delete_word_backward(),
                4 => editor.delete_word_forward(),
                5 => editor.move_left(below(2) == 0),
                6 => editor.move_word_right(below(2) == 0),
                7 => editor.move_line_start(below(2) == 0),
                8 => editor.insert_newline(),
                9 => {
                    editor.set_ime_preedit("ê".into(), None);
                    // What was selected is gone already.
                    states.push(editor.text().to_string());
                    editor.commit_ime("ê");
                }
                10 => {
                    editor.push_checkpoint();
                    editor.set_text(["", "new été", "néw 🙃"][below(3)]);
                }
                _ => editor.insert_char(['a', 'é', ' ', '🙂'][below(4)]),
            }
            if editor.text() != states[states.len() - 1] {
                states.push(editor.text().to_string());
            }
        }
        let last = editor.text().to_string();
        let mut undone = 0;
        let mut at = states.len();
        while editor.undo() {
            undone += 1;
            let found = states[..at].iter().rposition(|s| s == editor.text());
            at = found.expect("a state from before") + 1;
        }
        assert_eq!(editor.text(), "");
        for _ in 0..undone {
            assert!(editor.redo());
        }
        assert!(!editor.redo());
        assert_eq!(editor.text(), last);
    }
}

/// A step only holds what changed.
#[test]
fn test_undo_does_not_keep_the_text() {
    let mut editor = Editor::new();
    editor.set_text(&"some words\n".repeat(10_000));
    for _ in 0..50 {
        editor.insert("word");
        editor.insert_char(' ');
        editor.delete_backward();
    }
    let edits = editor.undo_stack.iter().flat_map(|step| &step.edits);
    let kept: usize = edits.map(|e| e.removed.len() + e.inserted.len()).sum();
    assert!(kept < 1000, "{kept} bytes");
}
