//! A text laid out paragraph by paragraph, so that an edit only shapes those
//! it touches.
//!
//! A paragraph ends after its line feed. Parley puts an empty line after that
//! one: it only counts at the end of the text, as the next paragraph is what
//! follows elsewhere.

use super::shaping::Job;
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
    /// The size of those lines. Kept here for an edit not to go through the
    /// layout of every other paragraph.
    width: f32,
    height: f32,
    /// Whether another paragraph comes after it.
    follows: bool,
}

impl Paragraph {
    fn new(
        layout: Arc<Layout<Color>>,
        range: Range<usize>,
        spans_hash: u64,
        follows: bool,
    ) -> Self {
        let lines = layout.len().saturating_sub(follows as usize).max(1);
        let heights = (0..lines).filter_map(|i| layout.get(i));
        Self {
            range,
            spans_hash,
            x: 0.0,
            y: 0.0,
            first_line: 0,
            lines,
            width: layout.width(),
            height: heights.map(|l| l.metrics().line_height).sum(),
            follows,
            layout,
        }
    }

    /// Whether its lines are the same in another width: it has a single one,
    /// that fits and is not placed in that width. Spaces that end it only count
    /// in its own width when it can wrap.
    fn fits(&self, text: &str, style: &TextStyle, max_advance: Option<f32>) -> bool {
        use parley::Alignment::*;
        self.lines == 1
            && self.layout.len() <= 2
            && !self.layout.is_rtl()
            && !text
                .trim_end_matches(['\r', '\n'])
                .ends_with(char::is_whitespace)
            && !matches!(line_alignment(style), Some(Center | Right))
            && max_advance.is_none_or(|room| self.layout.full_width() <= room)
    }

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
pub(crate) fn common_prefix(a: &[u8], b: &[u8]) -> usize {
    let steps = a.as_chunks::<STEP>().0.iter().zip(b.as_chunks::<STEP>().0);
    let at = steps.take_while(|(a, b)| a == b).count() * STEP;
    let rest = a[at..].iter().zip(&b[at..]);
    at + rest.take_while(|(a, b)| a == b).count()
}

/// How many bytes two texts have in common, up to their end.
pub(crate) fn common_suffix(a: &[u8], b: &[u8]) -> usize {
    let (a_steps, b_steps) = (a.as_rchunks::<STEP>().1, b.as_rchunks::<STEP>().1);
    let steps = a_steps.iter().rev().zip(b_steps.iter().rev());
    let at = steps.take_while(|(a, b)| a == b).count() * STEP;
    let (a, b) = (&a[..a.len() - at], &b[..b.len() - at]);
    let rest = a.iter().rev().zip(b.iter().rev());
    at + rest.take_while(|(a, b)| a == b).count()
}

/// A text laid out before, shaped in the same way.
pub(super) struct Old<'a> {
    pub text: &'a str,
    pub spans: &'a [TextSpan<()>],
    pub layout: &'a Paragraphs,
    /// Whether its lines are as wide as those asked for.
    pub same_room: bool,
}

/// Where the paragraphs of a text are in an old one.
struct Known<'a> {
    old: &'a Old<'a>,
    /// The paragraph reached: they are asked for in order.
    at: usize,
    prefix: usize,
    /// Where the end that both texts share starts in the new one, and how
    /// many bytes further it is in the old.
    suffix: usize,
    shift: isize,
}

impl<'a> Known<'a> {
    fn new(old: &'a Old<'a>, text: &str) -> Self {
        let (a, b) = (old.text.as_bytes(), text.as_bytes());
        let is_same = super::same(old.text, text);
        let prefix = if is_same {
            a.len()
        } else {
            common_prefix(a, b)
        };
        Self {
            old,
            at: 0,
            prefix,
            suffix: if is_same {
                0
            } else {
                b.len() - common_suffix(a, b)
            },
            shift: a.len() as isize - b.len() as isize,
        }
    }

    /// How many paragraphs both texts start with, and from which one of the old
    /// they are the same up to the end.
    fn ends(&self, text: &str, spans: &[TextSpan<()>]) -> (usize, usize) {
        let all = &self.old.layout.all;
        let changed = self.changed_spans(spans);
        let prefix = self.prefix.min(changed.start);
        let suffix = self.suffix.max(changed.end);
        let mut head = all.partition_point(|p| p.follows && p.range.end <= prefix);
        // The last one is not like those before it.
        if head > 0 && all[head - 1].range.end == text.len() {
            head -= 1;
        }
        let head_end = head.checked_sub(1).map_or(0, |i| all[i].range.end);
        // Where one starts in the new text.
        let start = |p: &Paragraph| p.range.start.checked_add_signed(-self.shift);
        let mut tail = all.partition_point(|p| start(p).is_none_or(|at| at < suffix));
        while let Some(at) = all.get(tail).and_then(start)
            && (at < head_end || (at > 0 && text.as_bytes()[at - 1] != b'\n'))
        {
            tail += 1;
        }
        (head, tail)
    }

    /// The bytes of the new text around every span that is not in both.
    fn changed_spans(&self, new: &[TextSpan<()>]) -> Range<usize> {
        let old = self.old.spans;
        let same = |old: &TextSpan<()>, new: &TextSpan<()>, by: isize| {
            new.range.start.checked_add_signed(by) == Some(old.range.start)
                && new.range.end.checked_add_signed(by) == Some(old.range.end)
                && old.style == new.style
        };
        let head = old
            .iter()
            .zip(new)
            .take_while(|(old, new)| new.range.end <= self.prefix && same(old, new, 0))
            .count();
        let (old, new) = (&old[head..], &new[head..]);
        let tail = old
            .iter()
            .rev()
            .zip(new.iter().rev())
            .take_while(|(old, new)| new.range.start >= self.suffix && same(old, new, self.shift))
            .count();
        let (old, new) = (&old[..old.len() - tail], &new[..new.len() - tail]);
        let starts = old.iter().chain(new).map(|span| span.range.start);
        let ends = old.iter().map(|span| {
            let end = span.range.end.checked_add_signed(-self.shift);
            end.unwrap_or(0)
        });
        let ends = ends.chain(new.iter().map(|span| span.range.end));
        starts.min().unwrap_or(usize::MAX)..ends.max().unwrap_or(0)
    }

