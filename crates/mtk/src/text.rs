mod elide;
mod paragraphs;
mod shaping;
mod spans;

pub use paragraphs::{Paragraph, Paragraphs, PlacedLine};
pub(crate) use paragraphs::{common_prefix, common_suffix};
pub(crate) use spans::hash_spans;
pub use spans::{Spans, SpansRef};

use crate::Node;
use crate::colors::Color;
use crate::style::{Ellipsis, TextStyle};
use paragraphs::Old;
use parley::fontique::Blob;
use parley::style::FontStyle;
use parley::{BreakReason, FontContext, LayoutContext};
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

use hashbrown::Equivalent;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TextLayoutCacheKey {
    pub text: Arc<String>,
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
    /// Whether a word can be broken to fit.
    pub overflow_wrap: u8,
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
    /// Whether a word can be broken to fit.
    pub overflow_wrap: u8,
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
        self.overflow_wrap.hash(state);
        self.spans_hash.hash(state);
    }
}

impl<'a> Equivalent<TextLayoutCacheKey> for TextLayoutLookupKey<'a> {
    fn equivalent(&self, key: &TextLayoutCacheKey) -> bool {
        self.same_shape(key)
            && self.inner_w_bits == key.inner_w_bits
            && self.spans_hash == key.spans_hash
            && same(self.text, &key.text)
    }
}

impl TextLayoutLookupKey<'_> {
    /// Whether another text is shaped in the same way, at any width.
    fn same_shape(&self, key: &TextLayoutCacheKey) -> bool {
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
            && self.alignment == key.alignment
            && self.overflow_wrap == key.overflow_wrap
    }
}

impl<'a> TextLayoutLookupKey<'a> {
    pub fn to_cache_key(&self) -> TextLayoutCacheKey {
        self.key_of(Arc::new(self.text.to_string()))
    }

    fn key_of(&self, text: Arc<String>) -> TextLayoutCacheKey {
        TextLayoutCacheKey {
            text,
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
            overflow_wrap: self.overflow_wrap,
            spans_hash: self.spans_hash,
        }
    }
}

pub struct TextLayoutCacheEntry {
    pub layout: Paragraphs,
    pub actual_text_width: f32,
    pub actual_text_height: f32,
    /// What was left out to make the text fit, when something was.
    elision: Option<elide::Elision>,
    /// The spans of a text that belongs to its node, to compare with those of
    /// the next.
    spans: Spans,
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

/// Whether two texts are the same. The very same one is not read: long ones
/// are shared by what shows them.
pub(crate) fn same(a: &str, b: &str) -> bool {
    std::ptr::eq(a, b) || a == b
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
    /// The layout of an edited text takes the place of the one before.
    owned: hashbrown::HashMap<Node, Vec<(TextLayoutCacheKey, Arc<TextLayoutCacheEntry>)>>,
    /// The long texts of nodes, as they are held elsewhere: their layouts hold
    /// them too, instead of a copy.
    offered: hashbrown::HashMap<Node, Arc<String>>,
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
            offered: hashbrown::HashMap::new(),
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
        self.offered.remove(&node);
    }

