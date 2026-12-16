//! Grid layout behaviour, from the built-in engine's test suite.

use crate::{
    AlignItems, AlignSelf, Constraints, GridAutoFlow, GridPlacement, GridTemplate, GridTrack,
    LayoutEngine, LayoutMode, Length, Size, TextMetrics,
};

fn dummy_measure(
    _node: crate::NodeId,
    _text: &str,
    _userdata: Option<&dyn std::any::Any>,
    _avail_w: f32,
    _avail_h: f32,
) -> TextMetrics {
    TextMetrics::default()
}

#[test]
fn test_grid_fixed_and_fr_tracks_with_gaps() {
    let mut engine = LayoutEngine::new();
    let root = engine.create_node();
    engine.set_constraints(
        root,
        Constraints {
            width: Size::Fixed(420),
            height: Size::Fixed(210),
            layout_mode: LayoutMode::Grid,
            column_gap: Length::Px(10.0),
            row_gap: Length::Px(10.0),
            justify_items: AlignItems::Stretch,
            align_items: AlignItems::Stretch,
            ..Default::default()
        },
    );
    engine.set_grid(
        root,
        GridTemplate {
            columns: vec![
                GridTrack::Fixed(100.0),
                GridTrack::Fr(1.0),
                GridTrack::Fr(2.0),
            ],
            rows: vec![GridTrack::Fixed(50.0), GridTrack::Fr(1.0)],
            ..Default::default()
        },
    );

    let mut items = Vec::new();
    for _ in 0..6 {
        let n = engine.create_node();
        engine.append(root, n);
        items.push(n);
    }
    engine.root_attach(root);
    engine.compute_layout(420.0, 210.0, dummy_measure);

    // Width: 420 - 2*10 (gaps) - 100 (fixed) = 300 -> 1fr = 100, 2fr = 200
    // Height: 210 - 10 (gap) - 50 (fixed) = 150 -> 1fr = 150
    let c0 = engine.get_computed(items[0]).unwrap();
    let c1 = engine.get_computed(items[1]).unwrap();
    let c2 = engine.get_computed(items[2]).unwrap();
    let c3 = engine.get_computed(items[3]).unwrap();

    assert_eq!((c0.x, c0.y, c0.w, c0.h), (0.0, 0.0, 100.0, 50.0));
    assert_eq!((c1.x, c1.y, c1.w, c1.h), (110.0, 0.0, 100.0, 50.0));
    assert_eq!((c2.x, c2.y, c2.w, c2.h), (220.0, 0.0, 200.0, 50.0));
    assert_eq!((c3.x, c3.y, c3.w, c3.h), (0.0, 60.0, 100.0, 150.0));
}

#[test]
fn test_grid_span_and_explicit_placement_auto_flow() {
    let mut engine = LayoutEngine::new();
    let root = engine.create_node();
    engine.set_constraints(
        root,
        Constraints {
            width: Size::Fixed(300),
            height: Size::Fit,
            layout_mode: LayoutMode::Grid,
            justify_items: AlignItems::Stretch,
            align_items: AlignItems::Stretch,
            ..Default::default()
        },
    );
    engine.set_grid(
        root,
        GridTemplate {
            columns: vec![GridTrack::Fr(1.0), GridTrack::Fr(1.0), GridTrack::Fr(1.0)],
            auto_rows: GridTrack::Fixed(40.0),
            ..Default::default()
        },
    );

    // Item A: explicit at col 1, row 0, spanning 2 cols
    let a = engine.create_node();
    engine.set_constraints(
        a,
        Constraints {
            grid_column: GridPlacement::at_span(1, 2),
            grid_row: GridPlacement::at(0),
            ..Default::default()
        },
    );

    // Item B: auto-placed -> should land at (0, 0)
    let b = engine.create_node();
    // Item C: auto-placed -> (1, 0) and (2, 0) occupied, should wrap to (0, 1)
    let c = engine.create_node();

    engine.append(root, a);
    engine.append(root, b);
    engine.append(root, c);
    engine.root_attach(root);
    engine.compute_layout(300.0, 300.0, dummy_measure);

    let ca = engine.get_computed(a).unwrap();
    let cb = engine.get_computed(b).unwrap();
    let cc = engine.get_computed(c).unwrap();
    let croot = engine.get_computed(root).unwrap();

    assert_eq!((ca.x, ca.y, ca.w, ca.h), (100.0, 0.0, 200.0, 40.0));
    assert_eq!((cb.x, cb.y, cb.w, cb.h), (0.0, 0.0, 100.0, 40.0));
    assert_eq!((cc.x, cc.y, cc.w, cc.h), (0.0, 40.0, 100.0, 40.0));
    assert_eq!(croot.h, 80.0);
}

