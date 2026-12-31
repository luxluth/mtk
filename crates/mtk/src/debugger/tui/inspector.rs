//! What the inspector says of a node: what it asked for next to what layout
//! gave it, leaving out what was never set.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use crate::Background;
use crate::debugger::NodeDetails;
use crate::effects::BackgroundClip;
use crate::style::{
    AlignItems, AlignSelf, Computed, Constraints, Edges, FlexDirection, FlexWrap, GridAutoFlow,
    GridPlacement, GridTrack, GridTrackMax, JustifyContent, LayoutMode, Length, LengthEdges,
    LengthKind, Overflow, PointerEvents, PositionStrategy, Size, SizeKind,
};

/// The colors of the box's parts, close to those drawn over the window.
pub(super) const MARGIN: Color = Color::Indexed(208);
pub(super) const BORDER: Color = Color::Yellow;
pub(super) const PADDING: Color = Color::Green;
pub(super) const CONTENT: Color = Color::Blue;

/// A line of the inspector.
#[derive(Debug, PartialEq)]
pub(super) enum Row {
    Section(&'static str),
    Value(&'static str, String),
}

impl Row {
    pub(super) fn line(&self) -> Line<'_> {
        match self {
            Row::Section(name) => Line::from(Span::styled(
                *name,
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            )),
            Row::Value(label, value) => Line::from(vec![
                Span::styled(
                    format!("  {label:<13}"),
                    Style::default().fg(Color::DarkGray),
                ),
                Span::raw(value.as_str()),
            ]),
        }
    }
}

/// A number with at most one decimal, and none if it is whole.
fn num(v: f32) -> String {
    let rounded = (v * 10.0).round() / 10.0;
    // Not "-0".
    format!("{}", if rounded == 0.0 { 0.0 } else { rounded })
}

/// The whole inspector, but for the box model.
pub(super) fn rows(node: &NodeDetails) -> Vec<Row> {
    let mut rows = Vec::new();
    size_rows(node, &mut rows);
    if node.has_children {
        children_rows(node, &mut rows);
    }
    parent_rows(node, &mut rows);
    look_rows(node, &mut rows);
    text_rows(node, &mut rows);
    rows
}

fn size_rows(node: &NodeDetails, rows: &mut Vec<Row>) {
    let (asked, got) = (&node.constraints, &node.computed);
    rows.push(Row::Section("Size"));
    rows.push(Row::Value(
        "Position",
        format!("x {}, y {}", num(got.x), num(got.y)),
    ));
    let mut axis = |label, size: &Size, got, min, max| {
        rows.push(Row::Value(
            label,
            format!("{size} → {}{}", num(got), limits(min, max)),
        ));
    };
    let c = asked;
    axis("Width", &c.width, got.w, &c.min_width, &c.max_width);
    axis("Height", &c.height, got.h, &c.min_height, &c.max_height);
    if c.aspect_ratio != 0.0 {
        rows.push(Row::Value("Aspect ratio", format!("{}", c.aspect_ratio)));
    }
    for (label, edges) in [
        ("Margin", &c.margin),
        ("Border", &c.border),
        ("Padding", &c.padding),
    ] {
        // The box model already shows the pixels.
        if let Some(edges) = relative_edges(edges) {
            rows.push(Row::Value(label, edges));
        }
    }
    if c.overflow != Overflow::Visible {
        rows.push(Row::Value("Overflow", format!("{:?}", c.overflow)));
    }
    if matches!(c.overflow, Overflow::Scroll | Overflow::Auto) {
        rows.push(Row::Value(
            "Content",
            format!("{} × {}", num(got.content_w), num(got.content_h)),
        ));
        rows.push(Row::Value(
            "Scrolled",
            format!("x {}, y {}", num(c.scroll.x), num(c.scroll.y)),
        ));
    }
}

fn limits(min: &Length, max: &Length) -> String {
    let min = (!matches!(min.kind(), LengthKind::Px(0.0) | LengthKind::Auto))
        .then(|| format!("min {min}"));
    let max = (!matches!(max.kind(), LengthKind::Auto)).then(|| format!("max {max}"));
    match (min, max) {
        (None, None) => String::new(),
        (Some(one), None) | (None, Some(one)) => format!("  ({one})"),
        (Some(min), Some(max)) => format!("  ({min}, {max})"),
    }
}

/// The edges as CSS writes them, if some are not plain pixels.
fn relative_edges(e: &LengthEdges) -> Option<String> {
    let sides = [&e.top, &e.right, &e.bottom, &e.left];
    sides
        .iter()
        .any(|side| !matches!(side.kind(), LengthKind::Px(_)))
        .then(|| {
            if sides.iter().all(|side| *side == sides[0]) {
                sides[0].to_string()
            } else {
                sides.map(ToString::to_string).join(" ")
            }
        })
}

fn children_rows(node: &NodeDetails, rows: &mut Vec<Row>) {
    let c = &node.constraints;
    rows.push(Row::Section("Its children"));
    let wrap = match c.flex_wrap {
        FlexWrap::NoWrap => "",
        FlexWrap::Wrap => ", wraps",
        FlexWrap::WrapReverse => ", wraps in reverse",
    };
    match c.layout_mode {
        LayoutMode::Flex => {
            rows.push(Row::Value(
                "Layout",
                format!("{:?}{wrap}", c.flex_direction),
            ));
        }
        LayoutMode::Grid => {
            let flow = match c.grid_auto_flow {
                GridAutoFlow::Row => "row by row",
                GridAutoFlow::Column => "column by column",
            };
            rows.push(Row::Value("Layout", format!("Grid, filled {flow}")));
            if let Some(grid) = &node.grid {
                rows.push(Row::Value("Columns", tracks(&grid.columns)));
                rows.push(Row::Value("Rows", tracks(&grid.rows)));
                let auto = (grid.auto_columns, grid.auto_rows);
                if auto != (GridTrack::Auto, GridTrack::Auto) {
                    rows.push(Row::Value(
                        "Added tracks",
                        format!("columns {}, rows {}", track(auto.0), track(auto.1)),
                    ));
                }
            }
            if c.justify_items != AlignItems::Start {
                rows.push(Row::Value(
                    "Justify items",
                    format!("{:?}", c.justify_items),
                ));
            }
        }
        LayoutMode::None => rows.push(Row::Value("Layout", "None (not laid out)".into())),
    }
    if c.justify_content != JustifyContent::Start {
        rows.push(Row::Value("Justify", format!("{:?}", c.justify_content)));
    }
    if c.align_items != AlignItems::Start {
        rows.push(Row::Value("Align", format!("{:?}", c.align_items)));
    }
    if c.row_gap != Length::ZERO || c.column_gap != Length::ZERO {
        rows.push(Row::Value(
            "Gap",
            if c.row_gap == c.column_gap {
                c.row_gap.to_string()
            } else {
                format!("rows {}, columns {}", c.row_gap, c.column_gap)
            },
        ));
    }
}

fn tracks(tracks: &[GridTrack]) -> String {
    if tracks.is_empty() {
        return "none".into();
    }
    let tracks: Vec<_> = tracks.iter().map(|t| track(*t)).collect();
    tracks.join(" ")
}

fn track(track: GridTrack) -> String {
    match track {
        GridTrack::Fixed(v) => format!("{v}px"),
        GridTrack::Fr(v) => format!("{v}fr"),
        GridTrack::Percent(v) => Length::Percent(v).to_string(),
        GridTrack::Auto => "auto".into(),
        GridTrack::MinMax(min, max) => {
            let max = match max {
                GridTrackMax::Fixed(v) => format!("{v}px"),
                GridTrackMax::Fr(v) => format!("{v}fr"),
                GridTrackMax::Auto => "auto".into(),
            };
            format!("minmax({min}px, {max})")
        }
    }
}

fn parent_rows(node: &NodeDetails, rows: &mut Vec<Row>) {
    let c = &node.constraints;
    let before = rows.len();
    rows.push(Row::Section("In its parent"));
    match (&c.positioning, node.parent) {
        (
            PositionStrategy::Absolute {
                top,
                left,
                bottom,
                right,
            },
            _,
        ) => {
            let sides: Vec<_> = [
                ("top", top),
                ("right", right),
                ("bottom", bottom),
                ("left", left),
            ]
            .into_iter()
            .filter(|(_, v)| !matches!(v.kind(), LengthKind::Auto))
            .map(|(side, v)| format!("{side} {v}"))
            .collect();
            rows.push(Row::Value(
                "Position",
                format!("Absolute {}", sides.join(", ")).trim_end().into(),
            ));
        }
        (PositionStrategy::Inflow, Some((LayoutMode::Flex, direction))) => {
            rows.push(Row::Value("Along", flex_item(c, direction)));
        }
        (PositionStrategy::Inflow, Some((LayoutMode::Grid, _))) => {
            rows.push(Row::Value(
                "Cell",
                format!(
                    "column {}, row {}",
                    placement(c.grid_column),
                    placement(c.grid_row)
                ),
            ));
            if c.justify_self != AlignSelf::Auto {
                rows.push(Row::Value("Justify self", format!("{:?}", c.justify_self)));
            }
        }
        _ => {}
    }
    if c.align_self != AlignSelf::Auto {
        rows.push(Row::Value("Align self", format!("{:?}", c.align_self)));
    }
    if c.z_index != 0 {
        rows.push(Row::Value("Z-index", c.z_index.to_string()));
    }
    if c.unclipped {
        rows.push(Row::Value("Clip", "Ignores the parent's".into()));
    }
    if c.pointer_events != PointerEvents::Inherit {
        rows.push(Row::Value("Pointer", format!("{:?}", c.pointer_events)));
    }
    if rows.len() == before + 1 {
        rows.pop();
    }
}

fn flex_item(c: &Constraints, direction: FlexDirection) -> String {
    let basis = match c.flex_basis.kind() {
        SizeKind::Fit => String::new(),
        _ => format!(", basis {}", c.flex_basis),
    };
    format!(
        "{direction:?}, grow {}, shrink {}{basis}",
        c.flex_grow, c.flex_shrink
    )
}

fn placement(p: GridPlacement) -> String {
    let start = p.start.map_or("auto".into(), |start| start.to_string());
    if p.span == 1 {
        start
    } else {
        format!("{start} span {}", p.span)
    }
}

fn look_rows(node: &NodeDetails, rows: &mut Vec<Row>) {
    let Some(effects) = &node.effects else {
        return;
    };
    let before = rows.len();
    rows.push(Row::Section("Look"));

    let background = match &effects.background {
        Background::Color(c) => (c.a > 0.0).then(|| color(c)),
        Background::Linear(g) => Some(format!("Linear gradient, {} stops", g.stops.len())),
        Background::Radial(g) => Some(format!("Radial gradient, {} stops", g.stops.len())),
    };
    if let Some(background) = background {
        let clip = match effects.background_clip {
            BackgroundClip::BorderBox => String::new(),
            clip => format!(", clipped to {clip:?}"),
        };
        rows.push(Row::Value("Background", background + &clip));
    }
    let b = node.computed.border;
    if effects.border.color.a > 0.0 && [b.top, b.right, b.bottom, b.left].iter().any(|w| *w > 0.0) {
        rows.push(Row::Value("Border color", color(&effects.border.color)));
    }
    let r = &effects.border.radius;
    let corners = [&r.tl, &r.tr, &r.br, &r.bl];
    if corners.iter().any(|corner| **corner != Length::ZERO) {
        rows.push(Row::Value(
            "Radius",
            if corners.iter().all(|corner| *corner == corners[0]) {
                corners[0].to_string()
            } else {
                corners.map(ToString::to_string).join(" ")
            },
        ));
    }
    if effects.opacity != 1.0 {
        rows.push(Row::Value("Opacity", format!("{:.2}", effects.opacity)));
    }
    for s in std::iter::once(&effects.box_shadow).chain(&effects.additional_shadows) {
        if s.color.a > 0.0 {
            rows.push(Row::Value(
                "Shadow",
                format!(
                    "{}{} {} {} {} {}",
                    if s.inset { "inset " } else { "" },
                    s.offset[0],
                    s.offset[1],
                    s.blur_radius,
                    s.spread_radius,
                    color(&s.color)
                ),
            ));
        }
    }
    if effects.blur > 0.0 {
        rows.push(Row::Value("Blur", format!("{}px", num(effects.blur))));
    }
    if effects.is_glass() {
        let (radius, vibrancy) = effects.backdrop();
        let value = format!("{}px, vibrancy {}", num(radius), num(vibrancy));
        rows.push(Row::Value("Backdrop blur", value));
    }
    let t = &effects.transform;
    if !t.is_identity() {
        let mut parts = Vec::new();
        if t.translate.iter().any(|v| *v != Length::ZERO) {
            parts.push(format!("translate({}, {})", t.translate[0], t.translate[1]));
        }
        if t.rotate != 0.0 {
            parts.push(format!("rotate({}°)", num(t.rotate)));
        }
        if t.scale != [1.0, 1.0] {
            parts.push(format!("scale({:.2}, {:.2})", t.scale[0], t.scale[1]));
        }
        if t.skew != [0.0, 0.0] {
            parts.push(format!("skew({}°, {}°)", num(t.skew[0]), num(t.skew[1])));
        }
        rows.push(Row::Value("Transform", parts.join(" ")));
    }
    if rows.len() == before + 1 {
        rows.pop();
    }
}

fn color(c: &crate::Color) -> String {
    if c.a >= 1.0 {
        c.to_hex_rgb()
    } else {
        format!("{} at {:.0}%", c.to_hex_rgb(), c.a * 100.0)
    }
}

fn text_rows(node: &NodeDetails, rows: &mut Vec<Row>) {
    let Some(text) = &node.text else {
        return;
    };
    rows.push(Row::Section("Text"));
    if let Some(style) = &node.text_style {
        rows.push(Row::Value(
            "Font",
            format!(
                "{} {}, {}",
                style.font_size,
                style.font_family,
                style.font_weight.value()
            ),
        ));
        rows.push(Row::Value("Color", color(&style.color)));
        rows.push(Row::Value(
            "Lines",
            format!(
                "{:?}, {}",
                style.alignment,
                if style.wrap { "wrap" } else { "do not wrap" }
            ),
        ));
    }
    rows.push(Row::Value("Content", format!("{text:?}")));
}

/// The box as nested frames, each with its sizes on its sides. The frames are
/// as wide as what they hold, so they always close.
pub(super) fn box_model(c: &Computed) -> Vec<Line<'static>> {
    let inner_w = (c.w - c.inset_w()).max(0.0);
    let inner_h = (c.h - c.inset_h()).max(0.0);
    let content = format!("{} × {}", num(inner_w), num(inner_h));

