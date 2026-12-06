//! The window system the program's windows use. On Linux winit picks X11 or Wayland at start; what the
//! program may do with its windows depends on it:
//!
//! - X11: the pointer, the monitors and window positions can be asked for and set (`x11.rs`).
//! - Wayland: a client knows neither where its windows are nor where the pointer is outside of them, and
//!   cannot place its windows. Positions are neither saved nor set there; the desktop moves a detached
//!   window by its block title (`undock::header_drag_mode`), and a block or tab dropped outside its window opens
//!   in a new window the desktop places (`TangramApp::wait_for_enter`, `drop_outside`).
//!
//! Decided once from the root window's handle, not from `DISPLAY`/`WAYLAND_DISPLAY`: in a Wayland session
//! `DISPLAY` is usually set as well (Xwayland), but our windows are not X11 windows there.

/// The window system of this run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WinSys {
    #[cfg_attr(not(windows), allow(dead_code))]
    Windows,
    X11,
    Wayland,
    /// Not known yet (before the root window exists) or another system.
    #[cfg_attr(windows, allow(dead_code))]
    Other,
}

#[cfg(target_os = "linux")]
static CURRENT: std::sync::OnceLock<WinSys> = std::sync::OnceLock::new();

/// Once, when eframe has created the root window.
#[cfg(target_os = "linux")]
pub(crate) fn init(cc: &eframe::CreationContext<'_>) {
    use eframe::wgpu::rwh::{HasWindowHandle, RawWindowHandle};
    let sys = match cc.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Xlib(_) | RawWindowHandle::Xcb(_)) => WinSys::X11,
        Ok(RawWindowHandle::Wayland(_)) => WinSys::Wayland,
        _ => WinSys::Other,
    };
    let _ = CURRENT.set(sys);
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn init(_cc: &eframe::CreationContext<'_>) {}

/// The window system of this run.
pub(crate) fn current() -> WinSys {
    #[cfg(windows)]
    {
        WinSys::Windows
    }
    #[cfg(target_os = "linux")]
    {
        CURRENT.get().copied().unwrap_or(WinSys::Other)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        WinSys::Other
    }
}

/// The windows are X11 windows (Linux).
pub(crate) fn is_x11() -> bool {
    current() == WinSys::X11
}

/// Whether the program can know and set where its windows are (not on Wayland).
pub(crate) fn has_positions() -> bool {
    current() != WinSys::Wayland
}
