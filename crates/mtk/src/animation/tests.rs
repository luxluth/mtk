use super::*;

#[test]
fn test_color_animatable() {
    let red = Color::from_rgba8(255, 0, 0, 255);
    let blue = Color::from_rgba8(0, 0, 255, 255);
    let mid = Color::interpolate(&red, &blue, 0.5);

    assert!((mid.r - 0.5).abs() < 1e-6);
    assert_eq!(mid.g, 0.0);
    assert!((mid.b - 0.5).abs() < 1e-6);
    assert_eq!(mid.a, 1.0);
}

#[test]
fn test_animated_value_lifecycle() {
    let mut val = AnimatedValue::new(0.0f32);
    assert_eq!(val.get(), 0.0);
    assert!(!val.is_animating());

    val.animate_to(100.0, 1000.0, 1000.0, Curve::linear());
    assert!(val.is_animating());

    let still_animating = val.tick(1500.0);
    assert!(still_animating);
    assert!((val.get() - 50.0).abs() < 1e-3);

    let still_animating = val.tick(2000.0);
    assert!(!still_animating);
    assert_eq!(val.get(), 100.0);
    assert!(!val.is_animating());
}

const PRESETS: [Spring; 6] = [
    Spring::gentle(),
    Spring::bouncy(),
    Spring::stiff(),
    Spring::slow(),
    Spring::new(1.0, 36.0, 10.0),
    Spring::new(2.0, 50.0, 40.0), // overdamped
];

/// Past its settle time, a spring stays within the tolerance.
#[test]
fn test_spring_settle_time() {
    for spring in PRESETS {
        let settle = spring.settle_time();
        assert!(settle > 0.0, "{spring:?}");
        for i in 0..=200 {
            let t = settle * (1.0 + i as f64 / 100.0);
            assert!(
                (spring.position(t) - 1.0).abs() <= Spring::SETTLE_TOLERANCE + 1e-12,
                "{spring:?} at {t}"
            );
        }
    }
    let x = CRITICAL_SETTLE_X;
    assert!(((-x).exp() * (1.0 + x) - Spring::SETTLE_TOLERANCE).abs() < 1e-12);
}

/// A spring curve settles exactly at the end of the duration, wherever
/// its stiffness would have it settle on its own.
#[test]
fn test_spring_curve_spans_the_duration() {
    for spring in PRESETS {
        let curve = Curve::spring(spring);
        assert_eq!(curve.eval(0.0), 0.0, "{spring:?}");
        assert!((curve.eval(1.0) - 1.0).abs() < 1e-12, "{spring:?}");
        // Not settled a fifth of the way in.
        assert!((curve.eval(0.2) - 1.0).abs() > 0.01, "{spring:?}");
    }
    // The pace comes from the duration: springs of the same damping
    // ratio and different stiffness trace the same curve.
    let soft = Curve::spring(Spring::new(1.0, 100.0, 10.0));
    let hard = Curve::spring(Spring::new(1.0, 400.0, 20.0));
    for i in 0..=20 {
        let t = i as f64 / 20.0;
        assert!((soft.eval(t) - hard.eval(t)).abs() < 1e-9, "at {t}");
    }
}

/// `spring_to` plays the spring at its natural pace.
#[test]
fn test_spring_to_lasts_the_settle_time() {
    let spring = Spring::stiff();
    let settle_ms = spring.settle_time() * 1000.0;
    let mut val = AnimatedValue::new(0.0f64);
    val.spring_to(1.0, 0.0, spring);
    assert!(val.tick(settle_ms * 0.5));
    let mid = val.get();
    assert!((mid - spring.position(spring.settle_time() * 0.5)).abs() < 1e-3);
    assert!(!val.tick(settle_ms));
    assert_eq!(val.get(), 1.0);
}

#[test]
fn test_style_interpolation() {
    let start = Style::new()
        .padding(Edges::all(10.0))
        .scale(1.0)
        .opacity(1.0);
    let end = Style::new()
        .padding(Edges::all(20.0))
        .scale(2.0)
        .opacity(0.0);

    let mid = Style::interpolate(&start, &end, 0.5);
    assert_eq!(mid.base_constraints.padding.top, Length::Px(15.0));
    assert!((mid.base_effects.transform.scale[0] - 1.5).abs() < 1e-3);
    assert!((mid.base_effects.opacity - 0.5).abs() < 1e-3);
}

