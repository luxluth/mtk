use super::*;
use crate::Node;
use crate::ui::{Event, ScrollSource, widgets::text};
use winit::dpi::PhysicalSize;

/// A window opens within its min and max sizes: one asked to be
/// 600 × 600 with a 970 × 630 minimum opens at 970 × 630, not at a size
/// the compositor only corrects once the user resizes it.
#[test]
fn test_initial_size_respects_min_and_max() {
    let size = |attr: WindowAttributes| {
        let d = attr.initial_size();
        (d.width, d.height)
    };
    let base = || WindowAttributes::default().with_size((600, 600).into());
    assert_eq!(size(base()), (600, 600));
    assert_eq!(
        size(base().with_min_size(Some((970, 630).into()))),
        (970, 630)
    );
    assert_eq!(
        size(base().with_max_size(Some((800, 400).into()))),
        (600, 400)
    );
    // The minimum wins over a smaller maximum, as compositors do.
    assert_eq!(
        size(
            base()
                .with_min_size(Some((700, 0).into()))
                .with_max_size(Some((650, 0).into()))
        ),
        (700, 600)
    );
}

#[test]
fn test_window_attributes_default_is_opaque_and_csd_enables_transparency_off_windows() {
    let def = WindowAttributes::default();
    assert!(!def.transparent);
    assert!(!def.decorations);

    let csd = WindowAttributes::new().with_csd(true);
    assert_eq!(csd.transparent, !cfg!(target_os = "windows"));
    assert!(csd.csd);
    assert!(!csd.decorations);

    let ssd = csd.with_csd(false);
    assert!(!ssd.transparent);
    assert!(ssd.decorations);
}

/// Window sizes are logical pixels, like layout: at a scale factor of
/// 1.25 a 680 × 440 window covers 850 × 550 device pixels, it does not
/// shrink to 544 × 352.
#[test]
fn test_window_dimensions_are_logical() {
    let size: winit::dpi::Size = WindowDimension::new(680, 440).into();
    assert_eq!(size.to_physical::<u32>(1.25), PhysicalSize::new(850, 550));
    assert_eq!(
        size.to_logical::<u32>(1.25),
        winit::dpi::LogicalSize::new(680, 440)
    );
}

fn window_size<V>(_: fn() -> V) -> usize
where
    V: View<()> + 'static,
    V::Message: Send + 'static,
{
    std::mem::size_of::<Window<(), V>>()
}

/// The window holds its view and element boxed: a large view tree does
/// not make the window larger, so moving it (`present`, `run_app`) stays
/// cheap, and a debug build does not overflow the main thread's stack.
#[test]
fn test_window_size_does_not_follow_the_view() {
    use crate::Style;
    use crate::ui::{ViewStyleExt as _, widgets::container};
    fn big() -> impl View<(), Message = ()> {
        let s = || text::<_, ()>("a").style(Style::new()).style(Style::new());
        container((
            container((s(), s(), s(), s(), s(), s(), s(), s())),
            container((s(), s(), s(), s(), s(), s(), s(), s())),
            container((s(), s(), s(), s(), s(), s(), s(), s())),
            container((s(), s(), s(), s(), s(), s(), s(), s())),
        ))
    }
    let big_view = std::mem::size_of_val(&big());
    assert!(big_view > 16 * 1024, "the view is only {big_view} bytes");
    assert_eq!(window_size(big), window_size(|| text::<_, ()>("a")));
}

#[test]
fn test_window_handle_send_across_threads() {
    let mut window = Window::with(
        0,
        |state: &mut i32, msg: i32| *state += msg,
        |state: &i32| text(format!("{state}")),
    );

    let handle = window.handle();
    let handle_clone = handle.clone();

    let thread = std::thread::spawn(move || {
        let res = handle_clone.send(42);
        assert!(res.is_ok());
    });

    thread.join().unwrap();

    assert_eq!(window.state, 0);
    window.process_pending_messages();
    assert_eq!(window.state, 42);
}

#[test]
fn test_system_handle_tells_the_theme_and_the_buttons() {
    use crate::ui::{ActionButton, ViewEventExt as _};

    let mut window = Window::with(
        vec![],
        |state: &mut Vec<Option<Theme>>, theme| state.push(theme),
        |_: &Vec<Option<Theme>>| text("theme").on_theme_changed(|_, theme| Some(theme)),
    );
    let handle = window.system_handle();
    let layout = ButtonLayout {
        left: vec![ActionButton::Close],
        right: vec![],
    };

    let sent = layout.clone();
    std::thread::spawn(move || {
        for event in [
            SystemEvent::Theme(Some(Theme::Dark)),
            SystemEvent::Theme(None),
            SystemEvent::ButtonLayout(sent),
        ] {
            assert!(handle.send(event).is_ok());
        }
    })
    .join()
    .unwrap();
    window.process_pending_messages();

    assert_eq!(window.state, [Some(Theme::Dark), None]);
    assert_eq!(window.context.theme(), None);
    assert_eq!(window.context.button_layout(), &layout);

    let handle = window.system_handle();
    drop(window);
    assert!(handle.send(SystemEvent::Theme(None)).is_err());
}

#[test]
fn test_window_command_sync_perform() {
    #[derive(Debug, PartialEq, Eq)]
    enum TestMsg {
        TriggerSync,
        FollowUp(i32),
    }

    let mut window = Window::with(
        0,
        |state: &mut i32, msg: TestMsg| match msg {
            TestMsg::TriggerSync => Command::perform(|ctx| {
                ctx.clipboard_copy(crate::ClipboardData::Text("test_val".into()));
                Some(TestMsg::FollowUp(100))
            }),
            TestMsg::FollowUp(val) => {
                *state += val;
                Command::none()
            }
        },
        |state: &i32| text(format!("{state}")),
    );

    let handle = window.handle();
    handle.send(TestMsg::TriggerSync).unwrap();

    window.process_pending_messages();
    assert_eq!(window.state, 100);
    assert_eq!(
        window.context.clipboard_get(),
        Some(crate::ClipboardData::Text("test_val".into()))
    );
}

#[test]
fn test_window_command_async_perform() {
    let mut window = Window::with(
        0,
        |state: &mut i32, msg: i32| {
            if msg == 1 {
                Some(Command::perform_async(
                    async {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                        777
                    },
                    |val| val,
                ))
            } else {
                *state = msg;
                None
            }
        },
        |state: &i32| text(format!("{state}")),
    );

    let handle = window.handle();
    handle.send(1).unwrap();
    window.process_pending_messages();
    assert_eq!(window.state, 0);

    // Wait for background worker thread to finish
    std::thread::sleep(std::time::Duration::from_millis(50));
    window.process_pending_messages();
    assert_eq!(window.state, 777);
}

