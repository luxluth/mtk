use super::*;
use crate::ui::widgets::{button, column, input_text};

#[test]
fn test_keyed_sequence_reorder_preserves_node_identities() {
    let mut ctx = Context::new();

    let seq_init = column(keyed_sequence([
        keyed(1, button::<_, ()>("One")),
        keyed(2, button::<_, ()>("Two")),
        keyed(3, button::<_, ()>("Three")),
    ]));

    let mut el = View::<()>::build(&seq_init, &mut ctx);
    let parent = View::<()>::get_node(&seq_init, &el);

    let initial_children = parent.children(&ctx);
    assert_eq!(initial_children.len(), 3);
    let node_1 = initial_children[0];
    let node_2 = initial_children[1];
    let node_3 = initial_children[2];

    // Reorder to [3, 1, 2]
    let seq_reordered = column(keyed_sequence([
        keyed(3, button::<_, ()>("Three (Updated)")),
        keyed(1, button::<_, ()>("One (Updated)")),
        keyed(2, button::<_, ()>("Two (Updated)")),
    ]));

    View::<()>::rebuild(&seq_reordered, &seq_init, &mut ctx, &mut el);

    let updated_children = parent.children(&ctx);
    assert_eq!(updated_children.len(), 3);
    // Verify nodes were preserved and rearranged exactly to [3, 1, 2]
    assert_eq!(updated_children[0], node_3);
    assert_eq!(updated_children[1], node_1);
    assert_eq!(updated_children[2], node_2);

    View::<()>::teardown(&seq_reordered, &mut ctx, &mut el);
}

#[test]
fn test_keyed_sequence_insert_at_head() {
    let mut ctx = Context::new();

    let seq_init = column(keyed_sequence([
        keyed(2, button::<_, ()>("Two")),
        keyed(3, button::<_, ()>("Three")),
    ]));

    let mut el = View::<()>::build(&seq_init, &mut ctx);
    let parent = View::<()>::get_node(&seq_init, &el);

    let initial_children = parent.children(&ctx);
    let node_2 = initial_children[0];
    let node_3 = initial_children[1];

    // Prepend item 1: [1, 2, 3]
    let seq_prepended = column(keyed_sequence([
        keyed(1, button::<_, ()>("One")),
        keyed(2, button::<_, ()>("Two")),
        keyed(3, button::<_, ()>("Three")),
    ]));

    View::<()>::rebuild(&seq_prepended, &seq_init, &mut ctx, &mut el);

    let updated_children = parent.children(&ctx);
    assert_eq!(updated_children.len(), 3);
    let node_1 = updated_children[0];
    assert_ne!(node_1, node_2);
    assert_ne!(node_1, node_3);
    assert_eq!(updated_children[1], node_2);
    assert_eq!(updated_children[2], node_3);

    View::<()>::teardown(&seq_prepended, &mut ctx, &mut el);
}

#[test]
fn test_keyed_sequence_remove_middle() {
    let mut ctx = Context::new();

    let seq_init = column(keyed_sequence([
        keyed(1, button::<_, ()>("One")),
        keyed(2, button::<_, ()>("Two")),
        keyed(3, button::<_, ()>("Three")),
    ]));

    let mut el = View::<()>::build(&seq_init, &mut ctx);
    let parent = View::<()>::get_node(&seq_init, &el);

    let initial_children = parent.children(&ctx);
    let node_1 = initial_children[0];
    let node_2 = initial_children[1];
    let node_3 = initial_children[2];

    // Remove item 2: [1, 3]
    let seq_removed = column(keyed_sequence([
        keyed(1, button::<_, ()>("One")),
        keyed(3, button::<_, ()>("Three")),
    ]));

    View::<()>::rebuild(&seq_removed, &seq_init, &mut ctx, &mut el);

    let updated_children = parent.children(&ctx);
    assert_eq!(updated_children.len(), 2);
    assert_eq!(updated_children[0], node_1);
    assert_eq!(updated_children[1], node_3);
    // Node 2 must no longer be in the layout hierarchy
    assert!(!node_2.is_valid() || node_2.parent(&ctx).is_none());

    View::<()>::teardown(&seq_removed, &mut ctx, &mut el);
}

#[test]
fn test_keyed_sequence_preserves_input_text_state() {
    let mut ctx = Context::new();

    let seq_init = column(keyed_sequence([
        keyed(1, input_text()),
        keyed(2, input_text()),
    ]));

    let mut el = View::<String>::build(&seq_init, &mut ctx);

    // Modify internal editor state of item 1 and item 2
    el.1[0].1.editor_mut().set_text("Alpha");
    el.1[1].1.editor_mut().set_text("Beta");
    assert_eq!(el.1[0].1.editor().text(), "Alpha");
    assert_eq!(el.1[1].1.editor().text(), "Beta");

    // Reorder to [2, 1]
    let seq_reordered = column(keyed_sequence([
        keyed(2, input_text()),
        keyed(1, input_text()),
    ]));

    View::<String>::rebuild(&seq_reordered, &seq_init, &mut ctx, &mut el);

    // el.1 is the Elements: Vec<(i32, InputTextElement)>
    assert_eq!(el.1.len(), 2);
    assert_eq!(el.1[0].0, 2);
    assert_eq!(el.1[0].1.editor().text(), "Beta");
    assert_eq!(el.1[1].0, 1);
    assert_eq!(el.1[1].1.editor().text(), "Alpha");

    View::<String>::teardown(&seq_reordered, &mut ctx, &mut el);
}

