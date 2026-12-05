//! The root viewport of eframe is not one of our windows: all windows are immediate viewports
//! drawn from its frame (see `app.rs`), so they all behave the same (any of them can be closed
//! first). The root must stay "visible" for eframe – a hidden root sleeps 10 ms after every
//! frame on Windows – so it is a 1×1 pixel window far off-screen that is kept out of the
//! taskbar, Alt+Tab and focus.

use eframe::egui::ViewportBuilder;
use tangram_config::{APP_NAME, PRODUCT_NAME};

/// The root viewport: tiny, undecorated, off-screen, not in the taskbar.
pub fn root_builder() -> ViewportBuilder {
    // The program name: data.
    let builder = tangram_i18n_egui::with_title(
        ViewportBuilder::default(),
        tangram_i18n::Text::data(PRODUCT_NAME),
    )
    .with_app_id(APP_NAME)
    .with_inner_size([1.0, 1.0])
    .with_position([-20_000.0, -20_000.0])
    .with_decorations(false)
    .with_resizable(false)
    .with_active(false)
    .with_taskbar(false);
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

#[cfg(not(windows))]
pub fn hide_from_switcher(_cc: &eframe::CreationContext<'_>) {
    // Linux (later): the root is off-screen and skips the taskbar; window managers that still
    // list it need a hint (e.g. _NET_WM_STATE_SKIP_PAGER) – to be checked with the Linux port.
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
