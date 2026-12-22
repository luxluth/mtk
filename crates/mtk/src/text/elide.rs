//! Shortening lines that are too wide with an ellipsis (see [`Ellipsis`]).
//!
//! What is laid out is then not the node's text but a shorter one. [`Elision`]
//! translates between the two, so that everything else (spans, clicks,
//! selections, screen readers) keeps speaking of the full text.

use super::{TextContext, TextLayoutCacheEntry, TextSpan};
use crate::colors::Color;
use crate::style::{Ellipsis, TextStyle};
use std::ops::Range;

const MARK: &str = "…";

/// How much wider than its room a line can be without being shortened, so
/// that rounding never costs a text that fits its last letter.
pub(super) const TOLERANCE: f32 = 0.5;

/// A part of the text left out, and the mark drawn in its place.
#[derive(Clone, Debug, PartialEq)]
struct Cut {
    /// The bytes left out of the full text.
    hidden: Range<usize>,
    /// The bytes of the mark in the shortened text; empty when even the mark
    /// did not fit.
    mark: Range<usize>,
    /// The byte of the full text the mark stands for: it takes the style of
    /// that character, and clicking it is clicking that character.
    anchor: usize,
    /// The byte of the full text at the end of the mark: where the text goes
    /// on, or the anchor when the line ends there.
    after: usize,
}

/// Which parts of a text were left out to make it fit, in order.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Elision {
    cuts: Vec<Cut>,
}

impl Elision {
    /// Leaves each of `hidden` out of `text`, for a mark placed `at`. Returns
    /// the shortened text too.
    fn new(text: &str, hidden: Vec<Hidden>, at: Ellipsis, mark: &str) -> (String, Self) {
        let mut shown = String::with_capacity(text.len());
        let mut from = 0;
        let cuts = hidden
            .into_iter()
            .map(
                |Hidden {
                     bytes: hidden,
                     next,
                 }| {
                    shown.push_str(&text[from..hidden.start]);
                    from = hidden.end;
                    let start = shown.len();
                    shown.push_str(mark);
                    Cut {
                        mark: start..shown.len(),
                        anchor: if at == Ellipsis::Start {
                            next
                        } else {
                            hidden.start
                        },
                        after: if at == Ellipsis::End {
                            hidden.start
                        } else {
                            hidden.end
                        },
                        hidden,
                    }
                },
            )
            .collect();
        shown.push_str(&text[from..]);
        (shown, Self { cuts })
    }

    /// The range of the shortened text that shows `range` of the full text.
    /// What is hidden is shown by its mark.
    pub(super) fn shown(&self, range: Range<usize>) -> Range<usize> {
        self.shown_start(range.start)..self.shown_end(range.end)
    }

    fn shown_start(&self, byte: usize) -> usize {
        match self.cuts.iter().rfind(|c| c.hidden.start <= byte) {
            Some(c) if byte < c.hidden.end => c.mark.start,
            Some(c) => c.mark.end + (byte - c.hidden.end),
            None => byte,
        }
    }

    fn shown_end(&self, byte: usize) -> usize {
        match self.cuts.iter().rfind(|c| c.hidden.start < byte) {
            Some(c) if byte <= c.hidden.end => c.mark.end,
            Some(c) => c.mark.end + (byte - c.hidden.end),
            None => byte,
        }
    }

    /// The byte of the full text shown at `byte` of the shortened one.
    pub(super) fn full(&self, byte: usize) -> usize {
        match self.cuts.iter().rfind(|c| c.mark.start <= byte) {
            Some(c) if byte < c.mark.end => c.anchor,
            Some(c) if byte == c.mark.end => c.after,
            Some(c) => c.hidden.end + (byte - c.mark.end),
            None => byte,
        }
    }

    /// `spans` over the shortened text. A mark belongs to the spans of its
    /// anchor only, not to all those that end or begin where it hides them.
    fn spans(&self, spans: &[TextSpan<()>]) -> Vec<TextSpan<()>> {
        spans
            .iter()
            .filter_map(|span| {
                let mut range = self.shown(span.range.clone());
                for c in &self.cuts {
                    if span.range.contains(&c.anchor) {
                        range.start = range.start.min(c.mark.start);
                    } else if range.start == c.mark.start {
                        range.start = c.mark.end;
                    } else if range.end == c.mark.end {
                        range.end = c.mark.start;
                    }
                }
                (range.start < range.end).then(|| TextSpan {
                    range,
                    ..span.clone()
                })
            })
            .collect()
    }
}

