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
        if target_w == 0 || target_h == 0 {
            return None;
        }

        let mut pixmap = resvg::tiny_skia::Pixmap::new(target_w, target_h)?;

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
            .post_translate(offset_x, offset_y);

        resvg::render(&self.tree, transform, &mut pixmap.as_mut());

        Some(pixmap)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_image_from_rgba8() {
        let pixels = vec![
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255,
        ];
        let image = ImageData::from_rgba8(2, 2, pixels).expect("Valid 2x2 image");
        assert_eq!(image.width, 2);
        assert_eq!(image.height, 2);
        assert_eq!(image.pixels.len(), 16);
    }

    #[test]
    fn test_current_color_behavior() {
        let svg_raw = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">
            <rect width="100" height="100" fill="currentColor" />
        </svg>"#;
        let svg_red = SvgData::from_str_with_color(svg_raw, Color::from_rgba8(255, 0, 0, 255))
            .expect("Valid SVG");
        let pixmap_red = svg_red
            .render_to_pixmap(100, 100, ObjectFit::Contain)
            .expect("Render");
        assert_eq!(
            (
                pixmap_red.data()[0],
                pixmap_red.data()[1],
                pixmap_red.data()[2],
                pixmap_red.data()[3]
            ),
            (255, 0, 0, 255)
        );

        let svg_blue = svg_red
            .with_color(Color::from_rgba8(0, 0, 255, 255))
            .expect("Recolor");
        let pixmap_blue = svg_blue
            .render_to_pixmap(100, 100, ObjectFit::Contain)
            .expect("Render");
        assert_eq!(
            (
                pixmap_blue.data()[0],
                pixmap_blue.data()[1],
                pixmap_blue.data()[2],
                pixmap_blue.data()[3]
            ),
            (0, 0, 255, 255)
        );

        // Test multi-color SVG: fixed green rect + dynamic currentColor rect
        let multi_color_svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">
            <rect x="0" y="0" width="50" height="100" fill="#00ff00" />
            <rect x="50" y="0" width="50" height="100" fill="currentColor" />
        </svg>"##;
        let svg = SvgData::from_str_with_color(multi_color_svg, Color::from_rgba8(255, 0, 0, 255))
            .expect("Valid SVG");
        let pixmap = svg
            .render_to_pixmap(100, 100, ObjectFit::Fill)
            .expect("Render");
        // Left side is fixed green (0, 255, 0)
        assert_eq!(pixmap.pixel(25, 50).unwrap().green(), 255);
        assert_eq!(pixmap.pixel(25, 50).unwrap().red(), 0);
        // Right side is currentColor red (255, 0, 0)
        assert_eq!(pixmap.pixel(75, 50).unwrap().red(), 255);
        assert_eq!(pixmap.pixel(75, 50).unwrap().green(), 0);
    }

    #[test]
    fn test_svg_from_str_and_render() {
        let svg_str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">
            <circle cx="50" cy="50" r="40" fill="red" />
        </svg>"#;
        let svg = SvgData::from_str(svg_str).expect("Valid SVG");
        assert_eq!(svg.width, 100.0);
        assert_eq!(svg.height, 100.0);

        let pixmap = svg
            .render_to_pixmap(200, 200, ObjectFit::Contain)
            .expect("Render success");
        assert_eq!(pixmap.width(), 200);
        assert_eq!(pixmap.height(), 200);
        assert!(!pixmap.data().is_empty());
    }

    #[test]
    fn test_svg_text_is_rendered_with_system_fonts() {
        let mut db = resvg::usvg::fontdb::Database::new();
        db.load_system_fonts();
        if db.is_empty() {
            eprintln!("no system fonts available, skipping");
            return;
        }

        let svg_str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="40">
            <text x="4" y="30" font-family="sans-serif" font-size="28" fill="black">Hello</text>
        </svg>"#;
        let svg = SvgData::from_str(svg_str).expect("Valid SVG");
        let pixmap = svg
            .render_to_pixmap(120, 40, ObjectFit::Contain)
            .expect("Render success");
        let drawn = pixmap
            .data()
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|px| px[3] > 0)
            .count();
        assert!(drawn > 50, "expected text pixels, got {drawn}");
    }

    #[test]
    fn test_ghostscript_tiger_svg() {
        let tiger_path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/examples/assets/Ghostscript_Tiger.svg"
        );
        let svg = SvgData::from_file(tiger_path).expect("Load Ghostscript_Tiger.svg");
        assert_eq!(svg.width, 200.0);
        assert_eq!(svg.height, 200.0);

        let pixmap = svg
            .render_to_pixmap(400, 400, ObjectFit::Cover)
            .expect("Render tiger pixmap");
        assert_eq!(pixmap.width(), 400);
        assert_eq!(pixmap.height(), 400);

        // Verify that the rendered pixmap has non-transparent pixels
        let has_colored_pixels = pixmap.data().iter().any(|&b| b > 0);
        assert!(has_colored_pixels);
    }

    #[test]
    fn test_object_fit_modes() {
        let svg_str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 50">
            <rect width="100" height="50" fill="blue" />
        </svg>"#;
        let svg = SvgData::from_str(svg_str).expect("Valid SVG");

        for fit in [
            ObjectFit::Contain,
            ObjectFit::Cover,
            ObjectFit::Fill,
            ObjectFit::ScaleDown,
            ObjectFit::None,
        ] {
            let pixmap = svg.render_to_pixmap(300, 300, fit).expect("Render fit");
            assert_eq!(pixmap.width(), 300);
            assert_eq!(pixmap.height(), 300);
        }
    }

    #[test]
    fn test_svg_dynamic_styling() {
        let svg_raw = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">
            <rect x="10" y="10" width="80" height="80" />
        </svg>"#;

        // 1. Test fill override
        let red = Color::from_rgba8(255, 0, 0, 255);
        let svg_fill = SvgData::from_str(svg_raw).unwrap().with_fill(red).unwrap();
        let pixmap = svg_fill
            .render_to_pixmap(100, 100, ObjectFit::Fill)
            .unwrap();
        let center = pixmap.pixel(50, 50).unwrap();
        assert_eq!(
            (center.red(), center.green(), center.blue(), center.alpha()),
            (255, 0, 0, 255)
        );

        // 2. Test stroke override with stroke width
        let blue = Color::from_rgba8(0, 0, 255, 255);
        let svg_stroke = SvgData::from_str(svg_raw)
            .unwrap()
            .with_fill(Color::from_rgba8(0, 0, 0, 0))
            .unwrap()
            .with_stroke(blue, 10.0)
            .unwrap();
        let pixmap_stroke = svg_stroke
            .render_to_pixmap(100, 100, ObjectFit::Fill)
            .unwrap();
        // Border pixel (10, 50) is blue stroke
        let border = pixmap_stroke.pixel(10, 50).unwrap();
        assert_eq!(
            (border.red(), border.green(), border.blue(), border.alpha()),
            (0, 0, 255, 255)
        );
        // Center pixel (50, 50) is transparent because fill: none
        let center_empty = pixmap_stroke.pixel(50, 50).unwrap();
        assert_eq!(center_empty.alpha(), 0);

        // 3. Test comprehensive SvgStyle builder
        let style = SvgStyle::new()
            .fill(Color::from_rgba8(0, 255, 0, 255))
            .stroke(Color::from_rgba8(255, 255, 0, 255))
            .stroke_width(4.0);
        let svg_styled = SvgData::from_str_with_style(svg_raw, &style).unwrap();
        let pixmap_styled = svg_styled
            .render_to_pixmap(100, 100, ObjectFit::Fill)
            .unwrap();
        let styled_center = pixmap_styled.pixel(50, 50).unwrap();
        assert_eq!(
            (
                styled_center.red(),
                styled_center.green(),
                styled_center.blue(),
                styled_center.alpha()
            ),
            (0, 255, 0, 255)
        );
    }

    #[test]
    fn test_image_cache_deduplication() {
        let cache = ImageCache::new();
        let path = std::path::PathBuf::from("/virtual/test_image.png");
        let dummy = ImageData::from_rgba8(2, 2, vec![0; 16]).unwrap();

        cache.insert(path.clone(), dummy.clone());

        let retrieved = cache.get(&path).expect("Must retrieve cached image");
        assert_eq!(retrieved.id, dummy.id);
        assert_eq!(retrieved.width, 2);
        assert_eq!(retrieved.height, 2);

        cache.clear();
        assert!(cache.get(&path).is_none());
    }

    #[test]
    fn test_image_cache_lru_eviction() {
        let cache = ImageCache::new();
        // Set small limit: enough for ~2 small images (each 400 bytes pixels + ~32 bytes overhead)
        cache.set_max_bytes(1000);

        let p1 = std::path::PathBuf::from("/virtual/img1.png");
        let p2 = std::path::PathBuf::from("/virtual/img2.png");
        let p3 = std::path::PathBuf::from("/virtual/img3.png");

        let d1 = ImageData::from_rgba8(10, 10, vec![1; 400]).unwrap();
        let d2 = ImageData::from_rgba8(10, 10, vec![2; 400]).unwrap();
        let d3 = ImageData::from_rgba8(10, 10, vec![3; 400]).unwrap();

        cache.insert(p1.clone(), d1);
        cache.insert(p2.clone(), d2);

        // Access p1 so p2 becomes oldest
        let _ = cache.get(&p1);

        // Insert p3 -> should evict p2
        cache.insert(p3.clone(), d3);

        assert!(cache.get(&p1).is_some());
        assert!(cache.get(&p2).is_none(), "p2 should be evicted by LRU");
        assert!(cache.get(&p3).is_some());
        assert!(cache.current_bytes() <= 1000);
    }

    #[test]
    fn test_downscale_rgba8() {
        let original_pixels = vec![255u8; 100 * 100 * 4];
        let (w, h, scaled) = downscale_rgba8(100, 100, &original_pixels, 20, 20);

        assert_eq!(w, 20);
        assert_eq!(h, 20);
        assert_eq!(scaled.len(), 20 * 20 * 4);
        assert_eq!(scaled[0], 255);
    }

    #[test]
    fn test_downscale_diagonal_antialiasing() {
        // Draw a diagonal black/white split across a 50x50 image
        let mut original = vec![0u8; 50 * 50 * 4];
        for y in 0..50 {
            for x in 0..50 {
                let idx = (y * 50 + x) * 4;
                let val = if x >= y { 255 } else { 0 };
                original[idx] = val;
                original[idx + 1] = val;
                original[idx + 2] = val;
                original[idx + 3] = 255;
            }
        }

        // Downscale to 10x10
        let (w, h, scaled) = downscale_rgba8(50, 50, &original, 10, 10);
        assert_eq!(w, 10);
        assert_eq!(h, 10);

        // Pixels along the diagonal boundary must have intermediate anti-aliased values
        let diag_pixel_r = scaled[(5 * 10 + 5) * 4];
        assert!(
            diag_pixel_r > 0 && diag_pixel_r < 255,
            "Diagonal boundary must be smoothly anti-aliased, got: {diag_pixel_r}"
        );
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn test_image_cache_cancellation() {
        let cache = ImageCache::new();
        // The decode blocks on the pipe, so the load is still pending when checked.
        let stalled = cache::StalledImagePath::new("cancelling_test");
        let path = stalled.path().to_path_buf();

        let key = CacheKey {
            path: path.clone(),
            max_dim: Some((100, 100)),
        };

        cache.load_async_keyed::<fn(Result<ImageData, String>)>(key.clone(), None);
        assert!(cache.is_loading_path(&path));

        cache.cancel_load_path(&path);
        assert!(!cache.is_loading_path(&path));
        assert!(!cache.is_loading_keyed(&key));
    }

    #[test]
    fn test_downscale_aspect_ratios() {
        // 200x100 source downscaled to max 50x50 -> should be 50x25
        let src = vec![128u8; 200 * 100 * 4];
        let (w, h, dst) = downscale_rgba8(200, 100, &src, 50, 50);
        assert_eq!(w, 50);
        assert_eq!(h, 25);
        assert_eq!(dst.len(), 50 * 25 * 4);
        assert_eq!(dst[0], 128);

        // 100x200 source downscaled to max 50x50 -> should be 25x50
        let src2 = vec![64u8; 100 * 200 * 4];
        let (w2, h2, dst2) = downscale_rgba8(100, 200, &src2, 50, 50);
        assert_eq!(w2, 25);
        assert_eq!(h2, 50);
        assert_eq!(dst2.len(), 25 * 50 * 4);
        assert_eq!(dst2[0], 64);
    }

    #[test]
    fn test_cache_resolution_sufficiency_no_blurry_upscale() {
        let cache = ImageCache::new();
        let path = std::path::PathBuf::from("/virtual/resolution_test.png");

        // Seed with a low-res thumbnail (50x50)
        let thumb_50 = ImageData::from_rgba8(50, 50, vec![100; 50 * 50 * 4]).unwrap();
        cache.insert_keyed(
            CacheKey {
                path: path.clone(),
                max_dim: Some((50, 50)),
            },
            thumb_50.clone(),
        );

        // 1. A smaller request (25x25) CAN be satisfied by the 50x50 thumbnail
        let smaller_key = CacheKey {
            path: path.clone(),
            max_dim: Some((25, 25)),
        };
        assert!(cache.get_keyed(&smaller_key).is_some());

        // 2. A larger request (200x200) must NOT be satisfied by the 50x50 thumbnail (avoids blur)
        let larger_key = CacheKey {
            path: path.clone(),
            max_dim: Some((200, 200)),
        };
        assert!(cache.get_keyed(&larger_key).is_none());

        // 3. A full-resolution request (None) must NOT be satisfied by the thumbnail
        let full_key = CacheKey {
            path: path.clone(),
            max_dim: None,
        };
        assert!(cache.get_keyed(&full_key).is_none());

        // 4. If a 300x300 image is inserted, the 200x200 request is now satisfied with crisp quality
        let high_res_300 = ImageData::from_rgba8(300, 300, vec![200; 300 * 300 * 4]).unwrap();
        cache.insert_keyed(
            CacheKey {
                path: path.clone(),
                max_dim: Some((300, 300)),
            },
            high_res_300,
        );
        assert!(cache.get_keyed(&larger_key).is_some());
    }

    #[test]
    fn test_inherently_small_image_promoted_to_original() {
        let cache = ImageCache::new();
        let path = std::path::PathBuf::from("/virtual/small_icon.png");

        // Simulate decoding an inherently small 24x24 icon under a 100x100 request
        let icon_data = ImageData::from_rgba8(24, 24, vec![50; 24 * 24 * 4]).unwrap();
        // Since 24 < 100, worker loop saves under both Some((100, 100)) and None
        cache.insert_keyed(
            CacheKey {
                path: path.clone(),
                max_dim: Some((100, 100)),
            },
            icon_data.clone(),
        );
        cache.insert_keyed(
            CacheKey {
                path: path.clone(),
                max_dim: None,
            },
            icon_data.clone(),
        );

        // A subsequent request for 500x500 is immediately satisfied because the unscaled original
        // contains 100% of the pixels that exist in the file (scaled up by GPU anyway)
        let large_key = CacheKey {
            path: path.clone(),
            max_dim: Some((500, 500)),
        };
        let retrieved = cache
            .get_keyed(&large_key)
            .expect("Must return unscaled original");
        assert_eq!(retrieved.width, 24);
        assert_eq!(retrieved.height, 24);
    }

    #[test]
    fn test_svg_parse_cache_reuses_id_and_tree() {
        let svg_str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><circle cx="8" cy="8" r="6" fill="currentColor"/></svg>"#;
        let a = SvgData::from_str(svg_str).unwrap();
        let b = SvgData::from_str(svg_str).unwrap();
        assert_eq!(a.id, b.id);
        assert!(Arc::ptr_eq(&a.tree, &b.tree));

        let red = Color::from_rgba8(255, 0, 0, 255);
        let c = SvgData::from_str_with_color(svg_str, red).unwrap();
        let d = a.with_color(red).unwrap();
        assert_ne!(a.id, c.id);
        assert_eq!(c.id, d.id);
        assert!(Arc::ptr_eq(&c.tree, &d.tree));
    }

    #[test]
    fn test_generate_rgba8_mipmaps_even_and_odd() {
        let even = vec![200u8; 4 * 4 * 4];
        let even_mips = generate_rgba8_mipmaps(4, 4, &even);
        assert_eq!(even_mips.len(), 2);
        assert_eq!(
            (even_mips[0].0, even_mips[0].1, even_mips[0].2.len()),
            (2, 2, 16)
        );
        assert_eq!(
            (even_mips[1].0, even_mips[1].1, even_mips[1].2.len()),
            (1, 1, 4)
        );
        assert!(even_mips[1].2.iter().all(|&v| v == 200));

        let odd = vec![100u8; 3 * 5 * 4];
        let odd_mips = generate_rgba8_mipmaps(3, 5, &odd);
        assert_eq!(odd_mips.len(), 2);
        assert_eq!((odd_mips[0].0, odd_mips[0].1), (1, 2));
        assert_eq!((odd_mips[1].0, odd_mips[1].1), (1, 1));
        assert!(odd_mips.iter().all(|(_, _, p)| p.iter().all(|&v| v == 100)));
    }

    #[test]
    fn test_load_async_keyed_precomputes_mipmaps() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!("mtk_mipmap_async_{}.ppm", std::process::id()));
        // Write a tiny valid 4x4 PNG via zune-core/simple raw? Or use a valid PNG headerless? Let's write a 4x4 PPM or BMP or PNG!
        // zune-image supports PPM (P6)!
        let mut ppm = b"P6\n4 4\n255\n".to_vec();
        ppm.extend(std::iter::repeat_n(128u8, 4 * 4 * 3));
        std::fs::write(&path, ppm).unwrap();

        let cache = ImageCache::new();
        let (tx, rx) = std::sync::mpsc::channel();
        cache.load_async_keyed(
            CacheKey {
                path: path.clone(),
                max_dim: None,
            },
            Some(move |res| {
                let _ = tx.send(res);
            }),
        );
        let data = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap()
            .unwrap();
        assert!(data.mipmaps.get().is_some());
        assert_eq!(data.mipmaps().len(), 2);
        let _ = std::fs::remove_file(&path);
    }
}