#[test]
fn test_trackpad_gesture_stays_on_inner_scroller() {
    use crate::style::{Overflow, Size, Style};
    use crate::ui::ViewStyleExt;
    use crate::ui::widgets::{column, text};
    use winit::event::TouchPhase;

    // A scrolling page holding a scrolling list, like the gallery's
    // virtual list page.
    let mut window = Window::with(
        0,
        |state: &mut i32, msg: i32| *state += msg,
        |_state: &i32| {
            column((
                column((
                    text("Item 1").style(Style::new().height(Size::px(200.0))),
                    text("Item 2").style(Style::new().height(Size::px(200.0))),
                ))
                .style(
                    Style::new()
                        .width(Size::px(300.0))
                        .height(Size::px(100.0))
                        .overflow(Overflow::Scroll),
                ),
                text("Below").style(Style::new().height(Size::px(900.0))),
            ))
            .style(
                Style::new()
                    .width(Size::px(400.0))
                    .height(Size::px(400.0))
                    .overflow(Overflow::Scroll),
            )
        },
    );
    window.context.compute_layout(800.0, 600.0);
    window.context.build_render_list(crate::style::Rect {
        x: 0.0,
        y: 0.0,
        w: 800.0,
        h: 600.0,
    });
    let hit_nodes = window.context.pick(50.0, 50.0).to_vec();
    let scrollers: Vec<Node> = hit_nodes
        .iter()
        .copied()
        .filter(|n| {
            n.get_constraints(&window.context).map(|c| c.overflow) == Some(Overflow::Scroll)
        })
        .collect();
    let (list, page) = (scrollers[0], scrollers[1]);
    macro_rules! scroll_y {
        ($n:expr) => {
            $n.get_constraints(&window.context).unwrap().scroll.y
        };
    }
    macro_rules! swipe {
        ($phase:expr, $delta_y:expr) => {
            window.dispatch_and_rebuild(Event::MouseWheel {
                delta_x: 0.0,
                delta_y: $delta_y,
                is_touchpad: true,
                phase: $phase,
                hit_nodes: hit_nodes.clone(),
            })
        };
    }

    // One gesture that runs the list into its end (300 px of travel)
    // and keeps going: the page must not move.
    swipe!(TouchPhase::Started, 0.0);
    for _ in 0..12 {
        swipe!(TouchPhase::Moved, -40.0);
    }
    assert_eq!(scroll_y!(list), 300.0, "the list reached its end");
    assert_eq!(scroll_y!(page), 0.0, "the page moved mid-gesture");
    swipe!(TouchPhase::Ended, 0.0);
    for _ in 0..60 {
        window.dispatch_and_rebuild(Event::Tick { dt: 0.016 });
    }
    assert_eq!(scroll_y!(page), 0.0, "the page moved after the gesture");

    // A new gesture starting with the list at its end scrolls the page.
    swipe!(TouchPhase::Started, 0.0);
    swipe!(TouchPhase::Moved, -40.0);
    assert!(scroll_y!(page) > 0.0, "a new gesture should reach the page");
}

/// A wheel taken by an `on_wheel` listener (one that returns a message)
/// does not scroll the scroll view around it; one it lets go does.
#[test]
fn test_claimed_wheel_does_not_scroll_the_scroll_view_around() {
    use crate::style::{Overflow, Size, Style};
    use crate::ui::ViewEventExt;
    use crate::ui::ViewStyleExt;
    use crate::ui::widgets::{column, text};

    // (whether the listener takes the wheel, the deltas it was given)
    let mut window = Window::with(
        (true, 0.0f32),
        |state: &mut (bool, f32), delta: f32| state.1 += delta,
        |_state: &(bool, f32)| {
            column((column((
                text("Line 1").style(Style::new().height(Size::px(200.0))),
                text("Line 2").style(Style::new().height(Size::px(200.0))),
            ))
            .style(Style::new().width(Size::px(300.0)))
            .on_wheel(|state: &(bool, f32), wheel| state.0.then_some(wheel.delta_y)),))
            .style(
                Style::new()
                    .width(Size::px(300.0))
                    .height(Size::px(100.0))
                    .overflow(Overflow::Scroll),
            )
        },
    );
    window.context.compute_layout(800.0, 600.0);
    window.context.build_render_list(crate::style::Rect {
        x: 0.0,
        y: 0.0,
        w: 800.0,
        h: 600.0,
    });
    let hit_nodes = window.context.pick(50.0, 50.0);
    let scroller = *hit_nodes
        .iter()
        .find(|n| n.get_constraints(&window.context).map(|c| c.overflow) == Some(Overflow::Scroll))
        .expect("the scroll view is under the pointer");
    // A notch sets the scroll view going; the ticks after it move it.
    let wheel = |window: &mut Window<_, _>| {
        window.dispatch_and_rebuild(Event::MouseWheel {
            delta_x: 0.0,
            delta_y: -20.0,
            is_touchpad: false,
            phase: winit::event::TouchPhase::Moved,
            hit_nodes: hit_nodes.clone(),
        });
        for _ in 0..30 {
            window.dispatch_and_rebuild(Event::Tick { dt: 0.016 });
        }
    };
    let scroll_y =
        |window: &Window<_, _>| scroller.get_constraints(&window.context).unwrap().scroll.y;

    wheel(&mut window);
    assert_eq!(window.state.1, -20.0, "the listener got the delta");
    assert_eq!(scroll_y(&window), 0.0, "a taken wheel scrolled the view");

    window.state.0 = false;
    wheel(&mut window);
    assert_eq!(
        window.state.1, -20.0,
        "a listener returning None sent a message"
    );
    assert!(
        scroll_y(&window) > 0.0,
        "a wheel let go should scroll the view"
    );
}

#[test]
fn test_trackpad_scroll_nested_hidden_parent_targets_inner_scroll() {
    use crate::style::{Overflow, Size, Style};
    use crate::ui::ViewStyleExt;
    use crate::ui::widgets::{column, text};

    let mut window = Window::with(
        0,
        |state: &mut i32, msg: i32| *state += msg,
        |_state: &i32| {
            // Outer container with Overflow::Hidden (like Router or card)
            column((
                // Inner container with Overflow::Scroll (like virtual_list or scroll_view)
                column((
                    text("Item 1").style(Style::new().height(Size::px(200.0))),
                    text("Item 2").style(Style::new().height(Size::px(200.0))),
                    text("Item 3").style(Style::new().height(Size::px(200.0))),
                ))
                .style(
                    Style::new()
                        .width(Size::px(300.0))
                        .height(Size::px(100.0))
                        .overflow(Overflow::Scroll),
                ),
            ))
            .style(
                Style::new()
                    .width(Size::px(400.0))
                    .height(Size::px(400.0))
                    .overflow(Overflow::Hidden),
            )
        },
    );

    // Compute layout and build render list
    window.context.compute_layout(800.0, 600.0);
    window.context.build_render_list(crate::style::Rect {
        x: 0.0,
        y: 0.0,
        w: 800.0,
        h: 600.0,
    });

    // Pick at (50, 50) which is inside the inner scrollable container
    let hit_nodes = window.context.pick(50.0, 50.0);
    assert!(hit_nodes.len() >= 2);

    // Find outer (Hidden) and inner (Scroll) nodes
    let mut inner_scroll_node = None;
    let mut outer_hidden_node = None;
    for &node in &hit_nodes {
        let overflow = node.get_constraints(&window.context).map(|c| c.overflow);
        if overflow == Some(Overflow::Scroll) {
            inner_scroll_node = Some(node);
        } else if overflow == Some(Overflow::Hidden) {
            outer_hidden_node = Some(node);
        }
    }
    let inner_node = inner_scroll_node.expect("Should find inner scroll node");
    let outer_node = outer_hidden_node.expect("Should find outer hidden node");

    // 1. Dispatch touch gesture Moves simulating a natural swipe across two frames (10ms apart)
    window.dispatch_and_rebuild(Event::MouseWheel {
        delta_x: 0.0,
        delta_y: -20.0,
        is_touchpad: true,
        phase: winit::event::TouchPhase::Moved,
        hit_nodes: hit_nodes.clone(),
    });
    std::thread::sleep(std::time::Duration::from_millis(10));
    window.dispatch_and_rebuild(Event::MouseWheel {
        delta_x: 0.0,
        delta_y: -20.0,
        is_touchpad: true,
        phase: winit::event::TouchPhase::Moved,
        hit_nodes: hit_nodes.clone(),
    });

    // The inner node should have scrolled
    let inner_scroll_y = inner_node
        .get_constraints(&window.context)
        .unwrap()
        .scroll
        .y;
    let outer_scroll_y = outer_node
        .get_constraints(&window.context)
        .unwrap()
        .scroll
        .y;
    assert!(
        inner_scroll_y > 0.0,
        "Inner node scroll.y should have increased"
    );
    assert_eq!(
        outer_scroll_y, 0.0,
        "Outer hidden node should NOT have scrolled"
    );

    // 2. Dispatch TouchPhase::Ended with release
    window.dispatch_and_rebuild(Event::MouseWheel {
        delta_x: 0.0,
        delta_y: 0.0,
        is_touchpad: true,
        phase: winit::event::TouchPhase::Ended,
        hit_nodes: hit_nodes.clone(),
    });

    // The kinetic tracker must be attached to the inner node, NOT the outer node!
    assert!(
        window.scroll.is_gliding(inner_node),
        "Inner node should receive KineticTracker on release"
    );
    assert!(
        !window.scroll.is_gliding(outer_node),
        "Outer hidden node should NEVER receive KineticTracker"
    );

    // 3. Dispatch Tick to verify momentum glide advances scroll
    let prev_scroll_y = inner_scroll_y;
    window.dispatch_and_rebuild(Event::Tick { dt: 0.016 });
    let after_tick_scroll_y = inner_node
        .get_constraints(&window.context)
        .unwrap()
        .scroll
        .y;
    assert!(
        after_tick_scroll_y > prev_scroll_y,
        "Inner scroll node should continue gliding on tick"
    );
}