/// A character as the reader sees it: its bytes, its width, and whether it is
/// a space.
struct Letter {
    range: Range<usize>,
    advance: f32,
    space: bool,
}

/// The letters of each line of `layout` that is wider than `width`.
fn wide_lines(layout: &parley::Layout<Color>, text: &str, width: f32) -> Vec<Vec<Letter>> {
    layout
        .lines()
        .filter(|line| {
            let metrics = line.metrics();
            metrics.advance - metrics.hanging_advance > width + TOLERANCE
        })
        .map(|line| {
            let mut letters: Vec<Letter> = line
                .runs()
                .flat_map(|run| run.clusters())
                .filter(|cluster| !cluster.is_hard_line_break())
                .map(|cluster| {
                    let range = cluster.text_range();
                    Letter {
                        space: text[range.clone()].chars().all(char::is_whitespace),
                        range,
                        advance: cluster.advance(),
                    }
                })
                .collect();
            // Runs come in visual order; text is cut in reading order.
            letters.sort_by_key(|l| l.range.start);
            letters
        })
        .collect()
}

/// What is left out of a line.
#[derive(Debug, PartialEq)]
struct Hidden {
    bytes: Range<usize>,
    /// The first byte of the letter that follows, or of the last one hidden
    /// when none does.
    next: usize,
}

/// What to leave out of a line for the rest to be at most `room` wide.
fn cut(letters: &[Letter], at: Ellipsis, room: f32) -> Hidden {
    // How many letters stay on each side.
    let (mut head, mut tail) = (0, 0);
    let (mut head_w, mut tail_w) = (0.0, 0.0);
    while head + tail < letters.len() {
        let from_head = match at {
            Ellipsis::Start => false,
            Ellipsis::Middle => head_w <= tail_w,
            Ellipsis::End => true,
        };
        let next = if from_head {
            &letters[head]
        } else {
            &letters[letters.len() - 1 - tail]
        };
        if head_w + tail_w + next.advance > room {
            break;
        }
        if from_head {
            head += 1;
            head_w += next.advance;
        } else {
            tail += 1;
            tail_w += next.advance;
        }
    }
    // No space next to the mark: "When the…", not "When the …".
    while head > 0 && letters[head - 1].space {
        head -= 1;
    }
    while tail > 0 && letters[letters.len() - tail].space {
        tail -= 1;
    }

    let last = letters.len() - 1;
    let first_hidden = head.min(last);
    let last_hidden = (last - tail.min(last)).max(first_hidden);
    Hidden {
        bytes: letters[first_hidden].range.start..letters[last_hidden].range.end,
        next: letters[(last_hidden + 1).min(last)].range.start,
    }
}

impl TextContext {
    /// Lays `text` out with each line that is wider than `width` shortened at
    /// `at`. `natural` is its layout at full length.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn elide(
        &mut self,
        natural: &parley::Layout<Color>,
        text: &str,
        style: &TextStyle,
        at: Ellipsis,
        width: f32,
        selection: Option<(usize, usize)>,
        preedit_range: Option<(usize, usize)>,
        spans: &[TextSpan<()>],
    ) -> TextLayoutCacheEntry {
        let mark_w = self.shape(MARK, style, None, None, None, &[]).width();
        let lines = wide_lines(natural, text, width);

        // Letters do not always keep their width once cut from their
        // neighbours, and a span can make the mark larger: when the result is
        // still too wide, cut again with that much less room. When even the
        // mark alone does not fit, nothing is shown.
        let mut room = width - mark_w;
        let mut mark = if room < -TOLERANCE { "" } else { MARK };
        loop {
            let hidden = lines.iter().map(|line| cut(line, at, room)).collect();
            let (shown, elision) = Elision::new(text, hidden, at, mark);
            let range = |r: Option<(usize, usize)>| {
                r.map(|(start, end)| elision.shown(start..end))
                    .map(|r| (r.start, r.end))
            };
            let layout = self.shape(
                &shown,
                style,
                None,
                range(selection),
                range(preedit_range),
                &elision.spans(spans),
            );
            let excess = layout.width() - width;
            if excess <= TOLERANCE || mark.is_empty() {
                return TextLayoutCacheEntry {
                    actual_text_width: layout.width(),
                    actual_text_height: layout.height(),
                    layout,
                    elision: Some(elision),
                };
            }
            if room <= 0.0 {
                mark = "";
            }
            room -= excess;
        }
    }
}

#[cfg(test)]
mod tests;
