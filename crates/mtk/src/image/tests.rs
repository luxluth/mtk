use super::*;

#[test]
fn test_image_from_rgba8() {
    let pixels = vec![
        255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255,
    ];
    let image = ImageData::from_rgba8(2, 2, pixels).expect("Valid 2x2 image");
    assert_eq!(image.width, 2);
    assert_eq!(image.height, 2);
    assert_eq!(image.pixels.len(), 16);
}

#[test]
fn test_current_color_behavior() {
    let svg_raw = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">
            <rect width="100" height="100" fill="currentColor" />
        </svg>"#;
    let svg_red = SvgData::from_str_with_color(svg_raw, Color::from_rgba8(255, 0, 0, 255))
        .expect("Valid SVG");
    let pixmap_red = svg_red
        .render_to_pixmap(100, 100, ObjectFit::Contain)
        .expect("Render");
    assert_eq!(
        (
            pixmap_red.data()[0],
            pixmap_red.data()[1],
            pixmap_red.data()[2],
            pixmap_red.data()[3]
        ),
        (255, 0, 0, 255)
    );

    let svg_blue = svg_red
        .with_color(Color::from_rgba8(0, 0, 255, 255))
        .expect("Recolor");
    let pixmap_blue = svg_blue
        .render_to_pixmap(100, 100, ObjectFit::Contain)
        .expect("Render");
    assert_eq!(
        (
            pixmap_blue.data()[0],
            pixmap_blue.data()[1],
            pixmap_blue.data()[2],
            pixmap_blue.data()[3]
        ),
        (0, 0, 255, 255)
    );

    // Test multi-color SVG: fixed green rect + dynamic currentColor rect
    let multi_color_svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">
            <rect x="0" y="0" width="50" height="100" fill="#00ff00" />
            <rect x="50" y="0" width="50" height="100" fill="currentColor" />
        </svg>"##;
    let svg = SvgData::from_str_with_color(multi_color_svg, Color::from_rgba8(255, 0, 0, 255))
        .expect("Valid SVG");
    let pixmap = svg
        .render_to_pixmap(100, 100, ObjectFit::Fill)
        .expect("Render");
    // Left side is fixed green (0, 255, 0)
    assert_eq!(pixmap.pixel(25, 50).unwrap().green(), 255);
    assert_eq!(pixmap.pixel(25, 50).unwrap().red(), 0);
    // Right side is currentColor red (255, 0, 0)
    assert_eq!(pixmap.pixel(75, 50).unwrap().red(), 255);
    assert_eq!(pixmap.pixel(75, 50).unwrap().green(), 0);
}

#[test]
fn test_svg_from_str_and_render() {
    let svg_str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">
            <circle cx="50" cy="50" r="40" fill="red" />
        </svg>"#;
    let svg = SvgData::from_str(svg_str).expect("Valid SVG");
    assert_eq!(svg.width, 100.0);
    assert_eq!(svg.height, 100.0);

    let pixmap = svg
        .render_to_pixmap(200, 200, ObjectFit::Contain)
        .expect("Render success");
    assert_eq!(pixmap.width(), 200);
    assert_eq!(pixmap.height(), 200);
    assert!(!pixmap.data().is_empty());
}

#[test]
fn test_svg_text_is_rendered_with_system_fonts() {
    let mut db = resvg::usvg::fontdb::Database::new();
    db.load_system_fonts();
    if db.is_empty() {
        eprintln!("no system fonts available, skipping");
        return;
    }

    let svg_str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="40">
            <text x="4" y="30" font-family="sans-serif" font-size="28" fill="black">Hello</text>
        </svg>"#;
    let svg = SvgData::from_str(svg_str).expect("Valid SVG");
    let pixmap = svg
        .render_to_pixmap(120, 40, ObjectFit::Contain)
        .expect("Render success");
    let drawn = pixmap
        .data()
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|px| px[3] > 0)
        .count();
    assert!(drawn > 50, "expected text pixels, got {drawn}");
}

#[test]
fn test_ghostscript_tiger_svg() {
    let tiger_path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/examples/assets/Ghostscript_Tiger.svg"
    );
    let svg = SvgData::from_file(tiger_path).expect("Load Ghostscript_Tiger.svg");
    assert_eq!(svg.width, 200.0);
    assert_eq!(svg.height, 200.0);

    let pixmap = svg
        .render_to_pixmap(400, 400, ObjectFit::Cover)
        .expect("Render tiger pixmap");
    assert_eq!(pixmap.width(), 400);
    assert_eq!(pixmap.height(), 400);

    // Verify that the rendered pixmap has non-transparent pixels
    let has_colored_pixels = pixmap.data().iter().any(|&b| b > 0);
    assert!(has_colored_pixels);
}

