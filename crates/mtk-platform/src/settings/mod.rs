//! What the user has set on their desktop, for MTK's windows.
//!
//! ```no_run
//! use mtk::ui::widgets::{action_buttons, row, spacer};
//! use mtk::ui::{ButtonSide, View, ViewEventExt};
//! use mtk::{Theme, windowing::Window};
//!
//! #[derive(Clone)]
//! enum Msg {
//!     Theme(Option<Theme>),
//! }
//!
//! fn update(theme: &mut Option<Theme>, msg: Msg) {
//!     let Msg::Theme(new) = msg;
//!     *theme = new;
//! }
//!
//! fn view(_: &Option<Theme>) -> impl View<Option<Theme>, Message = Msg> + use<> {
//!     row((
//!         action_buttons().system_buttons(ButtonSide::Left),
//!         spacer(),
//!         action_buttons().system_buttons(ButtonSide::Right),
//!     ))
//!     .on_theme_changed(|_, theme| Some(Msg::Theme(theme)))
//! }
//!
//! let window = Window::with(None, update, view);
//! mtk_platform::settings::watch(window.system_handle());
//! window.present();
//! ```

use mtk::windowing::SystemHandle;

#[cfg(target_os = "linux")]
mod linux;

/// Tells a window the theme and the title bar buttons the user has set, now
/// and whenever they change, until it is gone.
///
/// It is for Linux, where they come from the desktop's settings portal; one
/// that a desktop does not have is not told. It does nothing elsewhere: MTK
/// hears of the theme by itself on Windows and macOS, which do not let the
/// buttons move.
pub fn watch(handle: SystemHandle) {
    #[cfg(target_os = "linux")]
    {
        let spawned = std::thread::Builder::new()
            .name("mtk-settings".to_string())
            .spawn(move || {
                if let Err(e) = linux::run(&handle) {
                    log::error!("the settings are no longer watched: {e}");
                }
            });
        if let Err(e) = spawned {
            log::error!("cannot watch the settings: {e}");
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = handle;
}
