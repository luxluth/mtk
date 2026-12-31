mod elide;

use crate::Node;
use crate::colors::Color;
use crate::style::{Ellipsis, TextStyle};
use parley::fontique::Blob;
use parley::style::{FontStyle, LineHeight, StyleProperty};
use parley::{BreakReason, Cluster, ClusterSide, Cursor, FontContext, LayoutContext};
use std::ops::Range;
use std::sync::Arc;
use std::sync::Mutex;
use swash::scale::ScaleContext;

/// Visual styling applied to a specific sub-range of text in a rich text layout.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SpanStyle {
    pub color: Option<Color>,
    pub font_weight: Option<parley::style::FontWeight>,
    pub font_style: Option<FontStyle>,
    pub font_size: Option<f32>,
    pub underline: bool,
    pub strikethrough: bool,
}

impl SpanStyle {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn color(mut self, color: Color) -> Self {
        self.color = Some(color);
        self
    }

    pub fn bold(mut self) -> Self {
        self.font_weight = Some(parley::style::FontWeight::BOLD);
        self
    }

    pub fn weight(mut self, weight: parley::style::FontWeight) -> Self {
        self.font_weight = Some(weight);
        self
    }

    pub fn italic(mut self) -> Self {
        self.font_style = Some(FontStyle::Italic);
        self
    }

    pub fn font_style(mut self, style: FontStyle) -> Self {
        self.font_style = Some(style);
        self
    }

    pub fn font_size(mut self, size: f32) -> Self {
        self.font_size = Some(size);
        self
    }

    pub fn underline(mut self, underline: bool) -> Self {
        self.underline = underline;
        self
    }

    pub fn strikethrough(mut self, strikethrough: bool) -> Self {
        self.strikethrough = strikethrough;
        self
    }

    /// Overlays another `SpanStyle` onto `self`, preferring non-None and true values from `other`.
    pub fn merge(&self, other: &SpanStyle) -> SpanStyle {
        SpanStyle {
            color: other.color.or(self.color),
            font_weight: other.font_weight.or(self.font_weight),
            font_style: other.font_style.or(self.font_style),
            font_size: other.font_size.or(self.font_size),
            underline: other.underline || self.underline,
            strikethrough: other.strikethrough || self.strikethrough,
        }
    }

    /// Returns `true` if applying this style could alter character advances, line breaks, or text bounds.
    pub fn affects_geometry(&self) -> bool {
        self.font_weight.is_some() || self.font_style.is_some() || self.font_size.is_some()
    }
}

/// A styled range of text with an optional identifier tag for interactivity.
#[derive(Clone, Debug, PartialEq)]
pub struct TextSpan<Id = ()> {
    pub range: Range<usize>,
    pub style: SpanStyle,
    pub hover_style: Option<SpanStyle>,
    pub id: Option<Id>,
}

impl<Id> TextSpan<Id> {
    pub fn new(range: Range<usize>) -> Self {
        Self {
            range,
            style: SpanStyle::default(),
            hover_style: None,
            id: None,
        }
    }

    pub fn id(mut self, id: Id) -> Self {
        self.id = Some(id);
        self
    }

    pub fn color(mut self, color: Color) -> Self {
        self.style.color = Some(color);
        self
    }

    pub fn bold(mut self) -> Self {
        self.style.font_weight = Some(parley::style::FontWeight::BOLD);
        self
    }

    pub fn weight(mut self, weight: parley::style::FontWeight) -> Self {
        self.style.font_weight = Some(weight);
        self
    }

    pub fn italic(mut self) -> Self {
        self.style.font_style = Some(FontStyle::Italic);
        self
    }

    pub fn font_style(mut self, style: FontStyle) -> Self {
        self.style.font_style = Some(style);
        self
    }

    pub fn font_size(mut self, size: f32) -> Self {
        self.style.font_size = Some(size);
        self
    }

    pub fn underline(mut self) -> Self {
        self.style.underline = true;
        self
    }

    pub fn strikethrough(mut self) -> Self {
        self.style.strikethrough = true;
        self
    }

    pub fn style(mut self, style: SpanStyle) -> Self {
        self.style = style;
        self
    }

    /// Configures a full hover style to apply when the mouse cursor hovers over this span.
    pub fn hover_style(mut self, style: SpanStyle) -> Self {
        self.hover_style = Some(style);
        self
    }

    /// Convenience builder to override text color on hover.
    pub fn hover_color(mut self, color: Color) -> Self {
        let mut h = self.hover_style.unwrap_or_default();
        h.color = Some(color);
        self.hover_style = Some(h);
        self
    }

    /// Convenience builder to add an underline on hover.
    pub fn hover_underline(mut self) -> Self {
        let mut h = self.hover_style.unwrap_or_default();
        h.underline = true;
        self.hover_style = Some(h);
        self
    }

