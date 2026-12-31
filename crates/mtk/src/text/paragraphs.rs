//! A text laid out paragraph by paragraph, so that an edit only shapes those
//! it touches.
//!
//! A paragraph ends after its line feed. Parley puts an empty line after that
//! one: it only counts at the end of the text, as the next paragraph is what
//! follows elsewhere.

use super::{Color, TextContext, TextSpan, TextStyle, hash_spans, line_alignment};
use parley::layout::{Affinity, Line};
use parley::{Cluster, Cursor, Layout, Selection};
use std::ops::Range;
use std::sync::Arc;

/// A paragraph, and where it is in its text.
#[derive(Clone)]
pub struct Paragraph {
    /// Its shape and its lines, from its own origin and first byte.
    layout: Arc<Layout<Color>>,
    /// Its bytes in the text, line feed included.
    range: Range<usize>,
    spans_hash: u64,
    /// Where its origin is in the text.
    pub x: f32,
    pub y: f32,
    /// The lines of the text before it, and how many it has.
    first_line: usize,
    lines: usize,
}

impl Paragraph {
    /// Its first byte in the text.
    pub fn start(&self) -> usize {
        self.range.start
    }

    /// Where its line feed shows when selected, as wide as parley makes it.
    fn line_feed(&self) -> Option<[f32; 4]> {
        let line = self.layout.get(self.lines - 1)?;
        let at = self.range.len().checked_sub(1)?;
        let font = *Cluster::from_byte_index(&self.layout, at)?
            .run()
            .font_metrics();
        let m = line.metrics();
        let top = m.block_min_coord.min(m.content_block_min_coord);
        let bottom = m.block_max_coord.max(m.content_block_max_coord);
        Some([
            m.offset + m.inline_min_coord + m.advance + self.x,
            top + self.y,
            (font.ascent + font.descent) * 0.25,
            bottom - top,
        ])
    }
}

/// A line of a paragraph.
pub struct PlacedLine<'a> {
    pub line: Line<'a, Color>,
    pub paragraph: &'a Paragraph,
}

impl PlacedLine<'_> {
    /// Its top and bottom in the text.
    pub fn block(&self) -> [f32; 2] {
        let metrics = self.line.metrics();
        [metrics.block_min_coord, metrics.block_max_coord].map(|y| y + self.paragraph.y)
    }

    /// Its bytes in the text.
    pub fn text_range(&self) -> Range<usize> {
        let range = self.line.text_range();
        let start = self.paragraph.range.start;
        range.start + start..range.end + start
    }

    /// Where its last letter starts in the text.
    pub(super) fn last_letter(&self) -> usize {
        let range = self.line.text_range();
        let last = Cluster::from_byte_index(&self.paragraph.layout, range.end.saturating_sub(1));
        self.paragraph.range.start + last.map_or(range.start, |c| c.text_range().start)
    }
}

/// The lines of a text, with their size.
pub struct Paragraphs {
    /// Never empty: a text without a letter has an empty one.
    all: Vec<Paragraph>,
    pub width: f32,
    pub height: f32,
}

impl Paragraphs {
    /// How many lines there are.
    pub fn line_count(&self) -> usize {
        self.all.last().map_or(0, |p| p.first_line + p.lines)
    }

