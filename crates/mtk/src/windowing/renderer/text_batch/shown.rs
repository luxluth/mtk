//! What shows of a long text: only the glyphs around it are made and sent to
//! the GPU.

use crate::render::RenderCommand;
use crate::style::{Rect, TextStyle, UnitContext};
use crate::text::{Paragraphs, PlacedLine, TextSpan};

/// Bytes from which a text is worth looking for what shows of it.
const LONG: usize = 2048;

#[cfg(test)]
thread_local! {
    /// Makes every glyph of every text, to compare with.
    pub(crate) static ALL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// A part of a text, in layout units from its origin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Area {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
}

impl Area {
    pub fn holds(&self, other: &Area) -> bool {
        self.x0 <= other.x0 && self.y0 <= other.y0 && self.x1 >= other.x1 && self.y1 >= other.y1
    }

    pub fn meets_x(&self, x0: f32, x1: f32) -> bool {
        x1 >= self.x0 && x0 <= self.x1
    }

    /// With room to scroll in before other glyphs are needed.
    pub fn with_room(self) -> Self {
        let x = ((self.x1 - self.x0) * 0.5).max(256.0);
        let y = ((self.y1 - self.y0) * 0.5).max(256.0);
        Self {
            x0: self.x0 - x,
            y0: self.y0 - y,
            x1: self.x1 + x,
            y1: self.y1 + y,
        }
    }
}

/// The part of `text` that `cmd` shows, with `origin` where it is laid out.
/// None for all of it: it is short, or drawn in a way that cannot be undone.
pub(super) fn needed(
    cmd: &RenderCommand<'_>,
    origin: [f32; 2],
    text: &str,
    style: &TextStyle,
    spans: &[TextSpan<()>],
    blur: f32,
    units: &UnitContext,
) -> Option<Area> {
    if text.len() < LONG {
        return None;
    }
    #[cfg(test)]
    if ALL.get() {
        return None;
    }
    let Rect { x, y, w, h } = cmd.transform().inverse()?.bounds(cmd.clip());
    // Letters are drawn past their line and their advance, and a blur brings in
    // what is around.
    let sizes = spans.iter().filter_map(|span| span.style.font_size);
    let largest = sizes.fold(style.font_px(units), f32::max);
    let around = 2.0 * largest + 3.0 * blur;
    Some(Area {
        x0: x - origin[0] - around,
        y0: y - origin[1] - around,
        x1: x + w - origin[0] + around,
        y1: y + h - origin[1] + around,
    })
}

/// The lines in `area`.
pub(super) fn lines<'a>(
    layout: &'a Paragraphs,
    area: Option<&Area>,
) -> impl Iterator<Item = PlacedLine<'a>> {
    let first = area.map_or(0, |area| layout.line_at(area.y0));
    let end = area.map_or(f32::INFINITY, |area| area.y1);
    layout
        .lines_from(first)
        .take_while(move |line| line.block()[0] <= end)
}

/// The boxes `[x, y, w, h]` around the bytes `start..end`, those in `area` at
/// least.
pub(super) fn range_rects(
    layout: &Paragraphs,
    (start, end): (usize, usize),
    area: Option<&Area>,
) -> Vec<[f32; 4]> {
    let among = match area {
        Some(area) => layout.line_at(area.y0)..layout.line_at(area.y1) + 1,
        None => 0..layout.line_count(),
    };
    layout.range_rects(start..end, among)
}
