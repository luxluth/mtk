use super::*;
use crate::layout::NodeId;
use crate::ui::View;
use crate::ui::widgets::button;
use crate::{Context, Node};

#[test]
fn test_generational_node_id_bijection() {
    let cases = [
        (0, 0),
        (0, 1),
        (1, 0),
        (42, 100),
        (12345, 67890),
        (u32::MAX - 1, 999999),
    ];

    for (generation, index) in cases {
        let node = Node(NodeId { index, generation });
        let ak_id = to_accesskit_id(node);
        let roundtrip = from_accesskit_id(ak_id);
        assert_eq!(
            node, roundtrip,
            "Failed bijection for generation={generation}, index={index}"
        );
    }
}

#[test]
fn test_accessible_info_builder() {
    let info = AccessibleInfo::new(Role::Button)
        .with_label("Submit")
        .with_value("Form Value")
        .with_description("Submits user details")
        .with_disabled(false)
        .with_toggled(true)
        .with_numeric_range(50.0, 0.0, 100.0, Some(5.0))
        .with_action(Action::Click)
        .with_action(Action::Focus);

    assert_eq!(info.role, Role::Button);
    assert_eq!(info.label.as_deref(), Some("Submit"));
    assert_eq!(info.value.unwrap().as_str(), "Form Value");
    assert_eq!(info.description.as_deref(), Some("Submits user details"));
    assert!(!info.disabled);
    assert_eq!(info.toggled, Some(true));
    assert_eq!(info.numeric_value, Some(50.0));
    assert_eq!(info.min_numeric_value, Some(0.0));
    assert_eq!(info.max_numeric_value, Some(100.0));
    assert_eq!(info.step, Some(5.0));
    assert!(info.actions.contains(&Action::Click));
    assert!(info.actions.contains(&Action::Focus));
}

#[test]
fn test_context_accessibility_registration() {
    let mut ctx = Context::new();
    let node = ctx.create_node();

    assert!(ctx.get_accessible(node).is_none());
    assert!(!ctx.dirty_accessibility.contains(&node));

    let info = AccessibleInfo::new(Role::CheckBox).with_label("Agree to Terms");
    ctx.set_accessible(node, info.clone());

    assert_eq!(ctx.get_accessible(node), Some(&info));
    assert!(ctx.dirty_accessibility.contains(&node));

    let removed = ctx.remove_accessible(node);
    assert_eq!(removed, Some(info));
    assert!(ctx.get_accessible(node).is_none());
}

#[test]
fn test_build_accesskit_tree_update_full() {
    let mut ctx = Context::new();
    let root = ctx.create_node();
    ctx.root_attach(root);

    let btn_node = ctx.create_node();
    root.append(&mut ctx, btn_node);
    btn_node.set_accessible(
        &mut ctx,
        AccessibleInfo::new(Role::Button)
            .with_label("Play")
            .with_action(Action::Click),
    );

    let slider_node = ctx.create_node();
    root.append(&mut ctx, slider_node);
    slider_node.set_accessible(
        &mut ctx,
        AccessibleInfo::new(Role::Slider)
            .with_label("Volume")
            .with_numeric_range(75.0, 0.0, 100.0, Some(1.0))
            .with_action(Action::SetValue),
    );

    ctx.compute_layout(800.0, 600.0);
    ctx.request_focus(btn_node);

    let update = ctx.build_accesskit_tree_update(true);

    assert!(update.tree.is_some());
    assert_eq!(update.focus, to_accesskit_id(btn_node));
    assert_eq!(update.nodes.len(), 3);

    let root_ak = update
        .nodes
        .iter()
        .find(|(id, _)| *id == to_accesskit_id(root))
        .map(|(_, n)| n)
        .expect("Root node missing");
    assert_eq!(root_ak.role(), Role::Window);
    assert_eq!(
        root_ak.children(),
        &[to_accesskit_id(btn_node), to_accesskit_id(slider_node)]
    );

    let btn_ak = update
        .nodes
        .iter()
        .find(|(id, _)| *id == to_accesskit_id(btn_node))
        .map(|(_, n)| n)
        .expect("Button node missing");
    assert_eq!(btn_ak.role(), Role::Button);
    assert_eq!(btn_ak.label(), Some("Play"));
    assert!(btn_ak.supports_action(Action::Click));

    let slider_ak = update
        .nodes
        .iter()
        .find(|(id, _)| *id == to_accesskit_id(slider_node))
        .map(|(_, n)| n)
        .expect("Slider node missing");
    assert_eq!(slider_ak.role(), Role::Slider);
    assert_eq!(slider_ak.label(), Some("Volume"));
    assert_eq!(slider_ak.numeric_value(), Some(75.0));
}