    /// Convenience builder to make text bold on hover.
    pub fn hover_bold(mut self) -> Self {
        let mut h = self.hover_style.unwrap_or_default();
        h.font_weight = Some(parley::style::FontWeight::BOLD);
        self.hover_style = Some(h);
        self
    }

    /// Convenience builder to set a specific font weight on hover.
    pub fn hover_weight(mut self, weight: parley::style::FontWeight) -> Self {
        let mut h = self.hover_style.unwrap_or_default();
        h.font_weight = Some(weight);
        self.hover_style = Some(h);
        self
    }

    /// Convenience builder to make text italic on hover.
    pub fn hover_italic(mut self) -> Self {
        let mut h = self.hover_style.unwrap_or_default();
        h.font_style = Some(FontStyle::Italic);
        self.hover_style = Some(h);
        self
    }

    /// Convenience builder to set font style on hover.
    pub fn hover_font_style(mut self, style: FontStyle) -> Self {
        let mut h = self.hover_style.unwrap_or_default();
        h.font_style = Some(style);
        self.hover_style = Some(h);
        self
    }

    /// Convenience builder to set font size on hover.
    pub fn hover_font_size(mut self, size: f32) -> Self {
        let mut h = self.hover_style.unwrap_or_default();
        h.font_size = Some(size);
        self.hover_style = Some(h);
        self
    }

    /// Convenience builder to add strikethrough on hover.
    pub fn hover_strikethrough(mut self) -> Self {
        let mut h = self.hover_style.unwrap_or_default();
        h.strikethrough = true;
        self.hover_style = Some(h);
        self
    }

    /// Converts this span to an untyped span for layout and rendering.
    pub fn to_untyped(&self) -> TextSpan<()> {
        TextSpan {
            range: self.range.clone(),
            style: self.style.clone(),
            hover_style: self.hover_style.clone(),
            id: None,
        }
    }
}

pub(crate) fn hash_spans(spans: &[TextSpan<()>]) -> u64 {
    if spans.is_empty() {
        return 0;
    }
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for span in spans {
        span.range.start.hash(&mut hasher);
        span.range.end.hash(&mut hasher);
        if let Some(c) = span.style.color {
            c.as_u32().hash(&mut hasher);
        }
        if let Some(w) = span.style.font_weight {
            w.value().to_bits().hash(&mut hasher);
        }
        if let Some(s) = span.style.font_style {
            match s {
                FontStyle::Normal => 0u8.hash(&mut hasher),
                FontStyle::Italic => 1u8.hash(&mut hasher),
                FontStyle::Oblique(_) => 2u8.hash(&mut hasher),
            }
        }
        if let Some(sz) = span.style.font_size {
            sz.to_bits().hash(&mut hasher);
        }
        span.style.underline.hash(&mut hasher);
        span.style.strikethrough.hash(&mut hasher);
    }
    hasher.finish()
}

use hashbrown::Equivalent;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TextLayoutCacheKey {
    pub text: String,
    pub font_size_bits: u32,
    pub line_height_bits: u32,
    pub font_family: String,
    pub font_weight_bits: u32,
    pub font_style: u8,
    pub color_u32: u32,
    pub wrap: bool,
    pub ellipsis: Option<Ellipsis>,
    pub strikethrough: bool,
    pub underline: bool,
    pub inner_w_bits: u32,
    /// How lines are placed among themselves: 0 when from the start.
    pub alignment: u8,
    pub spans_hash: u64,
}

#[derive(Copy, Clone, Debug)]
pub struct TextLayoutLookupKey<'a> {
    pub text: &'a str,
    pub font_size_bits: u32,
    pub line_height_bits: u32,
    pub font_family: &'a str,
    pub font_weight_bits: u32,
    pub font_style: u8,
    pub color_u32: u32,
    pub wrap: bool,
    pub ellipsis: Option<Ellipsis>,
    pub strikethrough: bool,
    pub underline: bool,
    pub inner_w_bits: u32,
    /// How lines are placed among themselves: 0 when from the start.
    pub alignment: u8,
    pub spans_hash: u64,
}

impl<'a> std::hash::Hash for TextLayoutLookupKey<'a> {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.text.hash(state);
        self.font_size_bits.hash(state);
        self.line_height_bits.hash(state);
        self.font_family.hash(state);
        self.font_weight_bits.hash(state);
        self.font_style.hash(state);
        self.color_u32.hash(state);
        self.wrap.hash(state);
        self.ellipsis.hash(state);
        self.strikethrough.hash(state);
        self.underline.hash(state);
        self.inner_w_bits.hash(state);
        self.alignment.hash(state);
        self.spans_hash.hash(state);
    }
}

