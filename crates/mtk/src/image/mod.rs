pub mod cache;
pub use cache::{CacheKey, ImageCache, downscale_rgba8};

use std::hash::{BuildHasher, Hash, Hasher};
use std::io::Cursor;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

static NEXT_IMAGE_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_SVG_ID: AtomicU64 = AtomicU64::new(1);

/// Sizing and aspect-ratio behavior for images and SVGs within layout bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ObjectFit {
    /// The image is scaled to maintain its aspect ratio while fitting within the element's content box.
    #[default]
    Contain,
    /// The image is sized to maintain its aspect ratio while filling the element's entire content box (clipping overflow).
    Cover,
    /// The image is sized to fill the element's content box, stretching or squishing if necessary.
    Fill,
    /// The image is not resized and retains its intrinsic pixel size.
    None,
    /// The image is sized as if `None` or `Contain` were specified, whichever would result in a smaller concrete object size.
    ScaleDown,
}

/// Decoded raster image data (RGBA8 format) ready for GPU upload.
#[derive(Clone)]
pub struct ImageData {
    pub id: u64,
    pub width: u32,
    pub height: u32,
    pub pixels: Arc<[u8]>, // RGBA8 bytes: len = width * height * 4
    pub(crate) mipmaps: Arc<OnceLock<Vec<(u32, u32, Vec<u8>)>>>,
}

impl std::fmt::Debug for ImageData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImageData")
            .field("id", &self.id)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("pixels_len", &self.pixels.len())
            .finish()
    }
}

impl ImageData {
    /// Creates an `ImageData` from a raw RGBA8 byte buffer.
    pub fn from_rgba8(width: u32, height: u32, pixels: Vec<u8>) -> Result<Self, String> {
        let expected_len = (width as usize) * (height as usize) * 4;
        if pixels.len() != expected_len {
            return Err(format!(
                "Invalid RGBA8 buffer length: expected {expected_len} bytes ({width}x{height}x4), got {} bytes",
                pixels.len()
            ));
        }
        let id = NEXT_IMAGE_ID.fetch_add(1, Ordering::Relaxed);
        Ok(Self {
            id,
            width,
            height,
            pixels: pixels.into(),
            mipmaps: Arc::new(OnceLock::new()),
        })
    }

    /// Decodes an image from encoded bytes (PNG, JPEG, WebP, etc.) using `zune-image`.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        let cursor = Cursor::new(bytes);
        let options = zune_core::options::DecoderOptions::new_fast()
            .jpeg_set_out_colorspace(zune_core::colorspace::ColorSpace::RGBA);
        let mut image = zune_image::image::Image::read(cursor, options)
            .map_err(|e| format!("Failed to decode image bytes: {e:?}"))?;

        let (w, h) = image.dimensions();
        let width = w as u32;
        let height = h as u32;

        // Convert to RGBA
        image
            .convert_color(zune_core::colorspace::ColorSpace::RGBA)
            .map_err(|e| format!("Failed to convert image to RGBA: {e:?}"))?;

        let flattened = image.flatten_frames::<u8>();

        if flattened.is_empty() {
            return Err("Decoded image produced 0 frames".to_string());
        }

        let pixels = flattened[0].clone();
        let expected_len = (width as usize) * (height as usize) * 4;
        if pixels.len() != expected_len {
            return Err(format!(
                "Decoded RGBA buffer size mismatch: expected {expected_len}, got {}",
                pixels.len()
            ));
        }

