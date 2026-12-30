//! Trying other styles in the running program.
//!
//! An edit belongs to the line of code that made the element, and holds for
//! all the elements that line makes, now and later: what changing the line
//! would do. An element without a known line is edited alone.
//!
//! The program goes on writing its styles as if nothing was: `Node` puts the
//! edits over them as they are written, and keeps what they replace.

use std::collections::HashMap;
use std::fmt;

use super::SourceLocation;
use crate::effects::{Effects, Radius};
use crate::style::{Constraints, Length, LengthEdges, LengthKind, Size, SizeKind};
use crate::{Background, Color, Context, Node};

/// A part of a style that can be edited.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Property {
    Width,
    Height,
    MinWidth,
    MaxWidth,
    MinHeight,
    MaxHeight,
    Margin,
    Padding,
    Gap,
    Background,
    Radius,
    Opacity,
}

/// What a [`Property`] is set to.
#[derive(Clone, Debug, PartialEq)]
pub enum PropertyValue {
    Size(Size),
    Length(Length),
    Edges(LengthEdges),
    Gap { row: Length, column: Length },
    Background(Background),
    Radius(Radius),
    Number(f32),
}

/// One edit, as an element shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct StyleEdit {
    pub property: Property,
    pub value: PropertyValue,
    /// What the program asked for.
    pub original: PropertyValue,
}