#[test]
fn test_stylus_interaction_and_widget_compatibility() {
    use crate::ui::widgets::button;

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum AppMsg {
        ButtonClicked,
    }

    let mut window = Window::with(
        0,
        |state: &mut i32, msg: AppMsg| match msg {
            AppMsg::ButtonClicked => *state += 1,
        },
        |_state: &i32| button("Tap Me").on_click(AppMsg::ButtonClicked),
    );

    window.context.compute_layout(400.0, 300.0);
    window.context.build_render_list(crate::style::Rect {
        x: 0.0,
        y: 0.0,
        w: 400.0,
        h: 300.0,
    });

    let hit_nodes = window.context.pick(10.0, 10.0).to_vec();
    assert!(!hit_nodes.is_empty());

    // 1. Tablet stylus contact down: emits StylusInput followed by MouseInput(Left, pressed=true)
    window.dispatch_and_rebuild(Event::StylusInput {
        x: 10.0,
        y: 10.0,
        pressure: 0.8,
        tilt: Some((12.0, -5.0)),
        is_eraser: false,
        pressed: true,
        hit_nodes: hit_nodes.clone(),
    });
    window.dispatch_and_rebuild(Event::MouseInput {
        button: winit::event::MouseButton::Left,
        pressed: true,
        x: 10.0,
        y: 10.0,
        hit_nodes: hit_nodes.clone(),
    });

    assert_eq!(window.state, 0);

    // 2. Tablet stylus contact release: emits StylusInput followed by MouseInput(Left, pressed=false)
    window.dispatch_and_rebuild(Event::StylusInput {
        x: 10.0,
        y: 10.0,
        pressure: 0.0,
        tilt: Some((12.0, -5.0)),
        is_eraser: false,
        pressed: false,
        hit_nodes: hit_nodes.clone(),
    });
    window.dispatch_and_rebuild(Event::MouseInput {
        button: winit::event::MouseButton::Left,
        pressed: false,
        x: 10.0,
        y: 10.0,
        hit_nodes: hit_nodes.clone(),
    });

    assert_eq!(
        window.state, 1,
        "Button click should be triggered by stylus tap via pointer fallback"
    );
}

#[test]
fn test_on_scroll_integration() {
    use crate::ui::ViewEventExt;
    use crate::ui::style::ViewStyleExt;
    use crate::ui::widgets::{column, scroll_view, text};

    #[derive(Debug, Clone, PartialEq)]
    struct ScrollInfo {
        scroll_y: f32,
        source: ScrollSource,
    }

    #[derive(Debug, Clone)]
    enum Msg {
        Scrolled(ScrollInfo),
    }

    let mut window = Window::with(
        Vec::<ScrollInfo>::new(),
        |state: &mut Vec<ScrollInfo>, msg: Msg| match msg {
            Msg::Scrolled(info) => {
                state.push(info);
            }
        },
        |_state: &Vec<ScrollInfo>| {
            scroll_view(
                column((
                    text("Item 1"),
                    text("Item 2"),
                    text("Item 3"),
                    text("Item 4"),
                    text("Item 5"),
                ))
                .style(
                    crate::style::Style::new()
                        .width(crate::style::Size::px(200.0))
                        .height(crate::style::Size::px(600.0)),
                ),
            )
            .style(
                crate::style::Style::new()
                    .width(crate::style::Size::px(200.0))
                    .height(crate::style::Size::px(100.0)),
            )
            .on_scroll(|_state, ctx| {
                Some(Msg::Scrolled(ScrollInfo {
                    scroll_y: ctx.scroll_y,
                    source: ctx.source,
                }))
            })
        },
    );

    window.context.compute_layout(400.0, 400.0);
    window.context.build_render_list(crate::style::Rect {
        x: 0.0,
        y: 0.0,
        w: 400.0,
        h: 400.0,
    });

    let hit_nodes = window.context.pick(50.0, 50.0).to_vec();
    assert!(!hit_nodes.is_empty());

    // 1. Touchpad move
    window.dispatch_and_rebuild(Event::MouseWheel {
        delta_x: 0.0,
        delta_y: -20.0,
        is_touchpad: true,
        phase: winit::event::TouchPhase::Moved,
        hit_nodes: hit_nodes.clone(),
    });

    assert!(
        !window.state.is_empty(),
        "Should have received on_scroll event"
    );
    let last = window.state.last().unwrap();
    assert_eq!(last.source, ScrollSource::Touchpad);
    assert!(last.scroll_y > 0.0);

    // 2. Touchpad end and glide via Tick
    window.dispatch_and_rebuild(Event::MouseWheel {
        delta_x: 0.0,
        delta_y: 0.0,
        is_touchpad: true,
        phase: winit::event::TouchPhase::Ended,
        hit_nodes: hit_nodes.clone(),
    });

    let count_before = window.state.len();
    window.dispatch_and_rebuild(Event::Tick { dt: 0.016 });
    if window.state.len() > count_before {
        let kinetic = window.state.last().unwrap();
        assert_eq!(kinetic.source, ScrollSource::Kinetic);
    }

    // 3. Mouse wheel scroll
    window.dispatch_and_rebuild(Event::MouseWheel {
        delta_x: 0.0,
        delta_y: -2.0,
        is_touchpad: false,
        phase: winit::event::TouchPhase::Moved,
        hit_nodes: hit_nodes.clone(),
    });
    let count_before_wheel = window.state.len();
    window.dispatch_and_rebuild(Event::Tick { dt: 0.016 });
    if window.state.len() > count_before_wheel {
        let wheel = window.state.last().unwrap();
        assert_eq!(wheel.source, ScrollSource::Wheel);
    }

    // 4. Scrollbar thumb drag
    window.dispatch_and_rebuild(Event::MouseInput {
        button: winit::event::MouseButton::Left,
        pressed: true,
        x: 195.0,
        y: 20.0,
        hit_nodes: hit_nodes.clone(),
    });
    window.dispatch_and_rebuild(Event::CursorMoved {
        x: 195.0,
        y: 60.0,
        delta_x: 0.0,
        delta_y: 40.0,
        hit_nodes: hit_nodes.clone(),
    });
    let thumb_event = window.state.last().unwrap();
    assert_eq!(thumb_event.source, ScrollSource::Thumb);

    window.dispatch_and_rebuild(Event::MouseInput {
        button: winit::event::MouseButton::Left,
        pressed: false,
        x: 195.0,
        y: 60.0,
        hit_nodes: hit_nodes.clone(),
    });
}