        let id = NEXT_IMAGE_ID.fetch_add(1, Ordering::Relaxed);
        Ok(Self {
            id,
            width,
            height,
            pixels: pixels.into(),
            mipmaps: Arc::new(OnceLock::new()),
        })
    }

    /// Decodes an image from a file path on disk, utilizing the global in-memory texture cache.
    ///
    /// Subsequent calls with the same path will return the cached `ImageData` in $O(1)$ time,
    /// avoiding redundant disk reads and GPU texture allocations.
    pub fn from_file<P: AsRef<std::path::Path>>(path: P) -> Result<Self, String> {
        ImageCache::global().get_or_load(path)
    }

    /// Decodes an image from a file path with optional thumbnail downscaling, utilizing the global texture cache.
    pub fn from_file_scaled<P: AsRef<std::path::Path>>(
        path: P,
        max_dim: Option<(u32, u32)>,
    ) -> Result<Self, String> {
        let key = CacheKey {
            path: path.as_ref().to_path_buf(),
            max_dim,
        };
        ImageCache::global().get_or_load_keyed(&key)
    }

    /// Decodes an image directly from disk without reading or writing to the global texture cache.
    pub fn from_file_uncached<P: AsRef<std::path::Path>>(path: P) -> Result<Self, String> {
        Self::from_file_uncached_scaled(path, None)
    }

    /// Decodes an image directly from disk with optional downscaling without caching.
    pub fn from_file_uncached_scaled<P: AsRef<std::path::Path>>(
        path: P,
        max_dim: Option<(u32, u32)>,
    ) -> Result<Self, String> {
        let bytes = std::fs::read(path.as_ref())
            .map_err(|e| format!("Failed to read image file '{:?}': {e}", path.as_ref()))?;
        let full = Self::from_bytes(&bytes)?;

        if let Some((max_w, max_h)) = max_dim
            && (full.width > max_w || full.height > max_h)
        {
            let (w, h, pixels) =
                downscale_rgba8(full.width, full.height, &full.pixels, max_w, max_h);
            return Self::from_rgba8(w, h, pixels);
        }

        Ok(full)
    }

    /// Requests background streaming and decoding for an image file without blocking the UI thread.
    pub fn load_async<P: AsRef<std::path::Path>, F>(path: P, on_complete: F)
    where
        F: FnOnce(Result<ImageData, String>) + Send + 'static,
    {
        ImageCache::global().load_async(path, Some(on_complete));
    }

    /// Requests background streaming and decoding with optional downscaling without blocking the UI thread.
    pub fn load_async_scaled<P: AsRef<std::path::Path>, F>(
        path: P,
        max_dim: Option<(u32, u32)>,
        on_complete: F,
    ) where
        F: FnOnce(Result<ImageData, String>) + Send + 'static,
    {
        let key = CacheKey {
            path: path.as_ref().to_path_buf(),
            max_dim,
        };
        ImageCache::global().load_async_keyed(key, Some(on_complete));
    }

    /// Returns the precomputed RGBA8 mipmap chain, computing and caching it on first access.
    pub(crate) fn mipmaps(&self) -> &[(u32, u32, Vec<u8>)] {
        self.mipmaps.get_or_init(|| {
            generate_rgba8_mipmaps(self.width.max(1), self.height.max(1), &self.pixels)
        })
    }

    /// Precomputes and caches the RGBA8 mipmap chain (intended for background decode workers).
    pub(crate) fn precompute_mipmaps(&self) {
        let _ = self.mipmaps();
    }

    /// Returns the total byte size of already-computed mipmaps, or `0` if not yet generated.
    pub(crate) fn mipmap_bytes(&self) -> usize {
        self.mipmaps
            .get()
            .map_or(0, |mips| mips.iter().map(|(_, _, p)| p.len()).sum())
    }
}

/// Generates a full RGBA8 mipmap chain from `base_pixels` (`width` × `height` × 4).
pub(crate) fn generate_rgba8_mipmaps(
    width: u32,
    height: u32,
    base_pixels: &[u8],
) -> Vec<(u32, u32, Vec<u8>)> {
    let mut mips: Vec<(u32, u32, Vec<u8>)> = Vec::new();
    let mut cur_w = width;
    let mut cur_h = height;

    while cur_w > 1 || cur_h > 1 {
        let next_w = (cur_w / 2).max(1);
        let next_h = (cur_h / 2).max(1);
        let mut next_pixels = vec![0u8; (next_w * next_h * 4) as usize];
        let src: &[u8] = mips.last().map_or(base_pixels, |(_, _, p)| p.as_slice());

        let interior_w = (cur_w / 2).min(next_w);
        let interior_h = (cur_h / 2).min(next_h);

        for y in 0..next_h {
            let src_y0 = y * 2;
            let src_y1 = (src_y0 + 1).min(cur_h - 1);
            let row0 = (src_y0 * cur_w * 4) as usize;
            let row1 = (src_y1 * cur_w * 4) as usize;
            let dst_row = (y * next_w * 4) as usize;

            if y < interior_h {
                for x in 0..interior_w as usize {
                    let s0 = row0 + x * 8;
                    let s1 = row1 + x * 8;
                    let d = dst_row + x * 4;
                    for c in 0..4 {
                        let sum = src[s0 + c] as u32
                            + src[s0 + 4 + c] as u32
                            + src[s1 + c] as u32
                            + src[s1 + 4 + c] as u32;
                        next_pixels[d + c] = ((sum + 2) >> 2) as u8;
                    }
                }
            }

            let start_x = if y < interior_h { interior_w } else { 0 };
            for x in start_x..next_w {
                let src_x0 = (x * 2).min(cur_w - 1);
                let src_x1 = (src_x0 + 1).min(cur_w - 1);
                let p00 = row0 + (src_x0 * 4) as usize;
                let p10 = row0 + (src_x1 * 4) as usize;
                let p01 = row1 + (src_x0 * 4) as usize;
                let p11 = row1 + (src_x1 * 4) as usize;
                let d = dst_row + (x * 4) as usize;
                for c in 0..4 {
                    let sum = src[p00 + c] as u32
                        + src[p10 + c] as u32
                        + src[p01 + c] as u32
                        + src[p11 + c] as u32;
                    next_pixels[d + c] = ((sum + 2) >> 2) as u8;
                }
            }
        }

        mips.push((next_w, next_h, next_pixels));
        cur_w = next_w;
        cur_h = next_h;
    }

    mips
}

