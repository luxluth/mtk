/// Who the app is to the system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct App {
    /// The name to show to people.
    pub name: &'static str,
    /// On Linux, the name of the app's `.desktop` file, without its extension.
    pub desktop_entry: &'static str,
    /// On Windows, the app's "AppUserModelID", such as `Company.App`. Windows
    /// finds the name and icon to show by the Start menu shortcut that has the
    /// same id.
    pub windows_id: &'static str,
}

impl App {
    /// Tells the system who the app is. Call it before any window opens:
    /// Windows puts a window on the taskbar under the id of that moment.
    ///
    /// Only Windows needs it; it does nothing elsewhere.
    pub fn register(&self) {
        #[cfg(target_os = "windows")]
        {
            use windows::{
                Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID, core::HSTRING,
            };

            // SAFETY: the string lives through the call.
            if let Err(e) =
                unsafe { SetCurrentProcessExplicitAppUserModelID(&HSTRING::from(self.windows_id)) }
            {
                log::warn!("cannot tell Windows who the app is: {e}");
            }
        }
    }
}