#[test]
fn test_adaptive_metric_cards_layout() {
    use crate::style::{Edges, FlexDirection, Size, Style, TextStyle};
    use crate::text_property::FontWeight;
    use crate::ui::widgets::{column, container, row, text};
    use crate::ui::{Either, ViewEventExt, ViewStyleExt, adaptive};
    use crate::{clr, rgb};

    fn metric_card_test(
        title: &str,
        value: &str,
        change: &str,
        accent_color: crate::Color,
    ) -> impl crate::ui::View<(f32, f32), Message = (f32, f32)> {
        container((
            text::<_, (f32, f32)>(title).style(Style::new().set_text_style(TextStyle {
                font_size: crate::style::Length::Px(13.0),
                color: rgb!(100, 116, 139),
                font_weight: FontWeight::MEDIUM,
                ..Default::default()
            })),
            text::<_, (f32, f32)>(value).style(Style::new().set_text_style(TextStyle {
                font_size: crate::style::Length::Px(26.0),
                color: rgb!(15, 23, 42),
                font_weight: FontWeight::BOLD,
                ..Default::default()
            })),
            text::<_, (f32, f32)>(change).style(Style::new().set_text_style(TextStyle {
                font_size: crate::style::Length::Px(12.0),
                color: accent_color,
                font_weight: FontWeight::BOLD,
                ..Default::default()
            })),
        ))
        .style(
            Style::new()
                .flex_grow(1.0)
                .width(Size::Fill)
                .padding(Edges::all(20.0))
                .bg_color(clr!(white))
                .border(1.0, rgb!(226, 232, 240))
                .corner_radius(12.0)
                .flex_direction(FlexDirection::Column)
                .gap(6.0),
        )
    }

    let mut window = Window::with(
        (0.0f32, 0.0f32),
        |state: &mut (f32, f32), (w, h)| {
            *state = (w, h);
        },
        |_state: &(f32, f32)| {
            column((adaptive(|bounds| {
                if bounds.w > 560.0 {
                    Either::Left(
                        row((
                            metric_card_test(
                                "Total Revenue",
                                "$48,250",
                                "+12.4%",
                                rgb!(16, 185, 129),
                            ),
                            metric_card_test("Active Users", "2,420", "+8.1%", rgb!(37, 99, 235)),
                            metric_card_test(
                                "Conversion Rate",
                                "3.42%",
                                "+1.2%",
                                rgb!(124, 58, 237),
                            ),
                        ))
                        .style(Style::new().width(Size::Fill).gap(16.0)),
                    )
                } else {
                    Either::Right(
                        column((
                            metric_card_test(
                                "Total Revenue",
                                "$48,250",
                                "+12.4%",
                                rgb!(16, 185, 129),
                            ),
                            metric_card_test("Active Users", "2,420", "+8.1%", rgb!(37, 99, 235)),
                            metric_card_test(
                                "Conversion Rate",
                                "3.42%",
                                "+1.2%",
                                rgb!(124, 58, 237),
                            ),
                        ))
                        .style(Style::new().width(Size::Fill).gap(12.0)),
                    )
                }
            })
            .style(
                Style::new()
                    .width(Size::Fill)
                    .flex_grow(1.0)
                    .padding(Edges::all(24.0)),
            )
            .on_resize(|_state, bounds| Some((bounds.w, bounds.h))),))
            .style(Style::new().width(Size::Fill).height(Size::Fill))
        },
    );

    window.context.compute_layout(720.0, 450.0);
    let root_comp = window
        .context
        .layout
        .root
        .and_then(|r| window.context.layout.get_computed(r))
        .copied()
        .unwrap_or_default();
    let mut iterations = 0;
    while iterations < 3 {
        window
            .view
            .on_layout(&mut window.element, root_comp, &mut window.context);
        if window.context.has_dirties() {
            window.context.compute_layout(720.0, 450.0);
            iterations += 1;
        } else {
            break;
        }
    }

    // Verify that container has rendered cards with width > 0
    window.context.build_render_list(crate::style::Rect {
        x: 0.0,
        y: 0.0,
        w: 720.0,
        h: 450.0,
    });

    // Pick near center to ensure cards exist in layout hierarchy
    let hit_nodes = window.context.pick(200.0, 50.0);
    assert!(
        !hit_nodes.is_empty(),
        "Cards must be present in hit testing"
    );
}

#[test]
fn test_clipboard_copy_request_and_paste_event() {
    use crate::ui::widgets::input_text;

    let mut window = Window::with(
        "Initial".to_string(),
        |state: &mut String, msg: String| {
            *state = msg;
        },
        |_state: &String| input_text(),
    );

    window.context.compute_layout(400.0, 300.0);
    let input_node = window.context.layout.root.unwrap();
    window.context.request_focus(Node(input_node));

    window
        .context
        .clipboard_copy(crate::ClipboardData::Text(" World".into()));
    assert_eq!(
        window.context.clipboard_get(),
        Some(crate::ClipboardData::Text(" World".into()))
    );

    window.dispatch_and_rebuild(Event::Paste {
        text: " World".into(),
        focused_node: Some(Node(input_node)),
    });

    assert_eq!(window.state, "Initial World");
}