use crate::colors::Color;

/// Configuration for dynamic SVG CSS styling.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SvgStyle {
    /// Sets CSS `currentColor` on root `<svg>`.
    pub color: Option<Color>,
    /// Sets `fill` on SVG elements.
    pub fill: Option<Color>,
    /// Sets `stroke` color on SVG elements.
    pub stroke: Option<Color>,
    /// Sets `stroke-width` in pixels.
    pub stroke_width: Option<f32>,
    /// Custom CSS stylesheet string appended to usvg options.
    pub custom_css: Option<String>,
}

impl SvgStyle {
    /// Creates a default empty `SvgStyle`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets CSS `currentColor` on root `<svg>`.
    pub fn color(mut self, color: Color) -> Self {
        self.color = Some(color);
        self
    }

    /// Sets `fill` color. Use `Color::from_rgba8(0, 0, 0, 0)` for `fill: none`.
    pub fn fill(mut self, fill: Color) -> Self {
        self.fill = Some(fill);
        self
    }

    /// Sets `stroke` color. Use `Color::from_rgba8(0, 0, 0, 0)` for `stroke: none`.
    pub fn stroke(mut self, stroke: Color) -> Self {
        self.stroke = Some(stroke);
        self
    }

    /// Sets `stroke-width` in pixels.
    pub fn stroke_width(mut self, width: f32) -> Self {
        self.stroke_width = Some(width);
        self
    }

    /// Appends a raw custom CSS stylesheet.
    pub fn custom_css(mut self, css: impl Into<String>) -> Self {
        self.custom_css = Some(css.into());
        self
    }

    /// Compiles the style options into a CSS stylesheet for `usvg`.
    pub fn to_css(&self) -> Option<String> {
        let mut rules = String::new();

        if let Some(c) = self.color {
            let [r, g, b, _]: [u8; 4] = c.into();
            rules.push_str(&format!(
                "svg {{ color: rgba({}, {}, {}, {}); }}\n",
                r, g, b, c.a
            ));
        }

        let mut elem_rules = String::new();
        if let Some(f) = self.fill {
            if f.is_transparent() {
                elem_rules.push_str("fill: none;\n");
            } else {
                let [r, g, b, _]: [u8; 4] = f.into();
                elem_rules.push_str(&format!("fill: rgba({}, {}, {}, {});\n", r, g, b, f.a));
            }
        }
        if let Some(s) = self.stroke {
            if s.is_transparent() {
                elem_rules.push_str("stroke: none;\n");
            } else {
                let [r, g, b, _]: [u8; 4] = s.into();
                elem_rules.push_str(&format!("stroke: rgba({}, {}, {}, {});\n", r, g, b, s.a));
            }
        }
        if let Some(w) = self.stroke_width {
            elem_rules.push_str(&format!("stroke-width: {}px;\n", w));
        }

        if !elem_rules.is_empty() {
            rules.push_str(&format!("svg, * {{\n{}}}\n", elem_rules));
        }

        if let Some(ref custom) = self.custom_css {
            rules.push_str(custom);
            rules.push('\n');
        }

        if rules.is_empty() { None } else { Some(rules) }
    }
}

