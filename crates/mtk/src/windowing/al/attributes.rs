//! How a window is asked for: its size, title and decorations.

/// A window size in logical pixels, the units layout uses: a window asked
/// to be 680 × 440 covers 850 × 550 device pixels at a scale factor of 1.25.
#[derive(Debug, Clone, Copy)]
pub struct WindowDimension {
    pub width: u32,
    pub height: u32,
}

impl WindowDimension {
    pub fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }

    pub fn zero() -> Self {
        Self {
            width: 0,
            height: 0,
        }
    }
}

impl From<(u32, u32)> for WindowDimension {
    fn from((width, height): (u32, u32)) -> Self {
        WindowDimension::new(width, height)
    }
}

impl From<WindowDimension> for winit::dpi::Size {
    fn from(value: WindowDimension) -> Self {
        winit::dpi::Size::Logical(winit::dpi::LogicalSize::new(
            value.width as f64,
            value.height as f64,
        ))
    }
}

#[derive(Debug, Clone)]
pub struct WindowAttributes {
    pub resizable: bool,
    pub transparent: bool,
    pub blur: bool,
    pub decorations: bool,
    pub size: WindowDimension,
    pub min_size: Option<WindowDimension>,
    pub max_size: Option<WindowDimension>,
    pub title: String,
    /// Application id (Wayland `app_id`), used by compositors to match desktop
    /// entries and window rules. Ignored on platforms without an equivalent.
    pub app_id: String,
}

macro_rules! attr_fn {
    ($name:ident, $field:ident, $t:ty) => {
        pub fn $name(mut self: Self, value: $t) -> Self {
            self.$field = value;
            self
        }
    };
}

macro_rules! attr_fn_string {
    ($name:ident, $field:ident) => {
        pub fn $name<S: ToString>(mut self: Self, value: S) -> Self {
            self.$field = value.to_string();
            self
        }
    };
}

impl WindowAttributes {
    pub fn new() -> Self {
        Self::default()
    }

    attr_fn_string!(with_title, title);
    attr_fn!(with_resizable, resizable, bool);
    attr_fn!(with_transparency, transparent, bool);
    attr_fn!(with_blur, blur, bool);
    attr_fn!(with_decorations, decorations, bool);
    attr_fn!(with_size, size, WindowDimension);
    attr_fn!(with_min_size, min_size, Option<WindowDimension>);
    attr_fn!(with_max_size, max_size, Option<WindowDimension>);

    /// Alias for [`with_transparency`](Self::with_transparency).
    pub fn with_transparent(self, transparent: bool) -> Self {
        self.with_transparency(transparent)
    }

    /// Configures the window for client-side decorations (CSD): disables system
    /// decorations and enables per-pixel transparency for drop shadows and rounded corners.
    pub fn with_csd(mut self, csd: bool) -> Self {
        self.decorations = !csd;
        self.transparent = csd;
        self
    }

    attr_fn_string!(with_app_id, app_id);

    /// The size the window opens at: `size`, kept within `min_size` and
    /// `max_size`. A compositor that lets the app pick its first size (as
    /// GNOME does) does not apply them; it only does once the user resizes.
    pub(super) fn initial_size(&self) -> WindowDimension {
        let mut size = self.size;
        if let Some(max) = self.max_size {
            if max.width > 0 {
                size.width = size.width.min(max.width);
            }
            if max.height > 0 {
                size.height = size.height.min(max.height);
            }
        }
        if let Some(min) = self.min_size {
            size.width = size.width.max(min.width);
            size.height = size.height.max(min.height);
        }
        size
    }
}

impl Default for WindowAttributes {
    fn default() -> Self {
        Self {
            resizable: true,
            title: "MTK".to_string(),
            size: WindowDimension::new(800, 600),
            min_size: None,
            max_size: None,

            transparent: false,
            blur: false,
            decorations: false,

            app_id: "".to_string(),
        }
    }
}