    // The middle row, then a row more above and below for each frame.
    let mut rows = vec![vec![Span::styled(
        format!("{content:^16}"),
        Style::default().fg(CONTENT).add_modifier(Modifier::BOLD),
    )]];
    for (name, edges, color) in [
        ("padding", c.padding, PADDING),
        ("border", c.border, BORDER),
        ("margin", c.margin, MARGIN),
    ] {
        rows = frame(rows, name, edges, color);
    }
    rows.into_iter().map(Line::from).collect()
}

fn frame(
    rows: Vec<Vec<Span<'static>>>,
    name: &str,
    edges: Edges,
    color: Color,
) -> Vec<Vec<Span<'static>>> {
    let style = Style::default().fg(color);
    let (left, right) = (num(edges.left), num(edges.right));
    let (lw, rw) = (left.len() + 2, right.len() + 2);
    let held: usize = rows[0].iter().map(Span::width).sum();
    let width = lw + held + rw;
    let middle = rows.len() / 2;

    let top = num(edges.top);
    let label = format!(" {name} ");
    // The top size is centered in the frame, but never over its name.
    let before = ((width.saturating_sub(top.len() + 2)) / 2).max(label.len() + 1);
    let after = width.saturating_sub(before + top.len() + 2);
    let mut framed = vec![vec![Span::styled(
        format!(
            "┌{label}{} {top} {}┐",
            "─".repeat(before - label.len()),
            "─".repeat(after)
        ),
        style,
    )]];
    for (i, row) in rows.into_iter().enumerate() {
        let (l, r) = if i == middle {
            (left.as_str(), right.as_str())
        } else {
            ("", "")
        };
        let mut line = vec![Span::styled(format!("│{l:^lw$}"), style)];
        line.extend(row);
        line.push(Span::styled(format!("{r:^rw$}│"), style));
        framed.push(line);
    }
    let bottom = format!(" {} ", num(edges.bottom));
    framed.push(vec![Span::styled(format!("└{bottom:─^width$}┘"), style)]);
    framed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::Style as ViewStyle;
    use crate::{Color as Rgba, Context, Node};

    fn details(ctx: &mut Context, node: Node) -> NodeDetails {
        ctx.compute_layout(400.0, 300.0);
        ctx.debug_node_details(node).unwrap()
    }

    fn value(rows: &[Row], label: &str) -> Option<String> {
        rows.iter().find_map(|row| match row {
            Row::Value(l, value) if *l == label => Some(value.clone()),
            _ => None,
        })
    }

    #[test]
    fn test_box_model_frames_close_whatever_the_numbers() {
        let edges = |v: f32| Edges {
            top: v,
            right: v * 10.0,
            bottom: v / 3.0,
            left: 0.0,
        };
        for (w, v) in [(0.0, 0.0), (44.0, 9.0), (12345.6, 123.4), (99999.9, 9999.9)] {
            let lines = box_model(&Computed {
                w,
                h: w,
                margin: edges(v),
                border: edges(v / 2.0),
                padding: edges(v),
                ..Default::default()
            });
            assert_eq!(lines.len(), 7);
            for line in &lines {
                assert_eq!(line.width(), lines[0].width(), "{line} at {w}, {v}");
            }
        }
    }

    #[test]
    fn test_rows_tell_what_was_asked_and_what_came_of_it() {
        let mut ctx = Context::new();
        let root = ctx.create_node();
        ViewStyle::new()
            .width(Size::px(400.0))
            .height(Size::px(300.0))
            .flex_direction(FlexDirection::Row)
            .gap(12.0)
            .align_items(AlignItems::Center)
            .apply_to_node(&mut ctx, root);
        let child = ctx.create_node();
        ViewStyle::new()
            .width(Size::Length(Length::Percent(0.5)))
            .max_width(Length::Px(150.0))
            .height(Size::px(20.0))
            .bg_color(Rgba::from_rgba8(255, 0, 0, 255))
            .corner_radius(4.0)
            .apply_to_node(&mut ctx, child);
        root.append(&mut ctx, child);
        ctx.root_attach(root);

        let of_root = rows(&details(&mut ctx, root));
        assert_eq!(value(&of_root, "Layout").as_deref(), Some("Row"));
        assert_eq!(value(&of_root, "Gap").as_deref(), Some("12px"));
        assert_eq!(value(&of_root, "Align").as_deref(), Some("Center"));
        assert!(!of_root.contains(&Row::Section("In its parent")));

        let of_child = rows(&details(&mut ctx, child));
        assert_eq!(
            value(&of_child, "Width").as_deref(),
            Some("50% → 150  (max 150px)")
        );
        assert_eq!(value(&of_child, "Height").as_deref(), Some("20px → 20"));
        assert_eq!(
            value(&of_child, "Along").as_deref(),
            Some("Row, grow 0, shrink 0")
        );
        assert_eq!(value(&of_child, "Background").as_deref(), Some("#ff0000"));
        assert_eq!(value(&of_child, "Radius").as_deref(), Some("4px"));
        // Nothing about what was never set.
        for label in ["Opacity", "Shadow", "Transform", "Z-index", "Overflow"] {
            assert_eq!(value(&of_child, label), None);
        }
        assert!(!of_child.contains(&Row::Section("Its children")));
    }
}
