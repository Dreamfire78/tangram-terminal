//! Persistent state of tangram: the layout session, per-block scrollback text and small JSON state files
//! ([`JsonFile`]).
//!
//! No UI. The app passes the state folder (`tangram_config::Paths::state_dir`), loads once at
//! start with [`StateStore::load_session`] and then hands a [`StateStore`] to a [`StateWriter`],
//! which saves in the background.
//!
//! ```
//! use tangram_layout::{BlockSpec, Session};
//! use tangram_state::StateStore;
//!
//! # let dir = tangram_testutil::TestDir::new("state-doc");
//! let store = StateStore::open(&dir).unwrap();
//! let mut session = Session::new();
//! let w = session.new_window(None, BlockSpec::terminal("pwsh"));
//! store.save_session(&session).unwrap();
//! store.save_scrollback(w.block, "C:\\> dir\n").unwrap();
//!
//! let loaded = store.load_session().unwrap();
//! assert_eq!(loaded.session, session);
//! assert_eq!(store.load_scrollback(w.block).as_deref(), Some("C:\\> dir\n"));
//! # drop(store);
//! ```

#![warn(missing_docs)]

mod error;
mod fsutil;
mod json_file;
mod saved;
mod store;
mod writer;

pub use error::{IoAction, StateError, StateNotice};
pub use json_file::JsonFile;
pub use saved::{
    LoadedPart, SAVED_FORMAT, SavedEntry, SavedError, SavedKind, SavedStore, Unreadable, file_stem,
    same_name,
};
pub use store::{DEFAULT_SCROLLBACK_LIMIT, LoadOutcome, LoadSource, StateStore};
pub use writer::{DEFAULT_MIN_INTERVAL, StateWriter};

#[cfg(test)]
mod tests;