impl<'a> Equivalent<TextLayoutCacheKey> for TextLayoutLookupKey<'a> {
    fn equivalent(&self, key: &TextLayoutCacheKey) -> bool {
        self.font_size_bits == key.font_size_bits
            && self.line_height_bits == key.line_height_bits
            && self.font_family == key.font_family
            && self.font_weight_bits == key.font_weight_bits
            && self.font_style == key.font_style
            && self.color_u32 == key.color_u32
            && self.wrap == key.wrap
            && self.ellipsis == key.ellipsis
            && self.strikethrough == key.strikethrough
            && self.underline == key.underline
            && self.inner_w_bits == key.inner_w_bits
            && self.alignment == key.alignment
            && self.spans_hash == key.spans_hash
            && self.text == key.text
    }
}

impl<'a> TextLayoutLookupKey<'a> {
    pub fn to_cache_key(&self) -> TextLayoutCacheKey {
        TextLayoutCacheKey {
            text: self.text.to_string(),
            font_size_bits: self.font_size_bits,
            line_height_bits: self.line_height_bits,
            font_family: self.font_family.to_string(),
            font_weight_bits: self.font_weight_bits,
            font_style: self.font_style,
            color_u32: self.color_u32,
            wrap: self.wrap,
            ellipsis: self.ellipsis,
            strikethrough: self.strikethrough,
            underline: self.underline,
            inner_w_bits: self.inner_w_bits,
            alignment: self.alignment,
            spans_hash: self.spans_hash,
        }
    }
}

pub struct TextLayoutCacheEntry {
    pub layout: parley::Layout<Color>,
    pub actual_text_width: f32,
    pub actual_text_height: f32,
    /// What was left out to make the text fit, when something was.
    elision: Option<elide::Elision>,
}

impl TextLayoutCacheEntry {
    /// Where `layout` shows `range` of the text. They differ once the text is
    /// shortened with an [`Ellipsis`]: its mark shows all that it hides.
    pub fn shown_range(&self, range: Range<usize>) -> Range<usize> {
        match &self.elision {
            Some(elision) => elision.shown(range),
            None => range,
        }
    }

    /// The byte of the text that `layout` shows at `byte`: the reverse of
    /// [`shown_range`](Self::shown_range).
    pub fn full_index(&self, byte: usize) -> usize {
        match &self.elision {
            Some(elision) => elision.full(byte),
            None => byte,
        }
    }

    /// Whether the text was too wide, and is shortened.
    pub fn is_elided(&self) -> bool {
        self.elision.is_some()
    }
}

/// Bytes from which a text belongs to its node instead of being shared: it is
/// seldom shown twice, and its layout takes some 50 times as many.
const OWNED_LEN: usize = 1024;
/// Layouts a node keeps of its long text, one for each width it was asked for.
const OWNED_LAYOUTS: usize = 2;
/// Bytes of text that fill a generation of the shared layouts.
const GENERATION_BYTES: usize = 1 << 20;

/// Holds the shared text rendering state.
pub struct TextContext {
    pub font_cx: FontContext,
    pub layout_cx: LayoutContext<Color>,
    pub scale_cx: ScaleContext,
    /// Current active generation of cached layouts.
    pub current_cache: hashbrown::HashMap<TextLayoutCacheKey, Arc<TextLayoutCacheEntry>>,
    /// Previous generation of cached layouts. Items queried here are promoted to `current_cache`.
    pub previous_cache: hashbrown::HashMap<TextLayoutCacheKey, Arc<TextLayoutCacheEntry>>,
    /// Maximum capacity per generation before aging out `previous_cache`.
    pub generation_capacity: usize,
    /// Bytes of text in `current_cache`: a generation is full of them too.
    current_bytes: usize,
    /// The layouts of each node with a long text, the last used at the end.
    /// They are of one text: a new one drops those of the old.
    owned: hashbrown::HashMap<Node, Vec<(TextLayoutCacheKey, Arc<TextLayoutCacheEntry>)>>,
    /// What font sizes in `rem`, viewport units or calcs refer to: the units
    /// of the last layout (`Context` keeps it up to date).
    pub units: crate::style::UnitContext,
}

impl TextContext {
    pub fn new() -> Self {
        Self {
            font_cx: FontContext::new(),
            layout_cx: LayoutContext::new(),
            scale_cx: ScaleContext::new(),
            current_cache: hashbrown::HashMap::new(),
            previous_cache: hashbrown::HashMap::new(),
            generation_capacity: 4096,
            current_bytes: 0,
            owned: hashbrown::HashMap::new(),
            units: crate::style::UnitContext::default(),
        }
    }

