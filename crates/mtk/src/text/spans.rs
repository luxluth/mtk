//! The spans of a text, shared by what shows them.

use super::{SpanStyle, TextSpan};
use parley::style::FontStyle;
use std::hash::{Hash, Hasher};
use std::ops::Deref;
use std::sync::Arc;

/// The styled parts of a text. Cheap to clone and to compare: a long list is
/// read once, when it is made.
///
/// Made from a `Vec`: `vec![TextSpan::new(0..5).bold()].into()`.
#[derive(Clone, Default)]
pub struct Spans(Option<Arc<Known>>);

struct Known {
    all: Vec<TextSpan<()>>,
    hash: u64,
    facts: Facts,
}

/// What drawing a text asks about all of its spans.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Facts {
    pub largest_font: f32,
    pub underline: bool,
    pub strikethrough: bool,
}

impl Facts {
    fn of(spans: &[TextSpan<()>]) -> Self {
        spans.iter().fold(Self::default(), |facts, span| Self {
            largest_font: facts.largest_font.max(span.style.font_size.unwrap_or(0.0)),
            underline: facts.underline || span.style.underline,
            strikethrough: facts.strikethrough || span.style.strikethrough,
        })
    }
}

impl From<Vec<TextSpan<()>>> for Spans {
    fn from(all: Vec<TextSpan<()>>) -> Self {
        if all.is_empty() {
            return Self(None);
        }
        Self(Some(Arc::new(Known {
            hash: hash_spans(&all),
            facts: Facts::of(&all),
            all,
        })))
    }
}

impl Deref for Spans {
    type Target = [TextSpan<()>];

    fn deref(&self) -> &Self::Target {
        self.0.as_ref().map_or(&[], |known| &known.all)
    }
}

impl PartialEq for Spans {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b) || (a.hash == b.hash && a.all == b.all),
            _ => false,
        }
    }
}

impl std::fmt::Debug for Spans {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

/// Spans to lay a text out with: shared ones, or any list.
#[derive(Clone, Copy)]
pub enum SpansRef<'a> {
    Shared(&'a Spans),
    List(&'a [TextSpan<()>]),
}

impl SpansRef<'_> {
    pub(crate) fn hash(self) -> u64 {
        match self {
            Self::Shared(spans) => spans.0.as_ref().map_or(0, |known| known.hash),
            Self::List(spans) => hash_spans(spans),
        }
    }

    pub(crate) fn facts(self) -> Facts {
        match self {
            Self::Shared(spans) => spans.0.as_ref().map_or_else(Facts::default, |k| k.facts),
            Self::List(spans) => Facts::of(spans),
        }
    }

    pub(crate) fn to_shared(self) -> Spans {
        match self {
            Self::Shared(spans) => spans.clone(),
            Self::List(spans) => spans.to_vec().into(),
        }
    }
}

impl Deref for SpansRef<'_> {
    type Target = [TextSpan<()>];

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Shared(spans) => spans,
            Self::List(spans) => spans,
        }
    }
}

impl<'a> From<&'a Spans> for SpansRef<'a> {
    fn from(spans: &'a Spans) -> Self {
        Self::Shared(spans)
    }
}

impl<'a> From<&'a [TextSpan<()>]> for SpansRef<'a> {
    fn from(spans: &'a [TextSpan<()>]) -> Self {
        Self::List(spans)
    }
}

impl<'a, const N: usize> From<&'a [TextSpan<()>; N]> for SpansRef<'a> {
    fn from(spans: &'a [TextSpan<()>; N]) -> Self {
        Self::List(spans)
    }
}

impl<'a> From<&'a Vec<TextSpan<()>>> for SpansRef<'a> {
    fn from(spans: &'a Vec<TextSpan<()>>) -> Self {
        Self::List(spans)
    }
}

fn hash_style(style: &SpanStyle, hasher: &mut impl Hasher) {
    style.color.map(|c| c.as_u32()).hash(hasher);
    style.font_weight.map(|w| w.value().to_bits()).hash(hasher);
    let slant = style.font_style.map(|slant| match slant {
        FontStyle::Normal => (0u8, None),
        FontStyle::Italic => (1, None),
        FontStyle::Oblique(angle) => (2, angle.map(f32::to_bits)),
    });
    slant.hash(hasher);
    style.font_size.map(f32::to_bits).hash(hasher);
    (style.underline, style.strikethrough).hash(hasher);
}

/// What tells the looks of two lists apart. 0 for no span.
pub(crate) fn hash_spans(spans: &[TextSpan<()>]) -> u64 {
    if spans.is_empty() {
        return 0;
    }
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for span in spans {
        span.range.hash(&mut hasher);
        hash_style(&span.style, &mut hasher);
    }
    hasher.finish()
}
