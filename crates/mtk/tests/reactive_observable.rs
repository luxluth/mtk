use mtk::ui::widgets::text;
use mtk::ui::{Lens as _, View};
use mtk::{Context, Lens, Observable, Signal, derived, scope, signal};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Default, PartialEq, Eq)]
struct NonClone(i32);

#[derive(Clone, Default, Observable)]
struct CounterModel {
    count: Signal<i32>,
    #[observable(always)]
    pulse: Signal<i32>,
    #[observable(no_clone)]
    opaque: Signal<NonClone>,
    #[observable(skip)]
    internal: Signal<i32>,
    plain: String,
}

#[derive(Clone, Default, Lens, Observable)]
struct HybridModel {
    title: String,
    step: Signal<i32>,
}

#[derive(Observable)]
struct GenericModel<T: Send + Sync + 'static> {
    value: Signal<T>,
}

#[test]
fn test_observable_accessors_attributes_and_reactive_scope() {
    let model = CounterModel {
        count: signal(1),
        pulse: signal(10),
        opaque: signal(NonClone(7)),
        internal: signal(99),
        plain: "ok".to_string(),
    };
    assert_eq!(model.plain, "ok");
    assert_eq!(model.internal.get_untracked(), 99);

    assert_eq!(model.count(), 1);
    model.set_count(1); // PartialEq no-op
    assert_eq!(model.count_signal().version(), 0);
    model.set_count(2);
    assert_eq!(model.count(), 2);
    assert_eq!(model.count_signal().version(), 1);

    model.update_count(|v| *v += 3);
    assert_eq!(model.with_count(|v| *v), 5);

    // `#[observable(always)]` bumps version even when setting the same value.
    model.set_pulse(10);
    assert_eq!(model.pulse_signal().version(), 1);

    // `#[observable(no_clone)]` supports non-Clone types via `with_opaque`.
    assert_eq!(model.with_opaque(|v| v.0), 7);
    model.set_opaque(NonClone(12));
    assert_eq!(model.with_opaque(|v| v.0), 12);

    // Generic Observable model.
    let gen_model = GenericModel {
        value: signal("hello".to_string()),
    };
    assert_eq!(gen_model.value(), "hello");
    gen_model.set_value("world".to_string());
    assert_eq!(gen_model.value(), "world");

    // Hybrid Lens + Observable model.
    let hybrid = HybridModel {
        title: "Muse".to_string(),
        step: signal(3),
    };
    assert_eq!(HybridModel::title.get(&hybrid), "Muse");
    assert_eq!(hybrid.step(), 3);
    hybrid.set_step(4);
    assert_eq!(HybridModel::step_lens.get(&hybrid).get_untracked(), 4);

    // `derived` + `scope` with cloned Observable model.
    let m_derived = model.clone();
    let doubled = derived(move || m_derived.count() * 2);

    let mut ctx = Context::new();
    let builds = Arc::new(AtomicUsize::new(0));
    let builds_c = Arc::clone(&builds);
    let d_c = doubled.clone();
    let view = scope::<(), _, _>(move || {
        builds_c.fetch_add(1, Ordering::Relaxed);
        text::<_, ()>(format!("doubled:{}", d_c.get()))
    });

    let mut el = view.build(&mut ctx);
    assert_eq!(builds.load(Ordering::Relaxed), 1);
    assert_eq!(view.get_node(&el).get_text(&ctx), Some("doubled:10"));

    // Clean recompose does nothing.
    view.recompose(&mut el, &mut ctx, None, None);
    assert_eq!(builds.load(Ordering::Relaxed), 1);

    // Updating the Observable field marks the scope dirty and updates on recompose.
    model.set_count(6);
    view.recompose(&mut el, &mut ctx, None, None);
    assert_eq!(builds.load(Ordering::Relaxed), 2);
    assert_eq!(view.get_node(&el).get_text(&ctx), Some("doubled:12"));
}