/// Absolute insets move when both ends set the same sides, and jump
/// otherwise.
#[test]
fn test_position_interpolation() {
    use crate::style::PositionStrategy as P;
    let at = |x: f32, y: f32| Style::new().position(P::absolute().left(x).top(y));
    let insets = |s: &Style| match &s.base_constraints.positioning {
        P::Absolute {
            top,
            left,
            bottom,
            right,
        } => (left.clone(), top.clone(), right.clone(), bottom.clone()),
        P::Inflow => panic!("in flow"),
    };

    let mid = Style::interpolate(&at(0.0, 10.0), &at(100.0, 30.0), 0.25);
    assert_eq!(
        insets(&mid),
        (
            Length::Px(25.0),
            Length::Px(15.0),
            Length::Auto,
            Length::Auto
        )
    );
    assert!(!mid.is_finished(&at(100.0, 30.0)));
    assert!(at(100.0, 30.0).is_finished(&at(100.0, 30.0)));

    // Different sides: no in-between, the end value at once.
    let right = Style::new().position(P::absolute().right(0.0).top(10.0));
    let mid = Style::interpolate(&at(0.0, 10.0), &right, 0.25);
    assert_eq!(
        mid.base_constraints.positioning,
        right.base_constraints.positioning
    );

    // Out of flow and back: the same.
    let mid = Style::interpolate(&Style::new(), &at(100.0, 30.0), 0.25);
    assert_eq!(insets(&mid).0, Length::Px(100.0));
}

#[test]
fn test_scrollbar_style_interpolation() {
    let start = ScrollbarStyle {
        width: 8.0,
        gap: 2.0,
        thumb_color: Color::from_rgba8(100, 100, 100, 255),
        track_color: Some(Color::from_rgba8(20, 20, 20, 200)),
        ..Default::default()
    };
    let end = ScrollbarStyle {
        width: 14.0,
        gap: 6.0,
        thumb_color: Color::from_rgba8(200, 200, 200, 255),
        track_color: Some(Color::from_rgba8(40, 40, 40, 200)),
        ..Default::default()
    };

    let mid = ScrollbarStyle::interpolate(&start, &end, 0.5);
    assert!((mid.width - 11.0).abs() < 1e-3);
    assert!((mid.gap - 4.0).abs() < 1e-3);
    assert!((mid.thumb_color.r - 150.0 / 255.0).abs() < 1e-5);
    assert!((mid.track_color.unwrap().r - 30.0 / 255.0).abs() < 1e-5);
}

#[test]
fn test_box_shadow_interpolation() {
    let s1 = BoxShadow::new(Color::from_rgba8(0, 0, 0, 100))
        .offset(0.0, 2.0)
        .blur(4.0)
        .spread(1.0);
    let s2 = BoxShadow::new(Color::from_rgba8(100, 100, 100, 200))
        .offset(10.0, 12.0)
        .blur(14.0)
        .spread(5.0);

    let mid = BoxShadow::interpolate(&s1, &s2, 0.5);
    assert_eq!(mid.color, Color::from_rgba8(50, 50, 50, 150));
    assert_eq!(mid.offset, [Length::Px(5.0), Length::Px(7.0)]);
    assert_eq!(mid.blur_radius, Length::Px(9.0));
    assert_eq!(mid.spread_radius, Length::Px(3.0));

    // Across units the blend is a calc, exact at either end.
    let rem = BoxShadow::drop(Color::black).blur(Length::Rem(1.0));
    let px = BoxShadow::drop(Color::black).blur(4.0);
    let half = BoxShadow::interpolate(&px, &rem, 0.5);
    let units = crate::style::UnitContext::default();
    assert_eq!(half.resolve(10.0, 10.0, &units).blur_radius, 10.0);
    assert!(!mid.inset);

    let inset_end = BoxShadow::inset(Color::from_rgba8(0, 0, 0, 100));
    let early = BoxShadow::interpolate(&s1, &inset_end, 0.4);
    assert!(!early.inset);
    let late = BoxShadow::interpolate(&s1, &inset_end, 0.6);
    assert!(late.inset);
}

#[test]
fn test_background_interpolation() {
    use crate::colors::LinearGradient;

    let red = Color::from_rgba8(200, 0, 0, 255);
    let blue = Color::from_rgba8(0, 0, 200, 255);

    let g1 = Background::Linear(LinearGradient::vertical(red, blue));
    let g2 = Background::Linear(LinearGradient::angled(90.0, blue, red));

    let mid = Background::interpolate(&g1, &g2, 0.5);
    if let Background::Linear(lin) = mid {
        assert_eq!(lin.angle, 135.0);
        assert_eq!(lin.stops.len(), 2);
        assert_eq!(lin.stops[0].color, Color::from_rgba8(100, 0, 100, 255));
    } else {
        panic!("Expected linear gradient background");
    }
}
