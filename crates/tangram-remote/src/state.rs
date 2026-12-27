//! What the program knows about the helper of one SSH connection ([`HelperState`]), the per-connection settings
//! ([`HelperPolicy`]) and the messages for the program ([`HelperEvent`]).

use std::fmt;

use crate::issue::{HelperFailure, NoticeKind, Unsupported};

/// State of the helper on one connection. Cheap to clone; ask [`crate::Helpers::state`] at any time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HelperState {
    /// The connection is set to "never" (`helper = false`): nothing is checked, offered or started.
    Off,
    /// The SSH connection is not connected (yet or any more).
    NotConnected,
    /// Looking at the target: system, architecture, installed helper.
    Checking,
    /// The target cannot get a helper: not Linux, an architecture without a build, or this program carries no
    /// helper. Nothing is offered.
    Unsupported(Unsupported),
    /// No helper (`update == false`) or a different version (`update == true`) is installed, and the user has to
    /// agree first ([`crate::Helpers::install`]).
    NeedsInstall {
        /// `true`: a different version is installed; `false`: none is.
        update: bool,
    },
    /// Copying the helper to the target.
    Installing,
    /// Installed and current; started on first use.
    Idle,
    /// Starting it and waiting for its handshake.
    Starting,
    /// Running. `generation` grows with every start: streams (watch, follow, subscribe) of an older generation
    /// have ended and must be opened again.
    Ready {
        /// Number of the start; grows with every start.
        generation: u64,
    },
    /// Checking, installing or starting failed. [`crate::Helpers::retry`] or a new connection tries again.
    Failed(HelperFailure),
}

impl HelperState {
    /// Whether the helper runs.
    pub fn is_ready(&self) -> bool {
        matches!(self, HelperState::Ready { .. })
    }

    /// Something is going on that will end by itself (checking, installing, starting).
    pub fn is_busy(&self) -> bool {
        matches!(
            self,
            HelperState::Checking | HelperState::Installing | HelperState::Starting
        )
    }
}

/// English text for logs and diagnostics (the program words the state itself).
impl fmt::Display for HelperState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HelperState::Off => f.write_str("the helper is switched off for this remote host"),
            HelperState::NotConnected => f.write_str("not connected"),
            HelperState::Checking => f.write_str("checking the helper on the target"),
            HelperState::Unsupported(u) => u.fmt(f),
            HelperState::NeedsInstall { update: false } => {
                f.write_str("the helper is not installed on the target")
            }
            HelperState::NeedsInstall { update: true } => {
                f.write_str("another version of the helper is installed on the target")
            }
            HelperState::Installing => f.write_str("copying the helper to the target"),
            HelperState::Idle => f.write_str("helper ready (starts on demand)"),
            HelperState::Starting => f.write_str("helper starting"),
            HelperState::Ready { .. } => f.write_str("helper running"),
            HelperState::Failed(e) => e.fmt(f),
        }
    }
}

/// Whether the helper may be installed on a connection (`helper` in `connections.toml`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InstallPolicy {
    /// Not decided yet (`helper` not set): offer it when connecting.
    #[default]
    Ask,
    /// The user agreed once (`helper = true`): installing and updating follow [`UpdatePolicy`].
    Allowed,
    /// "Never for this remote host" (`helper = false`).
    Never,
}

impl InstallPolicy {
    /// From the `helper` field of the connection.
    pub fn from_setting(helper: Option<bool>) -> Self {
        match helper {
            None => InstallPolicy::Ask,
            Some(true) => InstallPolicy::Allowed,
            Some(false) => InstallPolicy::Never,
        }
    }
}

/// How a different version on the target is handled once the user agreed (`helper_update`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UpdatePolicy {
    /// Replace it without asking and show a short message (default).
    #[default]
    Auto,
    /// Ask every time.
    Ask,
}

/// The settings of one connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HelperPolicy {
    /// Whether the helper may be installed.
    pub install: InstallPolicy,
    /// Whether a different installed version may be replaced.
    pub update: UpdatePolicy,
}

/// The question shown in the SSH blocks of a connection ([`crate::Helpers::offer`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    /// A different version is installed (else: none).
    pub update: bool,
    /// Size of the binary in bytes.
    pub size: u64,
}

/// Messages for the program; fetch them with [`crate::Helpers::drain_events`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HelperEvent {
    /// A short message, e.g. after an automatic update. `error`: show as error.
    Notice {
        /// The connection the notice is about.
        key: tangram_ssh::ConnectionKey,
        /// What happened.
        kind: NoticeKind,
        /// Show it as an error.
        error: bool,
    },
    /// The user agreed (install/update from the question or a view) and the installation worked: store
    /// `helper = true` for the connection. A failed installation stores nothing (no automatic retries).
    Consented {
        /// The connection the helper was installed on.
        key: tangram_ssh::ConnectionKey,
    },
    /// The user ran `tt view` / `tt edit` in a shell of this connection. The helper has checked the path
    /// (absolute, POSIX, exists); the program opens a view of the **connection's** files, nothing else.
    Shell {
        /// The connection the shell belongs to.
        key: tangram_ssh::ConnectionKey,
        /// What the user asked for.
        event: tangram_proto::shell::ShellEvent,
        /// The shell of `tt sudo` / `tt su` it came from: the view works as that user
        /// ([`crate::HelperKey::as_user`]), and an output stream is taken over its bridge
        /// ([`crate::Helpers::target_connection`]). `None`: a shell of the login user.
        target: Option<crate::TargetShell>,
    },
    /// A shell of `tt sudo` / `tt su` in a durable session came or went ([`crate::Helpers::target_shells`] lists
    /// those with a bridge).
    Target {
        /// The connection of the session.
        key: tangram_ssh::ConnectionKey,
        /// The shell.
        shell: crate::TargetShell,
        /// What happened.
        change: crate::TargetShellChange,
    },
    /// `tt sudo` / `tt su` in a durable session asks for a password (seen in the live output). Only a claim of the output:
    /// the session daemon checks kind and target before it writes a password. The same `nonce` again: sudo refused
    /// the one before.
    Prompt {
        /// The connection of the session.
        key: tangram_ssh::ConnectionKey,
        /// ID of the session.
        session: String,
        /// Kind and target.
        prompt: tangram_proto::switch::Prompt,
    },
}