#[test]
fn test_window_tick_applies_all_sequence_on_resize_messages_in_one_frame() {
    use crate::style::{Size, Style};
    use crate::ui::keyed::{keyed, keyed_sequence};
    use crate::ui::widgets::column;
    use crate::ui::{ViewEventExt, ViewStyleExt};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let view_builds = Arc::new(AtomicUsize::new(0));
    let builds_in_view = Arc::clone(&view_builds);

    let mut window = Window::with(
        Vec::<(usize, f32)>::new(),
        |state: &mut Vec<(usize, f32)>, msg: (usize, f32)| {
            state.push(msg);
        },
        move |_state: &Vec<(usize, f32)>| {
            builds_in_view.fetch_add(1, Ordering::Relaxed);
            column(keyed_sequence((0..50).map(|i| {
                keyed(
                    i,
                    text(format!("lyric {i}"))
                        .style(Style::new().width(Size::px(200.)).height(Size::px(18.)))
                        .on_resize(move |_, c| Some((i, c.h))),
                )
            })))
        },
    );

    assert_eq!(view_builds.load(Ordering::Relaxed), 1);

    window.context.compute_layout(400.0, 1200.0);
    let root_comp = window
        .context
        .layout
        .root
        .and_then(|r| window.context.layout.get_computed(r))
        .copied()
        .unwrap_or_default();
    window
        .view
        .on_layout(&mut window.element, root_comp, &mut window.context);

    window.dispatch_and_rebuild(Event::Tick { dt: 0.016 });

    assert_eq!(window.state.len(), 50);
    for (idx, &(i, h)) in window.state.iter().enumerate() {
        assert_eq!(i, idx);
        assert_eq!(h, 18.0);
    }
    // All 50 updates were batched into a single view rebuild.
    assert_eq!(view_builds.load(Ordering::Relaxed), 2);
}

#[test]
fn test_window_recompose_only_skips_root_view_rebuild_and_recomposes_dirty_scope() {
    use crate::style::{Size, Style};
    use crate::ui::{Signal, ViewEventExt, ViewStyleExt, scope, signal};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct State {
        tick: Signal<i32>,
    }

    let root_builds = Arc::new(AtomicUsize::new(0));
    let root_builds_view = Arc::clone(&root_builds);
    let scope_builds = Arc::new(AtomicUsize::new(0));
    let scope_builds_view = Arc::clone(&scope_builds);

    let mut window = Window::with(
        State { tick: signal(0) },
        |state, msg: i32| {
            state.tick.set(msg);
            Command::recompose_only()
        },
        move |state| {
            root_builds_view.fetch_add(1, Ordering::Relaxed);
            let sig = state.tick.clone();
            let sb = Arc::clone(&scope_builds_view);
            scope(move || {
                sb.fetch_add(1, Ordering::Relaxed);
                text(format!("tick:{}", sig.get()))
                    .style(Style::new().width(Size::px(100.)).height(Size::px(24.)))
                    .on_click(|_, _| Some(42))
            })
        },
    );

    assert_eq!(root_builds.load(Ordering::Relaxed), 1);
    assert_eq!(scope_builds.load(Ordering::Relaxed), 1);

    let node = window.view.get_node(&window.element);
    window.dispatch_and_rebuild(Event::MouseInput {
        button: winit::event::MouseButton::Left,
        pressed: true,
        x: 0.0,
        y: 0.0,
        hit_nodes: vec![node],
    });
    window.dispatch_and_rebuild(Event::MouseInput {
        button: winit::event::MouseButton::Left,
        pressed: false,
        x: 0.0,
        y: 0.0,
        hit_nodes: vec![node],
    });

    // Root view builder must NOT run again; only the dirty scope recomposes.
    assert_eq!(root_builds.load(Ordering::Relaxed), 1);
    assert_eq!(scope_builds.load(Ordering::Relaxed), 2);
    assert_eq!(node.get_text(&window.context), Some("tick:42"));
}

#[test]
fn test_window_direct_signal_mutation_in_event_recomposes_without_root_rebuild() {
    use crate::style::{Size, Style};
    use crate::ui::{ViewEventExt, ViewStyleExt, scope, signal};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let sig = signal(10);
    let sig_view = sig.clone();
    let root_builds = Arc::new(AtomicUsize::new(0));
    let root_builds_view = Arc::clone(&root_builds);
    let scope_builds = Arc::new(AtomicUsize::new(0));
    let scope_builds_view = Arc::clone(&scope_builds);

    let mut window = Window::with(
        (),
        |_, _: ()| (),
        move |_| {
            root_builds_view.fetch_add(1, Ordering::Relaxed);
            let s_read = sig_view.clone();
            let s_write = sig_view.clone();
            let sb = Arc::clone(&scope_builds_view);
            scope(move || {
                sb.fetch_add(1, Ordering::Relaxed);
                let s_click = s_write.clone();
                text(format!("val:{}", s_read.get()))
                    .style(Style::new().width(Size::px(100.)).height(Size::px(24.)))
                    .on_click(move |_, _| {
                        s_click.set(99);
                        None
                    })
            })
        },
    );

    let node = window.view.get_node(&window.element);
    window.dispatch_and_rebuild(Event::MouseInput {
        button: winit::event::MouseButton::Left,
        pressed: true,
        x: 0.0,
        y: 0.0,
        hit_nodes: vec![node],
    });
    window.dispatch_and_rebuild(Event::MouseInput {
        button: winit::event::MouseButton::Left,
        pressed: false,
        x: 0.0,
        y: 0.0,
        hit_nodes: vec![node],
    });

    assert_eq!(root_builds.load(Ordering::Relaxed), 1);
    assert_eq!(scope_builds.load(Ordering::Relaxed), 2);
    assert_eq!(node.get_text(&window.context), Some("val:99"));
}

/// What a scroll test's listeners told: the messages, in order.
#[derive(Clone, Debug, PartialEq)]
enum Told {
    Scroll(crate::ui::ScrollContext),
    Thumb(crate::ui::ThumbScrollContext),
    Click,
}

/// A 200 × 100 box at the top left of the window that shows a part of
/// `content` (w, h), and tells what happens to it.
fn scroll_box(content: (f32, f32)) -> Window<Vec<Told>, impl View<Vec<Told>, Message = Told>> {
    use crate::style::{Overflow, Size, Style};
    use crate::ui::{ViewEventExt, ViewStyleExt};

    let mut window = Window::with(
        Vec::new(),
        |state: &mut Vec<Told>, msg: Told| state.push(msg),
        move |_: &Vec<Told>| {
            crate::ui::widgets::column((text("").style(
                Style::new()
                    .width(Size::px(content.0))
                    .height(Size::px(content.1))
                    .flex_shrink(0.0),
            ),))
            .style(
                Style::new()
                    .width(Size::px(200.0))
                    .height(Size::px(100.0))
                    .overflow(Overflow::Scroll),
            )
            .on_click(|_, _| Some(Told::Click))
            .on_thumb_scroll(|_, ctx| Some(Told::Thumb(ctx)))
            .on_scroll(|_, ctx| Some(Told::Scroll(ctx)))
        },
    );
    window.context.compute_layout(400.0, 400.0);
    window
}

impl<V: View<Vec<Told>, Message = Told> + 'static> Window<Vec<Told>, V> {
    fn scroll_node(&self) -> Node {
        self.view.get_node(&self.element)
    }

    fn scroll_offset(&self) -> (f32, f32) {
        let scroll = self
            .scroll_node()
            .get_constraints(&self.context)
            .unwrap()
            .scroll;
        (scroll.x, scroll.y)
    }

    fn mouse(&mut self, pressed: bool, x: f32, y: f32) {
        let hit_nodes = vec![self.scroll_node()];
        self.dispatch_and_rebuild(Event::MouseInput {
            button: winit::event::MouseButton::Left,
            pressed,
            x,
            y,
            hit_nodes,
        });
    }

    fn move_to(&mut self, x: f32, y: f32) {
        let hit_nodes = vec![self.scroll_node()];
        self.dispatch_and_rebuild(Event::CursorMoved {
            x,
            y,
            delta_x: 0.0,
            delta_y: 0.0,
            hit_nodes,
        });
    }

    fn wheel(&mut self, delta_x: f32, delta_y: f32) {
        let hit_nodes = vec![self.scroll_node()];
        self.dispatch_and_rebuild(Event::MouseWheel {
            delta_x,
            delta_y,
            is_touchpad: false,
            phase: winit::event::TouchPhase::Moved,
            hit_nodes,
        });
    }

    fn glide_to_rest(&mut self) {
        for _ in 0..200 {
            self.dispatch_and_rebuild(Event::Tick { dt: 0.016 });
        }
    }
}