#[test]
fn test_grid_wrapped_text_expands_auto_row_and_fit_container() {
    let mut engine = LayoutEngine::new();
    let root = engine.create_node();
    engine.set_constraints(
        root,
        Constraints {
            width: Size::Fixed(200),
            height: Size::Fit,
            layout_mode: LayoutMode::Grid,
            ..Default::default()
        },
    );
    engine.set_grid(
        root,
        GridTemplate {
            columns: vec![GridTrack::Fixed(100.0), GridTrack::Fixed(100.0)],
            auto_rows: GridTrack::Auto,
            ..Default::default()
        },
    );

    let txt = engine.create_node();
    engine.set_constraints(
        txt,
        Constraints {
            width: Size::Fill,
            height: Size::Fit,
            ..Default::default()
        },
    );
    engine.set_text(txt, "Wrapping text".to_string(), None);

    let side = engine.create_node();
    engine.set_constraints(
        side,
        Constraints {
            width: Size::Fixed(50),
            height: Size::Fixed(20),
            align_self: AlignSelf::Center,
            justify_self: AlignSelf::End,
            ..Default::default()
        },
    );

    engine.append(root, txt);
    engine.append(root, side);
    engine.root_attach(root);

    let wrapping_measure = |_node: crate::NodeId,
                            _text: &str,
                            _userdata: Option<&dyn std::any::Any>,
                            avail_w: f32,
                            _avail_h: f32| {
        if avail_w <= 105.0 && avail_w > 0.0 {
            TextMetrics {
                width: 90.0,
                height: 60.0,
                baseline_offset: 12.0,
            }
        } else {
            TextMetrics {
                width: 180.0,
                height: 20.0,
                baseline_offset: 12.0,
            }
        }
    };

    engine.compute_layout(200.0, 400.0, wrapping_measure);

    let c_txt = engine.get_computed(txt).unwrap();
    let c_side = engine.get_computed(side).unwrap();
    let c_root = engine.get_computed(root).unwrap();

    assert_eq!((c_txt.w, c_txt.h), (100.0, 60.0));
    assert_eq!(c_root.h, 60.0);
    // side (50x20) in cell (100, 0, 100, 60) with End X and Center Y -> (150, 20)
    assert_eq!((c_side.x, c_side.y), (150.0, 20.0));
}

#[test]
fn test_grid_column_auto_flow() {
    let mut engine = LayoutEngine::new();
    let root = engine.create_node();
    engine.set_constraints(
        root,
        Constraints {
            width: Size::Fit,
            height: Size::Fixed(100),
            layout_mode: LayoutMode::Grid,
            grid_auto_flow: GridAutoFlow::Column,
            ..Default::default()
        },
    );
    engine.set_grid(
        root,
        GridTemplate {
            rows: vec![GridTrack::Fixed(50.0), GridTrack::Fixed(50.0)],
            auto_columns: GridTrack::Fixed(60.0),
            ..Default::default()
        },
    );

    let mut items = Vec::new();
    for _ in 0..3 {
        let n = engine.create_node();
        engine.append(root, n);
        items.push(n);
    }
    engine.root_attach(root);
    engine.compute_layout(400.0, 100.0, dummy_measure);

    let c0 = engine.get_computed(items[0]).unwrap();
    let c1 = engine.get_computed(items[1]).unwrap();
    let c2 = engine.get_computed(items[2]).unwrap();
    let c_root = engine.get_computed(root).unwrap();

    assert_eq!((c0.x, c0.y), (0.0, 0.0));
    assert_eq!((c1.x, c1.y), (0.0, 50.0));
    assert_eq!((c2.x, c2.y), (60.0, 0.0));
    assert_eq!(c_root.w, 120.0);
}