    /// Tells which text `node` shows next, for its layout to share it.
    pub(crate) fn offer(&mut self, node: Node, text: &Arc<String>) {
        if text.len() >= OWNED_LEN {
            self.offered.insert(node, text.clone());
        } else if !self.offered.is_empty() {
            self.offered.remove(&node);
        }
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
    pub fn get_or_create_layout<'a>(
        &mut self,
        node: Option<Node>,
        text: &str,
        text_style: &TextStyle,
        avail_w: f32,
        spans: impl Into<SpansRef<'a>>,
    ) -> Arc<TextLayoutCacheEntry> {
        let spans = spans.into();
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

        let spans_hash = spans.hash();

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
            overflow_wrap: text_style.overflow_wrap as u8,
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
        if owner.is_none()
            && let Some(entry) = self.current_cache.get(&lookup_key)
        {
            return Arc::clone(entry);
        }

        // 2. Check previous generation; if found, promote to current generation (zero allocation)
        if owner.is_none()
            && let Some((prev_key, entry)) = self.previous_cache.remove_entry(&lookup_key)
        {
            self.share(prev_key, Arc::clone(&entry));
            return entry;
        }

        // What the node showed before: most of a long text is still there after
        // an edit, and all of it at another width.
        let mut layouts = owner
            .and_then(|o| self.owned.remove(&o))
            .unwrap_or_default();
        let entry = Arc::new(match (ellipsis, natural) {
            (Some(at), Some(natural)) => {
                self.elide(&natural.layout, text, text_style, at, avail_w, &spans)
            }
            _ => {
                let max_advance = wraps.then_some(avail_w + WRAP_ROOM);
                let mut old: Vec<_> = layouts
                    .iter()
                    .filter(|(key, entry)| lookup_key.same_shape(key) && !entry.is_elided())
                    .map(|(key, entry)| Old {
                        text: &key.text,
                        spans: &entry.spans,
                        layout: &entry.layout,
                        same_room: key.inner_w_bits == inner_w_bits,
                    })
                    .collect();
                old.sort_by_key(|old| !old.same_room);
                let layout = self.lay_out(text, text_style, max_advance, &spans, &old);
                TextLayoutCacheEntry {
                    actual_text_width: layout.width,
                    actual_text_height: layout.height,
                    layout,
                    elision: None,
                    spans: owner.map_or_else(Spans::default, |_| spans.to_shared()),
                }
            }
        });

        let offered = owner.and_then(|owner| self.offered.get(&owner));
        let key = match offered.filter(|offered| same(offered, text)) {
            Some(offered) => lookup_key.key_of(offered.clone()),
            None => lookup_key.to_cache_key(),
        };
        if let Some(owner) = owner {
            // The one it takes the place of, or else the oldest.
            let replaced = layouts.iter().position(|(k, _)| {
                lookup_key.same_shape(k) && k.inner_w_bits == lookup_key.inner_w_bits
            });
            if let Some(at) = replaced.or((layouts.len() >= OWNED_LAYOUTS).then_some(0)) {
                layouts.remove(at);
            }
            layouts.push((key, Arc::clone(&entry)));
            self.owned.insert(owner, layouts);
        } else {
            self.share(key, Arc::clone(&entry));
        }
        entry
    }
}

impl Default for TextContext {
    fn default() -> Self {
        Self::new()
    }
}

pub type SharedTextContext = Arc<Mutex<TextContext>>;

/// The size of `text`, shown by `node` if there is one yet.
pub fn measure_text<'a>(
    node: Option<Node>,
    text: &str,
    text_style: &TextStyle,
    avail_w: f32,
    _avail_h: f32,
    shared_ctx: &SharedTextContext,
    spans: impl Into<SpansRef<'a>>,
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
            .map(|l| l.line.metrics().inline_min_coord)
            .unwrap_or(text_style.font_px(&ctx_guard.units)),
    }
}

pub fn hit_test_text<'a>(
    node: Option<Node>,
    text: &str,
    text_style: &TextStyle,
    avail_w: f32,
    avail_h: f32,
    x: f32,
    y: f32,
    shared_ctx: &SharedTextContext,
    spans: impl Into<SpansRef<'a>>,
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

    entry.full_index(layout.index_at(rel_x, rel_y))
}