/// Each scrollbar's thumb follows the pointer: over the whole track, the
/// content goes from one end to the other, and no further.
#[test]
fn test_dragging_a_thumb_scrolls_its_axis() {
    // Vertically, then horizontally: a tenth of the content shows.
    for (content, across, track) in [
        ((200.0, 1000.0), 195.0, 100.0),
        ((2000.0, 100.0), 95.0, 200.0),
    ] {
        let vertical = content.1 > 100.0;
        let mut window = scroll_box(content);
        let at = |along: f32| {
            if vertical {
                (across, along)
            } else {
                (along, across)
            }
        };
        let offset = |window: &Window<_, _>| {
            let (x, y) = window.scroll_offset();
            if vertical { (y, x) } else { (x, y) }
        };
        let max = if vertical { 900.0 } else { 1800.0 };

        let (x, y) = at(2.0);
        window.mouse(true, x, y);
        let Some(Told::Thumb(start)) = window.state.last().cloned() else {
            panic!("no thumb event: {:?}", window.state);
        };
        assert!(start.is_dragging);
        assert_eq!(start.scroll_pct, 0.0);
        let thumb = if vertical {
            start.thumb.h
        } else {
            start.thumb.w
        };

        // Half of the way the thumb can go.
        let (x, y) = at(2.0 + (track - thumb) / 2.0);
        window.move_to(x, y);
        let (along, other) = offset(&window);
        assert!((along - max / 2.0).abs() < 0.01, "{along}");
        assert_eq!(other, 0.0);
        assert!(
            window
                .state
                .iter()
                .any(|told| matches!(told, Told::Scroll(ctx) if ctx.source == ScrollSource::Thumb))
        );

        // The pointer leaves the window: the end, not beyond.
        let (x, y) = at(5000.0);
        window.move_to(x, y);
        assert_eq!(offset(&window).0, max);

        window.mouse(false, x, y);
        let thumbs: Vec<_> = window
            .state
            .iter()
            .filter_map(|told| match told {
                Told::Thumb(ctx) => Some(*ctx),
                _ => None,
            })
            .collect();
        let end = thumbs.last().unwrap();
        assert!(!end.is_dragging);
        assert_eq!(end.scroll_pct, 1.0);
        let far = if vertical {
            end.thumb.y + end.thumb.h
        } else {
            end.thumb.x + end.thumb.w
        };
        assert!((far - track).abs() < 0.01, "the thumb ends at {far}");

        // Let go: the pointer no longer moves it.
        let (x, y) = at(2.0);
        window.move_to(x, y);
        assert_eq!(offset(&window).0, max);
    }
}

/// Content dragged by more than 8 px follows the pointer, and the press is
/// then no click. Below that, it is one, and nothing scrolls.
#[test]
fn test_dragging_content_scrolls_it_instead_of_clicking() {
    let mut window = scroll_box((600.0, 1000.0));
    window.mouse(true, 100.0, 50.0);
    window.move_to(104.0, 46.0);
    window.mouse(false, 104.0, 46.0);
    assert_eq!(window.scroll_offset(), (0.0, 0.0));
    assert_eq!(window.state, [Told::Click]);

    window.state.clear();
    window.mouse(true, 100.0, 50.0);
    window.move_to(70.0, 10.0);
    assert_eq!(window.scroll_offset(), (30.0, 40.0));
    window.move_to(170.0, 20.0);
    assert_eq!(window.scroll_offset(), (0.0, 30.0));
    window.mouse(false, 170.0, 20.0);
    assert!(!window.state.contains(&Told::Click), "{:?}", window.state);
    window.move_to(0.0, 0.0);
    assert_eq!(window.scroll_offset(), (0.0, 30.0), "it was let go");
}

/// Content that moves when it is let go glides on the same way.
#[test]
fn test_content_let_go_while_moving_glides() {
    let mut window = scroll_box((200.0, 5000.0));
    window.mouse(true, 100.0, 90.0);
    for step in 1..=4 {
        std::thread::sleep(std::time::Duration::from_millis(4));
        window.move_to(100.0, 90.0 - 15.0 * step as f32);
    }
    window.mouse(false, 100.0, 30.0);
    let (_, released) = window.scroll_offset();
    assert_eq!(released, 60.0);
    window.glide_to_rest();
    assert!(window.scroll_offset().1 > released + 10.0);
    assert!(
        matches!(window.state.last(), Some(Told::Scroll(ctx)) if ctx.source == ScrollSource::Kinetic)
    );
}

/// A wheel notch glides 45 / 4.8 times its delta. It turns to the horizontal
/// axis when that is the only one that scrolls, and stops at the end.
#[test]
fn test_wheel_glides_along_the_axis_that_scrolls() {
    let mut window = scroll_box((200.0, 1000.0));
    window.wheel(0.0, -20.0);
    window.glide_to_rest();
    let (x, y) = window.scroll_offset();
    assert_eq!(x, 0.0);
    assert!((y - 187.5).abs() < 0.1, "{y}");
    assert!(
        matches!(window.state.last(), Some(Told::Scroll(ctx)) if ctx.source == ScrollSource::Wheel)
    );
    // The other way: a glide does not have to be braked first.
    window.wheel(0.0, -20.0);
    window.wheel(0.0, 10.0);
    window.glide_to_rest();
    assert!((window.scroll_offset().1 - 93.75).abs() < 0.1);
    // Notches add up, to 3000 px/s for these: two runs reach the end.
    for _ in 0..2 {
        for _ in 0..20 {
            window.wheel(0.0, -20.0);
        }
        window.glide_to_rest();
    }
    assert_eq!(window.scroll_offset().1, 900.0);

    let mut window = scroll_box((1000.0, 100.0));
    window.wheel(0.0, -20.0);
    window.glide_to_rest();
    let (x, y) = window.scroll_offset();
    assert!((x - 187.5).abs() < 0.1, "{x}");
    assert_eq!(y, 0.0);
}

/// A window whose text area, in a page that scrolls, shows the middle of a
/// long text.
fn long_text_window() -> (Window<String, impl View<String, Message = String>>, Node) {
    use crate::style::{Edges, LineHeight, Size, Style, TextStyle};
    use crate::ui::style::ViewStyleExt;
    use crate::ui::widgets::{column, scroll_view, spacer, text_area};

    let text: String = (0..40).map(|i| format!("Line number {i}\n")).collect();
    let mut window = Window::with(
        text,
        |state: &mut String, text: String| *state = text,
        |_: &String| {
            let area = text_area().style(
                Style::new()
                    .width(Size::px(300.0))
                    .height(Size::px(120.0))
                    .padding(Edges::all(10.0))
                    .set_text_style(
                        TextStyle::new()
                            .line_height(LineHeight::Relative(1.5))
                            .wrap(true),
                    ),
            );
            let below = spacer().style(Style::new().height(Size::px(900.0)).flex_shrink(0.0));
            scroll_view(column((area, below)))
                .style(Style::new().width(Size::px(400.0)).height(Size::px(300.0)))
        },
    );
    window.dispatch_and_rebuild(Event::Tick { dt: 0.01 });
    draw(&mut window);
    let hits = window.context.pick(50.0, 50.0).to_vec();
    let is_area = |n: &&Node| {
        let computed = n.get_computed(&window.context);
        computed.is_some_and(|c| c.h == 120.0)
    };
    let area = *hits.iter().find(is_area).unwrap();
    area.update_constraints(&mut window.context, |c| c.scroll.y = 300.0);
    draw(&mut window);
    (window, area)
}