/// The two places a node's style is kept in.
pub(crate) enum StylePart<'a> {
    Constraints(&'a mut Constraints),
    Effects(&'a mut Effects),
}

impl Property {
    pub const ALL: [Property; 12] = [
        Property::Width,
        Property::Height,
        Property::MinWidth,
        Property::MaxWidth,
        Property::MinHeight,
        Property::MaxHeight,
        Property::Margin,
        Property::Padding,
        Property::Gap,
        Property::Background,
        Property::Radius,
        Property::Opacity,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Property::Width => "Width",
            Property::Height => "Height",
            Property::MinWidth => "Min width",
            Property::MaxWidth => "Max width",
            Property::MinHeight => "Min height",
            Property::MaxHeight => "Max height",
            Property::Margin => "Margin",
            Property::Padding => "Padding",
            Property::Gap => "Gap",
            Property::Background => "Background",
            Property::Radius => "Radius",
            Property::Opacity => "Opacity",
        }
    }

    /// Its value in a node's style.
    pub fn of(self, constraints: &Constraints, effects: &Effects) -> PropertyValue {
        let c = constraints;
        match self {
            Property::Width => PropertyValue::Size(c.width.clone()),
            Property::Height => PropertyValue::Size(c.height.clone()),
            Property::MinWidth => PropertyValue::Length(c.min_width.clone()),
            Property::MaxWidth => PropertyValue::Length(c.max_width.clone()),
            Property::MinHeight => PropertyValue::Length(c.min_height.clone()),
            Property::MaxHeight => PropertyValue::Length(c.max_height.clone()),
            Property::Margin => PropertyValue::Edges(c.margin.clone()),
            Property::Padding => PropertyValue::Edges(c.padding.clone()),
            Property::Gap => PropertyValue::Gap {
                row: c.row_gap.clone(),
                column: c.column_gap.clone(),
            },
            Property::Background => PropertyValue::Background(effects.background.clone()),
            Property::Radius => PropertyValue::Radius(effects.border.radius.clone()),
            Property::Opacity => PropertyValue::Number(effects.opacity),
        }
    }

    fn is_effect(self) -> bool {
        matches!(
            self,
            Property::Background | Property::Radius | Property::Opacity
        )
    }

    fn is_in(self, part: &StylePart<'_>) -> bool {
        self.is_effect() == matches!(part, StylePart::Effects(_))
    }

    /// `None` if it belongs to the other part.
    fn read(self, part: &StylePart<'_>) -> Option<PropertyValue> {
        if !self.is_in(part) {
            return None;
        }
        Some(match part {
            StylePart::Constraints(c) => self.of(c, &Effects::default()),
            StylePart::Effects(e) => self.of(&Constraints::DEFAULT, e),
        })
    }

    /// Does nothing if it belongs to the other part, or is of another type.
    fn write(self, part: &mut StylePart<'_>, value: &PropertyValue) {
        use PropertyValue as V;
        match (part, self, value.clone()) {
            (StylePart::Constraints(c), Property::Width, V::Size(v)) => c.width = v,
            (StylePart::Constraints(c), Property::Height, V::Size(v)) => c.height = v,
            (StylePart::Constraints(c), Property::MinWidth, V::Length(v)) => c.min_width = v,
            (StylePart::Constraints(c), Property::MaxWidth, V::Length(v)) => c.max_width = v,
            (StylePart::Constraints(c), Property::MinHeight, V::Length(v)) => c.min_height = v,
            (StylePart::Constraints(c), Property::MaxHeight, V::Length(v)) => c.max_height = v,
            (StylePart::Constraints(c), Property::Margin, V::Edges(v)) => c.margin = v,
            (StylePart::Constraints(c), Property::Padding, V::Edges(v)) => c.padding = v,
            (StylePart::Constraints(c), Property::Gap, V::Gap { row, column }) => {
                c.row_gap = row;
                c.column_gap = column;
            }
            (StylePart::Effects(e), Property::Background, V::Background(v)) => e.background = v,
            (StylePart::Effects(e), Property::Radius, V::Radius(v)) => e.border.radius = v,
            (StylePart::Effects(e), Property::Opacity, V::Number(v)) => e.opacity = v,
            _ => {}
        }
    }

    /// Reads a value as [`PropertyValue`] displays it, or says what is wrong.
    pub fn parse(self, text: &str) -> Result<PropertyValue, String> {
        let one = |text: &str| -> Result<Length, String> {
            let length: Length = text.parse().map_err(|e| format!("{e}"))?;
            let negative = |v: f32| v < 0.0;
            let is_negative = match length.kind() {
                LengthKind::Px(v) | LengthKind::Percent(v) | LengthKind::Rem(v) => negative(v),
                LengthKind::Vw(v) | LengthKind::Vh(v) => negative(v),
                LengthKind::Vmin(v) | LengthKind::Vmax(v) => negative(v),
                LengthKind::Calc(_) | LengthKind::Auto => false,
            };
            if is_negative && self != Property::Margin {
                return Err("must not be negative".into());
            }
            Ok(length)
        };
        let several = || -> Result<Vec<Length>, String> {
            let lengths: Vec<_> = text.split_whitespace().map(one).collect::<Result<_, _>>()?;
            if lengths.is_empty() {
                return Err("needs a value, such as 12px".into());
            }
            Ok(lengths)
        };
        match self {
            Property::Width | Property::Height => {
                let size = match text.trim() {
                    "fill" => Size::Fill,
                    "fit" | "auto" => Size::Fit,
                    text => one(text)?.into(),
                };
                Ok(PropertyValue::Size(size))
            }
            Property::MinWidth | Property::MaxWidth | Property::MinHeight | Property::MaxHeight => {
                Ok(PropertyValue::Length(one(text)?))
            }
            Property::Margin | Property::Padding => {
                let sides = several()?;
                let side = |i: usize| sides[i].clone();
                // As CSS: top, right, bottom, left.
                let [top, right, bottom, left] = match sides.len() {
                    1 => [0, 0, 0, 0],
                    2 => [0, 1, 0, 1],
                    3 => [0, 1, 2, 1],
                    4 => [0, 1, 2, 3],
                    _ => return Err("takes 1 to 4 values".into()),
                }
                .map(side);
                Ok(PropertyValue::Edges(LengthEdges {
                    top,
                    right,
                    bottom,
                    left,
                }))
            }
            Property::Gap => match &several()?[..] {
                [both] => Ok(PropertyValue::Gap {
                    row: both.clone(),
                    column: both.clone(),
                }),
                [row, column] => Ok(PropertyValue::Gap {
                    row: row.clone(),
                    column: column.clone(),
                }),
                _ => Err("takes 1 or 2 values: rows, columns".into()),
            },
            Property::Radius => match &several()?[..] {
                [all] => Ok(PropertyValue::Radius(Radius::all(all.clone()))),
                [tl, tr, br, bl] => Ok(PropertyValue::Radius(Radius {
                    tl: tl.clone(),
                    tr: tr.clone(),
                    br: br.clone(),
                    bl: bl.clone(),
                })),
                _ => Err("takes 1 value, or 4 clockwise from the top left".into()),
            },
            Property::Background => {
                let color = match text.trim() {
                    "transparent" => Color::transparent,
                    text => Color::from_hex_str(text)
                        .map_err(|_| "needs a color such as #3b82f6 or #3b82f680")?,
                };
                Ok(PropertyValue::Background(color.into()))
            }
            Property::Opacity => {
                let text = text.trim();
                let number = match text.strip_suffix('%') {
                    Some(percent) => percent.trim().parse::<f32>().map(|v| v / 100.0),
                    None => text.parse(),
                };
                match number {
                    Ok(v) if (0.0..=1.0).contains(&v) => Ok(PropertyValue::Number(v)),
                    _ => Err("needs a number from 0 to 1".into()),
                }
            }
        }
    }

    /// The `Style` calls that set it to `value`.
    pub fn code(self, value: &PropertyValue) -> String {
        let method = match self {
            Property::Width => "width",
            Property::Height => "height",
            Property::MinWidth => "min_width",
            Property::MaxWidth => "max_width",
            Property::MinHeight => "min_height",
            Property::MaxHeight => "max_height",
            Property::Margin => "margin",
            Property::Padding => "padding",
            Property::Gap => "gap",
            Property::Background => "bg_color",
            Property::Radius => "corner_radius",
            Property::Opacity => "opacity",
        };
        match value {
            PropertyValue::Size(size) => match size.kind() {
                SizeKind::Length(l) => format!(".{method}({})", length_argument(l)),
                SizeKind::Fill => format!(".{method}(Size::Fill)"),
                SizeKind::Fit => format!(".{method}(Size::Fit)"),
            },
            PropertyValue::Length(l) => format!(".{method}({})", length_argument(l)),
            PropertyValue::Edges(e) => {
                if [&e.right, &e.bottom, &e.left].iter().all(|l| **l == e.top) {
                    return format!(".{method}({})", length_argument(&e.top));
                }
                let [top, right, bottom, left] =
                    [&e.top, &e.right, &e.bottom, &e.left].map(length_code);
                format!(
                    ".{method}(LengthEdges {{ top: {top}, right: {right}, bottom: {bottom}, left: {left} }})"
                )
            }
            PropertyValue::Gap { row, column } if row == column => {
                format!(".{method}({})", length_argument(row))
            }
            PropertyValue::Gap { row, column } => format!(
                ".row_gap({}).column_gap({})",
                length_argument(row),
                length_argument(column)
            ),
            PropertyValue::Background(Background::Color(color)) => {
                let [r, g, b, a]: [u8; 4] = (*color).into();
                format!(".{method}(Color::from_rgba8({r}, {g}, {b}, {a}))")
            }
            // Only colors can be typed.
            PropertyValue::Background(_) => String::new(),
            PropertyValue::Radius(r) => {
                if [&r.tr, &r.br, &r.bl].iter().all(|l| **l == r.tl) {
                    return format!(".{method}({})", length_argument(&r.tl));
                }
                let [tl, tr, br, bl] = [&r.tl, &r.tr, &r.br, &r.bl].map(length_code);
                format!(
                    ".update_effects(|e| e.border.radius = Radius {{ tl: {tl}, tr: {tr}, br: {br}, bl: {bl} }})"
                )
            }
            PropertyValue::Number(v) => format!(".{method}({v:?})"),
        }
    }
}

