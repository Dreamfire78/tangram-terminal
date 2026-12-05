//! The mouse pointer on the screen, read from the system (not from a window's events).
//!
//! Moving a detached window by its block title moves the window under the pointer, so
//! window-relative pointer events of that window do not give a stable screen position, and
//! the window may be hidden while it is over another window. Where the system can be asked,
//! the drag reads pointer and button from it; elsewhere these return `None` and the drag works
//! from the window's events (the window then moves when the button is released).

use eframe::egui::Pos2;

/// The pointer in physical screen pixels.
#[cfg(windows)]
pub(crate) fn screen_pos() -> Option<Pos2> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;
    let mut p = POINT { x: 0, y: 0 };
    // SAFETY: writes into the local POINT only.
    let ok = unsafe { GetCursorPos(&mut p) } != 0;
    ok.then(|| Pos2::new(p.x as f32, p.y as f32))
}

#[cfg(not(windows))]
pub(crate) fn screen_pos() -> Option<Pos2> {
    None
}

/// Whether the primary mouse button is held right now (left, or right if swapped).
#[cfg(windows)]
pub(crate) fn primary_down() -> Option<bool> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_SWAPBUTTON};
    // SAFETY: plain queries without pointers.
    let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
    let key = if swapped { VK_RBUTTON } else { VK_LBUTTON };
    // SAFETY: as above.
    let state = unsafe { GetAsyncKeyState(i32::from(key)) };
    Some((state as u16) & 0x8000 != 0)
}

#[cfg(not(windows))]
pub(crate) fn primary_down() -> Option<bool> {
    None
}
