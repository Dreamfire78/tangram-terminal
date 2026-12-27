//! `tangram-remote`: the remote helper (`tangram-helper`) on the targets of the SSH connections.
//!
//! - The program carries the Linux helpers (x86_64, aarch64) inside its executable ([`Catalog::embedded`]).
//! - After login, [`Helpers`] looks at the target over an exec channel (system, architecture, installed helper and
//!   its SHA-256), decides per connection setting ([`HelperPolicy`], [`decide`]) and offers, installs or updates
//!   the helper in `~/.tangram/bin/tangram-helper` (checked: size, SHA-256, `--version`; atomic rename).
//! - On first use it starts the helper, holds its protocol connection and starts it again after it ended.
//!
//! **Interface for the views**: per [`tangram_ssh::ConnectionKey`]
//! [`Helpers::state`] → [`HelperState`], [`Helpers::file_system`] / [`Helpers::system`] (stable objects that wait
//! for or start the helper), [`Helpers::ensure`], [`Helpers::install`] (counts as consent) and [`Helpers::home`].
//!
//! **Durable sessions**: [`SessionLinks`] gives a second helper connection per SSH connection
//! only for sessions.
//!
//! **Run as another user**: [`run_as::Launcher`] starts `tangram-helper --run-as` over `sudo` or
//! `su` on an exec channel, with the password sent only on the prompt and errors told apart without text.
//! [`Helpers`] runs such helpers per [`HelperKey`] (connection and [`RunAs`]): [`Helpers::run_as_state`]
//! → [`RunAsState`], [`Helpers::file_system_of`] / [`Helpers::system_of`], and for the user
//! [`Helpers::submit_password`], [`Helpers::retry_run_as`], [`Helpers::cancel`], [`Helpers::forget_password`].
//!
//! **Shells of `tt sudo` / `tt su`**: the program runs the output of every durable session through a [`MarkFilter`]
//! and gives the markers it finds to [`Helpers::shell_switched`]. The hub opens a bridge per shell ([`TargetShell`],
//! [`HelperEvent::Target`]); commands from there carry the shell, and [`HelperKey::as_user`] works over the bridge
//! while there is one.

#![warn(missing_docs)]

mod decide;
mod delegate;
mod embedded;
pub mod exec;
mod hub;
mod issue;
mod manage;
mod marks;
pub mod run_as;
pub mod script;
mod sessions;
mod state;
mod switch_shells;
pub mod term_as;

pub use decide::{Decision, decide};
pub use embedded::{Catalog, HelperBinary, normalize_arch, sha256_hex};
pub use hub::{
    DAEMON_STATUS_TTL, HelperKey, Helpers, Options, PasswordOutcome, RunAs, RunAsState,
    SubmitError, TargetShell, TargetShellChange, TargetShellId, Via, Waker,
};
pub use issue::{
    ForgetError, HelperFailure, NoticeKind, ProbeFault, RemoveError, RemoveKind, ScriptEnd,
    Unsupported,
};
pub use manage::{ManageError, session_is_running};
pub use marks::{Filtered, MarkFilter};
pub use script::{HelperDir, InstallError, Probe, Removed, Verified};
pub use sessions::{SessionLinkError, SessionLinks, shell_session_argv};
pub use state::{HelperEvent, HelperPolicy, HelperState, InstallPolicy, Offer, UpdatePolicy};
pub use switch_shells::SwitchShells;
