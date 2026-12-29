//! What mtk asks of Windows itself: which edges of a window it has snapped to
//! the screen, to draw its frame, and to show the icon of the app.

use crate::TiledEdges;

/// A box on the screen, in physical pixels.
#[derive(Clone, Copy)]
struct Bounds {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

/// The edges of `window` that reach those of the `screen` it is snapped to.
/// Rounding may leave them a pixel short.
fn edges_at(window: Bounds, screen: Bounds) -> TiledEdges {
    let mut edges = TiledEdges::empty();
    edges.set(TiledEdges::LEFT, window.left <= screen.left + 1);
    edges.set(TiledEdges::TOP, window.top <= screen.top + 1);
    edges.set(TiledEdges::RIGHT, window.right >= screen.right - 1);
    edges.set(TiledEdges::BOTTOM, window.bottom >= screen.bottom - 1);
    edges
}

#[cfg(target_os = "windows")]
fn hwnd(window: &dyn winit::window::Window) -> Option<windows_sys::Win32::Foundation::HWND> {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(handle.hwnd.get() as _),
        _ => None,
    }
}

/// Has Windows draw a border and a shadow around `window`, and round its
/// corners. Returns `false` before Windows 11, which leaves them square.
#[cfg(target_os = "windows")]
pub(super) fn draw_system_frame(window: &dyn winit::window::Window) -> bool {
    use windows_sys::Win32::{
        Graphics::Dwm::{
            DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmExtendFrameIntoClientArea,
            DwmSetWindowAttribute,
        },
        UI::Controls::MARGINS,
    };

    let Some(hwnd) = hwnd(window) else {
        return false;
    };
    // Round corners come with a border and a shadow, but a snapped window has
    // none of the three. It keeps the last two if it has some system frame:
    // one pixel of it, under what the app draws.
    let margins = MARGINS {
        cxLeftWidth: 0,
        cxRightWidth: 0,
        cyTopHeight: 0,
        cyBottomHeight: 1,
    };
    // SAFETY: the handle is that of a live window. Without composition this
    // fails, and leaves the window as it is.
    unsafe { DwmExtendFrameIntoClientArea(hwnd, &margins) };

    let corners = DWMWCP_ROUND;
    // SAFETY: the handle is that of a live window, and the attribute is read
    // from a value of its type and size.
    let result = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            (&raw const corners).cast(),
            size_of_val(&corners) as u32,
        )
    };
    result >= 0
}

/// Gives `window` the icon of the program, if it has one. Without it, Windows
/// shows a generic icon in the preview of the taskbar and in Alt+Tab.
#[cfg(target_os = "windows")]
pub(super) fn use_program_icon(window: &dyn winit::window::Window) {
    use std::{os::windows::ffi::OsStrExt, sync::OnceLock};
    use windows_sys::Win32::UI::{
        Shell::ExtractIconExW,
        WindowsAndMessaging::{ICON_BIG, ICON_SMALL, SendMessageW, WM_SETICON},
    };

    // Every window shares them, for as long as the program runs.
    static ICONS: OnceLock<[isize; 2]> = OnceLock::new();
    let [big, small] = *ICONS.get_or_init(|| {
        let mut big = std::ptr::null_mut();
        let mut small = std::ptr::null_mut();
        if let Ok(path) = std::env::current_exe() {
            let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
            // SAFETY: the path ends with a zero, and both outputs have room
            // for the one icon asked for.
            unsafe { ExtractIconExW(path.as_ptr(), 0, &mut big, &mut small, 1) };
        }
        [big as isize, small as isize]
    });

    let Some(hwnd) = hwnd(window) else {
        return;
    };
    for (kind, icon) in [(ICON_BIG, big), (ICON_SMALL, small)] {
        if icon != 0 {
            // SAFETY: the handle is that of a live window, and the icon is
            // never destroyed.
            unsafe { SendMessageW(hwnd, WM_SETICON, kind as usize, icon) };
        }
    }
}

/// The edges on which `window` is snapped to the screen, less its taskbar.
#[cfg(target_os = "windows")]
pub(super) fn snapped_edges(window: &dyn winit::window::Window) -> TiledEdges {
    use windows_sys::Win32::{
        Foundation::RECT,
        Graphics::Gdi::{
            GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
        },
        UI::WindowsAndMessaging::GetWindowRect,
    };

    let Some(hwnd) = hwnd(window).filter(|&hwnd| is_arranged(hwnd)) else {
        return TiledEdges::empty();
    };

    let empty = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let mut rect = empty;
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        rcMonitor: empty,
        rcWork: empty,
        dwFlags: 0,
    };
    // SAFETY: the handle is that of a live window, and both outputs are valid
    // for writes, with `cbSize` set.
    let known = unsafe {
        GetWindowRect(hwnd, &mut rect) != 0
            && GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut info) != 0
    };
    if !known {
        return TiledEdges::empty();
    }
    let bounds = |r: RECT| Bounds {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    };
    edges_at(bounds(rect), bounds(info.rcWork))
}

/// Whether Windows arranged the window: snapped it, to a side or a corner.
#[cfg(target_os = "windows")]
fn is_arranged(hwnd: windows_sys::Win32::Foundation::HWND) -> bool {
    use std::sync::OnceLock;
    use windows_sys::{
        Win32::{
            Foundation::HWND,
            System::LibraryLoader::{GetModuleHandleW, GetProcAddress},
        },
        core::BOOL,
        s, w,
    };

    type IsWindowArranged = unsafe extern "system" fn(HWND) -> BOOL;
    // Windows 10 has it since version 1903: linking to it would keep the
    // program from starting on an older one.
    static FUNCTION: OnceLock<Option<IsWindowArranged>> = OnceLock::new();
    let function = FUNCTION.get_or_init(|| {
        // SAFETY: `user32.dll` stays loaded, and this is the signature that
        // its documentation gives for the function.
        unsafe {
            let user32 = GetModuleHandleW(w!("user32.dll"));
            GetProcAddress(user32, s!("IsWindowArranged"))
                .map(|f| std::mem::transmute::<_, IsWindowArranged>(f))
        }
    });
    // SAFETY: the handle is that of a live window.
    function.is_some_and(|f| unsafe { f(hwnd) } != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edges(left: i32, top: i32, right: i32, bottom: i32) -> TiledEdges {
        // A second screen on the left, with a taskbar at the bottom.
        let screen = Bounds {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1040,
        };
        edges_at(
            Bounds {
                left,
                top,
                right,
                bottom,
            },
            screen,
        )
    }

    #[test]
    fn a_snapped_window_is_tiled_where_it_meets_the_screen() {
        use TiledEdges as E;
        // Halves, a quarter, the middle of three columns.
        assert_eq!(edges(-1920, 0, -960, 1040), E::LEFT | E::TOP | E::BOTTOM);
        assert_eq!(edges(-960, 0, 0, 1040), E::RIGHT | E::TOP | E::BOTTOM);
        assert_eq!(edges(-1920, 0, -960, 520), E::LEFT | E::TOP);
        assert_eq!(edges(-1280, 0, -640, 1040), E::TOP | E::BOTTOM);
        // A pixel short, and a few past.
        assert_eq!(edges(-1919, 1, -960, 1039), E::LEFT | E::TOP | E::BOTTOM);
        assert_eq!(edges(-1927, 0, -953, 1047), E::LEFT | E::TOP | E::BOTTOM);
    }
}