#[test]
fn test_view_accessible_modifier() {
    let mut ctx = Context::new();
    let root = ctx.create_node();
    ctx.root_attach(root);

    let my_view: AccessibleView<(), _> = button("Custom")
        .on_click(())
        .accessible_label("Accessible Custom Button");
    let mut element = my_view.build(&mut ctx);
    let node = my_view.get_node(&element);

    let info = node.get_accessible(&ctx).expect("Accessible info missing");
    assert_eq!(info.label.as_deref(), Some("Accessible Custom Button"));

    my_view.teardown(&mut ctx, &mut element);
    assert!(node.get_accessible(&ctx).is_none());
}

/// Screen readers take a label's text from its value, not from its label.
#[test]
fn test_texts_are_read_from_their_value() {
    use crate::ui::widgets::{column, text};

    let mut ctx = Context::new();
    let view = column((
        text::<_, ()>("Volume"),
        text::<_, ()>("80 %").accessible(AccessibleInfo::new(Role::Label).with_label("80 percent")),
    ));
    let element = View::<()>::build(&view, &mut ctx);
    ctx.root_attach(View::<()>::get_node(&view, &element));
    let update = build_tree_update(&mut ctx, true);
    let read: Vec<_> = update
        .nodes
        .iter()
        .filter(|(_, node)| node.role() == Role::Label)
        .map(|(_, node)| node.value())
        .collect();
    assert_eq!(read, [Some("Volume"), Some("80 percent")]);
}

fn info_of<S, V: View<S>>(view: &V, element: &V::Element, ctx: &Context) -> AccessibleInfo {
    let info = view.get_node(element).get_accessible(ctx);
    info.expect("no accessible info").clone()
}

#[test]
fn test_shortcuts_keep_what_the_widget_says() {
    let mut ctx = Context::new();
    let view = |label: &str, name: &str, disabled| {
        button(label)
            .on_click(())
            .disabled(disabled)
            .accessible_label(name)
            .accessible_description("why")
    };
    let first = view("Reset", "Reset counter", false);
    let mut element = View::<()>::build(&first, &mut ctx);
    let info = info_of(&first, &element, &ctx);
    assert_eq!(info.role, Role::Button);
    assert_eq!(info.label.as_deref(), Some("Reset counter"));
    assert_eq!(info.description.as_deref(), Some("why"));
    assert!(info.actions.contains(&Action::Click));

    // The button sets its own again; then only the shortcut changes.
    let second = view("Clear", "Reset counter", true);
    View::<()>::rebuild(&second, &first, &mut ctx, &mut element);
    let info = info_of(&second, &element, &ctx);
    assert_eq!(info.label.as_deref(), Some("Reset counter"));
    assert!(info.disabled);
    let third = view("Clear", "Clear counter", true);
    View::<()>::rebuild(&third, &second, &mut ctx, &mut element);
    let info = info_of(&third, &element, &ctx);
    assert_eq!(info.label.as_deref(), Some("Clear counter"));
    assert_eq!(info.role, Role::Button);

    // Without the label, the button's own is back.
    let fourth = button("Clear")
        .on_click(())
        .disabled(true)
        .accessible_description("why");
    View::<()>::rebuild(&fourth, &third, &mut ctx, &mut element);
    let info = info_of(&fourth, &element, &ctx);
    assert_eq!(info.label.as_deref(), Some("Clear"));
}