/// Parsed vector SVG data backed by `usvg::Tree`.
#[derive(Clone)]
pub struct SvgData {
    pub id: u64,
    pub width: f32,
    pub height: f32,
    pub tree: Arc<resvg::usvg::Tree>,
    pub source: Arc<[u8]>,
    pub style: SvgStyle,
}

impl std::fmt::Debug for SvgData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SvgData")
            .field("id", &self.id)
            .field("width", &self.width)
            .field("height", &self.height)
            .finish()
    }
}

/// System fonts for `<text>` in SVGs, shared by every parse. The font database is
/// only loaded the first time an SVG actually contains text.
static SVG_FONTS: std::sync::LazyLock<resvg::usvg::FontdbResolver> =
    std::sync::LazyLock::new(|| resvg::usvg::FontdbResolver::new(load_svg_font_db));

struct SvgCacheKey {
    source: Arc<[u8]>,
    css: Option<String>,
}

impl Hash for SvgCacheKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.source.as_ref().hash(state);
        self.css.as_deref().hash(state);
    }
}

const SVG_PARSE_CACHE_MAX: usize = 512;
const SVG_CACHE_HASHER: foldhash::fast::FixedState =
    foldhash::fast::FixedState::with_seed(0x5356_475f_4341_4348);

static SVG_PARSE_CACHE: LazyLock<
    Mutex<hashbrown::HashMap<SvgCacheKey, SvgData, foldhash::fast::FixedState>>,
> = LazyLock::new(|| Mutex::new(hashbrown::HashMap::with_hasher(SVG_CACHE_HASHER)));

fn svg_cache_hash(bytes: &[u8], css: Option<&str>) -> u64 {
    let mut h = SVG_CACHE_HASHER.build_hasher();
    bytes.hash(&mut h);
    css.hash(&mut h);
    h.finish()
}

/// Loads the system fonts and maps the CSS generic families to installed ones.
///
/// fontdb maps `serif`, `sans-serif` and `monospace` to Times New Roman, Arial
/// and Courier New, which most Linux systems lack. A generic family that matches
/// nothing makes usvg drop the text, and since usvg falls back to `serif` for any
/// unknown family, a missing `serif` loses every `<text>` element.
fn load_svg_font_db() -> resvg::usvg::fontdb::Database {
    let mut db = resvg::usvg::fontdb::Database::new();
    db.load_system_fonts();

    let installed: std::collections::HashSet<String> = db
        .faces()
        .flat_map(|face| face.families.iter().map(|(name, _)| name.clone()))
        .collect();
    // Last resort: any installed family, so text still shows up.
    let any = db
        .faces()
        .find_map(|face| face.families.first().map(|(name, _)| name.clone()));
    let pick = |candidates: &[&str]| {
        candidates
            .iter()
            .find(|name| installed.contains(**name))
            .map(|name| name.to_string())
            .or_else(|| any.clone())
    };

    if let Some(name) = pick(&[
        "Times New Roman",
        "Times",
        "Liberation Serif",
        "DejaVu Serif",
        "Noto Serif",
        "FreeSerif",
    ]) {
        db.set_serif_family(name);
    }
    if let Some(name) = pick(&[
        "Arial",
        "Helvetica",
        "Liberation Sans",
        "DejaVu Sans",
        "Noto Sans",
        "Cantarell",
        "FreeSans",
    ]) {
        db.set_sans_serif_family(name);
    }
    if let Some(name) = pick(&[
        "Courier New",
        "Menlo",
        "Consolas",
        "Liberation Mono",
        "DejaVu Sans Mono",
        "Noto Sans Mono",
        "FreeMono",
    ]) {
        db.set_monospace_family(name);
    }
    db
}

impl std::str::FromStr for SvgData {
    type Err = String;

    fn from_str(svg_str: &str) -> Result<Self, Self::Err> {
        Self::from_bytes(svg_str.as_bytes())
    }
}

impl SvgData {
    /// Parses an SVG from a UTF-8 string.
    #[allow(clippy::should_implement_trait)] // inherent for call sites without `FromStr` in scope
    pub fn from_str(svg_str: &str) -> Result<Self, String> {
        Self::from_bytes(svg_str.as_bytes())
    }

    /// Parses an SVG from a UTF-8 string with a default `currentColor` CSS value.
    pub fn from_str_with_color(svg_str: &str, color: Color) -> Result<Self, String> {
        Self::from_bytes_with_color(svg_str.as_bytes(), color)
    }

