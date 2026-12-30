use super::*;

#[test]
fn test_prefers_white_text_on_saturated_and_neutral_colors() {
    // Neutral colors
    assert!(Color::black.prefers_white_text());
    assert!(!Color::white.prefers_white_text());

    let dark_slate = Color::from_rgb8(30, 41, 59);
    assert!(dark_slate.prefers_white_text());

    let light_gray = Color::from_rgb8(226, 232, 240);
    assert!(!light_gray.prefers_white_text());

    // Saturated colors that human eyes prefer with white text
    assert!(Color::dodger_blue.prefers_white_text());

    let red_500 = Color::from_rgb8(239, 68, 68);
    assert!(red_500.prefers_white_text());

    let purple_500 = Color::from_rgb8(168, 85, 247);
    assert!(purple_500.prefers_white_text());

    let orange_500 = Color::from_rgb8(249, 115, 22);
    assert!(orange_500.prefers_white_text());

    let pure_red = Color::from_rgb8(255, 0, 0);
    assert!(pure_red.prefers_white_text());

    // High-luminance saturated colors that still require black text
    let yellow = Color::from_rgb8(255, 255, 0);
    assert!(!yellow.prefers_white_text());

    let amber_400 = Color::from_rgb8(251, 191, 36);
    assert!(!amber_400.prefers_white_text());
}

#[test]
fn test_get_contrast_text_perceptual() {
    assert_eq!(Color::black.get_contrast_text(), Color::white);
    assert_eq!(Color::white.get_contrast_text(), Color::black);
    assert_eq!(Color::dodger_blue.get_contrast_text(), Color::white);
    assert_eq!(
        Color::from_rgb8(239, 68, 68).get_contrast_text(),
        Color::white
    );
    assert_eq!(
        Color::from_rgb8(255, 255, 0).get_contrast_text(),
        Color::black
    );
}

#[test]
fn test_get_tinted_contrast_text_on_saturated_background() {
    let text_color = Color::dodger_blue.get_tinted_contrast_text(4.5, 0.12);
    // On Dodger Blue, white text is preferred
    assert_eq!(text_color, Color::white);

    let navy = Color::Hex(0x0a192fff);
    let navy_text = navy.get_tinted_contrast_text(4.5, 0.12);
    assert!(navy.contrast_ratio(&navy_text) >= 4.5);
}

/// Stops outside `0.0..=1.0` stay where they are, as in CSS: a feather
/// half past the left edge shows its middle there.
#[test]
fn test_color_stops_outside_the_box() {
    let g = LinearGradient::new(
        90.0,
        [
            ColorStop::new(-0.5, Color::from_rgba8(0, 0, 0, 255)),
            ColorStop::new(0.5, Color::from_rgba8(255, 255, 255, 255)),
        ],
    );
    assert_eq!(g.stops[0].position, -0.5);
    let mid = g.sample_at(0.0);
    assert!((mid.r - 0.5).abs() < 0.02, "{mid:?}");
    assert_eq!(g.sample_at(0.5), Color::from_rgba8(255, 255, 255, 255));
}

#[test]
fn test_gradient_and_background_primitives() {
    let red = Color::from_rgb8(255, 0, 0);
    let blue = Color::from_rgb8(0, 0, 255);

    let linear = LinearGradient::vertical(red, blue);
    assert_eq!(linear.angle, 180.0);
    assert_eq!(linear.stops.len(), 2);
    assert_eq!(linear.stops[0].position, 0.0);
    assert_eq!(linear.stops[0].color, red);
    assert_eq!(linear.stops[1].position, 1.0);
    assert_eq!(linear.stops[1].color, blue);

    let radial = RadialGradient::circle(red, blue);
    assert_eq!(radial.center, (0.5, 0.5));
    assert_eq!(radial.radius, 0.5);
    assert_eq!(radial.stops.len(), 2);

    let bg_solid = Background::Color(red);
    assert!(!bg_solid.is_transparent());
    assert_eq!(bg_solid.primary_color(), red);

    let bg_trans = Background::Color(Color::transparent);
    assert!(bg_trans.is_transparent());

    let bg_lin: Background = linear.into();
    assert!(!bg_lin.is_transparent());
    assert_eq!(bg_lin.primary_color(), red);

    // Test gradient sampling
    let mid = bg_lin.sample_uv((0.5, 0.5), (100.0, 40.0));
    assert!((mid.r - 0.5).abs() < 1e-6);
    assert!((mid.b - 0.5).abs() < 1e-6);

    let top = bg_lin.sample_uv((0.5, 0.0), (100.0, 40.0));
    assert!((top.r - red.r).abs() < 1e-5);
    assert!((top.g - red.g).abs() < 1e-5);
    assert!((top.b - red.b).abs() < 1e-5);

    let bottom = bg_lin.sample_uv((0.5, 1.0), (100.0, 40.0));
    assert!((bottom.r - blue.r).abs() < 1e-5);
    assert!((bottom.g - blue.g).abs() < 1e-5);
    assert!((bottom.b - blue.b).abs() < 1e-5);
}

#[test]
fn test_oklab_and_oklch_roundtrip() {
    let samples = [
        Color::red,
        Color::green,
        Color::blue,
        Color::dodger_blue,
        Color::white,
    ];
    for c in samples {
        let (l, a, b, alpha) = c.to_oklab();
        let rt = Color::from_oklab(l, a, b, alpha);
        assert!((rt.r - c.r).abs() < 1e-4, "r mismatch for {c:?}: {rt:?}");
        assert!((rt.g - c.g).abs() < 1e-4, "g mismatch for {c:?}: {rt:?}");
        assert!((rt.b - c.b).abs() < 1e-4, "b mismatch for {c:?}: {rt:?}");
        assert!((rt.a - c.a).abs() < 1e-4);

        let (l2, ch, h, a2) = c.to_oklch();
        let rt2 = Color::from_oklch(l2, ch, h, a2);
        assert!((rt2.r - c.r).abs() < 1e-4, "r mismatch for {c:?}: {rt2:?}");
        assert!((rt2.g - c.g).abs() < 1e-4, "g mismatch for {c:?}: {rt2:?}");
        assert!((rt2.b - c.b).abs() < 1e-4, "b mismatch for {c:?}: {rt2:?}");
    }
}
