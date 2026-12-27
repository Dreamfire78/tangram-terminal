//! Durable sessions: shells that outlive the SSH connection, held by a session daemon per user and
//! host (`tangram-helper session-daemon`, Unix only) and reached through the helper of the connection.
//!
//! - `ring`, `modes`, `core`, `server`, `router`: platform-neutral (tested on every host): output ring, mode
//!   track, the daemon's session table, the daemon's protocol side and the helper's forwarding.
//! - `switch_prompt`: whether a `tt sudo` / `tt su` waits for a password.
//! - `unix`: PTYs, the socket in `~/.tangram/run/<host>/` with its checks, starting and running the daemon.

pub mod core;
/// In-process daemon for tests of this crate and of the program (dropped from the binary as unused code).
#[doc(hidden)]
pub mod fake;
pub mod logind;
pub mod modes;
pub mod paths;
pub mod ring;
pub mod router;
pub mod server;

#[cfg(unix)]
mod switch_prompt;
#[cfg(unix)]
pub mod unix;
