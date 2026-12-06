//! The root viewport of eframe is not one of our windows: all windows are immediate viewports
//! drawn from its frame (see `app.rs`), so they all behave the same (any of them can be closed
//! first). The root must stay "visible" for eframe – a hidden root sleeps 10 ms after every
//! frame (eframe does this on every system where the window reports itself hidden; under X11
//! the windows then drew at about 10 instead of 40 frames per second) – so it is a 1×1 pixel
//! window far off-screen that is kept out of the taskbar, the window switcher and focus:
//!
//! - Windows: a tool window that cannot be activated (`root_ex_style`, kept by winguard.rs).
//! - X11: an override-redirect window. The window manager never sees it: no taskbar or switcher
//!   entry, no frame, no focus, and it stays where it is put (off-screen). Hints such as
//!   `_NET_WM_STATE_SKIP_TASKBAR` would leave it to each window manager (WSLg's ignores them
//!   and places the window on the screen).
//! - Wayland: a window cannot be hidden, placed or kept out of the switcher there. The root is
//!   never presented instead (patched egui-wgpu, `set_root_unshown`): a toplevel without content
//!   is not mapped, so it shows up nowhere. Its frames still run and draw the other windows.

use eframe::egui::ViewportBuilder;
use tangram_config::{APP_NAME, PRODUCT_NAME};

/// Where the root window sits (points). X11 coordinates are 16-bit and never negative on the
/// screen: -1000 points stay off-screen and in range up to a scale of 32 (-20000 wrapped around
/// to +25536 at scale 2).
#[cfg(not(windows))]
const OFF_SCREEN: [f32; 2] = [-1000.0, -1000.0];
#[cfg(windows)]
const OFF_SCREEN: [f32; 2] = [-20_000.0, -20_000.0];

/// The root window size (points). Not 1x1: under Wayland winit raises every window's minimum
/// size to at least 2x1, and `with_resizable(false)` pins the maximum to the initial size.
/// With 1x1 that gave min 2x1 > max 1x1, which KWin rejects with a protocol error.
/// 2x2 keeps min <= max everywhere; the window is off-screen and invisible anyway.
const ROOT_SIZE: [f32; 2] = [2.0, 2.0];

/// The root viewport: tiny, undecorated, off-screen, not in the taskbar.
pub fn root_builder() -> ViewportBuilder {
    // The program name: data.
    let builder = tangram_i18n_egui::with_title(
        ViewportBuilder::default(),
        tangram_i18n::Text::data(PRODUCT_NAME),
    )
    .with_app_id(APP_NAME)
    .with_inner_size(ROOT_SIZE)
    .with_position(OFF_SCREEN)
    .with_decorations(false)
    .with_resizable(false)
    .with_active(false)
    .with_taskbar(false);
    // X11 only (winit ignores both under Wayland).
    #[cfg(target_os = "linux")]
    let builder = builder
        .with_override_redirect(true)
        .with_window_type(eframe::egui::X11WindowType::Utility);
    match crate::logo::window_icon() {
        Some(icon) => builder.with_icon(icon),
        None => builder,
    }
}

/// The extended window style of the root window: a tool window that cannot be activated
/// (not in Alt+Tab, never gets the focus; window managers such as FancyZones leave tool
/// windows alone). winit rewrites the extended style from its own flags now and then; the
/// window guard (winguard.rs) applies this to every such change.
#[cfg(windows)]
pub fn root_ex_style(style: u32) -> u32 {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    };
    (style | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) & !WS_EX_APPWINDOW
}

/// Keeps the root window out of Alt+Tab and away from the keyboard focus (tool window that
/// cannot be activated).
#[cfg(windows)]
pub fn hide_from_switcher(cc: &eframe::CreationContext<'_>) {
    use eframe::wgpu::rwh::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetWindowLongPtrW, SetWindowLongPtrW,
    };

    let Ok(handle) = cc.window_handle() else {
        return;
    };
    let RawWindowHandle::Win32(h) = handle.as_raw() else {
        return;
    };
    let hwnd = h.hwnd.get() as windows_sys::Win32::Foundation::HWND;
    // SAFETY: `hwnd` is the live root window of this process (borrowed from eframe for the
    // duration of this call); changing its extended style has no memory-safety implications.
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, root_ex_style(style) as isize);
    }
}

/// Wayland: the root is never presented, so it is never mapped (see the top of this file). X11:
/// nothing to do (override-redirect from the start). Before the first frame.
#[cfg(not(windows))]
pub fn hide_from_switcher(_cc: &eframe::CreationContext<'_>) {
    if crate::winsys::current() == crate::winsys::WinSys::Wayland {
        eframe::egui_wgpu::set_root_unshown(true);
    }
}

#[cfg(test)]
mod size_tests {
    use super::*;

    /// What winit does under Wayland: the minimum is at least 2x1; a non-resizable window gets
    /// min = max = its size.
    #[test]
    fn root_window_min_size_is_not_above_max_size() {
        let b = root_builder();
        assert_eq!(b.resizable, Some(false));
        let Some(size) = b.inner_size else {
            panic!("root size expected")
        };
        let min = b.min_inner_size.unwrap_or_default();
        let (min_w, min_h) = (min.x.max(2.0), min.y.max(1.0));
        let (max_w, max_h) = (
            b.max_inner_size.map_or(size.x, |m| m.x),
            b.max_inner_size.map_or(size.y, |m| m.y),
        );
        assert!(min_w <= max_w && min_h <= max_h, "min > max: {size:?}");
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        WS_EX_ACCEPTFILES, WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_WINDOWEDGE,
    };

    #[test]
    fn root_style_is_a_tool_window_that_cannot_be_activated() {
        // What winit wrote over the style.
        let winit = WS_EX_APPWINDOW | WS_EX_WINDOWEDGE | WS_EX_ACCEPTFILES;
        let s = root_ex_style(winit);
        assert_eq!(s & WS_EX_APPWINDOW, 0);
        assert_ne!(s & WS_EX_TOOLWINDOW, 0);
        assert_ne!(s & WS_EX_NOACTIVATE, 0);
        assert_eq!(
            s & (WS_EX_WINDOWEDGE | WS_EX_ACCEPTFILES),
            WS_EX_WINDOWEDGE | WS_EX_ACCEPTFILES
        );
        assert_eq!(root_ex_style(s), s);
    }
}
