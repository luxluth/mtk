//! What a desktop offers its apps beyond a window, behind one API for each
//! system.
//!
//! MTK itself does not depend on this crate.
//!
//! Each part is a cargo feature, off by default:
//!
//! - `media`: the media keys, and the system's panel for what plays. It does
//!   without MTK.
//! - `settings`: the theme and the title bar buttons the user has set, for
//!   MTK's windows.

#[cfg(feature = "media")]
mod app;
#[cfg(feature = "media")]
pub mod media;
#[cfg(feature = "settings")]
pub mod settings;

#[cfg(feature = "media")]
pub use app::App;