#[test]
fn test_object_fit_modes() {
    let svg_str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 50">
            <rect width="100" height="50" fill="blue" />
        </svg>"#;
    let svg = SvgData::from_str(svg_str).expect("Valid SVG");

    for fit in [
        ObjectFit::Contain,
        ObjectFit::Cover,
        ObjectFit::Fill,
        ObjectFit::ScaleDown,
        ObjectFit::None,
    ] {
        let pixmap = svg.render_to_pixmap(300, 300, fit).expect("Render fit");
        assert_eq!(pixmap.width(), 300);
        assert_eq!(pixmap.height(), 300);
    }
}

#[test]
fn test_svg_dynamic_styling() {
    let svg_raw = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">
            <rect x="10" y="10" width="80" height="80" />
        </svg>"#;

    // 1. Test fill override
    let red = Color::from_rgba8(255, 0, 0, 255);
    let svg_fill = SvgData::from_str(svg_raw).unwrap().with_fill(red).unwrap();
    let pixmap = svg_fill
        .render_to_pixmap(100, 100, ObjectFit::Fill)
        .unwrap();
    let center = pixmap.pixel(50, 50).unwrap();
    assert_eq!(
        (center.red(), center.green(), center.blue(), center.alpha()),
        (255, 0, 0, 255)
    );

    // 2. Test stroke override with stroke width
    let blue = Color::from_rgba8(0, 0, 255, 255);
    let svg_stroke = SvgData::from_str(svg_raw)
        .unwrap()
        .with_fill(Color::from_rgba8(0, 0, 0, 0))
        .unwrap()
        .with_stroke(blue, 10.0)
        .unwrap();
    let pixmap_stroke = svg_stroke
        .render_to_pixmap(100, 100, ObjectFit::Fill)
        .unwrap();
    // Border pixel (10, 50) is blue stroke
    let border = pixmap_stroke.pixel(10, 50).unwrap();
    assert_eq!(
        (border.red(), border.green(), border.blue(), border.alpha()),
        (0, 0, 255, 255)
    );
    // Center pixel (50, 50) is transparent because fill: none
    let center_empty = pixmap_stroke.pixel(50, 50).unwrap();
    assert_eq!(center_empty.alpha(), 0);

    // 3. Test comprehensive SvgStyle builder
    let style = SvgStyle::new()
        .fill(Color::from_rgba8(0, 255, 0, 255))
        .stroke(Color::from_rgba8(255, 255, 0, 255))
        .stroke_width(4.0);
    let svg_styled = SvgData::from_str_with_style(svg_raw, &style).unwrap();
    let pixmap_styled = svg_styled
        .render_to_pixmap(100, 100, ObjectFit::Fill)
        .unwrap();
    let styled_center = pixmap_styled.pixel(50, 50).unwrap();
    assert_eq!(
        (
            styled_center.red(),
            styled_center.green(),
            styled_center.blue(),
            styled_center.alpha()
        ),
        (0, 255, 0, 255)
    );
}

#[test]
fn test_image_cache_deduplication() {
    let cache = ImageCache::new();
    let path = std::path::PathBuf::from("/virtual/test_image.png");
    let dummy = ImageData::from_rgba8(2, 2, vec![0; 16]).unwrap();

    cache.insert(path.clone(), dummy.clone());

    let retrieved = cache.get(&path).expect("Must retrieve cached image");
    assert_eq!(retrieved.id, dummy.id);
    assert_eq!(retrieved.width, 2);
    assert_eq!(retrieved.height, 2);

    cache.clear();
    assert!(cache.get(&path).is_none());
}

#[test]
fn test_image_cache_lru_eviction() {
    let cache = ImageCache::new();
    // Set small limit: enough for ~2 small images (each 400 bytes pixels + ~32 bytes overhead)
    cache.set_max_bytes(1000);

    let p1 = std::path::PathBuf::from("/virtual/img1.png");
    let p2 = std::path::PathBuf::from("/virtual/img2.png");
    let p3 = std::path::PathBuf::from("/virtual/img3.png");

    let d1 = ImageData::from_rgba8(10, 10, vec![1; 400]).unwrap();
    let d2 = ImageData::from_rgba8(10, 10, vec![2; 400]).unwrap();
    let d3 = ImageData::from_rgba8(10, 10, vec![3; 400]).unwrap();

    cache.insert(p1.clone(), d1);
    cache.insert(p2.clone(), d2);

    // Access p1 so p2 becomes oldest
    let _ = cache.get(&p1);

    // Insert p3 -> should evict p2
    cache.insert(p3.clone(), d3);

    assert!(cache.get(&p1).is_some());
    assert!(cache.get(&p2).is_none(), "p2 should be evicted by LRU");
    assert!(cache.get(&p3).is_some());
    assert!(cache.current_bytes() <= 1000);
}

