//! What a desktop offers its apps beyond a window, behind one API for each
//! system.
//!
//! MTK itself does not depend on this crate, and this crate does not depend on
//! MTK: it calls a closure with what happens, which may well send a message
//! through a `WindowHandle`.
//!
//! Each part is a cargo feature, off by default:
//!
//! - `media`: the media keys, and the system's panel for what plays.

#[cfg(feature = "media")]
mod app;
#[cfg(feature = "media")]
pub mod media;

#[cfg(feature = "media")]
pub use app::App;