fn length_code(length: &Length) -> String {
    match length.kind() {
        LengthKind::Px(v) => format!("Length::Px({v:?})"),
        LengthKind::Percent(v) => format!("Length::Percent({v:?})"),
        LengthKind::Vw(v) => format!("Length::Vw({v:?})"),
        LengthKind::Vh(v) => format!("Length::Vh({v:?})"),
        LengthKind::Vmin(v) => format!("Length::Vmin({v:?})"),
        LengthKind::Vmax(v) => format!("Length::Vmax({v:?})"),
        LengthKind::Rem(v) => format!("Length::Rem({v:?})"),
        // Cannot be typed.
        LengthKind::Calc(_) => format!("/* {length} */"),
        LengthKind::Auto => "Length::Auto".into(),
    }
}

/// Where a plain number stands for pixels.
fn length_argument(length: &Length) -> String {
    match length.kind() {
        LengthKind::Px(v) => format!("{v:?}"),
        _ => length_code(length),
    }
}

/// As [`Property::parse`] reads it, but for calculations and gradients.
impl fmt::Display for PropertyValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let list = |f: &mut fmt::Formatter<'_>, lengths: &[&Length]| {
            if lengths.iter().all(|l| *l == lengths[0]) {
                return write!(f, "{}", lengths[0]);
            }
            let lengths: Vec<_> = lengths.iter().map(ToString::to_string).collect();
            f.write_str(&lengths.join(" "))
        };
        match self {
            PropertyValue::Size(size) => write!(f, "{size}"),
            PropertyValue::Length(length) => write!(f, "{length}"),
            PropertyValue::Edges(e) => list(f, &[&e.top, &e.right, &e.bottom, &e.left]),
            PropertyValue::Gap { row, column } => list(f, &[row, column]),
            PropertyValue::Background(Background::Color(c)) if c.a == 0.0 => {
                write!(f, "transparent")
            }
            PropertyValue::Background(Background::Color(c)) if c.a >= 1.0 => {
                write!(f, "{}", c.to_hex_rgb())
            }
            PropertyValue::Background(Background::Color(c)) => write!(f, "{}", c.to_hex_string()),
            PropertyValue::Background(_) => write!(f, "gradient"),
            PropertyValue::Radius(r) => list(f, &[&r.tl, &r.tr, &r.br, &r.bl]),
            PropertyValue::Number(v) => write!(f, "{}", (v * 1000.0).round() / 1000.0),
        }
    }
}