fn implicit_grid_root(
    engine: &mut LayoutEngine,
    flow: GridAutoFlow,
    columns: usize,
) -> crate::NodeId {
    let root = engine.create_node();
    engine.set_constraints(
        root,
        Constraints {
            width: Size::Fixed(400),
            height: Size::Fixed(200),
            layout_mode: LayoutMode::Grid,
            grid_auto_flow: flow,
            justify_items: AlignItems::Stretch,
            align_items: AlignItems::Stretch,
            ..Default::default()
        },
    );
    engine.set_grid(
        root,
        GridTemplate {
            columns: vec![GridTrack::Fixed(50.0); columns],
            auto_columns: GridTrack::Fixed(50.0),
            auto_rows: GridTrack::Fixed(40.0),
            ..Default::default()
        },
    );
    root
}

fn add_child(engine: &mut LayoutEngine, root: crate::NodeId, cons: Constraints) -> crate::NodeId {
    let n = engine.create_node();
    engine.set_constraints(n, cons);
    engine.append(root, n);
    n
}

#[test]
fn test_grid_column_flow_span_creates_implicit_columns() {
    let mut engine = LayoutEngine::new();
    let root = implicit_grid_root(&mut engine, GridAutoFlow::Column, 0);
    let a = add_child(
        &mut engine,
        root,
        Constraints {
            grid_column: GridPlacement::span(3),
            ..Default::default()
        },
    );
    engine.root_attach(root);
    engine.compute_layout(400.0, 200.0, dummy_measure);

    let ca = engine.get_computed(a).unwrap();
    assert_eq!((ca.x, ca.y, ca.w, ca.h), (0.0, 0.0, 150.0, 40.0));
}

#[test]
fn test_grid_row_pinned_items_overflow_into_implicit_columns() {
    let mut engine = LayoutEngine::new();
    let root = implicit_grid_root(&mut engine, GridAutoFlow::Row, 2);
    let pinned: Vec<_> = (0..3)
        .map(|_| {
            add_child(
                &mut engine,
                root,
                Constraints {
                    grid_row: GridPlacement::at(0),
                    ..Default::default()
                },
            )
        })
        .collect();
    // Fully auto-placed item: row 0 is full, so it must wrap to row 1, col 0.
    let auto = add_child(&mut engine, root, Constraints::default());
    engine.root_attach(root);
    engine.compute_layout(400.0, 200.0, dummy_measure);

    for (i, &n) in pinned.iter().enumerate() {
        let c = engine.get_computed(n).unwrap();
        assert_eq!((c.x, c.y, c.w), (50.0 * i as f32, 0.0, 50.0));
    }
    let c = engine.get_computed(auto).unwrap();
    assert_eq!((c.x, c.y), (0.0, 40.0));
}

#[test]
fn test_grid_column_flow_row_pinned_spans_do_not_overlap() {
    let mut engine = LayoutEngine::new();
    let root = implicit_grid_root(&mut engine, GridAutoFlow::Column, 0);
    let items: Vec<_> = (0..3)
        .map(|_| {
            add_child(
                &mut engine,
                root,
                Constraints {
                    grid_row: GridPlacement::at(0),
                    grid_column: GridPlacement::span(2),
                    ..Default::default()
                },
            )
        })
        .collect();
    engine.root_attach(root);
    engine.compute_layout(400.0, 200.0, dummy_measure);

    for (i, &n) in items.iter().enumerate() {
        let c = engine.get_computed(n).unwrap();
        assert_eq!((c.x, c.y, c.w), (100.0 * i as f32, 0.0, 100.0));
    }
}