#[test]
fn test_downscale_rgba8() {
    let original_pixels = vec![255u8; 100 * 100 * 4];
    let (w, h, scaled) = downscale_rgba8(100, 100, &original_pixels, 20, 20);

    assert_eq!(w, 20);
    assert_eq!(h, 20);
    assert_eq!(scaled.len(), 20 * 20 * 4);
    assert_eq!(scaled[0], 255);
}

#[test]
fn test_downscale_diagonal_antialiasing() {
    // Draw a diagonal black/white split across a 50x50 image
    let mut original = vec![0u8; 50 * 50 * 4];
    for y in 0..50 {
        for x in 0..50 {
            let idx = (y * 50 + x) * 4;
            let val = if x >= y { 255 } else { 0 };
            original[idx] = val;
            original[idx + 1] = val;
            original[idx + 2] = val;
            original[idx + 3] = 255;
        }
    }

    // Downscale to 10x10
    let (w, h, scaled) = downscale_rgba8(50, 50, &original, 10, 10);
    assert_eq!(w, 10);
    assert_eq!(h, 10);

    // Pixels along the diagonal boundary must have intermediate anti-aliased values
    let diag_pixel_r = scaled[(5 * 10 + 5) * 4];
    assert!(
        diag_pixel_r > 0 && diag_pixel_r < 255,
        "Diagonal boundary must be smoothly anti-aliased, got: {diag_pixel_r}"
    );
}

#[test]
#[cfg(target_os = "linux")]
fn test_image_cache_cancellation() {
    let cache = ImageCache::new();
    // The decode blocks on the pipe, so the load is still pending when checked.
    let stalled = cache::StalledImagePath::new("cancelling_test");
    let path = stalled.path().to_path_buf();

    let key = CacheKey {
        path: path.clone(),
        max_dim: Some((100, 100)),
    };

    cache.load_async_keyed::<fn(Result<ImageData, String>)>(key.clone(), None);
    assert!(cache.is_loading_path(&path));

    cache.cancel_load_path(&path);
    assert!(!cache.is_loading_path(&path));
    assert!(!cache.is_loading_keyed(&key));
}

#[test]
fn test_downscale_aspect_ratios() {
    // 200x100 source downscaled to max 50x50 -> should be 50x25
    let src = vec![128u8; 200 * 100 * 4];
    let (w, h, dst) = downscale_rgba8(200, 100, &src, 50, 50);
    assert_eq!(w, 50);
    assert_eq!(h, 25);
    assert_eq!(dst.len(), 50 * 25 * 4);
    assert_eq!(dst[0], 128);

    // 100x200 source downscaled to max 50x50 -> should be 25x50
    let src2 = vec![64u8; 100 * 200 * 4];
    let (w2, h2, dst2) = downscale_rgba8(100, 200, &src2, 50, 50);
    assert_eq!(w2, 25);
    assert_eq!(h2, 50);
    assert_eq!(dst2.len(), 25 * 50 * 4);
    assert_eq!(dst2[0], 64);
}

#[test]
fn test_cache_resolution_sufficiency_no_blurry_upscale() {
    let cache = ImageCache::new();
    let path = std::path::PathBuf::from("/virtual/resolution_test.png");

    // Seed with a low-res thumbnail (50x50)
    let thumb_50 = ImageData::from_rgba8(50, 50, vec![100; 50 * 50 * 4]).unwrap();
    cache.insert_keyed(
        CacheKey {
            path: path.clone(),
            max_dim: Some((50, 50)),
        },
        thumb_50.clone(),
    );

    // 1. A smaller request (25x25) CAN be satisfied by the 50x50 thumbnail
    let smaller_key = CacheKey {
        path: path.clone(),
        max_dim: Some((25, 25)),
    };
    assert!(cache.get_keyed(&smaller_key).is_some());

    // 2. A larger request (200x200) must NOT be satisfied by the 50x50 thumbnail (avoids blur)
    let larger_key = CacheKey {
        path: path.clone(),
        max_dim: Some((200, 200)),
    };
    assert!(cache.get_keyed(&larger_key).is_none());

    // 3. A full-resolution request (None) must NOT be satisfied by the thumbnail
    let full_key = CacheKey {
        path: path.clone(),
        max_dim: None,
    };
    assert!(cache.get_keyed(&full_key).is_none());

    // 4. If a 300x300 image is inserted, the 200x200 request is now satisfied with crisp quality
    let high_res_300 = ImageData::from_rgba8(300, 300, vec![200; 300 * 300 * 4]).unwrap();
    cache.insert_keyed(
        CacheKey {
            path: path.clone(),
            max_dim: Some((300, 300)),
        },
        high_res_300,
    );
    assert!(cache.get_keyed(&larger_key).is_some());
}