/// What an edit holds for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Target {
    Source(SourceLocation),
    Node(Node),
}

impl Target {
    fn of(node: Node, sources: &HashMap<Node, SourceLocation>) -> Self {
        sources
            .get(&node)
            .map_or(Target::Node(node), |source| Target::Source(*source))
    }
}

type Values = Vec<(Property, PropertyValue)>;

/// All the edits. Empty, and so free, unless a debugger makes some.
#[derive(Default)]
pub(crate) struct StyleEdits {
    edits: HashMap<Target, Values>,
    /// What the edits replaced in each node's style.
    originals: HashMap<Node, Values>,
}

impl StyleEdits {
    #[inline]
    fn is_empty(&self) -> bool {
        self.edits.is_empty() && self.originals.is_empty()
    }

    /// Puts back in `part` what the program had asked for.
    #[inline]
    pub(crate) fn restore(&self, node: Node, mut part: StylePart<'_>) {
        if self.is_empty() {
            return;
        }
        for (property, value) in self.originals.get(&node).into_iter().flatten() {
            property.write(&mut part, value);
        }
    }

    /// Puts the edits over `part`, which the program asked for.
    #[inline]
    pub(crate) fn apply(
        &mut self,
        node: Node,
        sources: &HashMap<Node, SourceLocation>,
        part: StylePart<'_>,
    ) {
        if !self.is_empty() {
            self.apply_some(node, sources, part);
        }
    }

