use super::*;
use crate::types::Computed;

fn make_cmd(
    node: u32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    clip: Option<Rect>,
    z_index: i32,
) -> RenderCommand {
    let (has_clip, clip_rect) = match clip {
        Some(c) => (true, c),
        None => (false, Rect::default()),
    };
    RenderCommand {
        node: NodeId::new(node, 0),
        kind: RenderCommandKind::DrawQuad,
        computed: Computed {
            x,
            y,
            w,
            h,
            ..Default::default()
        },
        clip: clip_rect,
        z_index,
        has_clip,
        clip_node: None,
        transform: crate::Affine::IDENTITY,
    }
}

fn linear_pick(render_list: &[RenderCommand], x: f32, y: f32) -> Vec<NodeId> {
    let mut out = Vec::new();
    let mut last_checked = None;

    for cmd in render_list.iter().rev() {
        let node = cmd.node;
        if Some(node) == last_checked {
            continue;
        }

        let in_bounds = x >= cmd.computed.x
            && x <= cmd.computed.x + cmd.computed.w
            && y >= cmd.computed.y
            && y <= cmd.computed.y + cmd.computed.h;

        if !in_bounds {
            continue;
        }

        if cmd.has_clip
            && (x < cmd.clip.x
                || x > cmd.clip.x + cmd.clip.w
                || y < cmd.clip.y
                || y > cmd.clip.y + cmd.clip.h)
        {
            continue;
        }

        last_checked = Some(node);
        out.push(node);
    }

    out
}

#[test]
fn test_empty_quadtree() {
    let mut qt = Quadtree::new();
    qt.build(Rect::new(0.0, 0.0, 800.0, 600.0), &[]);
    assert!(qt.is_empty());

    let mut out = Vec::new();
    qt.query_point(100.0, 100.0, &mut out);
    assert!(out.is_empty());
}

#[test]
fn test_single_item() {
    let mut qt = Quadtree::new();
    let cmds = vec![make_cmd(1, 50.0, 50.0, 100.0, 100.0, None, 0)];
    qt.build(Rect::new(0.0, 0.0, 800.0, 600.0), &cmds);

    let mut out = Vec::new();
    qt.query_point(100.0, 100.0, &mut out);
    assert_eq!(out, vec![NodeId::new(1, 0)]);

    qt.query_point(10.0, 10.0, &mut out);
    assert!(out.is_empty());

    // Test boundary (inclusive)
    qt.query_point(50.0, 50.0, &mut out);
    assert_eq!(out, vec![NodeId::new(1, 0)]);

    qt.query_point(150.0, 150.0, &mut out);
    assert_eq!(out, vec![NodeId::new(1, 0)]);

    qt.query_point(150.1, 150.0, &mut out);
    assert!(out.is_empty());
}

#[test]
fn test_z_order_descending() {
    let mut qt = Quadtree::new();
    // Background node 1, child button node 2 on top
    let cmds = vec![
        make_cmd(1, 0.0, 0.0, 200.0, 200.0, None, 0),
        make_cmd(2, 50.0, 50.0, 50.0, 50.0, None, 1),
    ];
    qt.build(Rect::new(0.0, 0.0, 800.0, 600.0), &cmds);

    let mut out = Vec::new();
    qt.query_point(60.0, 60.0, &mut out);
    // Node 2 is on top of Node 1
    assert_eq!(out, vec![NodeId::new(2, 0), NodeId::new(1, 0)]);

    // Point outside node 2 but inside node 1
    qt.query_point(10.0, 10.0, &mut out);
    assert_eq!(out, vec![NodeId::new(1, 0)]);
}

#[test]
fn test_clipping() {
    let mut qt = Quadtree::new();
    let clip = Some(Rect::new(20.0, 20.0, 40.0, 40.0));
    let cmds = vec![make_cmd(1, 0.0, 0.0, 100.0, 100.0, clip, 0)];
    qt.build(Rect::new(0.0, 0.0, 800.0, 600.0), &cmds);

    let mut out = Vec::new();
    // (30, 30) is inside both computed (0..100) and clip (20..60)
    qt.query_point(30.0, 30.0, &mut out);
    assert_eq!(out, vec![NodeId::new(1, 0)]);

    // (10, 10) is inside computed but outside clip
    qt.query_point(10.0, 10.0, &mut out);
    assert!(out.is_empty());

    // (70, 70) is inside computed but outside clip
    qt.query_point(70.0, 70.0, &mut out);
    assert!(out.is_empty());
}

#[test]
fn test_deduplication() {
    let mut qt = Quadtree::new();
    // Two consecutive render commands for node 1 (e.g. DrawQuad and Text)
    let cmds = vec![
        make_cmd(1, 0.0, 0.0, 100.0, 100.0, None, 0),
        make_cmd(1, 10.0, 10.0, 50.0, 20.0, None, 0),
    ];
    qt.build(Rect::new(0.0, 0.0, 800.0, 600.0), &cmds);

    let mut out = Vec::new();
    qt.query_point(20.0, 20.0, &mut out);
    assert_eq!(out, vec![NodeId::new(1, 0)]);
}

#[test]
fn test_deep_subdivision_and_equivalence() {
    let mut cmds = Vec::new();
    let mut id = 1;

    // Generate 60 elements across a 800x600 grid to force tree subdivision (MAX_ITEMS_PER_NODE = 16)
    for row in 0..10 {
        for col in 0..6 {
            let x = col as f32 * 120.0 + 10.0;
            let y = row as f32 * 55.0 + 5.0;
            let w = 80.0;
            let h = 40.0;
            let clip = if id % 3 == 0 {
                Some(Rect::new(x + 5.0, y + 5.0, w - 10.0, h - 10.0))
            } else {
                None
            };
            cmds.push(make_cmd(id, x, y, w, h, clip, 0));
            id += 1;
        }
    }

    // Also add a few large background elements that cross the center
    cmds.push(make_cmd(id, 0.0, 0.0, 800.0, 600.0, None, -1));
    id += 1;
    cmds.push(make_cmd(id, 350.0, 250.0, 100.0, 100.0, None, 10));

    let mut qt = Quadtree::new();
    qt.build(Rect::new(0.0, 0.0, 800.0, 600.0), &cmds);

    assert!(qt.node_count() > 1, "Quadtree should have subdivided");

    // Verify equivalence between quadtree and linear scan across 100 probe points
    let mut qt_out = Vec::new();
    for px in (0..=800).step_by(80) {
        for py in (0..=600).step_by(60) {
            let x = px as f32 + 0.5;
            let y = py as f32 + 0.5;

            let expected = linear_pick(&cmds, x, y);
            qt.query_point(x, y, &mut qt_out);

            assert_eq!(
                qt_out, expected,
                "Mismatch at point ({}, {}): quadtree {:?} vs linear {:?}",
                x, y, qt_out, expected
            );
        }
    }
}