/// Where a caret at the byte `from` goes when it moves `lines` lines down, or
/// up when negative. Lines are those drawn: text that wraps has several for
/// each of its own.
///
/// `x` is where the caret aims for, from the left of the text. Give `None` for
/// a first move, then the one returned for those that follow: the caret comes
/// back to its column after a shorter line. Forget it once the caret moves in
/// any other way.
///
/// Returns the byte to go to, with that `x`, or `None` when the caret is on the
/// last line already, or on the first when it goes up. A move past them stops
/// there.
///
/// `avail_w` is the width inside the padding of the node, and the style and the
/// spans are those it shows, for the lines to be the same.
///
/// ```
/// use mtk::text::move_by_lines;
/// use mtk::ui::widgets::Editor;
/// use mtk::{Context, TextStyle};
///
/// let ctx = Context::new();
/// let style = TextStyle::new();
/// let mut editor = Editor::new();
/// editor.insert("a long line\nshort\nanother long line");
/// editor.set_cursor(9);
///
/// let mut aim = None;
/// for _ in 0..2 {
///     let (text, from) = (editor.text(), editor.cursor());
///     let to = move_by_lines(None, text, &style, 300.0, from, aim, 1, &ctx.text_context(), &[]);
///     if let Some((byte, x)) = to {
///         editor.set_cursor(byte);
///         aim = Some(x);
///     }
/// }
/// assert!(editor.cursor() > 18, "on the last line, not at its start");
/// ```
#[allow(clippy::too_many_arguments)]
pub fn move_by_lines<'a>(
    node: Option<Node>,
    text: &str,
    text_style: &TextStyle,
    avail_w: f32,
    from: usize,
    x: Option<f32>,
    lines: isize,
    shared_ctx: &SharedTextContext,
    spans: impl Into<SpansRef<'a>>,
) -> Option<(usize, f32)> {
    let mut ctx_guard = shared_ctx.lock().unwrap();
    let entry = ctx_guard.get_or_create_layout(node, text, text_style, avail_w, spans);
    let layout = &entry.layout;
    let [caret_x, y, _, h] = layout.caret(from);
    let x = x.unwrap_or(caret_x);
    let last = layout.line_count().checked_sub(1)?;
    let at = layout.line_at(y + h * 0.5).min(last);
    let to = at.saturating_add_signed(lines).min(last);
    if to == at {
        return None;
    }
    let line = layout.line(to)?;
    let [top, bottom] = line.block();
    let mut index = layout.index_at(x, (top + bottom) * 0.5);
    // The end of a line that wraps is the start of the next: stay before the
    // last letter.
    let range = line.text_range();
    if to != last && line.line.break_reason() != BreakReason::Explicit && index >= range.end {
        index = line.last_letter();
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
pub(crate) fn horizontal_offset(style: &TextStyle, layout: &Paragraphs, avail_w: f32) -> f32 {
    // Lines that wrap are placed in the whole width already, others in the
    // widest of them.
    let room = if wraps(style, avail_w) {
        -WRAP_ROOM
    } else if avail_w.is_finite() {
        (avail_w - layout.width).max(0.0)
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
pub fn get_range_geometry<'a>(
    node: Option<Node>,
    text: &str,
    text_style: &TextStyle,
    avail_w: f32,
    avail_h: f32,
    range: std::ops::Range<usize>,
    shared_ctx: &SharedTextContext,
    spans: impl Into<SpansRef<'a>>,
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
    let mut rects = layout.range_rects(entry.shown_range(start..end), 0..layout.line_count());
    for rect in &mut rects {
        rect[0] += horizontal_offset;
        rect[1] += vertical_offset;
    }
    rects
}

/// The place of a caret at the byte `cursor_index`, from the top left of the
/// text: its `x`, its `y` and its height.
///
/// `avail_w` is the width inside the padding of the node, and the style and the
/// spans are those it shows.
#[allow(clippy::too_many_arguments)]
pub fn get_cursor_geometry<'a>(
    node: Option<Node>,
    text: &str,
    text_style: &TextStyle,
    avail_w: f32,
    cursor_index: usize,
    shared_ctx: &SharedTextContext,
    spans: impl Into<SpansRef<'a>>,
) -> (f32, f32, f32) {
    // The very layout that is drawn and clicked on: laid out in any other way,
    // the caret would be told to be on another line.
    let mut ctx_guard = shared_ctx.lock().unwrap();
    let entry = ctx_guard.get_or_create_layout(node, text, text_style, avail_w, spans);
    let layout = &entry.layout;

    let horizontal_offset = horizontal_offset(text_style, layout, avail_w);

    let [x, y, _, h] = layout.caret(cursor_index);
    (x + horizontal_offset, y, h)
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
    pub spans: Spans,
}

impl TextRenderInfo {
    pub fn new(style: TextStyle) -> Self {
        Self {
            style,
            cursor: None,
            selection: None,
            preedit_range: None,
            spans: Spans::default(),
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
        let items: Vec<_> = line.line.items().collect();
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
                .any(|k| *k.text == "Item 2" || *k.text == "Item 3")
        );
        assert!(
            !text_cx
                .previous_cache
                .keys()
                .any(|k| *k.text == "Item 2" || *k.text == "Item 3")
        );
        // But "Item 1" survived into previous_cache because it was promoted!
        assert!(text_cx.previous_cache.keys().any(|k| *k.text == "Item 1"));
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

        let (_, y, _) = get_cursor_geometry(None, "a\nb\nc", &tall(2.0), 100., 4, &cx, &[]);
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

    /// The caret is found in the text with its spans, as it is drawn, and no
    /// other layout is made.
    #[test]
    fn carets_follow_spans() {
        let mut ctx = crate::Context::new();
        let node = ctx.create_node();
        let style = TextStyle::default();
        let text = "wide words\n".repeat(200);
        let spans: Spans = vec![TextSpan::new(0..text.len()).font_size(40.0)].into();
        let cx = ctx.text_context();
        let size = measure_text(Some(node), &text, &style, 900.0, 900.0, &cx, &spans);
        let caret = |at| get_cursor_geometry(Some(node), &text, &style, 900.0, at, &cx, &spans);
        let (x, y, h) = caret(10);
        assert!((x - size.computed_width).abs() < 1.5 && y.abs() < 2.0 && h > 40.0);
        let (to, aim) =
            move_by_lines(Some(node), &text, &style, 900.0, 10, None, 1, &cx, &spans).unwrap();
        assert_eq!((to, aim), (21, x));
        assert!(caret(to).1 > 40.0);
        assert_eq!(cx.lock().unwrap().cached_layout_count(), 1);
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