    /// The line `index`, from the start of the text.
    pub fn line(&self, index: usize) -> Option<PlacedLine<'_>> {
        let paragraph = self.last_where(|p| p.first_line <= index);
        let local = index - paragraph.first_line;
        (local < paragraph.lines)
            .then(|| paragraph.layout.get(local))?
            .map(|line| PlacedLine { line, paragraph })
    }

    /// Every line, from the one `first`.
    pub fn lines_from(&self, first: usize) -> impl Iterator<Item = PlacedLine<'_>> {
        let from = self
            .all
            .partition_point(|p| p.first_line + p.lines <= first);
        self.all[from..].iter().flat_map(move |paragraph| {
            (first.saturating_sub(paragraph.first_line)..paragraph.lines)
                .filter_map(|i| paragraph.layout.get(i))
                .map(move |line| PlacedLine { line, paragraph })
        })
    }

    pub fn lines(&self) -> impl Iterator<Item = PlacedLine<'_>> {
        self.lines_from(0)
    }

    /// The first line that ends at `y` or below, or as many as there are.
    pub fn line_at(&self, y: f32) -> usize {
        let paragraph = self.last_where(|p| p.y <= y);
        let (mut from, mut to) = (0, paragraph.lines);
        while from < to {
            let middle = (from + to) / 2;
            let line = paragraph.layout.get(middle);
            if line.is_some_and(|l| l.metrics().block_max_coord + paragraph.y < y) {
                from = middle + 1;
            } else {
                to = middle;
            }
        }
        paragraph.first_line + from
    }

    /// The last paragraph that `is` true for, or the first: it is true up to
    /// some point.
    fn last_where(&self, is: impl Fn(&Paragraph) -> bool) -> &Paragraph {
        &self.all[self.all.partition_point(is).saturating_sub(1)]
    }

    /// The byte of the letter edge nearest to a point.
    pub fn index_at(&self, x: f32, y: f32) -> usize {
        let paragraph = self.last_where(|p| p.y <= y);
        let layout = &*paragraph.layout;
        let last = layout.get(paragraph.lines - 1);
        // Not on the empty line that follows.
        let bottom = last.map_or(0.0, |line| {
            let metrics = line.metrics();
            (metrics.block_min_coord + metrics.block_max_coord) * 0.5
        });
        let (x, y) = (x - paragraph.x, (y - paragraph.y).min(bottom));
        paragraph.range.start + Cursor::from_point(layout, x, y).index()
    }

    /// The box `[x, y, w, h]` of a caret at a byte.
    pub fn caret(&self, byte: usize) -> [f32; 4] {
        let paragraph = self.last_where(|p| p.range.start <= byte);
        let layout = &*paragraph.layout;
        let at = byte - paragraph.range.start;
        let caret = Cursor::from_byte_index(layout, at, Affinity::Downstream).geometry(layout, 1.0);
        [
            caret.x0 as f32 + paragraph.x,
            caret.y0 as f32 + paragraph.y,
            (caret.x1 - caret.x0) as f32,
            (caret.y1 - caret.y0) as f32,
        ]
    }

    /// The boxes `[x, y, w, h]` around some bytes, on the lines `among` at
    /// least.
    pub fn range_rects(&self, range: Range<usize>, among: Range<usize>) -> Vec<[f32; 4]> {
        let mut rects = Vec::new();
        let from = self.last_where(|p| p.range.start <= range.start);
        let from = from.first_line.max(among.start);
        let from = self.all.partition_point(|p| p.first_line + p.lines <= from);
        for p in &self.all[from..] {
            if p.range.start >= range.end || p.first_line >= among.end {
                break;
            }
            let layout = &*p.layout;
            let mut start = range.start.max(p.range.start) - p.range.start;
            let mut end = range.end.min(p.range.end) - p.range.start;
            // To a line further each way: the first and last lines of a range
            // are measured in another way than those between.
            let first = among.start.saturating_sub(p.first_line + 1);
            if let Some(line) = layout.get(first) {
                start = start.max(line.text_range().start);
            }
            if let Some(line) = layout.get(among.end - p.first_line) {
                end = end.min(line.text_range().end);
            }
            if start >= end {
                continue;
            }
            let end = Cursor::from_byte_index(layout, end, Affinity::Upstream);
            let start = Cursor::from_byte_index(layout, start, Affinity::Downstream);
            Selection::new(start, end).geometry_with(layout, |b, line| {
                if line < p.lines {
                    rects.push([
                        b.x0 as f32 + p.x,
                        b.y0 as f32 + p.y,
                        (b.x1 - b.x0) as f32,
                        (b.y1 - b.y0) as f32,
                    ]);
                }
            });
            // A line feed shows as selected when the range goes on after it.
            // From right to left, parley takes the end as before it.
            if range.end > p.range.end
                && layout.is_rtl()
                && let Some([x, y, w, h]) = p.line_feed()
            {
                match rects.last_mut() {
                    Some(last) if last[1] == y && (last[0] + last[2] - x).abs() < 0.01 => {
                        last[2] += w;
                    }
                    _ => rects.push([x, y, w, h]),
                }
            }
        }
        rects
    }

    /// Whether both have the very same shape for the paragraph at `byte`.
    #[cfg(test)]
    pub fn shares(&self, other: &Self, byte: usize, other_byte: usize) -> bool {
        let at = self.last_where(|p| p.range.start <= byte);
        let other = other.last_where(|p| p.range.start <= other_byte);
        Arc::ptr_eq(&at.layout, &other.layout)
    }
}

/// Compared at once: texts are mostly the same.
const STEP: usize = 64;

/// How many bytes two texts have in common, from their start.
fn common_prefix(a: &[u8], b: &[u8]) -> usize {
    let steps = a.as_chunks::<STEP>().0.iter().zip(b.as_chunks::<STEP>().0);
    let at = steps.take_while(|(a, b)| a == b).count() * STEP;
    let rest = a[at..].iter().zip(&b[at..]);
    at + rest.take_while(|(a, b)| a == b).count()
}

/// How many bytes two texts have in common, up to their end.
fn common_suffix(a: &[u8], b: &[u8]) -> usize {
    let (a_steps, b_steps) = (a.as_rchunks::<STEP>().1, b.as_rchunks::<STEP>().1);
    let steps = a_steps.iter().rev().zip(b_steps.iter().rev());
    let at = steps.take_while(|(a, b)| a == b).count() * STEP;
    let (a, b) = (&a[..a.len() - at], &b[..b.len() - at]);
    let rest = a.iter().rev().zip(b.iter().rev());
    at + rest.take_while(|(a, b)| a == b).count()
}