#[test]
fn test_grid_explicit_span_past_template_is_not_clamped() {
    let mut engine = LayoutEngine::new();
    let root = implicit_grid_root(&mut engine, GridAutoFlow::Row, 2);
    let a = add_child(
        &mut engine,
        root,
        Constraints {
            grid_column: GridPlacement::at_span(1, 3),
            grid_row: GridPlacement::at(0),
            ..Default::default()
        },
    );
    engine.root_attach(root);
    engine.compute_layout(400.0, 200.0, dummy_measure);

    let ca = engine.get_computed(a).unwrap();
    assert_eq!((ca.x, ca.w), (50.0, 150.0));
}

fn track_root(
    engine: &mut LayoutEngine,
    width: Size,
    columns: Vec<GridTrack>,
    column_gap: f32,
) -> crate::NodeId {
    let root = engine.create_node();
    engine.set_constraints(
        root,
        Constraints {
            width,
            height: Size::Fixed(100),
            layout_mode: LayoutMode::Grid,
            column_gap: column_gap.into(),
            ..Default::default()
        },
    );
    engine.set_grid(
        root,
        GridTemplate {
            columns,
            auto_rows: GridTrack::Fixed(20.0),
            ..Default::default()
        },
    );
    root
}

fn sized_child(
    engine: &mut LayoutEngine,
    root: crate::NodeId,
    width: u32,
    grid_column: GridPlacement,
    grid_row: GridPlacement,
) -> crate::NodeId {
    add_child(
        engine,
        root,
        Constraints {
            width: Size::Fixed(width),
            height: Size::Fixed(10),
            grid_column,
            grid_row,
            ..Default::default()
        },
    )
}

#[test]
fn test_grid_minmax_fr_freezes_at_minimum() {
    let mut engine = LayoutEngine::new();
    let root = track_root(
        &mut engine,
        Size::Fixed(200),
        vec![
            GridTrack::minmax(150.0, crate::GridTrackMax::Fr(1.0)),
            GridTrack::Fr(1.0),
        ],
        0.0,
    );
    let a = sized_child(
        &mut engine,
        root,
        1,
        GridPlacement::at(0),
        GridPlacement::at(0),
    );
    let b = sized_child(
        &mut engine,
        root,
        1,
        GridPlacement::at(1),
        GridPlacement::at(0),
    );
    engine.root_attach(root);
    engine.compute_layout(400.0, 400.0, dummy_measure);

    // An even split would give 100 each; the first track is held at 150.
    assert_eq!(engine.get_computed(a).unwrap().x, 0.0);
    assert_eq!(engine.get_computed(b).unwrap().x, 150.0);
}

#[test]
fn test_grid_minmax_fixed_caps_and_floors_content() {
    let mut engine = LayoutEngine::new();
    let track = GridTrack::minmax(50.0, crate::GridTrackMax::Fixed(120.0));
    let root = track_root(
        &mut engine,
        Size::Fixed(400),
        vec![track, GridTrack::Fixed(30.0), track, GridTrack::Fixed(30.0)],
        0.0,
    );
    // Wide item in column 0 (capped at 120), narrow item in column 2.
    sized_child(
        &mut engine,
        root,
        200,
        GridPlacement::at(0),
        GridPlacement::at(0),
    );
    let after_wide = sized_child(
        &mut engine,
        root,
        5,
        GridPlacement::at(1),
        GridPlacement::at(0),
    );
    sized_child(
        &mut engine,
        root,
        10,
        GridPlacement::at(2),
        GridPlacement::at(0),
    );
    let after_narrow = sized_child(
        &mut engine,
        root,
        5,
        GridPlacement::at(3),
        GridPlacement::at(0),
    );
    engine.root_attach(root);
    engine.compute_layout(400.0, 400.0, dummy_measure);

    assert_eq!(engine.get_computed(after_wide).unwrap().x, 120.0);
    // The narrow item needs less than the 50 px minimum, but the container has
    // space left over, which grows the track up to its 120 px cap (CSS "maximize
    // tracks").
    assert_eq!(
        engine.get_computed(after_narrow).unwrap().x,
        120.0 + 30.0 + 120.0
    );
}