fn draw<S: 'static, V: View<S> + 'static>(window: &mut Window<S, V>)
where
    V::Message: 'static + Send,
{
    window.context.compute_layout(400.0, 300.0);
    window.context.build_render_list(crate::style::Rect {
        x: 0.0,
        y: 0.0,
        w: 400.0,
        h: 300.0,
    });
}

/// Selecting text is all that a drag over it does: neither the text nor the
/// page is dragged along with the pointer.
#[test]
fn a_drag_that_selects_drags_no_content() {
    let (mut window, area) = long_text_window();
    let scroll = |w: &Window<String, _>, n: Node| n.get_constraints(&w.context).unwrap().scroll.y;
    let page = window.context.layout.root.map(Node).unwrap();
    let hits = window.context.pick(50.0, 100.0).to_vec();
    let mouse = |pressed, y, hit_nodes: &[Node]| Event::MouseInput {
        button: winit::event::MouseButton::Left,
        pressed,
        x: 50.0,
        y,
        hit_nodes: hit_nodes.to_vec(),
    };
    window.dispatch_and_rebuild(mouse(true, 100.0, &hits));
    let drag = |window: &mut Window<_, _>, y| {
        window.dispatch_and_rebuild(Event::CursorMoved {
            x: 50.0,
            y,
            delta_x: 0.0,
            delta_y: 0.0,
            hit_nodes: hits.clone(),
        });
        draw(window);
    };
    for y in [90.0, 70.0, 40.0, 20.0, 60.0, 30.0] {
        drag(&mut window, y);
        assert_eq!(scroll(&window, area), 300.0, "at {y}");
    }
    // Past the top, moving or not, it only ever goes up.
    let mut last = 300.0;
    for y in [-20.0, -24.0, -20.0, -30.0, -22.0] {
        drag(&mut window, y);
        window.dispatch_and_rebuild(Event::Tick { dt: 0.016 });
        draw(&mut window);
        let now = scroll(&window, area);
        assert!(now < last, "{now} after {last}");
        last = now;
    }
    window.dispatch_and_rebuild(mouse(false, -22.0, &hits));
    window.dispatch_and_rebuild(Event::Tick { dt: 0.016 });
    assert_eq!(scroll(&window, area), last, "let go, it stays");
    assert_eq!(scroll(&window, page), 0.0);
}

/// A window filled by a view that is red while hovered, says when the pointer
/// comes and goes, and holds the pointer while dragged.
fn hover_window() -> Window<Vec<&'static str>, impl View<Vec<&'static str>, Message = &'static str>>
{
    use crate::style::{Size, Style};
    use crate::ui::event::EventKind;
    use crate::ui::{ViewEventExt, ViewStyleExt};

    let mut window = Window::with(
        Vec::new(),
        |state: &mut Vec<&'static str>, msg| state.push(msg),
        |_: &Vec<&'static str>| {
            text("")
                .style(
                    Style::new()
                        .width(Size::px(100.0))
                        .height(Size::px(100.0))
                        .bg_color(crate::clr!(white))
                        .on_hover(|s| s.bg_color(crate::clr!(red))),
                )
                .on_drag(|_, _| None)
                .on_event(EventKind::HoverIn, |_| Some("in"))
                .on_event(EventKind::HoverOut, |_| Some("out"))
        },
    );
    window.context.compute_layout(100.0, 100.0);
    window
}

fn is_red<S: 'static, V: View<S> + 'static>(window: &Window<S, V>) -> bool
where
    V::Message: 'static + Send,
{
    let node = window.view.get_node(&window.element);
    let effects = node.get_effects(&window.context).unwrap();
    effects.background == crate::clr!(red).into()
}

fn left_button(pressed: bool, hit_nodes: Vec<Node>) -> Event {
    Event::MouseInput {
        button: winit::event::MouseButton::Left,
        pressed,
        x: 50.0,
        y: 50.0,
        hit_nodes,
    }
}

fn pointer_at(hit_nodes: Vec<Node>) -> Event {
    Event::CursorMoved {
        x: 50.0,
        y: 50.0,
        delta_x: 0.0,
        delta_y: 0.0,
        hit_nodes,
    }
}

/// Nothing stays hovered once the pointer left the window.
#[test]
fn leaving_the_window_ends_the_hover() {
    let mut window = hover_window();
    let node = window.view.get_node(&window.element);

    window.dispatch_and_rebuild(pointer_at(vec![node]));
    assert!(is_red(&window));
    window.pointer_left();
    assert!(!is_red(&window));
    assert_eq!(window.state, ["in", "out"]);

    // Leaving twice says it once.
    window.pointer_left();
    assert_eq!(window.state, ["in", "out"]);
}

/// A view dragged out of the window keeps its hover until the button is let go.
#[test]
fn a_drag_out_of_the_window_ends_the_hover_on_release() {
    let mut window = hover_window();
    let node = window.view.get_node(&window.element);

    window.dispatch_and_rebuild(pointer_at(vec![node]));
    window.dispatch_and_rebuild(left_button(true, vec![node]));
    assert!(window.context.has_pointer_capture());

    window.pointer_left();
    assert!(is_red(&window));
    assert_eq!(window.state, ["in"]);

    window.dispatch_and_rebuild(left_button(false, vec![node]));
    window.end_hover_outside();
    assert!(!is_red(&window));
    assert_eq!(window.state, ["in", "out"]);
}

/// Letting go of a drag inside the window leaves the hover alone.
#[test]
fn a_release_inside_the_window_keeps_the_hover() {
    let mut window = hover_window();
    let node = window.view.get_node(&window.element);

    window.dispatch_and_rebuild(pointer_at(vec![node]));
    window.dispatch_and_rebuild(left_button(true, vec![node]));
    window.dispatch_and_rebuild(left_button(false, vec![node]));
    window.end_hover_outside();
    assert!(is_red(&window));
    assert_eq!(window.state, ["in"]);
}

/// The frame of a window follows its tiling, without waiting for a resize.
#[test]
fn a_tiled_window_gets_square_corners() {
    use crate::TiledEdges;
    use crate::ui::widgets::csd_frame;

    let mut window = Window::with((), |_: &mut (), _: ()| {}, |_: &()| csd_frame(text("App")));
    fn radii<V: View<(), Message = ()> + 'static>(w: &Window<(), V>) -> String {
        let frame = w.view.get_node(&w.element).children(&w.context)[0];
        format!("{:?}", frame.get_effects(&w.context).unwrap().border.radius)
    }

    let floating = radii(&window);

    window.set_tiled_edges(TiledEdges::LEFT | TiledEdges::TOP | TiledEdges::BOTTOM);
    let half = radii(&window);
    assert_ne!(half, floating);
    assert!(window.context.is_window_tiled());

    // A quarter keeps the corner that meets neither edge, but on Windows.
    window.set_tiled_edges(TiledEdges::LEFT | TiledEdges::TOP);
    assert_eq!(radii(&window) == half, cfg!(windows));
    assert_ne!(radii(&window), floating);

    window.set_tiled_edges(TiledEdges::empty());
    assert_eq!(radii(&window), floating);
    assert!(!window.context.is_window_tiled());
}