    /// Registers raw font bytes (.ttf or .otf) into the Parley font collection.
    ///
    /// The data is kept as it is given, never copied: `include_bytes!(...)`
    /// stays in the binary, and a `Vec<u8>` or an `Arc<[u8]>` is held.
    pub fn register_fonts(&mut self, font_data: impl AsRef<[u8]> + Send + Sync + 'static) {
        self.font_cx
            .collection
            .register_fonts(Blob::new(Arc::new(font_data)), None);
        self.clear_cache();
    }

    /// Clears both generations of the layout cache, and the nodes' layouts.
    pub fn clear_cache(&mut self) {
        self.owned.clear();
        self.current_bytes = 0;
        self.current_cache.clear();
        self.previous_cache.clear();
    }

    /// Returns the total number of cached layouts.
    pub fn cached_layout_count(&self) -> usize {
        let owned: usize = self.owned.values().map(Vec::len).sum();
        self.current_cache.len() + self.previous_cache.len() + owned
    }

    /// Drops the layouts of a node that is gone.
    pub(crate) fn forget(&mut self, node: Node) {
        self.owned.remove(&node);
    }

    /// Keeps a layout for every text like it to share.
    fn share(&mut self, key: TextLayoutCacheKey, entry: Arc<TextLayoutCacheEntry>) {
        if self.current_cache.len() >= self.generation_capacity
            || self.current_bytes >= GENERATION_BYTES
        {
            self.previous_cache = std::mem::take(&mut self.current_cache);
            self.current_bytes = 0;
        }
        self.current_bytes += key.text.len();
        self.current_cache.insert(key, entry);
    }

    /// Loads and registers a font file from disk.
    pub fn register_font_file(&mut self, path: impl AsRef<std::path::Path>) -> std::io::Result<()> {
        let data = std::fs::read(path)?;
        self.register_fonts(data);
        Ok(())
    }

    /// The layout of `text` for a box `avail_w` wide, made once and kept.
    /// Text that wraps breaks its lines at that width, and text with an
    /// [`Ellipsis`] is shortened to it.
    ///
    /// A long text belongs to the `node` that shows it, for each edit not to
    /// leave a layout behind. Short ones are shared.
    pub fn get_or_create_layout(
        &mut self,
        node: Option<Node>,
        text: &str,
        text_style: &TextStyle,
        avail_w: f32,
        spans: &[TextSpan<()>],
    ) -> Arc<TextLayoutCacheEntry> {
        let font_style_u8 = match text_style.font_style {
            FontStyle::Normal => 0,
            FontStyle::Italic => 1,
            FontStyle::Oblique(_) => 2,
        };

        let wraps = wraps(text_style, avail_w);
        let room = avail_w;
        // Whole pixels, for a box that changes size smoothly not to lay the
        // text out again at each step.
        let avail_w = if wraps { avail_w } else { avail_w.floor() };
        let ellipsis = text_style
            .ellipsis
            .filter(|_| !text_style.wrap && avail_w.is_finite());
        let mut natural = None;
        if ellipsis.is_some() {
            let full = self.get_or_create_layout(node, text, text_style, f32::INFINITY, spans);
            if full.actual_text_width <= room + elide::TOLERANCE {
                return full;
            }
            natural = Some(full);
        }

        let inner_w_bits = if wraps || ellipsis.is_some() {
            avail_w.to_bits()
        } else {
            u32::MAX
        };

        let spans_hash = hash_spans(spans);

        let lookup_key = TextLayoutLookupKey {
            text,
            // The size in pixels: a change of units shapes the text anew.
            font_size_bits: text_style.font_px(&self.units).to_bits(),
            line_height_bits: text_style.line_height.resolve().to_bits(),
            font_family: &text_style.font_family,
            font_weight_bits: text_style.font_weight.value().to_bits(),
            font_style: font_style_u8,
            color_u32: text_style.color.as_u32(),
            wrap: text_style.wrap,
            ellipsis,
            strikethrough: text_style.strikethrough,
            underline: text_style.underline,
            inner_w_bits,
            alignment: line_alignment(text_style).map_or(0, |at| at as u8),
            spans_hash,
        };

        let owner = node.filter(|_| text.len() >= OWNED_LEN);
        if let Some(owner) = owner {
            if let Some(layouts) = self.owned.get_mut(&owner)
                && let Some(at) = layouts.iter().position(|(k, _)| lookup_key.equivalent(k))
            {
                layouts[at..].rotate_left(1);
                return Arc::clone(&layouts[layouts.len() - 1].1);
            }
        } else if let Some(node) = node
            && !self.owned.is_empty()
        {
            self.owned.remove(&node);
        }

        // 1. Check current active generation (fast path, zero allocation)
        if let Some(entry) = self.current_cache.get(&lookup_key) {
            return Arc::clone(entry);
        }

        // 2. Check previous generation; if found, promote to current generation (zero allocation)
        if let Some((prev_key, entry)) = self.previous_cache.remove_entry(&lookup_key) {
            self.share(prev_key, Arc::clone(&entry));
            return entry;
        }

        let entry = Arc::new(match (ellipsis, natural) {
            (Some(at), Some(natural)) => {
                self.elide(&natural.layout, text, text_style, at, avail_w, spans)
            }
            _ => {
                let max_advance = wraps.then_some(avail_w + WRAP_ROOM);
                let layout = self.shape(text, text_style, max_advance, spans);
                TextLayoutCacheEntry {
                    actual_text_width: layout.width(),
                    actual_text_height: layout.height(),
                    layout,
                    elision: None,
                }
            }
        });

        let key = lookup_key.to_cache_key();
        if let Some(owner) = owner {
            let layouts = self.owned.entry(owner).or_default();
            layouts.retain(|(k, _)| k.text == text);
            if layouts.len() >= OWNED_LAYOUTS {
                layouts.remove(0);
            }
            layouts.push((key, Arc::clone(&entry)));
        } else {
            self.share(key, Arc::clone(&entry));
        }
        entry
    }

