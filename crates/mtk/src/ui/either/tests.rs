use super::*;
use crate::ui::widgets::{button, column, text};

std::thread_local! {
    static PROBE_ADDR: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A leaf that records how deep the stack is when a rebuild reaches it.
struct Probe;
impl View<()> for Probe {
    type Element = Node;
    type Message = ();
    fn build(&self, ctx: &mut Context) -> Node {
        ctx.create_node()
    }
    fn rebuild(&self, _: &Self, _: &mut Context, _: &mut Node) {
        let here = 0u8;
        PROBE_ADDR.with(|a| a.set(std::hint::black_box(&here) as *const u8 as usize));
    }
    fn teardown(&self, _: &mut Context, _: &mut Node) {}
    fn get_node(&self, el: &Node) -> Node {
        *el
    }
    fn handle_event(
        &self,
        _: &mut Node,
        _: &(),
        _: Event,
        _: &mut Context,
    ) -> (EventResult, Option<()>) {
        (EventResult::Ignored, None)
    }
}

/// A view whose element is large, like a page of a real app.
struct Fat;
impl View<()> for Fat {
    type Element = (Node, [u8; 64 * 1024]);
    type Message = ();
    fn build(&self, ctx: &mut Context) -> Self::Element {
        (ctx.create_node(), [0; 64 * 1024])
    }
    fn rebuild(&self, _: &Self, _: &mut Context, _: &mut Self::Element) {}
    fn teardown(&self, _: &mut Context, _: &mut Self::Element) {}
    fn get_node(&self, el: &Self::Element) -> Node {
        el.0
    }
    fn handle_event(
        &self,
        _: &mut Self::Element,
        _: &(),
        _: Event,
        _: &mut Context,
    ) -> (EventResult, Option<()>) {
        (EventResult::Ignored, None)
    }
}

/// A rebuild that keeps every side only passes through each `Either`:
/// its frame must not hold room for the elements the side-switching
/// code builds and drops, or a debug build of a tree of `switch!`es
/// overflows the main thread's stack (hundreds of KB per level).
#[test]
fn test_either_rebuild_frames_stay_small() {
    type T = Either<Either<Either<Either<Probe, Fat>, Fat>, Fat>, Fat>;
    let v: T = Either::Left(Either::Left(Either::Left(Either::Left(Probe))));
    let mut ctx = Context::new();
    let mut el = Box::new(View::<()>::build(&v, &mut ctx));
    // Measured from a frame of its own: the test's frame holds the
    // built element.
    #[inline(never)]
    fn stack_used(v: &T, ctx: &mut Context, el: &mut <T as View<()>>::Element) -> usize {
        let top = 0u8;
        let top_addr = std::hint::black_box(&top) as *const u8 as usize;
        View::<()>::rebuild(v, v, ctx, el);
        top_addr - PROBE_ADDR.with(|a| a.get())
    }
    let used = stack_used(&v, &mut ctx, &mut el);
    assert!(
        used < 16 * 1024,
        "4 levels of Either used {used} bytes of stack"
    );
    View::<()>::teardown(&v, &mut ctx, &mut el);
}

#[test]
fn test_either_left_and_right_render() {
    let mut ctx = Context::new();

    let view_left: Either<_, _> = either(true, text::<_, ()>("Hello Left"), button("Click Right"));
    let mut el_left = View::<()>::build(&view_left, &mut ctx);
    let node_left = View::<()>::get_node(&view_left, &el_left);
    assert!(node_left.is_valid());

    let view_right: Either<_, _> =
        either(false, text::<_, ()>("Hello Left"), button("Click Right"));
    let mut el_right = View::<()>::build(&view_right, &mut ctx);
    let node_right = View::<()>::get_node(&view_right, &el_right);
    assert!(node_right.is_valid());
    assert_ne!(node_left, node_right);

    View::<()>::teardown(&view_left, &mut ctx, &mut el_left);
    View::<()>::teardown(&view_right, &mut ctx, &mut el_right);
}

#[test]
fn test_either_in_place_rebuild() {
    let mut ctx = Context::new();

    let v1: Either<_, crate::ui::widgets::Button<()>> = Either::Left(text::<_, ()>("Initial"));
    let mut el = View::<()>::build(&v1, &mut ctx);
    let initial_node = View::<()>::get_node(&v1, &el);

    let v2: Either<_, crate::ui::widgets::Button<()>> = Either::Left(text::<_, ()>("Updated"));
    View::<()>::rebuild(&v2, &v1, &mut ctx, &mut el);
    let updated_node = View::<()>::get_node(&v2, &el);

    // Same variant should preserve layout node in-place
    assert_eq!(initial_node, updated_node);
    assert_eq!(updated_node.get_text(&ctx), Some("Updated"));

    View::<()>::teardown(&v2, &mut ctx, &mut el);
}

#[test]
fn test_either_variant_transition() {
    let mut ctx = Context::new();

    // 1. Initial Left (Text)
    let v1: Either<_, _> = either(true, text::<_, ()>("Text View"), button("Button View"));
    let mut el = View::<()>::build(&v1, &mut ctx);
    let node1 = View::<()>::get_node(&v1, &el);
    assert!(node1.is_valid());

    // 2. Transition to Right (Button)
    let v2: Either<_, _> = either(false, text::<_, ()>("Text View"), button("Button View"));
    View::<()>::rebuild(&v2, &v1, &mut ctx, &mut el);
    let node2 = View::<()>::get_node(&v2, &el);
    assert!(node2.is_valid());
    assert_ne!(node1, node2);

    // 3. Transition back to Left (Text)
    let v3: Either<_, _> = either(true, text::<_, ()>("New Text"), button("Button View"));
    View::<()>::rebuild(&v3, &v2, &mut ctx, &mut el);
    let node3 = View::<()>::get_node(&v3, &el);
    assert!(node3.is_valid());
    assert_ne!(node2, node3);
    assert_eq!(node3.get_text(&ctx), Some("New Text"));

    View::<()>::teardown(&v3, &mut ctx, &mut el);
}

#[test]
fn test_either_inside_container_sibling_ordering() {
    let mut ctx = Context::new();

    // Initial: [BANNER, Left(text), FOOTER]
    let view_1 = column((
        text::<_, ()>("BANNER"),
        either(
            true,
            text::<_, ()>("Active Mode"),
            button("Inactive Button"),
        ),
        text::<_, ()>("FOOTER"),
    ));

    let mut el = View::<()>::build(&view_1, &mut ctx);
    let parent = View::<()>::get_node(&view_1, &el);

    let children_1 = parent.children(&ctx);
    assert_eq!(children_1.len(), 3);
    let banner_node = children_1[0];
    let middle_node_1 = children_1[1];
    let footer_node = children_1[2];
    assert_eq!(middle_node_1.get_text(&ctx), Some("Active Mode"));

    // Rebuild: [BANNER, Right(button), FOOTER]
    let view_2 = column((
        text::<_, ()>("BANNER"),
        either(
            false,
            text::<_, ()>("Active Mode"),
            button("Inactive Button"),
        ),
        text::<_, ()>("FOOTER"),
    ));

    View::<()>::rebuild(&view_2, &view_1, &mut ctx, &mut el);

    let children_2 = parent.children(&ctx);
    assert_eq!(children_2.len(), 3);
    assert_eq!(children_2[0], banner_node);
    assert_ne!(children_2[1], middle_node_1);
    assert_eq!(children_2[2], footer_node);

    // Rebuild back: [BANNER, Left(text), FOOTER]
    let view_3 = column((
        text::<_, ()>("BANNER"),
        either(
            true,
            text::<_, ()>("Active Mode 2"),
            button("Inactive Button"),
        ),
        text::<_, ()>("FOOTER"),
    ));

    View::<()>::rebuild(&view_3, &view_2, &mut ctx, &mut el);

    let children_3 = parent.children(&ctx);
    assert_eq!(children_3.len(), 3);
    assert_eq!(children_3[0], banner_node);
    assert_eq!(children_3[1].get_text(&ctx), Some("Active Mode 2"));
    assert_eq!(children_3[2], footer_node);

    View::<()>::teardown(&view_3, &mut ctx, &mut el);
}

#[test]
fn test_either_view_sequence_direct() {
    let mut ctx = Context::new();

    // Pass either directly as children to column
    let v1 = column(either(
        true,
        text::<_, ()>("Only Left"),
        button("Only Right"),
    ));
    let mut el = View::<()>::build(&v1, &mut ctx);
    let parent = View::<()>::get_node(&v1, &el);

    let children_1 = parent.children(&ctx);
    assert_eq!(children_1.len(), 1);
    assert_eq!(children_1[0].get_text(&ctx), Some("Only Left"));

    let v2 = column(either(
        false,
        text::<_, ()>("Only Left"),
        button("Only Right"),
    ));
    View::<()>::rebuild(&v2, &v1, &mut ctx, &mut el);

    let children_2 = parent.children(&ctx);
    assert_eq!(children_2.len(), 1);
    assert_ne!(children_2[0], children_1[0]);

    View::<()>::teardown(&v2, &mut ctx, &mut el);
}

#[test]
fn test_either_extension_trait() {
    let text_view = text::<_, ()>("Ext Left");
    let either_left: Either<_, crate::ui::widgets::Button<()>> = text_view.either_left();
    assert!(either_left.is_left());

    let btn_view = button::<&str, ()>("Ext Right");
    let either_right: Either<crate::ui::widgets::Text<()>, _> = btn_view.either_right();
    assert!(either_right.is_right());
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum TestTab {
    First,
    Second,
    Third,
    Fourth,
}

#[test]
fn test_switch_match_syntax() {
    let mut ctx = Context::new();

    let tab = TestTab::Second;
    let view = switch! {
        match tab {
            TestTab::First => text::<_, ()>("Tab 1"),
            TestTab::Second => button("Tab 2 Button"),
            TestTab::Third => text::<_, ()>("Tab 3"),
            TestTab::Fourth => button("Tab 4 Button"),
        }
    };

    let mut el = View::<()>::build(&view, &mut ctx);
    let node = View::<()>::get_node(&view, &el);
    assert!(node.is_valid());

    // Second branch is an Either::Right(Either::Left(...))
    assert!(view.is_right());
    let inner = view.right().unwrap();
    assert!(inner.is_left());

    View::<()>::teardown(&view, &mut ctx, &mut el);
}

#[test]
fn test_switch_shorthand_syntax() {
    let mut ctx = Context::new();

    let tab = TestTab::Third;
    let view = switch! {
        tab,
        TestTab::First => text::<_, ()>("Tab 1"),
        TestTab::Second => button("Tab 2 Button"),
        TestTab::Third => text::<_, ()>("Tab 3"),
        TestTab::Fourth => button("Tab 4 Button"),
    };

    let mut el = View::<()>::build(&view, &mut ctx);
    let node = View::<()>::get_node(&view, &el);
    assert!(node.is_valid());
    assert_eq!(node.get_text(&ctx), Some("Tab 3"));

    View::<()>::teardown(&view, &mut ctx, &mut el);
}

#[test]
fn test_switch_if_else_syntax() {
    let mut ctx = Context::new();

    let count = 2;
    let view = switch! {
        if count == 0 => text::<_, ()>("Zero"),
        else if count == 1 => button("One"),
        else => text::<_, ()>("Multiple"),
    };

    let mut el = View::<()>::build(&view, &mut ctx);
    let node = View::<()>::get_node(&view, &el);
    assert!(node.is_valid());
    assert_eq!(node.get_text(&ctx), Some("Multiple"));

    View::<()>::teardown(&view, &mut ctx, &mut el);
}

#[test]
fn test_switch_guards() {
    let count = 5;
    let view = switch! {
        count,
        c if c < 0 => text::<_, ()>("Negative"),
        0 => text::<_, ()>("Zero"),
        c if c > 0 => button::<_, ()>("Positive Button"),
        _ => text::<_, ()>("Unknown"),
    };

    assert!(view.is_right());
    assert!(view.right().unwrap().is_right());
    assert!(view.right().unwrap().right().unwrap().is_left());
}

#[test]
fn test_switch_deep_transitions() {
    let mut ctx = Context::new();

    let make_view = |tab: TestTab| {
        column((
            text::<_, ()>("Header"),
            switch! {
                match tab {
                    TestTab::First => text::<_, ()>("1: First"),
                    TestTab::Second => button("2: Second"),
                    TestTab::Third => text::<_, ()>("3: Third"),
                    TestTab::Fourth => button("4: Fourth"),
                }
            },
            text::<_, ()>("Footer"),
        ))
    };

    // 1. Initial tab = First
    let v1 = make_view(TestTab::First);
    let mut el = View::<()>::build(&v1, &mut ctx);
    let parent = View::<()>::get_node(&v1, &el);
    let c1 = parent.children(&ctx);
    assert_eq!(c1.len(), 3);
    assert_eq!(c1[1].get_text(&ctx), Some("1: First"));

    // 2. Jump to Third
    let v2 = make_view(TestTab::Third);
    View::<()>::rebuild(&v2, &v1, &mut ctx, &mut el);
    let c2 = parent.children(&ctx);
    assert_eq!(c2.len(), 3);
    assert_eq!(c2[0], c1[0]);
    assert_eq!(c2[1].get_text(&ctx), Some("3: Third"));
    assert_eq!(c2[2], c1[2]);

    // 3. Jump to Second (Button)
    let v3 = make_view(TestTab::Second);
    View::<()>::rebuild(&v3, &v2, &mut ctx, &mut el);
    let c3 = parent.children(&ctx);
    assert_eq!(c3.len(), 3);
    assert_eq!(c3[0], c1[0]);
    assert_ne!(c3[1], c2[1]);
    assert_eq!(c3[2], c1[2]);

    // 4. Jump to Fourth
    let v4 = make_view(TestTab::Fourth);
    View::<()>::rebuild(&v4, &v3, &mut ctx, &mut el);
    let c4 = parent.children(&ctx);
    assert_eq!(c4.len(), 3);
    assert_eq!(c4[0], c1[0]);
    assert_ne!(c4[1], c3[1]);
    assert_eq!(c4[2], c1[2]);

    // 5. Jump back to First
    let v5 = make_view(TestTab::First);
    View::<()>::rebuild(&v5, &v4, &mut ctx, &mut el);
    let c5 = parent.children(&ctx);
    assert_eq!(c5.len(), 3);
    assert_eq!(c5[0], c1[0]);
    assert_eq!(c5[1].get_text(&ctx), Some("1: First"));
    assert_eq!(c5[2], c1[2]);

    View::<()>::teardown(&v5, &mut ctx, &mut el);
}