#[test]
fn test_shortcuts_survive_an_input_that_updates_itself() {
    use crate::ui::{Event, widgets::input_text};

    let mut ctx = Context::new();
    let view = || input_text().accessible_label("Name");
    let first = view();
    let mut element = View::<String>::build(&first, &mut ctx);
    let second = view();
    View::<String>::rebuild(&second, &first, &mut ctx, &mut element);
    // The input sets its own metadata again while it handles events.
    let node = View::<String>::get_node(&second, &element);
    ctx.set_accessible(node, AccessibleInfo::new(Role::TextInput).with_value("abc"));
    View::<String>::handle_event(
        &second,
        &mut element,
        &String::new(),
        Event::Tick { dt: 0.0 },
        &mut ctx,
    );
    let info = info_of(&second, &element, &ctx);
    assert_eq!(info.role, Role::TextInput);
    assert_eq!(info.label.as_deref(), Some("Name"));
    assert!(info.value.is_some());
}

#[test]
fn test_shortcuts_on_views_that_say_nothing() {
    use crate::ui::widgets::{column, text};

    let mut ctx = Context::new();
    let view = column((
        column((text::<_, ()>("in"),)).accessible_label("Player"),
        text::<_, ()>("80 %").accessible_label("80 percent"),
        text::<_, ()>("Volume").accessible_description("of the music"),
        text::<_, ()>("Mute").accessible_role(Role::Button),
    ));
    let element = View::<()>::build(&view, &mut ctx);
    ctx.root_attach(View::<()>::get_node(&view, &element));
    let update = build_tree_update(&mut ctx, true);
    let read: Vec<_> = update.nodes[1..]
        .iter()
        .map(|(_, node)| (node.role(), node.label(), node.value()))
        .collect();
    assert_eq!(
        read,
        [
            (Role::Group, Some("Player"), None),
            (Role::Label, None, Some("in")),
            (Role::Label, Some("80 percent"), Some("80 percent")),
            (Role::Label, None, Some("Volume")),
            (Role::Button, Some("Mute"), None),
        ]
    );
}

#[test]
fn test_accessible_still_replaces_everything() {
    let mut ctx = Context::new();
    let view = button("Reset")
        .on_click(())
        .accessible(AccessibleInfo::new(Role::Link))
        .accessible_label("Home");
    let element = View::<()>::build(&view, &mut ctx);
    assert_eq!(
        info_of(&view, &element, &ctx),
        AccessibleInfo::new(Role::Link).with_label("Home")
    );
}

/// Their outer node only lays them out: an inner one is the control.
#[test]
fn test_shortcuts_rename_switches_and_radios() {
    use crate::style::Style;
    use crate::ui::{
        ViewStyleExt,
        widgets::{column, radio, switch},
    };

    let mut ctx = Context::new();
    let view = |on: bool| {
        column((
            ViewStyleExt::style(switch::<()>(on), Style::new().gap(4.0)).accessible_label("Dark"),
            radio::<()>(on).label("a").accessible_label("First"),
        ))
    };
    let first = view(false);
    let mut element = View::<()>::build(&first, &mut ctx);
    let second = view(true);
    View::<()>::rebuild(&second, &first, &mut ctx, &mut element);
    ctx.root_attach(View::<()>::get_node(&second, &element));
    let update = build_tree_update(&mut ctx, true);
    let named: Vec<_> = update
        .nodes
        .iter()
        .filter(|(_, node)| node.label().is_some())
        .map(|(_, node)| (node.role(), node.label().unwrap(), node.toggled()))
        .collect();
    assert_eq!(
        named,
        [
            (Role::Switch, "Dark", Some(Toggled::True)),
            (Role::RadioButton, "First", Some(Toggled::True)),
        ]
    );
}