#[test]
fn test_grid_fit_container_keeps_fr_proportions() {
    let mut engine = LayoutEngine::new();
    let root = track_root(
        &mut engine,
        Size::Fit,
        vec![GridTrack::Fr(1.0), GridTrack::Fr(2.0)],
        0.0,
    );
    sized_child(
        &mut engine,
        root,
        100,
        GridPlacement::at(0),
        GridPlacement::at(0),
    );
    let b = sized_child(
        &mut engine,
        root,
        100,
        GridPlacement::at(1),
        GridPlacement::at(0),
    );
    engine.root_attach(root);
    engine.compute_layout(1000.0, 400.0, dummy_measure);

    // One fr must be 100 so that the first item fits: columns 100 and 200.
    assert_eq!(engine.get_computed(b).unwrap().x, 100.0);
    assert_eq!(engine.get_computed(root).unwrap().w, 300.0);
}

#[test]
fn test_grid_fit_container_spanning_item_grows_fr_tracks() {
    let mut engine = LayoutEngine::new();
    let root = track_root(
        &mut engine,
        Size::Fit,
        GridTrack::repeat(2, GridTrack::Fr(1.0)),
        20.0,
    );
    sized_child(
        &mut engine,
        root,
        300,
        GridPlacement::at_span(0, 2),
        GridPlacement::at(0),
    );
    let b = sized_child(
        &mut engine,
        root,
        10,
        GridPlacement::at(1),
        GridPlacement::at(1),
    );
    engine.root_attach(root);
    engine.compute_layout(1000.0, 400.0, dummy_measure);

    // (300 - 20 gap) / 2 = 140 per track.
    assert_eq!(engine.get_computed(b).unwrap().x, 160.0);
    assert_eq!(engine.get_computed(root).unwrap().w, 300.0);
}

#[test]
fn test_grid_track_repeat() {
    assert_eq!(
        GridTrack::repeat(3, GridTrack::Fr(1.0)),
        vec![GridTrack::Fr(1.0); 3]
    );
    assert!(GridTrack::minmax(10.0, crate::GridTrackMax::Fr(1.0)).is_flexible());
    assert!(!GridTrack::minmax(10.0, crate::GridTrackMax::Auto).is_flexible());
}

/// Auto rows must fit the content of items whose height is `Fill`.
/// The item holds a 35 px child; the row (and the item) stay at 0.
#[test]
fn test_grid_auto_row_fits_fill_item_content() {
    let mut engine = LayoutEngine::new();
    let root = engine.create_node();
    engine.set_constraints(
        root,
        Constraints {
            width: Size::Fixed(600),
            height: Size::Fit,
            layout_mode: LayoutMode::Grid,
            column_gap: Length::Px(10.0),
            ..Default::default()
        },
    );
    engine.set_grid(
        root,
        GridTemplate {
            columns: GridTrack::repeat(2, GridTrack::Fr(1.0)),
            ..Default::default()
        },
    );

    let mut items = Vec::new();
    for _ in 0..2 {
        let item = engine.create_node();
        engine.set_constraints(
            item,
            Constraints {
                width: Size::Fill,
                height: Size::Fill,
                ..Default::default()
            },
        );
        engine.append(root, item);
        let child = engine.create_node();
        engine.set_constraints(
            child,
            Constraints {
                width: Size::Fixed(35),
                height: Size::Fixed(35),
                ..Default::default()
            },
        );
        engine.append(item, child);
        items.push(item);
    }
    engine.root_attach(root);
    engine.compute_layout(600.0, 400.0, dummy_measure);

    let c0 = engine.get_computed(items[0]).unwrap();
    assert_eq!((c0.w, c0.h), (295.0, 35.0));
    assert_eq!(engine.get_computed(root).unwrap().h, 35.0);
}