    /// Parses an SVG from a UTF-8 string with dynamic CSS styling.
    pub fn from_str_with_style(svg_str: &str, style: &SvgStyle) -> Result<Self, String> {
        Self::from_bytes_with_style(svg_str.as_bytes(), style)
    }

    /// Parses an SVG from byte slice.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        Self::from_bytes_cached(bytes, None)
    }

    /// Parses an SVG from byte slice with a default `currentColor` CSS value.
    pub fn from_bytes_with_color(bytes: &[u8], color: Color) -> Result<Self, String> {
        Self::from_bytes_with_style(bytes, &SvgStyle::new().color(color))
    }

    /// Parses an SVG from byte slice with dynamic CSS styling.
    pub fn from_bytes_with_style(bytes: &[u8], style: &SvgStyle) -> Result<Self, String> {
        let mut data = Self::from_bytes_cached(bytes, Some(style))?;
        data.style = style.clone();
        Ok(data)
    }

    fn from_bytes_cached(bytes: &[u8], style: Option<&SvgStyle>) -> Result<Self, String> {
        let css = style.and_then(|s| (*s != SvgStyle::default()).then(|| s.to_css()).flatten());
        let hash = svg_cache_hash(bytes, css.as_deref());

        if let Some(cached) = {
            let cache = SVG_PARSE_CACHE.lock().unwrap();
            cache
                .raw_entry()
                .from_hash(hash, |k| {
                    k.source.as_ref() == bytes && k.css.as_deref() == css.as_deref()
                })
                .map(|(_, v)| v.clone())
        } {
            return Ok(cached);
        }

        let opt = resvg::usvg::Options {
            style_sheet: css.clone(),
            ..Default::default()
        };
        let parsed = Self::from_bytes_with_options(bytes, opt)?;

        let mut cache = SVG_PARSE_CACHE.lock().unwrap();
        if cache.len() >= SVG_PARSE_CACHE_MAX {
            cache.clear();
        }
        cache
            .raw_entry_mut()
            .from_hash(hash, |k| {
                k.source.as_ref() == bytes && k.css.as_deref() == css.as_deref()
            })
            .or_insert_with(|| {
                (
                    SvgCacheKey {
                        source: Arc::clone(&parsed.source),
                        css,
                    },
                    parsed.clone(),
                )
            });

        Ok(parsed)
    }

    /// Parses an SVG from byte slice with explicit `usvg::Options`.
    pub fn from_bytes_with_options(
        bytes: &[u8],
        opt: resvg::usvg::Options,
    ) -> Result<Self, String> {
        let resolvers = resvg::usvg::Resolvers {
            font: &*SVG_FONTS,
            ..Default::default()
        };
        let tree = resvg::usvg::Tree::from_data(bytes, &opt, &resolvers)
            .map_err(|e| format!("Failed to parse SVG data: {e:?}"))?;

        let size = tree.size();
        let width = size.width();
        let height = size.height();

        let id = NEXT_SVG_ID.fetch_add(1, Ordering::Relaxed);
        Ok(Self {
            id,
            width,
            height,
            tree: Arc::new(tree),
            source: bytes.into(),
            style: SvgStyle::default(),
        })
    }

    /// Parses an SVG from a file path on disk.
    pub fn from_file<P: AsRef<std::path::Path>>(path: P) -> Result<Self, String> {
        let bytes = std::fs::read(path.as_ref())
            .map_err(|e| format!("Failed to read SVG file '{:?}': {e}", path.as_ref()))?;
        Self::from_bytes(&bytes)
    }

    /// Parses an SVG from a file path on disk with a default `currentColor` CSS value.
    pub fn from_file_with_color<P: AsRef<std::path::Path>>(
        path: P,
        color: Color,
    ) -> Result<Self, String> {
        let bytes = std::fs::read(path.as_ref())
            .map_err(|e| format!("Failed to read SVG file '{:?}': {e}", path.as_ref()))?;
        Self::from_bytes_with_color(&bytes, color)
    }

    /// Parses an SVG from a file path on disk with dynamic CSS styling.
    pub fn from_file_with_style<P: AsRef<std::path::Path>>(
        path: P,
        style: &SvgStyle,
    ) -> Result<Self, String> {
        let bytes = std::fs::read(path.as_ref())
            .map_err(|e| format!("Failed to read SVG file '{:?}': {e}", path.as_ref()))?;
        Self::from_bytes_with_style(&bytes, style)
    }

    /// Re-parses the SVG with dynamic CSS styling.
    pub fn with_style(&self, style: &SvgStyle) -> Result<Self, String> {
        Self::from_bytes_with_style(&self.source, style)
    }

    /// Re-parses the SVG with a dynamic `currentColor`.
    pub fn with_color(&self, color: Color) -> Result<Self, String> {
        let mut style = self.style.clone();
        style.color = Some(color);
        self.with_style(&style)
    }

    /// Re-parses the SVG with a dynamic fill color.
    pub fn with_fill(&self, fill: Color) -> Result<Self, String> {
        let mut style = self.style.clone();
        style.fill = Some(fill);
        self.with_style(&style)
    }

    /// Re-parses the SVG with a dynamic stroke color and width.
    pub fn with_stroke(&self, stroke: Color, width: f32) -> Result<Self, String> {
        let mut style = self.style.clone();
        style.stroke = Some(stroke);
        style.stroke_width = Some(width);
        self.with_style(&style)
    }

    /// Re-parses the SVG with custom CSS rules.
    pub fn with_css(&self, css: impl Into<String>) -> Result<Self, String> {
        let mut style = self.style.clone();
        style.custom_css = Some(css.into());
        self.with_style(&style)
    }

    /// Rasterizes the SVG at a specific target pixel resolution `(target_w, target_h)`.
    pub fn render_to_pixmap(
        &self,
        target_w: u32,
        target_h: u32,
        fit: ObjectFit,
    ) -> Option<resvg::tiny_skia::Pixmap> {
        self.render_enlarged([target_w, target_h], [target_w, target_h], fit)
    }

    /// Fits the SVG into a box of `laid_out` pixels, then rasterizes it all
    /// enlarged to `size`: unlike in a larger box, a fit that keeps the SVG's
    /// own size looks the same.
    pub(crate) fn render_enlarged(
        &self,
        laid_out: [u32; 2],
        size: [u32; 2],
        fit: ObjectFit,
    ) -> Option<resvg::tiny_skia::Pixmap> {
        let [target_w, target_h] = laid_out;
        if target_w == 0 || target_h == 0 {
            return None;
        }

        let mut pixmap = resvg::tiny_skia::Pixmap::new(size[0], size[1])?;

        // Compute scaling transform based on ObjectFit
        let sx = target_w as f32 / self.width;
        let sy = target_h as f32 / self.height;

        let (scale_x, scale_y, offset_x, offset_y) = match fit {
            ObjectFit::Fill => (sx, sy, 0.0, 0.0),
            ObjectFit::Contain => {
                let scale = sx.min(sy);
                let rendered_w = self.width * scale;
                let rendered_h = self.height * scale;
                let dx = (target_w as f32 - rendered_w) * 0.5;
                let dy = (target_h as f32 - rendered_h) * 0.5;
                (scale, scale, dx, dy)
            }
            ObjectFit::Cover => {
                let scale = sx.max(sy);
                let rendered_w = self.width * scale;
                let rendered_h = self.height * scale;
                let dx = (target_w as f32 - rendered_w) * 0.5;
                let dy = (target_h as f32 - rendered_h) * 0.5;
                (scale, scale, dx, dy)
            }
            ObjectFit::None => {
                let dx = (target_w as f32 - self.width) * 0.5;
                let dy = (target_h as f32 - self.height) * 0.5;
                (1.0, 1.0, dx, dy)
            }
            ObjectFit::ScaleDown => {
                let scale = sx.min(sy).min(1.0);
                let rendered_w = self.width * scale;
                let rendered_h = self.height * scale;
                let dx = (target_w as f32 - rendered_w) * 0.5;
                let dy = (target_h as f32 - rendered_h) * 0.5;
                (scale, scale, dx, dy)
            }
        };

        let transform = resvg::tiny_skia::Transform::from_scale(scale_x, scale_y)
            .post_translate(offset_x, offset_y)
            .post_scale(
                size[0] as f32 / target_w as f32,
                size[1] as f32 / target_h as f32,
            );

        resvg::render(&self.tree, transform, &mut pixmap.as_mut());

        Some(pixmap)
    }
}

#[cfg(test)]
mod tests;