/// While the debugger chooses an element, the click belongs to it: the view
/// sees neither its press nor its release, but does see the next one.
#[test]
fn test_picking_for_the_debugger_hides_the_click_from_the_views() {
    use crate::debugger::{DebugCommand, DebugCommander, DebugEvent, DebuggerThread};
    use crate::ui::ViewStyleExt as _;
    use winit::event::{ButtonSource, ElementState, MouseButton, WindowEvent};

    let mut window = Window::with(
        (),
        |_: &mut (), _: ()| {},
        |_: &()| text::<_, ()>("a").style(crate::Style::new().width(crate::Size::px(100.0))),
    );
    window.context.compute_layout(200.0, 200.0);
    window.context.build_render_list(crate::Rect {
        x: 0.0,
        y: 0.0,
        w: 200.0,
        h: 200.0,
    });
    let node = window.context.root_node().unwrap();
    let c = node.get_computed(&window.context).unwrap();
    // Events are in device pixels: the scale factor is 2 here.
    let position = winit::dpi::PhysicalPosition::new((c.x + 1.0) * 2.0, (c.y + 1.0) * 2.0).cast();

    let (events, rx_events) = std::sync::mpsc::channel();
    let (tx_commands, commands) = std::sync::mpsc::channel();
    let commander = DebugCommander::new(tx_commands, || {});
    window.debug = Some(debug::DebugLink::new(DebuggerThread {
        events,
        commands,
        thread: None,
    }));

    let button = |state, button| WindowEvent::PointerButton {
        device_id: None,
        event_time: None,
        is_macos_activation_click: false,
        state,
        position,
        primary: true,
        button: ButtonSource::Mouse(button),
    };
    let (press, release) = (ElementState::Pressed, ElementState::Released);
    let mut taken = |event| window.pick_for_debugger(&event, 2.0);

    assert!(!taken(button(press, MouseButton::Left)), "not picking yet");
    assert!(!taken(button(release, MouseButton::Left)));

    commander.send(DebugCommand::PickNode);
    window.run_debugger_commands();
    let mut taken = |event| window.pick_for_debugger(&event, 2.0);
    assert!(taken(button(press, MouseButton::Right)));
    assert!(taken(button(release, MouseButton::Right)));
    assert!(taken(button(press, MouseButton::Left)));
    assert!(taken(button(release, MouseButton::Left)));
    assert!(!taken(button(press, MouseButton::Left)), "for the view");
    assert!(!taken(button(release, MouseButton::Left)));

    let picked: Vec<_> = rx_events
        .try_iter()
        .filter_map(|event| match event {
            DebugEvent::NodePicked(node) => Some(node),
            _ => None,
        })
        .collect();
    assert_eq!(picked, [Some(node)]);
    assert_eq!(window.context.highlight_node, Some(node));
}

/// A swipe along a text input scrolls through its text; one up or down over it
/// scrolls the page, and so does a wheel.
#[test]
fn test_swipe_scrolls_a_text_input() {
    use crate::style::{Overflow, Size, Style};
    use crate::ui::ViewStyleExt;
    use crate::ui::widgets::{column, input_text, text};
    use winit::event::TouchPhase::{self, Ended, Moved, Started};

    let mut window = Window::with(
        "a text that is far too long for the input it is in ".repeat(4),
        |state: &mut String, text: String| *state = text,
        |_: &String| {
            column((
                input_text().style(Style::new().width(Size::px(120.0)).height(Size::px(30.0))),
                text("tall").style(Style::new().height(Size::px(900.0))),
            ))
            .style(
                Style::new()
                    .width(Size::px(300.0))
                    .height(Size::px(200.0))
                    .overflow(Overflow::Scroll),
            )
        },
    );
    let layout = |window: &mut Window<_, _>| {
        window.context.compute_layout(300.0, 200.0);
        window.context.build_render_list(crate::style::Rect {
            x: 0.0,
            y: 0.0,
            w: 300.0,
            h: 200.0,
        });
    };
    window.dispatch_and_rebuild(Event::Tick { dt: 0.016 });
    layout(&mut window);
    let hit_nodes = window.context.pick(50.0, 15.0);
    let find = |window: &Window<_, _>, overflow| {
        let of = |n: &&crate::Node| n.get_constraints(&window.context).unwrap().overflow;
        *hit_nodes.iter().find(|n| of(n) == overflow).unwrap()
    };
    let input = find(&window, Overflow::Hidden);
    let page = find(&window, Overflow::Scroll);
    let scrolled = |window: &Window<_, _>| {
        let of = |n: crate::Node| n.get_constraints(&window.context).unwrap().scroll;
        (of(input).x, of(page).y)
    };
    let step = |window: &mut Window<_, _>, delta: [f32; 2], is_touchpad, phase: TouchPhase| {
        window.dispatch_and_rebuild(Event::MouseWheel {
            delta_x: delta[0],
            delta_y: delta[1],
            is_touchpad,
            phase,
            hit_nodes: hit_nodes.clone(),
        });
        layout(window);
    };

    step(&mut window, [0.0, 0.0], true, Started);
    for _ in 0..3 {
        step(&mut window, [-10.0, -2.0], true, Moved);
    }
    let (along, down) = scrolled(&window);
    assert!(along > 25.0, "{along}");
    assert_eq!(down, 0.0);
    // It stays where it was scrolled to: only the caret takes it back.
    step(&mut window, [0.0, 0.0], true, TouchPhase::Cancelled);
    window.dispatch_and_rebuild(Event::Tick { dt: 0.016 });
    layout(&mut window);
    assert_eq!(scrolled(&window).0, along);

    step(&mut window, [0.0, 0.0], true, Started);
    for _ in 0..3 {
        step(&mut window, [-2.0, -10.0], true, Moved);
    }
    step(&mut window, [0.0, 0.0], true, Ended);
    let (still, down) = scrolled(&window);
    assert_eq!(still, along);
    assert!(down > 25.0, "{down}");

    step(&mut window, [0.0, -20.0], false, Moved);
    for _ in 0..10 {
        window.dispatch_and_rebuild(Event::Tick { dt: 0.016 });
        layout(&mut window);
    }
    let (still, further) = scrolled(&window);
    assert_eq!(still, along);
    assert!(further > down, "{further} {down}");

    // With Shift, the wheel turns sideways.
    for _ in 0..400 {
        window.dispatch_and_rebuild(Event::Tick { dt: 0.016 });
    }
    let (_, down) = scrolled(&window);
    window.context.modifiers = winit::keyboard::ModifiersState::SHIFT;
    step(&mut window, [0.0, -20.0], false, Moved);
    for _ in 0..10 {
        window.dispatch_and_rebuild(Event::Tick { dt: 0.016 });
        layout(&mut window);
    }
    let (further, still) = scrolled(&window);
    assert_eq!(still, down);
    assert!(further > along, "{further} {along}");
}