    fn apply_some(
        &mut self,
        node: Node,
        sources: &HashMap<Node, SourceLocation>,
        mut part: StylePart<'_>,
    ) {
        let mut originals = self.originals.remove(&node).unwrap_or_default();
        originals.retain(|(property, _)| !property.is_in(&part));
        let edits = self.edits.get(&Target::of(node, sources));
        for (property, value) in edits.into_iter().flatten() {
            if let Some(original) = property.read(&part) {
                originals.push((*property, original));
                property.write(&mut part, value);
            }
        }
        if !originals.is_empty() {
            self.originals.insert(node, originals);
        }
    }

    pub(crate) fn forget(&mut self, node: Node) {
        if !self.is_empty() {
            self.originals.remove(&node);
            self.edits.remove(&Target::Node(node));
        }
    }

    /// The edits `node` shows.
    pub(super) fn of(&self, node: Node, sources: &HashMap<Node, SourceLocation>) -> Vec<StyleEdit> {
        if self.is_empty() {
            return Vec::new();
        }
        let originals = self.originals.get(&node);
        let edits = self.edits.get(&Target::of(node, sources));
        edits
            .into_iter()
            .flatten()
            .filter_map(|(property, value)| {
                let (_, original) = originals?.iter().find(|(p, _)| p == property)?;
                Some(StyleEdit {
                    property: *property,
                    value: value.clone(),
                    original: original.clone(),
                })
            })
            .collect()
    }
}

impl Context {
    /// Shows `property` as `value` in `node` and in all the elements made by
    /// the same line of code, whatever the program asks for; or as the
    /// program asks for, if `None`.
    pub fn edit_style(&mut self, node: Node, property: Property, value: Option<PropertyValue>) {
        if node.get_constraints(self).is_none() {
            return; // Destroyed meanwhile.
        }
        let target = Target::of(node, &self.node_sources);
        let values = self.style_edits.edits.entry(target).or_default();
        values.retain(|(p, _)| *p != property);
        values.extend(value.map(|value| (property, value)));
        if values.is_empty() {
            self.style_edits.edits.remove(&target);
        }
        self.update_edited(target);
    }

    /// Drops the edits [`edit_style`](Self::edit_style) made through `node`,
    /// or through an element made by the same line.
    pub fn reset_style(&mut self, node: Node) {
        let target = Target::of(node, &self.node_sources);
        if self.style_edits.edits.remove(&target).is_some() {
            self.update_edited(target);
        }
    }

    /// Drops all the edits.
    pub fn reset_all_styles(&mut self) {
        self.style_edits.edits.clear();
        let edited: Vec<_> = self.style_edits.originals.keys().copied().collect();
        for node in edited {
            self.apply_style_edits(node);
        }
    }

    fn update_edited(&mut self, target: Target) {
        let nodes = match target {
            Target::Node(node) => vec![node],
            Target::Source(source) => {
                let made_there = self.node_sources.iter().filter(|(_, s)| **s == source);
                made_there.map(|(node, _)| *node).collect()
            }
        };
        for node in nodes {
            self.apply_style_edits(node);
        }
    }

    /// Writes the style of `node` again as it is, which takes the edits anew.
    pub(super) fn apply_style_edits(&mut self, node: Node) {
        if node.get_constraints(self).is_some() {
            node.update_constraints(self, |_| {});
            node.update_effects(self, |_| {});
        }
    }