#[test]
fn test_keyed_sequence_event_routing() {
    let mut ctx = Context::new();

    let seq_init = column(keyed_sequence([
        keyed("a", button::<_, i32>("Btn A").on_click(10)),
        keyed("b", button::<_, i32>("Btn B").on_click(20)),
    ]));

    let mut el = View::<()>::build(&seq_init, &mut ctx);

    // Reorder to ["b", "a"]
    let seq_reordered = column(keyed_sequence([
        keyed("b", button::<_, i32>("Btn B").on_click(20)),
        keyed("a", button::<_, i32>("Btn A").on_click(10)),
    ]));

    View::<()>::rebuild(&seq_reordered, &seq_init, &mut ctx, &mut el);
    let parent = View::<()>::get_node(&seq_reordered, &el);
    let target_node = parent.children(&ctx)[0];
    let click_event = Event::MouseInput {
        button: winit::event::MouseButton::Left,
        pressed: false,
        x: 0.0,
        y: 0.0,
        hit_nodes: vec![target_node],
    };

    // First simulate mouse down
    let down_event = Event::MouseInput {
        button: winit::event::MouseButton::Left,
        pressed: true,
        x: 0.0,
        y: 0.0,
        hit_nodes: vec![target_node],
    };
    View::<()>::handle_event(&seq_reordered, &mut el, &(), down_event, &mut ctx);

    let (res, msg) = View::<()>::handle_event(&seq_reordered, &mut el, &(), click_event, &mut ctx);
    assert_eq!(res, EventResult::Handled);
    assert_eq!(msg, Some(20));

    View::<()>::teardown(&seq_reordered, &mut ctx, &mut el);
}

#[test]
fn test_keyed_sequence_complex_shuffle() {
    let mut ctx = Context::new();

    let keys_init = [1, 2, 3, 4, 5, 6, 7, 8];
    let seq_init = column(keyed_sequence(
        keys_init
            .iter()
            .map(|&k| keyed(k, button::<_, ()>(format!("{k}")))),
    ));

    let mut el = View::<()>::build(&seq_init, &mut ctx);
    let parent = View::<()>::get_node(&seq_init, &el);

    let old_children = parent.children(&ctx);
    assert_eq!(old_children.len(), 8);
    let old_node_map: std::collections::HashMap<i32, Node> = keys_init
        .iter()
        .copied()
        .zip(old_children.iter().copied())
        .collect();

    // Target: [8, 3, 10, 5, 1, 9, 7]
    // Preserved: 8, 3, 5, 1, 7
    // Removed: 2, 4, 6
    // Inserted: 10, 9
    let keys_target = [8, 3, 10, 5, 1, 9, 7];
    let seq_target = column(keyed_sequence(
        keys_target
            .iter()
            .map(|&k| keyed(k, button::<_, ()>(format!("{k}")))),
    ));

    View::<()>::rebuild(&seq_target, &seq_init, &mut ctx, &mut el);

    let new_children = parent.children(&ctx);
    assert_eq!(new_children.len(), 7);

    // Verify preserved nodes match exactly
    assert_eq!(new_children[0], old_node_map[&8]);
    assert_eq!(new_children[1], old_node_map[&3]);
    assert_eq!(new_children[3], old_node_map[&5]);
    assert_eq!(new_children[4], old_node_map[&1]);
    assert_eq!(new_children[6], old_node_map[&7]);

    // Verify inserted nodes are brand new
    assert!(!old_children.contains(&new_children[2]));
    assert!(!old_children.contains(&new_children[5]));

    // Verify removed nodes are detached
    for removed_key in [2, 4, 6] {
        let removed_node = old_node_map[&removed_key];
        assert!(!removed_node.is_valid() || removed_node.parent(&ctx).is_none());
    }

    View::<()>::teardown(&seq_target, &mut ctx, &mut el);
}

#[test]
fn test_keyed_sequence_boxed_view_type_change() {
    use crate::style::Style;
    use crate::ui::boxed::BoxedViewExt;
    use crate::ui::style::ViewStyleExt;
    use crate::ui::widgets::{row, spacer, text};
    use mtk_layout::Size;

    let mut ctx = Context::new();

    let seq_init = row(keyed_sequence([keyed(0, text::<_, ()>("a").boxed())]));
    let mut el = View::<()>::build(&seq_init, &mut ctx);
    let parent = View::<()>::get_node(&seq_init, &el);
    let old_children = parent.children(&ctx);
    assert_eq!(old_children.len(), 1);
    let old_child = old_children[0];

    let seq_next = row(keyed_sequence([keyed(
        0,
        spacer::<()>()
            .style(Style::new().width(Size::px(40.)).height(Size::px(20.)))
            .boxed(),
    )]));
    View::<()>::rebuild(&seq_next, &seq_init, &mut ctx, &mut el);

    let new_children = parent.children(&ctx);
    assert_eq!(new_children.len(), 1);
    assert_ne!(new_children[0], old_child);
    assert_eq!(new_children[0].parent(&ctx), Some(parent));

    View::<()>::teardown(&seq_next, &mut ctx, &mut el);
}
