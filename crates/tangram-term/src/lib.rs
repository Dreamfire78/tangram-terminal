//! Headless terminal session for Tangram.
//!
//! A [`Terminal`] runs a program in a pseudo-terminal ([`tangram_pty`]) or another
//! data source ([`Backend`], e.g. an SSH channel), feeds its output into the
//! `alacritty_terminal` emulator on worker threads and offers everything a
//! frontend needs to draw it and to send input. The crate knows no
//! UI toolkit: colours are [`Rgb`], keys are [`Key`]/[`Modifiers`], positions
//! are cell coordinates; the frontend translates.
//!
//! # Modules
//!
//! * `backend` – data sources: [`Backend`], [`Starter`] (start again on
//!   [`Terminal::restart`]), [`PtyBackend`] / [`PtyStarter`] (local program),
//!   [`ChannelReader`], `TestBackend` (in memory, feature `test-support`); attach one with
//!   [`Terminal::with_backend`].
//! * `terminal` – [`Terminal`] (session, threads, input, mouse, selection,
//!   scrollback, resize, restart, restored text via
//!   [`Terminal::spawn_with_history`]), [`TermSize`], [`TermOptions`], [`History`],
//!   [`TermEvent`], [`TermError`].
//! * `snapshot` – [`Snapshot`]: the visible cells with resolved colours and
//!   attributes, cursor, selection marks, scroll position.
//! * `input` – pure encoders: [`encode_key`], [`encode_text`],
//!   [`encode_paste`], [`encode_mouse`] (xterm conventions).
//! * `color` – [`Rgb`] and the colour scheme [`Palette`].
//! * `osc7` – OSC 7 (working directory) detection, see [`parse_osc7_uri`].
//! * `osc133` – OSC 133 prompt marks (is a command running?), see [`PromptState`].
//! * `replay` – [`Replay`]: which output is old and played again (its queries get no answer).
//! * `shell_integration` – what a local shell needs to report its folder and prompt marks and to run `tt`: start
//!   arguments, environment variables and start files per shell ([`shell_integration::apply`]).
//! * `search` – [`SearchQuery`], [`SearchResult`], [`SearchMatch`]: search
//!   in scrollback and screen ([`Terminal::search`]), [`Viewport`].
//!
//! # Typical use
//!
//! ```no_run
//! use std::sync::Arc;
//! use tangram_term::{CommandSpec, Key, Modifiers, TermEvent, TermOptions, TermSize, Terminal};
//!
//! let waker = Arc::new(|| { /* ctx.request_repaint() */ });
//! let mut term = Terminal::spawn(
//!     CommandSpec::default_shell(),
//!     TermSize { rows: 24, cols: 80, cell_width: 9, cell_height: 18 },
//!     TermOptions::default(),
//!     waker,
//! )?;
//!
//! // Each frame:
//! for ev in term.drain_events() {
//!     match ev {
//!         TermEvent::Title(t) => { /* tab title */ let _ = t; }
//!         TermEvent::Exited(code) => { /* offer restart */ let _ = code; }
//!         _ => {}
//!     }
//! }
//! let snap = term.snapshot();         // short lock, then lock-free
//! for line in 0..snap.lines {
//!     for cell in snap.row(line) { /* draw cell.ch with cell.fg / cell.bg */ let _ = cell; }
//! }
//!
//! // Input:
//! if !term.send_key(Key::Char('c'), Modifiers::CTRL) { /* send the text event instead */ }
//! term.send_text("ls", false);
//! term.resize(TermSize { rows: 30, cols: 100, cell_width: 9, cell_height: 18 });
//! if !term.is_running() { term.restart()?; }
//! # Ok::<(), tangram_term::TermError>(())
//! ```

#![warn(missing_docs)]

mod backend;
mod color;
mod input;
mod osc133;
mod osc7;
mod replay;
mod search;
pub mod shell_integration;
mod snapshot;
mod terminal;

#[cfg(any(test, feature = "test-support"))]
pub use backend::TestBackend;
pub use backend::{Backend, ChannelReader, PtyBackend, PtyStarter, Starter};
pub use color::{Palette, Rgb};
pub use input::{
    Key, KeyMode, KeypadKey, Modifiers, MouseAction, MouseButton, MouseEncoding, MouseReport,
    encode_key, encode_mouse, encode_paste, encode_text, strip_paste_markers,
};
pub use osc7::parse_osc7_uri;
pub use osc133::{PromptMark, PromptState};
pub use replay::{Replay, split_replay};
pub use search::{BufferPos, SearchError, SearchMatch, SearchQuery, SearchResult, Viewport};
pub use snapshot::{Cell, CellAttrs, Cursor, CursorShape, Snapshot, Underline};
/// Re-exported from [`tangram_pty`]: what to start in the terminal.
pub use tangram_pty::CommandSpec;
pub use terminal::{
    CellPos, ExitStatus, History, InputLine, SelectionKind, Side, TermError, TermEvent,
    TermOptions, TermSize, Terminal, Waker,
};

pub(crate) use tangram_base::lock;