#[test]
fn test_inherently_small_image_promoted_to_original() {
    let cache = ImageCache::new();
    let path = std::path::PathBuf::from("/virtual/small_icon.png");

    // Simulate decoding an inherently small 24x24 icon under a 100x100 request
    let icon_data = ImageData::from_rgba8(24, 24, vec![50; 24 * 24 * 4]).unwrap();
    // Since 24 < 100, worker loop saves under both Some((100, 100)) and None
    cache.insert_keyed(
        CacheKey {
            path: path.clone(),
            max_dim: Some((100, 100)),
        },
        icon_data.clone(),
    );
    cache.insert_keyed(
        CacheKey {
            path: path.clone(),
            max_dim: None,
        },
        icon_data.clone(),
    );

    // A subsequent request for 500x500 is immediately satisfied because the unscaled original
    // contains 100% of the pixels that exist in the file (scaled up by GPU anyway)
    let large_key = CacheKey {
        path: path.clone(),
        max_dim: Some((500, 500)),
    };
    let retrieved = cache
        .get_keyed(&large_key)
        .expect("Must return unscaled original");
    assert_eq!(retrieved.width, 24);
    assert_eq!(retrieved.height, 24);
}

#[test]
fn test_svg_parse_cache_reuses_id_and_tree() {
    let svg_str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><circle cx="8" cy="8" r="6" fill="currentColor"/></svg>"#;
    let a = SvgData::from_str(svg_str).unwrap();
    let b = SvgData::from_str(svg_str).unwrap();
    assert_eq!(a.id, b.id);
    assert!(Arc::ptr_eq(&a.tree, &b.tree));

    let red = Color::from_rgba8(255, 0, 0, 255);
    let c = SvgData::from_str_with_color(svg_str, red).unwrap();
    let d = a.with_color(red).unwrap();
    assert_ne!(a.id, c.id);
    assert_eq!(c.id, d.id);
    assert!(Arc::ptr_eq(&c.tree, &d.tree));
}

#[test]
fn test_generate_rgba8_mipmaps_even_and_odd() {
    let even = vec![200u8; 4 * 4 * 4];
    let even_mips = generate_rgba8_mipmaps(4, 4, &even);
    assert_eq!(even_mips.len(), 2);
    assert_eq!(
        (even_mips[0].0, even_mips[0].1, even_mips[0].2.len()),
        (2, 2, 16)
    );
    assert_eq!(
        (even_mips[1].0, even_mips[1].1, even_mips[1].2.len()),
        (1, 1, 4)
    );
    assert!(even_mips[1].2.iter().all(|&v| v == 200));

    let odd = vec![100u8; 3 * 5 * 4];
    let odd_mips = generate_rgba8_mipmaps(3, 5, &odd);
    assert_eq!(odd_mips.len(), 2);
    assert_eq!((odd_mips[0].0, odd_mips[0].1), (1, 2));
    assert_eq!((odd_mips[1].0, odd_mips[1].1), (1, 1));
    assert!(odd_mips.iter().all(|(_, _, p)| p.iter().all(|&v| v == 100)));
}

#[test]
fn test_load_async_keyed_precomputes_mipmaps() {
    let dir = std::env::temp_dir();
    let path = dir.join(format!("mtk_mipmap_async_{}.ppm", std::process::id()));
    // Write a tiny valid 4x4 PNG via zune-core/simple raw? Or use a valid PNG headerless? Let's write a 4x4 PPM or BMP or PNG!
    // zune-image supports PPM (P6)!
    let mut ppm = b"P6\n4 4\n255\n".to_vec();
    ppm.extend(std::iter::repeat_n(128u8, 4 * 4 * 3));
    std::fs::write(&path, ppm).unwrap();

    let cache = ImageCache::new();
    let (tx, rx) = std::sync::mpsc::channel();
    cache.load_async_keyed(
        CacheKey {
            path: path.clone(),
            max_dim: None,
        },
        Some(move |res| {
            let _ = tx.send(res);
        }),
    );
    let data = rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap()
        .unwrap();
    assert!(data.mipmaps.get().is_some());
    assert_eq!(data.mipmaps().len(), 2);
    let _ = std::fs::remove_file(&path);
}
