//! Shaping paragraphs, on several threads when there are many.

use super::{Color, TextContext, TextSpan, TextStyle, line_alignment};
use crate::style::UnitContext;
use parley::style::{LineHeight, StyleProperty};
use parley::{FontContext, Layout, LayoutContext};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Bytes from which shaping is worth starting threads: about a millisecond.
const PARALLEL_BYTES: usize = 32 << 10;
const MAX_THREADS: usize = 8;
/// Bytes a thread takes at a time.
const SHARE_BYTES: usize = 8 << 10;

/// A paragraph to lay out.
pub(super) struct Job<'a> {
    pub text: &'a str,
    pub spans: Vec<TextSpan<()>>,
    /// The same one, broken at another width: only its lines are to be found.
    pub shaped: Option<Arc<Layout<Color>>>,
}

impl TextContext {
    /// Lays each paragraph out in lines at most `max_advance` wide.
    pub(super) fn run(
        &mut self,
        jobs: &[Job<'_>],
        style: &TextStyle,
        max_advance: Option<f32>,
    ) -> Vec<Arc<Layout<Color>>> {
        let units = self.units;
        let run = |job: &Job<'_>, font_cx: &mut _, layout_cx: &mut _| match &job.shaped {
            Some(shaped) => {
                let mut layout = Layout::clone(shaped);
                layout.break_all_lines(max_advance);
                Arc::new(layout)
            }
            // Parley leaves as much room again in what it makes: a copy has
            // none.
            None => Arc::new(
                shape(
                    font_cx,
                    layout_cx,
                    &units,
                    job.text,
                    style,
                    max_advance,
                    &job.spans,
                )
                .clone(),
            ),
        };

        let bytes: usize = jobs.iter().map(|job| job.text.len()).sum();
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
        let threads = threads.min(MAX_THREADS).min(bytes / SHARE_BYTES);
        if bytes < PARALLEL_BYTES || jobs.len() < 2 || threads < 2 {
            let (font_cx, layout_cx) = (&mut self.font_cx, &mut self.layout_cx);
            return jobs
                .iter()
                .map(|job| run(job, font_cx, layout_cx))
                .collect();
        }

        // For every thread to have the same fonts: glyphs are known by them.
        self.font_cx.source_cache.make_shared();
        let mut shares = Vec::new();
        let (mut start, mut size) = (0, 0);
        for (i, job) in jobs.iter().enumerate() {
            size += job.text.len();
            if size >= SHARE_BYTES || i + 1 == jobs.len() {
                shares.push(start..i + 1);
                (start, size) = (i + 1, 0);
            }
        }
        let next = AtomicUsize::new(0);
        let mut done: Vec<(usize, Vec<_>)> = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..threads)
                .map(|_| {
                    let mut font_cx = self.font_cx.clone();
                    let (next, shares, run) = (&next, &shares, &run);
                    scope.spawn(move || {
                        let mut layout_cx = LayoutContext::new();
                        let mut done = Vec::new();
                        loop {
                            let i = next.fetch_add(1, Ordering::Relaxed);
                            let Some(share) = shares.get(i) else {
                                return done;
                            };
                            let jobs = jobs[share.clone()].iter();
                            let layouts = jobs.map(|job| run(job, &mut font_cx, &mut layout_cx));
                            done.push((i, layouts.collect()));
                        }
                    })
                })
                .collect();
            let workers = workers.into_iter();
            let join = |w: std::thread::ScopedJoinHandle<'_, _>| match w.join() {
                Ok(done) => done,
                Err(panic) => std::panic::resume_unwind(panic),
            };
            workers.flat_map(join).collect()
        });
        done.sort_by_key(|(i, _)| *i);
        done.into_iter().flat_map(|(_, layouts)| layouts).collect()
    }
}

/// Shapes one paragraph and breaks it into lines at most `max_advance` wide.
pub(super) fn shape(
    font_cx: &mut FontContext,
    layout_cx: &mut LayoutContext<Color>,
    units: &UnitContext,
    text: &str,
    text_style: &TextStyle,
    max_advance: Option<f32>,
    spans: &[TextSpan<()>],
) -> parley::Layout<Color> {
    let display_scale = 1.0;
    let quantize = true;

    let mut builder = layout_cx.ranged_builder(font_cx, text, display_scale, quantize);

    builder.push_default(StyleProperty::Brush(text_style.color));
    builder.push_default(StyleProperty::FontSize(text_style.font_px(units)));
    builder.push_default(StyleProperty::LineHeight(LineHeight::FontSizeRelative(
        text_style.line_height.resolve(),
    )));
    builder.push_default(StyleProperty::FontWeight(text_style.font_weight));
    builder.push_default(StyleProperty::FontStyle(text_style.font_style));
    builder.push_default(parley::style::FontFamily::from(
        text_style.font_family.as_ref(),
    ));
    if text_style.wrap {
        builder.push_default(StyleProperty::OverflowWrap(text_style.overflow_wrap));
    }

    if text_style.strikethrough {
        builder.push_default(StyleProperty::Strikethrough(true));
    }

    if text_style.underline {
        builder.push_default(StyleProperty::Underline(true));
    }

    for span in spans {
        let start = span.range.start.min(text.len());
        let end = span.range.end.min(text.len());
        if start >= end {
            continue;
        }

        if let Some(color) = span.style.color {
            builder.push(StyleProperty::Brush(color), start..end);
        }
        if let Some(weight) = span.style.font_weight {
            builder.push(StyleProperty::FontWeight(weight), start..end);
        }
        if let Some(style) = span.style.font_style {
            builder.push(StyleProperty::FontStyle(style), start..end);
        }
        if let Some(size) = span.style.font_size {
            builder.push(StyleProperty::FontSize(size), start..end);
        }
        if span.style.underline {
            builder.push(StyleProperty::Underline(true), start..end);
        }
        if span.style.strikethrough {
            builder.push(StyleProperty::Strikethrough(true), start..end);
        }
    }

    let mut layout = builder.build(text);

    if let Some(alignment) = line_alignment(text_style) {
        layout.set_alignment(alignment, Default::default());
    }
    layout.break_all_lines(max_advance);
    layout
}
