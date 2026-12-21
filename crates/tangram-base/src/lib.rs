//! Basic building blocks used across the Tangram Terminal crates.
//!
//! This crate is the bottom layer of the workspace: it depends only on `std` (and `windows-sys` on Windows) and
//! on no other workspace crate, so every crate may use it.
//!
//! - [`replace_file`] / [`replace_file_with`] / [`commit_temp`]: replace a file atomically (data on disk before the
//!   rename, access rights of the replaced file kept, private files on Unix).
//! - [`lock`]: lock a mutex even after a holder panicked.
//! - [`Waker`]: the callback a background worker calls when it has something new for the UI.
//! - [`hex`]: lower-case hex encoding and strict decoding.
//! - [`netpath`]: whether a local path leads to another computer, decided without touching it.
//! - [`worker`]: background worker threads ([`worker::JobWorker`], [`worker::Pending`]), panic guard, joining with a
//!   time limit.
//! - [`wide`] (Windows): NUL-terminated UTF-16 strings for Win32 calls and back.

#![warn(missing_docs)]

pub mod hex;
pub mod netpath;
mod replace;
mod sync;
#[cfg(windows)]
pub mod wide;
pub mod worker;

pub use replace::{
    ReplaceOptions, Rights, Symlink, commit_temp, create_private_dirs, replace_file,
    replace_file_with, temp_sibling,
};
pub use sync::{Waker, lock};