/// The paragraphs of another text shown alike, to take the shapes of those
/// that are in both.
struct Known<'a> {
    paragraphs: &'a [Paragraph],
    /// The paragraph reached: they are asked for in order.
    at: usize,
    prefix: usize,
    /// Where the end that both texts share starts in the new one, and how
    /// many bytes further it is in the old.
    suffix: usize,
    shift: isize,
}

impl<'a> Known<'a> {
    fn new((old, paragraphs): (&str, &'a Paragraphs), text: &str) -> Self {
        let (a, b) = (old.as_bytes(), text.as_bytes());
        Self {
            paragraphs: &paragraphs.all,
            at: 0,
            prefix: common_prefix(a, b),
            suffix: b.len() - common_suffix(a, b),
            shift: a.len() as isize - b.len() as isize,
        }
    }

    fn find(&mut self, range: &Range<usize>, spans_hash: u64) -> Option<Arc<Layout<Color>>> {
        let shift = if range.end <= self.prefix {
            0
        } else if range.start >= self.suffix {
            self.shift
        } else {
            return None;
        };
        let start = range.start.checked_add_signed(shift)?;
        let end = range.end.checked_add_signed(shift)?;
        while self.paragraphs.get(self.at)?.range.start < start {
            self.at += 1;
        }
        let old = &self.paragraphs[self.at];
        (old.range == (start..end) && old.spans_hash == spans_hash).then(|| old.layout.clone())
    }
}

/// The part of the spans in each paragraph, from its first byte.
fn spans_by_paragraph(
    ranges: &[Range<usize>],
    spans: &[TextSpan<()>],
) -> Vec<(usize, TextSpan<()>)> {
    let mut parts = Vec::new();
    for span in spans {
        let first = ranges.partition_point(|r| r.end <= span.range.start);
        for (i, r) in ranges.iter().enumerate().skip(first) {
            if r.start >= span.range.end {
                break;
            }
            let start = span.range.start.max(r.start) - r.start;
            let end = span.range.end.min(r.end) - r.start;
            let range = start..end;
            parts.push((
                i,
                TextSpan {
                    range,
                    ..span.clone()
                },
            ));
        }
    }
    // Stable: a span still goes over those before it.
    parts.sort_by_key(|(i, _)| *i);
    parts
}

impl TextContext {
    /// Lays `text` out in lines at most `max_advance` wide. Paragraphs that
    /// are in `old` too, a text laid out in the same way, are not shaped again.
    pub(super) fn lay_out(
        &mut self,
        text: &str,
        style: &TextStyle,
        max_advance: Option<f32>,
        spans: &[TextSpan<()>],
        old: Option<(&str, &Paragraphs)>,
    ) -> Paragraphs {
        let mut ranges = Vec::new();
        let mut start = 0;
        for paragraph in text.split_inclusive('\n') {
            ranges.push(start..start + paragraph.len());
            start += paragraph.len();
        }
        if ranges.is_empty() {
            ranges.push(0..0);
        }

        let mut known = old.map(|old| Known::new(old, text));
        let parts = spans_by_paragraph(&ranges, spans);
        let mut parts = parts.into_iter().peekable();
        let mut own_spans = Vec::new();
        let mut all = Vec::with_capacity(ranges.len());
        let count = ranges.len();
        let (mut width, mut y, mut first_line) = (0.0f32, 0.0f64, 0);
        for (i, range) in ranges.into_iter().enumerate() {
            own_spans.clear();
            while let Some((_, span)) = parts.next_if(|(of, _)| *of == i) {
                own_spans.push(span);
            }
            let spans_hash = hash_spans(&own_spans);
            let found = known.as_mut().and_then(|k| k.find(&range, spans_hash));
            let layout = found.unwrap_or_else(|| {
                Arc::new(self.shape(&text[range.clone()], style, max_advance, &own_spans))
            });

            let follows = i + 1 < count;
            let lines = layout.len().saturating_sub(follows as usize).max(1);
            width = width.max(layout.width());
            all.push(Paragraph {
                range,
                spans_hash,
                x: 0.0,
                // Whole pixels, as parley places lines.
                y: y.round() as f32,
                first_line,
                lines,
                layout,
            });
            first_line += lines;
            let layout = &all[i].layout;
            let heights = (0..lines).filter_map(|i| layout.get(i));
            y += heights.map(|l| l.metrics().line_height as f64).sum::<f64>();
        }

        // Lines that wrap are placed in the whole width already, others in
        // the widest of their own paragraph.
        if max_advance.is_none() && count > 1 {
            for p in &mut all {
                let room = width - p.layout.width();
                p.x = match line_alignment(style) {
                    Some(parley::Alignment::Center) => room * 0.5,
                    Some(parley::Alignment::Right) => room,
                    _ if p.layout.is_rtl() => room,
                    _ => 0.0,
                };
            }
        }
        Paragraphs {
            all,
            width,
            height: y as f32,
        }
    }
}

#[cfg(test)]
mod tests;