/// In a container with a definite height, auto rows stretch to fill the
/// leftover space (CSS `align-content: normal`). Here the row stays at 0.
#[test]
fn test_grid_auto_rows_stretch_in_definite_container() {
    let mut engine = LayoutEngine::new();
    let root = engine.create_node();
    engine.set_constraints(
        root,
        Constraints {
            width: Size::Fixed(600),
            height: Size::Fixed(50),
            layout_mode: LayoutMode::Grid,
            column_gap: Length::Px(10.0),
            align_items: AlignItems::Stretch,
            ..Default::default()
        },
    );
    engine.set_grid(
        root,
        GridTemplate {
            columns: GridTrack::repeat(2, GridTrack::Fr(1.0)),
            ..Default::default()
        },
    );
    let item = engine.create_node();
    engine.set_constraints(
        item,
        Constraints {
            width: Size::Fill,
            height: Size::Fill,
            ..Default::default()
        },
    );
    engine.append(root, item);
    engine.root_attach(root);
    engine.compute_layout(600.0, 400.0, dummy_measure);

    assert_eq!(engine.get_computed(item).unwrap().h, 50.0);
}

/// Auto columns fit the content of items whose width is `Fill`, rather than
/// a width the item had before its column was sized.
#[test]
fn test_grid_auto_columns_fit_fill_item_content() {
    let mut engine = LayoutEngine::new();
    let root = engine.create_node();
    engine.set_constraints(
        root,
        Constraints {
            width: Size::Fixed(600),
            height: Size::Fixed(100),
            layout_mode: LayoutMode::Grid,
            ..Default::default()
        },
    );
    engine.set_grid(
        root,
        GridTemplate {
            columns: vec![GridTrack::Auto, GridTrack::Auto],
            ..Default::default()
        },
    );

    let mut items = Vec::new();
    for w in [40, 60] {
        let item = engine.create_node();
        engine.set_constraints(
            item,
            Constraints {
                width: Size::Fill,
                height: Size::Fill,
                ..Default::default()
            },
        );
        engine.append(root, item);
        let child = engine.create_node();
        engine.set_constraints(
            child,
            Constraints {
                width: Size::Fixed(w),
                height: Size::Fixed(20),
                ..Default::default()
            },
        );
        engine.append(item, child);
        items.push(item);
    }
    engine.root_attach(root);
    engine.compute_layout(600.0, 400.0, dummy_measure);

    let c0 = *engine.get_computed(items[0]).unwrap();
    let c1 = *engine.get_computed(items[1]).unwrap();
    assert_eq!((c0.x, c0.w, c0.h), (0.0, 40.0, 100.0));
    assert_eq!((c1.x, c1.w, c1.h), (40.0, 60.0, 100.0));
}

/// A `Fill` item stretches across its column even with the default
/// `justify_items: Start`, and a 100%-wide child resolves against it.
#[test]
fn test_grid_fill_item_stretches_and_resolves_child_percent() {
    let mut engine = LayoutEngine::new();
    let root = engine.create_node();
    engine.set_constraints(
        root,
        Constraints {
            width: Size::Fixed(632),
            layout_mode: LayoutMode::Grid,
            column_gap: Length::Px(16.0),
            ..Default::default()
        },
    );
    engine.set_grid(
        root,
        GridTemplate {
            columns: GridTrack::repeat(3, GridTrack::minmax(0.0, crate::GridTrackMax::Fr(1.0))),
            ..Default::default()
        },
    );
    let tile = engine.create_node();
    engine.set_constraints(
        tile,
        Constraints {
            width: Size::Fill,
            ..Default::default()
        },
    );
    engine.append(root, tile);
    let frame = engine.create_node();
    engine.set_constraints(
        frame,
        Constraints {
            width: Size::Percent(1.0),
            height: Size::Fixed(170),
            ..Default::default()
        },
    );
    engine.append(tile, frame);
    engine.root_attach(root);
    engine.compute_layout(632.0, 400.0, dummy_measure);

    // (632 - 2 * 16) / 3 = 200 per column.
    assert_eq!(engine.get_computed(tile).unwrap().w, 200.0);
    let f = *engine.get_computed(frame).unwrap();
    assert_eq!((f.w, f.h), (200.0, 170.0));
}
