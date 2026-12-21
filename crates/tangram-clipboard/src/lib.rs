//! The system clipboard (text) behind the shape of `arboard::Clipboard`: `Clipboard::new()`, `set_text`, `get_text`.
//!
//! Windows, macOS and X11 use `arboard`. On **Wayland** `arboard` would go through Xwayland (and have no clipboard
//! without it), so the window's own Wayland connection serves the clipboard instead (`smithay-clipboard`). The
//! program tells which one applies once, at start, with [`init`]; every [`Clipboard`] handle follows that.

#![warn(missing_docs)]

use std::borrow::Cow;
use std::fmt;

/// Why the clipboard could not be read or written.
#[derive(Debug)]
pub struct Error {
    message: String,
    busy: bool,
}

impl Error {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            busy: false,
        }
    }

    /// Another program holds the clipboard right now; trying again shortly may work.
    pub fn is_busy(&self) -> bool {
        self.busy
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

impl From<arboard::Error> for Error {
    fn from(e: arboard::Error) -> Self {
        Self {
            busy: matches!(e, arboard::Error::ClipboardOccupied),
            message: e.to_string(),
        }
    }
}

/// Which clipboard service is used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    /// The Wayland connection of the window.
    Wayland,
    /// The platform's own clipboard (Windows, X11, macOS) through `arboard`.
    System,
}

#[cfg(unix)]
mod wayland {
    use std::sync::{Mutex, OnceLock};

    static CLIPBOARD: OnceLock<Mutex<smithay_clipboard::Clipboard>> = OnceLock::new();

    pub(crate) fn active() -> bool {
        CLIPBOARD.get().is_some()
    }

    /// Starts the clipboard on the connection behind `display`.
    ///
    /// # Safety
    /// `display` must be the `wl_display` of a Wayland connection that stays alive until the process ends.
    pub(crate) unsafe fn start(display: *mut std::ffi::c_void) {
        // SAFETY: the caller guarantees the display pointer.
        let cb = unsafe { smithay_clipboard::Clipboard::new(display) };
        let _ = CLIPBOARD.set(Mutex::new(cb));
    }

    pub(crate) fn with<R>(f: impl FnOnce(&smithay_clipboard::Clipboard) -> R) -> Option<R> {
        let guard = tangram_base::lock(CLIPBOARD.get()?);
        Some(f(&guard))
    }
}

/// Chooses the clipboard service for the window `display` belongs to: Wayland uses the window's connection,
/// anything else `arboard`. Call once at start, before the first [`Clipboard`] is used; later calls change nothing.
pub fn init(display: &impl raw_window_handle_trait::HasDisplayHandle) -> Backend {
    #[cfg(unix)]
    if let Ok(handle) = display.display_handle()
        && let raw_window_handle::RawDisplayHandle::Wayland(h) = handle.as_raw()
    {
        // SAFETY: winit keeps the connection of the window open until the process ends; the handle points at it.
        unsafe { wayland::start(h.display.as_ptr()) };
    }
    #[cfg(not(unix))]
    let _ = display;
    backend()
}

/// The service in use.
pub fn backend() -> Backend {
    #[cfg(unix)]
    if wayland::active() {
        return Backend::Wayland;
    }
    Backend::System
}

/// A handle to the system clipboard.
pub struct Clipboard {
    /// `None` on Wayland (nothing to hold).
    system: Option<arboard::Clipboard>,
}

impl Clipboard {
    /// A handle; fails where the platform has no clipboard (e.g. no X11 connection).
    pub fn new() -> Result<Self, Error> {
        if backend() == Backend::Wayland {
            return Ok(Self { system: None });
        }
        Ok(Self {
            system: Some(arboard::Clipboard::new()?),
        })
    }

    /// Puts `text` on the clipboard.
    pub fn set_text<'a, T: Into<Cow<'a, str>>>(&mut self, text: T) -> Result<(), Error> {
        let text = text.into();
        match &mut self.system {
            Some(cb) => Ok(cb.set_text(text)?),
            None => store_wayland(text.into_owned()),
        }
    }

    /// The text on the clipboard.
    pub fn get_text(&mut self) -> Result<String, Error> {
        match &mut self.system {
            Some(cb) => Ok(cb.get_text()?),
            None => load_wayland(),
        }
    }
}

#[cfg(unix)]
fn store_wayland(text: String) -> Result<(), Error> {
    wayland::with(|cb| cb.store(text)).ok_or_else(|| Error::new("no Wayland clipboard"))
}

#[cfg(unix)]
fn load_wayland() -> Result<String, Error> {
    wayland::with(|cb| cb.load())
        .ok_or_else(|| Error::new("no Wayland clipboard"))?
        .map_err(|e| Error::new(e.to_string()))
}

#[cfg(not(unix))]
fn store_wayland(_text: String) -> Result<(), Error> {
    Err(Error::new("no Wayland clipboard"))
}

#[cfg(not(unix))]
fn load_wayland() -> Result<String, Error> {
    Err(Error::new("no Wayland clipboard"))
}

/// The display handle trait, so the callers need no dependency of their own on `raw-window-handle`.
#[cfg(unix)]
mod raw_window_handle_trait {
    pub use raw_window_handle::HasDisplayHandle;
}

#[cfg(not(unix))]
mod raw_window_handle_trait {
    /// Stands in for `raw_window_handle::HasDisplayHandle` where no Wayland exists: every type is accepted.
    pub trait HasDisplayHandle {}
    impl<T: ?Sized> HasDisplayHandle for T {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_init_the_system_clipboard_is_used() {
        assert_eq!(backend(), Backend::System);
    }
}
