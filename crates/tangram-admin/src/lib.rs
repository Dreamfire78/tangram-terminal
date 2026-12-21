//! Shells as administrator.
//!
//! Tangram itself runs without admin rights. For an admin block it creates a named pipe, starts
//! `tangram.exe --admin-host <pipe id> <pid> <secret>` after a UAC prompt and talks to that helper over the pipe:
//! the helper runs the shell in a ConPTY and passes input, output, size changes and the end of the shell through.
//!
//! - [`proto`]: messages and the helper's command line (all platforms, tested everywhere).
//! - `win` (Windows): the pipe with its ACL, the checks of both sides ([`win::server`] for Tangram, [`win::host`]
//!   for the helper), the start with `runas` and [`win::is_elevated`].
//!
//! Other systems have no implementation yet (`pkexec`/`sudo` may follow); [`supported`] says so.

#![warn(missing_docs)]

pub mod proto;

#[cfg(windows)]
pub mod win;

/// Whether this system can start shells as administrator.
pub const fn supported() -> bool {
    cfg!(windows)
}