    fn find(&mut self, range: &Range<usize>, spans_hash: u64) -> Option<&'a Paragraph> {
        let shift = if range.end <= self.prefix {
            0
        } else if range.start >= self.suffix {
            self.shift
        } else {
            return None;
        };
        let start = range.start.checked_add_signed(shift)?;
        let end = range.end.checked_add_signed(shift)?;
        let all = &self.old.layout.all;
        while all.get(self.at)?.range.start < start {
            self.at += 1;
        }
        let old = &all[self.at];
        (old.range == (start..end) && old.spans_hash == spans_hash).then_some(old)
    }
}

/// The part of the spans in each paragraph, from its first byte.
fn spans_by_paragraph<'a>(
    ranges: &[Range<usize>],
    spans: impl Iterator<Item = &'a TextSpan<()>>,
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
    /// are in one of `old` too are not shaped again, nor are those that repeat.
    pub(super) fn lay_out(
        &mut self,
        text: &str,
        style: &TextStyle,
        max_advance: Option<f32>,
        spans: &[TextSpan<()>],
        old: &[Old<'_>],
    ) -> Paragraphs {
        let mut known: Vec<_> = old.iter().map(|old| Known::new(old, text)).collect();
        // Most of an edited text is taken as it is: only what is between both
        // ends is looked at.
        let kept = known.iter().find(|known| known.old.same_room);
        let (head, tail, shift) = kept.map_or((&[][..], &[][..], 0), |known| {
            let (head, tail) = known.ends(text, spans);
            let all = &known.old.layout.all;
            (&all[..head], &all[tail..], -known.shift)
        });
        let first = head.last().map_or(0, |p| p.range.end);
        let end = tail
            .first()
            .and_then(|p| p.range.start.checked_add_signed(shift))
            .unwrap_or(text.len());

        let mut ranges = Vec::new();
        let mut start = first;
        for paragraph in text[first..end].split_inclusive('\n') {
            ranges.push(start..start + paragraph.len());
            start += paragraph.len();
        }
        if text.is_empty() {
            ranges.push(0..0);
        }

        let count = ranges.len();
        let inside = |span: &&TextSpan<()>| span.range.start < end && span.range.end > first;
        let parts = spans_by_paragraph(&ranges, spans.iter().filter(inside));
        let mut parts = parts.into_iter().peekable();
        let mut all = Vec::with_capacity(count);
        // Those to lay out, and which ones each is for.
        let mut jobs = Vec::new();
        let mut wanted = Vec::new();
        let mut repeated = hashbrown::HashMap::new();
        for (i, range) in ranges.into_iter().enumerate() {
            let mut own_spans = Vec::new();
            while let Some((_, span)) = parts.next_if(|(of, _)| *of == i) {
                own_spans.push(span);
            }
            let spans_hash = hash_spans(&own_spans);
            let follows = i + 1 < count || !tail.is_empty();
            let mut shaped = None;
            let found = known.iter_mut().find_map(|known| {
                let found = known.find(&range, spans_hash)?;
                if known.old.same_room || found.fits(&text[range.clone()], style, max_advance) {
                    return Some(found);
                }
                shaped = Some(found.layout.clone());
                None
            });
            all.push(match found {
                Some(found) if found.follows == follows => Some(Paragraph {
                    range,
                    ..found.clone()
                }),
                Some(found) => Some(Paragraph::new(
                    found.layout.clone(),
                    range,
                    spans_hash,
                    follows,
                )),
                None => {
                    let text = &text[range.clone()];
                    let job = *repeated.entry((text, spans_hash)).or_insert(jobs.len());
                    if job == jobs.len() {
                        jobs.push(Job {
                            text,
                            spans: own_spans,
                            shaped,
                        });
                    }
                    wanted.push((job, range, spans_hash, follows));
                    None
                }
            });
        }

        let layouts = self.run(&jobs, style, max_advance);
        let mut wanted = wanted.into_iter();
        let middle = all.into_iter().map(|found| {
            found.unwrap_or_else(|| {
                let (job, range, spans_hash, follows) = wanted.next().expect("one for each");
                Paragraph::new(layouts[job].clone(), range, spans_hash, follows)
            })
        });
        let moved = |p: &Paragraph| {
            let by = |at: usize| at.wrapping_add_signed(shift);
            Paragraph {
                range: by(p.range.start)..by(p.range.end),
                ..p.clone()
            }
        };
        let mut all = Vec::with_capacity(head.len() + count + tail.len());
        all.extend_from_slice(head);
        all.extend(middle);
        all.extend(tail.iter().map(moved));

        let (mut width, mut y, mut first_line) = (0.0f32, 0.0f64, 0);
        for p in &mut all {
            p.x = 0.0;
            // Whole pixels, as parley places lines.
            p.y = y.round() as f32;
            p.first_line = first_line;
            width = width.max(p.width);
            y += p.height as f64;
            first_line += p.lines;
        }

        // Lines that wrap are placed in the whole width already, others in
        // the widest of their own paragraph.
        if max_advance.is_none() && all.len() > 1 {
            for p in &mut all {
                let room = width - p.width;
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