    /// Shapes `text` and breaks it into lines at most `max_advance` wide.
    fn shape(
        &mut self,
        text: &str,
        text_style: &TextStyle,
        max_advance: Option<f32>,
        spans: &[TextSpan<()>],
    ) -> parley::Layout<Color> {
        let display_scale = 1.0;
        let quantize = true;

        let mut builder =
            self.layout_cx
                .ranged_builder(&mut self.font_cx, text, display_scale, quantize);

        builder.push_default(StyleProperty::Brush(text_style.color));
        builder.push_default(StyleProperty::FontSize(text_style.font_px(&self.units)));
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
}

impl Default for TextContext {
    fn default() -> Self {
        Self::new()
    }
}

pub type SharedTextContext = Arc<Mutex<TextContext>>;

/// The size of `text`, shown by `node` if there is one yet.
pub fn measure_text(
    node: Option<Node>,
    text: &str,
    text_style: &TextStyle,
    avail_w: f32,
    _avail_h: f32,
    shared_ctx: &SharedTextContext,
    spans: &[TextSpan<()>],
) -> TextComputedOutput {
    let mut ctx_guard = shared_ctx.lock().unwrap();
    // Text that can be shortened asks for its full width, up to what there is:
    // the width of the shortened text would make its box smaller still.
    let elides = text_style.ellipsis.is_some() && !text_style.wrap && avail_w > 0.0;
    let (layout_w, max_w) = if elides {
        (f32::INFINITY, avail_w)
    } else {
        (avail_w, f32::INFINITY)
    };
    let entry = ctx_guard.get_or_create_layout(node, text, text_style, layout_w, spans);

    TextComputedOutput {
        computed_width: entry.actual_text_width.ceil().min(max_w),
        computed_height: entry.actual_text_height.ceil(),
        baseline_offset: entry
            .layout
            .lines()
            .next()
            .map(|l| l.metrics().inline_min_coord)
            .unwrap_or(text_style.font_px(&ctx_guard.units)),
    }
}

pub fn hit_test_text(
    node: Option<Node>,
    text: &str,
    text_style: &TextStyle,
    avail_w: f32,
    avail_h: f32,
    x: f32,
    y: f32,
    shared_ctx: &SharedTextContext,
    spans: &[TextSpan<()>],
) -> usize {
    let mut ctx_guard = shared_ctx.lock().unwrap();
    let entry = ctx_guard.get_or_create_layout(node, text, text_style, avail_w, spans);
    let layout = &entry.layout;
    let actual_text_height = entry.actual_text_height;

    let horizontal_offset = horizontal_offset(text_style, layout, avail_w);

    let vertical_offset = match text_style.vertical_alignment {
        crate::style::VerticalAlignment::Top => 0.0,
        crate::style::VerticalAlignment::Center => {
            if avail_h.is_finite() && avail_h > 0.0 {
                ((avail_h - actual_text_height) / 2.0).max(0.0)
            } else {
                0.0
            }
        }
        crate::style::VerticalAlignment::Bottom => {
            if avail_h.is_finite() && avail_h > 0.0 {
                (avail_h - actual_text_height).max(0.0)
            } else {
                0.0
            }
        }
    };

    let rel_x = x - horizontal_offset;
    let rel_y = y - vertical_offset;

    entry.full_index(index_at(layout, rel_x, rel_y))
}

/// The byte of the letter edge nearest to a point of `layout`.
fn index_at(layout: &parley::Layout<Color>, x: f32, y: f32) -> usize {
    if let Some((cluster, side)) = Cluster::from_point(layout, x, y) {
        let is_leading = side == ClusterSide::Left;
        if cluster.is_rtl() {
            if is_leading {
                cluster.text_range().end
            } else {
                cluster.text_range().start
            }
        } else {
            if is_leading || cluster.is_line_break() == Some(BreakReason::Explicit) {
                cluster.text_range().start
            } else {
                cluster.text_range().end
            }
        }
    } else {
        let cursor = Cursor::from_point(layout, x, y);
        cursor.index()
    }
}

/// Where a caret goes from the byte `from`, `lines` lines down, or up when
/// negative, as they are drawn. It aims for `x`, where it was before it went
/// through shorter lines, or else where it is. Returns the byte, and `x`.
///
/// None when there is no line there.
#[allow(clippy::too_many_arguments)]
pub(crate) fn move_by_lines(
    node: Option<Node>,
    text: &str,
    text_style: &TextStyle,
    avail_w: f32,
    from: usize,
    x: Option<f32>,
    lines: isize,
    shared_ctx: &SharedTextContext,
) -> Option<(usize, f32)> {
    let mut ctx_guard = shared_ctx.lock().unwrap();
    let entry = ctx_guard.get_or_create_layout(node, text, text_style, avail_w, &[]);
    let layout = &entry.layout;
    let caret = Cursor::from_byte_index(layout, from, parley::layout::Affinity::Downstream)
        .geometry(layout, 1.0);
    let x = x.unwrap_or(caret.x0 as f32);
    let middle = ((caret.y0 + caret.y1) * 0.5) as f32;
    let last = layout.len().checked_sub(1)?;
    let at = (0..=last)
        .find(|&i| {
            layout
                .get(i)
                .is_some_and(|l| middle < l.metrics().block_max_coord)
        })
        .unwrap_or(last);
    let to = at.saturating_add_signed(lines).min(last);
    if to == at {
        return None;
    }
    let line = layout.get(to)?;
    let metrics = line.metrics();
    let y = (metrics.block_min_coord + metrics.block_max_coord) * 0.5;
    let mut index = index_at(layout, x, y);
    // The end of a line that wraps is the start of the next: stay before the
    // last letter.
    let range = line.text_range();
    if to != last && line.break_reason() != BreakReason::Explicit && index >= range.end {
        let ends = Cluster::from_byte_index(layout, range.end.saturating_sub(1));
        index = ends.map_or(range.start, |cluster| cluster.text_range().start);
    }
    Some((index, x))
}

/// Room added to the width lines wrap at, for a text as wide as its box.
const WRAP_ROOM: f32 = 0.5;

fn wraps(style: &TextStyle, avail_w: f32) -> bool {
    style.wrap && avail_w.is_finite() && avail_w > 0.0
}

/// How the lines of a text are placed among themselves, unless they all start
/// at the same place.
fn line_alignment(style: &TextStyle) -> Option<parley::Alignment> {
    use parley::Alignment::*;
    match style.alignment {
        Start | Left => None,
        Center => Some(Center),
        End | Right => Some(Right),
        Justify => Some(Justify),
    }
}

/// How far right a layout is placed in `avail_w`.
pub(crate) fn horizontal_offset(
    style: &TextStyle,
    layout: &parley::Layout<Color>,
    avail_w: f32,
) -> f32 {
    // Lines that wrap are placed in the whole width already, others in the
    // widest of them.
    let room = if wraps(style, avail_w) {
        -WRAP_ROOM
    } else if avail_w.is_finite() {
        (avail_w - layout.width()).max(0.0)
    } else {
        0.0
    };
    match line_alignment(style) {
        Some(parley::Alignment::Center) => room * 0.5,
        Some(parley::Alignment::Right) => room,
        _ => 0.0,
    }
}

/// Returns the bounding rectangles (in local text coordinates `[x, y, w, h]`) of a byte range in the text.
#[allow(clippy::too_many_arguments)]
pub fn get_range_geometry(
    node: Option<Node>,
    text: &str,
    text_style: &TextStyle,
    avail_w: f32,
    avail_h: f32,
    range: std::ops::Range<usize>,
    shared_ctx: &SharedTextContext,
    spans: &[TextSpan<()>],
) -> Vec<[f32; 4]> {
    let mut ctx_guard = shared_ctx.lock().unwrap();
    let entry = ctx_guard.get_or_create_layout(node, text, text_style, avail_w, spans);
    let layout = &entry.layout;
    let actual_text_height = entry.actual_text_height;

    let horizontal_offset = horizontal_offset(text_style, layout, avail_w);

    let vertical_offset = match text_style.vertical_alignment {
        crate::style::VerticalAlignment::Top => 0.0,
        crate::style::VerticalAlignment::Center => {
            if avail_h.is_finite() && avail_h > 0.0 {
                ((avail_h - actual_text_height) / 2.0).max(0.0)
            } else {
                0.0
            }
        }
        crate::style::VerticalAlignment::Bottom => {
            if avail_h.is_finite() && avail_h > 0.0 {
                (avail_h - actual_text_height).max(0.0)
            } else {
                0.0
            }
        }
    };

    let start = range.start.min(text.len());
    let end = range.end.min(text.len());
    if start >= end {
        return Vec::new();
    }
    let std::ops::Range { start, end } = entry.shown_range(start..end);

    use parley::Selection;
    let start_cursor = Cursor::from_byte_index(layout, start, parley::layout::Affinity::Downstream);
    let end_cursor = Cursor::from_byte_index(layout, end, parley::layout::Affinity::Upstream);
    let selection_obj = Selection::new(start_cursor, end_cursor);

    let mut rects = Vec::new();
    for (bbox, _line_idx) in selection_obj.geometry(layout) {
        rects.push([
            horizontal_offset + bbox.x0 as f32,
            vertical_offset + bbox.y0 as f32,
            (bbox.x1 - bbox.x0) as f32,
            (bbox.y1 - bbox.y0) as f32,
        ]);
    }
    rects
}

pub fn get_cursor_geometry(
    node: Option<Node>,
    text: &str,
    text_style: &TextStyle,
    avail_w: f32,
    cursor_index: usize,
    shared_ctx: &SharedTextContext,
) -> (f32, f32, f32) {
    // The very layout that is drawn and clicked on: laid out in any other way,
    // the caret would be told to be on another line.
    let mut ctx_guard = shared_ctx.lock().unwrap();
    let entry = ctx_guard.get_or_create_layout(node, text, text_style, avail_w, &[]);
    let layout = &entry.layout;

    let horizontal_offset = horizontal_offset(text_style, layout, avail_w);

    let cursor_layout =
        Cursor::from_byte_index(layout, cursor_index, parley::layout::Affinity::Downstream);
    let geom = cursor_layout.geometry(layout, 1.0);
    let h = (geom.y1 - geom.y0) as f32;
    (geom.x0 as f32 + horizontal_offset, geom.y0 as f32, h)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextComputedOutput {
    pub computed_width: f32,
    pub computed_height: f32,
    pub baseline_offset: f32,
}

impl Default for TextComputedOutput {
    fn default() -> Self {
        Self {
            computed_width: 0.0,
            computed_height: 0.0,
            baseline_offset: 0.0,
        }
    }
}
impl From<crate::layout::TextMetrics> for TextComputedOutput {
    fn from(m: crate::layout::TextMetrics) -> Self {
        Self {
            computed_width: m.width,
            computed_height: m.height,
            baseline_offset: m.baseline_offset,
        }
    }
}

impl From<TextComputedOutput> for crate::layout::TextMetrics {
    fn from(o: TextComputedOutput) -> Self {
        Self {
            width: o.computed_width,
            height: o.computed_height,
            baseline_offset: o.baseline_offset,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct TextRenderInfo {
    pub style: TextStyle,
    pub cursor: Option<usize>,
    pub selection: Option<(usize, usize)>,
    pub preedit_range: Option<(usize, usize)>,
    pub spans: Vec<TextSpan<()>>,
}

impl TextRenderInfo {
    pub fn new(style: TextStyle) -> Self {
        Self {
            style,
            cursor: None,
            selection: None,
            preedit_range: None,
            spans: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clr;
    use parley::layout::PositionedLayoutItem;

    #[test]
    fn test_layout_span_underline_and_brush() {
        let mut text_cx = TextContext::new();
        let text_style = TextStyle::default();
        let spans = vec![
            TextSpan::new(0..2).color(clr!(blue)).underline(),
            TextSpan::new(3..12).color(clr!(red)),
        ];

        let entry =
            text_cx.get_or_create_layout(None, "fn calculate", &text_style, f32::INFINITY, &spans);

        let line = entry
            .layout
            .lines()
            .next()
            .expect("Expected at least one line");
        let items: Vec<_> = line.items().collect();
        assert!(!items.is_empty());

        let mut found_underlined_blue = false;
        let mut found_non_underlined_red = false;

        for item in items {
            if let PositionedLayoutItem::GlyphRun(glyph_run) = item {
                if glyph_run.style().underline.is_some() {
                    assert_eq!(glyph_run.style().brush, clr!(blue));
                    found_underlined_blue = true;
                } else if glyph_run.style().brush == clr!(red) {
                    assert!(glyph_run.style().underline.is_none());
                    found_non_underlined_red = true;
                }
            }
        }

        assert!(
            found_underlined_blue,
            "Must find an underlined run with blue brush"
        );
        assert!(
            found_non_underlined_red,
            "Must find a non-underlined run with red brush"
        );
    }

    #[test]
    fn test_text_layout_cache_generational_promotion() {
        let mut text_cx = TextContext::new();
        text_cx.generation_capacity = 3; // Small generation capacity for deterministic testing
        let style = TextStyle::default();

        // 1. Insert 3 items to fill generation 0
        let entry1 = text_cx.get_or_create_layout(None, "Item 1", &style, 100.0, &[]);
        let _entry2 = text_cx.get_or_create_layout(None, "Item 2", &style, 100.0, &[]);
        let _entry3 = text_cx.get_or_create_layout(None, "Item 3", &style, 100.0, &[]);

        assert_eq!(text_cx.current_cache.len(), 3);
        assert_eq!(text_cx.previous_cache.len(), 0);

        // 2. Insert 4th item -> causes generation rollover!
        // current_cache moves to previous_cache; 4th item goes into new current_cache
        let _entry4 = text_cx.get_or_create_layout(None, "Item 4", &style, 100.0, &[]);
        assert_eq!(text_cx.current_cache.len(), 1);
        assert_eq!(text_cx.previous_cache.len(), 3);

        // 3. Query "Item 1" which lives in previous_cache -> should be promoted to current_cache!
        let entry1_hit = text_cx.get_or_create_layout(None, "Item 1", &style, 100.0, &[]);
        assert!(Arc::ptr_eq(&entry1, &entry1_hit));
        assert_eq!(text_cx.current_cache.len(), 2);
        assert_eq!(text_cx.previous_cache.len(), 2); // "Item 1" was moved out of previous_cache

        // 4. Fill up current_cache until rollover again
        let _entry5 = text_cx.get_or_create_layout(None, "Item 5", &style, 100.0, &[]);
        let _entry6 = text_cx.get_or_create_layout(None, "Item 6", &style, 100.0, &[]);
        // Now current has 1, 4, 5, 6 -> rollover!
        // "Item 2" and "Item 3" (which were never queried) get naturally evicted!
        assert!(
            !text_cx
                .current_cache
                .keys()
                .any(|k| k.text == "Item 2" || k.text == "Item 3")
        );
        assert!(
            !text_cx
                .previous_cache
                .keys()
                .any(|k| k.text == "Item 2" || k.text == "Item 3")
        );
        // But "Item 1" survived into previous_cache because it was promoted!
        assert!(text_cx.previous_cache.keys().any(|k| k.text == "Item 1"));
    }

    /// Two texts that differ only by their line height are laid out apart, and
    /// the caret is where the line is drawn.
    #[test]
    fn line_height_counts() {
        use crate::style::LineHeight;
        let cx: SharedTextContext = Arc::default();
        let tall = |ratio| TextStyle::new().line_height(LineHeight::Relative(ratio));
        let height = |ratio| measure_text(None, "a\nb\nc", &tall(ratio), 100., 100., &cx, &[]);
        let (one, two) = (height(1.0).computed_height, height(2.0).computed_height);
        assert_eq!(two, one * 2.0);

        let (_, y, _) = get_cursor_geometry(None, "a\nb\nc", &tall(2.0), 100., 4, &cx);
        let index = hit_test_text(
            None,
            "a\nb\nc",
            &tall(2.0),
            100.,
            100.,
            0.,
            y + 1.,
            &cx,
            &[],
        );
        assert_eq!(index, 4);
    }

    /// Editing a long text leaves no layout of what it was, and a text that is
    /// gone none at all.
    #[test]
    fn a_long_text_replaces_its_layout() {
        let mut ctx = crate::Context::new();
        let node = ctx.create_node();
        let style = TextStyle::default();
        let mut text = "some words ".repeat(200);
        for i in 0..20 {
            text.push('a');
            let mut cx = ctx.text_context.lock().unwrap();
            let mut at = |w| cx.get_or_create_layout(Some(node), &text, &style, w, &[]);
            let (wide, narrow) = (at(f32::INFINITY), at(300.0));
            assert!(Arc::ptr_eq(&wide, &at(f32::INFINITY)), "edit {i}");
            assert!(Arc::ptr_eq(&narrow, &at(300.0)), "edit {i}");
            assert!(cx.cached_layout_count() <= 2, "edit {i}");
        }
        ctx.destroy_node(node);
        assert_eq!(ctx.text_context.lock().unwrap().cached_layout_count(), 0);
    }

    /// Shared layouts are bounded by how much text they are of.
    #[test]
    fn shared_layouts_are_bounded_by_size() {
        let mut cx = TextContext::new();
        let style = TextStyle::default();
        for i in 0..12 {
            let text = format!("{i} {}", "words ".repeat(50_000));
            cx.get_or_create_layout(None, &text, &style, 300.0, &[]);
            assert!(cx.cached_layout_count() <= 8);
        }
    }
}
