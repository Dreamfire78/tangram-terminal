//! tangram patch (see TANGRAM-PATCH.md): the application sees every window event before egui
//! translates it, with the winit window it belongs to, and may swallow it.
//!
//! tangram uses this for the keyboard of a remote desktop block on Linux: it needs the physical
//! key (scancode) of every press and release, including modifier keys, before egui turns them
//! into its own key and text events (which carry no scancodes and are already translated by the
//! local keyboard layout).

use std::sync::OnceLock;

use winit::{event::WindowEvent, window::Window};

/// Called with every window event of every viewport before egui sees it. Returning `true`
/// swallows the event: egui gets nothing from it and no repaint is requested for it.
pub type WindowEventHook = fn(&Window, &WindowEvent) -> bool;

static HOOK: OnceLock<WindowEventHook> = OnceLock::new();

/// Sets the window event hook (once; later calls are ignored). Without it nothing changes.
pub fn set_window_event_hook(hook: WindowEventHook) {
    let _ = HOOK.set(hook);
}

/// Whether the hook swallows `event`.
pub(crate) fn swallowed(window: &Window, event: &WindowEvent) -> bool {
    HOOK.get().is_some_and(|hook| hook(window, event))
}