    /// The location of `node` is known, or another one, since its style was
    /// written.
    pub(crate) fn node_source_changed(&mut self, node: Node) {
        if !self.style_edits.is_empty() {
            self.apply_style_edits(node);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Style;
    use crate::ui::{View, ViewStyleExt, widgets::column, widgets::text};

    fn texts(count: usize, padding: f32) -> impl View<(), Message = ()> {
        let one = move |i: usize| {
            // One line makes them all.
            text::<_, ()>(i.to_string()).style(
                Style::new()
                    .padding(padding)
                    .bg_color(Color::from_rgba8(1, 2, 3, 255)),
            )
        };
        column((0..count).map(one).collect::<Vec<_>>())
    }

    fn padding(ctx: &Context, node: Node) -> String {
        let c = node.get_constraints(ctx).unwrap();
        PropertyValue::Edges(c.padding).to_string()
    }

    fn edit(ctx: &mut Context, node: Node, property: Property, text: &str) {
        ctx.edit_style(node, property, Some(property.parse(text).unwrap()));
    }

    #[test]
    fn test_an_edit_holds_for_all_a_line_makes_through_rebuilds() {
        let mut ctx = Context::new();
        let view = texts(2, 4.0);
        let mut element = view.build(&mut ctx);
        let root = view.get_node(&element);
        ctx.root_attach(root);
        let [first, second] = root.children(&ctx)[..] else {
            panic!()
        };
        edit(&mut ctx, first, Property::Padding, "20px");
        edit(&mut ctx, first, Property::Background, "#ff0000");
        assert_eq!(padding(&ctx, first), "20px");
        assert_eq!(padding(&ctx, second), "20px");
        assert_eq!(padding(&ctx, root), "0px");

        // Rebuilt the same: nothing to lay out or draw again.
        ctx.compute_layout(100.0, 100.0);
        ctx.dirty_effects.clear();
        let same = texts(2, 4.0);
        same.rebuild(&view, &mut ctx, &mut element);
        assert!(!ctx.has_dirties() && ctx.dirty_effects.is_empty());

        // The program changes its mind, and makes one more.
        let next = texts(3, 6.0);
        next.rebuild(&same, &mut ctx, &mut element);
        let nodes = root.children(&ctx);
        assert_eq!(nodes.len(), 3);
        for node in &nodes {
            assert_eq!(padding(&ctx, *node), "20px");
            let details = ctx.debug_node_details(*node).unwrap();
            let shown: Vec<_> = details
                .edits
                .iter()
                .map(|e| e.original.to_string())
                .collect();
            assert_eq!(shown, ["6px", "#010203"]);
        }

        ctx.edit_style(second, Property::Padding, None);
        for node in &nodes {
            assert_eq!(padding(&ctx, *node), "6px");
            let effects = node.get_effects(&ctx).unwrap();
            assert_eq!(effects.background, Color::red.into());
        }
        ctx.reset_style(second);
        let color = Color::from_rgba8(1, 2, 3, 255);
        for node in &nodes {
            assert_eq!(node.get_effects(&ctx).unwrap().background, color.into());
        }
        assert!(ctx.style_edits.is_empty());
    }

    #[test]
    fn test_a_node_without_a_line_is_edited_alone() {
        let mut ctx = Context::new();
        let (one, other) = (ctx.create_node(), ctx.create_node());
        edit(&mut ctx, one, Property::Padding, "3px");
        assert_eq!(padding(&ctx, one), "3px");
        assert_eq!(padding(&ctx, other), "0px");
        ctx.destroy_node(one);
        assert!(ctx.style_edits.is_empty(), "nothing is left behind");
        edit(&mut ctx, one, Property::Padding, "3px");
        assert!(ctx.style_edits.is_empty(), "it is gone");
    }

    #[test]
    fn test_what_layout_writes_is_kept() {
        let mut ctx = Context::new();
        let node = ctx.create_node();
        edit(&mut ctx, node, Property::Width, "50%");
        // As scrolling does.
        ctx.layout.get_constraints_mut(node.0).unwrap().scroll.y = 40.0;
        node.update_constraints(&mut ctx, |c| c.height = Size::px(9.0));
        ctx.reset_all_styles();
        let c = node.get_constraints(&ctx).unwrap();
        assert_eq!((c.scroll.y, c.height), (40.0, Size::px(9.0)));
        assert_eq!(c.width, Size::Fit);
        assert!(ctx.style_edits.is_empty());
    }

    #[test]
    fn test_values_are_read_as_they_are_shown() {
        let same = [
            (Property::Width, "fill"),
            (Property::Height, "33.5%"),
            (Property::MaxWidth, "auto"),
            (Property::MinHeight, "1.5rem"),
            (Property::Margin, "-4px"),
            (Property::Padding, "1px 2px 3px 10vw"),
            (Property::Gap, "4px 8px"),
            (Property::Background, "#3b82f6"),
            (Property::Background, "#3b82f680"),
            (Property::Background, "transparent"),
            (Property::Radius, "1px 2px 3px 50%"),
            (Property::Opacity, "0.25"),
        ];
        for (property, text) in same {
            assert_eq!(property.parse(text).unwrap().to_string(), text);
        }
        let short = [
            (Property::Width, " 12 ", "12px"),
            (Property::Padding, "1 2", "1px 2px 1px 2px"),
            (Property::Opacity, "40%", "0.4"),
        ];
        for (property, text, shown) in short {
            assert_eq!(property.parse(text).unwrap().to_string(), shown);
        }
        let wrong = [
            (Property::Width, ""),
            (Property::Width, "-1px"),
            (Property::Width, "NaN"),
            (Property::Height, "12 px"),
            (Property::Padding, ""),
            (Property::Padding, "1 2 3 4 5"),
            (Property::Gap, "1 2 3"),
            (Property::Radius, "1 2"),
            (Property::Background, "réd"),
            (Property::Opacity, "1.5"),
            (Property::Opacity, "NaN"),
        ];
        for (property, text) in wrong {
            assert!(property.parse(text).is_err(), "{property:?} {text:?}");
        }
    }

    #[test]
    fn test_code_sets_what_was_typed() {
        // What it tells to write, next to that same code.
        let cases: Vec<(Property, &str, &str, Style)> = vec![
            (
                Property::Width,
                "12",
                ".width(12.0)",
                Style::new().width(12.0),
            ),
            (
                Property::Height,
                "fill",
                ".height(Size::Fill)",
                Style::new().height(Size::Fill),
            ),
            (
                Property::MaxWidth,
                "50%",
                ".max_width(Length::Percent(0.5))",
                Style::new().max_width(Length::Percent(0.5)),
            ),
            (
                Property::Padding,
                "8px",
                ".padding(8.0)",
                Style::new().padding(8.0),
            ),
            (
                Property::Margin,
                "1px 2px 3px 4px",
                ".margin(LengthEdges { top: Length::Px(1.0), right: Length::Px(2.0), bottom: Length::Px(3.0), left: Length::Px(4.0) })",
                Style::new().margin(LengthEdges {
                    top: Length::Px(1.0),
                    right: Length::Px(2.0),
                    bottom: Length::Px(3.0),
                    left: Length::Px(4.0),
                }),
            ),
            (
                Property::Gap,
                "4 8",
                ".row_gap(4.0).column_gap(8.0)",
                Style::new().row_gap(4.0).column_gap(8.0),
            ),
            (
                Property::Background,
                "#3b82f6",
                ".bg_color(Color::from_rgba8(59, 130, 246, 255))",
                Style::new().bg_color(Color::from_rgba8(59, 130, 246, 255)),
            ),
            (
                Property::Radius,
                "6",
                ".corner_radius(6.0)",
                Style::new().corner_radius(6.0),
            ),
            (
                Property::Opacity,
                "0.5",
                ".opacity(0.5)",
                Style::new().opacity(0.5),
            ),
        ];
        for (property, text, code, style) in cases {
            let value = property.parse(text).unwrap();
            assert_eq!(property.code(&value), code);
            assert_eq!(
                property.of(&style.base_constraints, &style.base_effects),
                value
            );
        }
    }
}
