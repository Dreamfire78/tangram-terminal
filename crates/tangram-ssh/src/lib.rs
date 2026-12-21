//! Headless SSH connections for Tangram.
//!
//! Built on `russh` with the `ring` crypto backend. All network work runs on a small Tokio runtime
//! owned by [`SshManager`]; the public API is synchronous and never blocks the caller.
//!
//! * [`SshManager`] keeps one connection per target ([`ConnectionKey`]) and shares it between
//!   shells; state changes, prompts and banners arrive as [`SshEvent`]s.
//! * [`HostParams`] is the resolved host (from `~/.ssh/config` / `connections.toml`, resolved by
//!   the caller).
//! * [`ShellHandle`] is one shell channel with PTY: [`ShellReader`] (blocking `Read`) for the
//!   output, `write`, `resize`, `close`, exit status.
//! * [`ExecHandle`] is one exec channel without PTY on an existing connection (remote helper):
//!   binary stdin/stdout as [`ExecWriter`]/[`ExecReader`], stderr kept apart, exit status.
//! * [`known_hosts`] reads and changes `known_hosts` files compatible with OpenSSH.

#![warn(missing_docs)]

mod agent;
mod auth;
mod connection;
pub mod error;
mod exec;
mod keyfile;
pub mod known_hosts;
mod manager;
pub mod params;
mod ppk;
pub mod prompt;
mod read_ahead;
mod shell;
mod stored;

pub use error::{
    AgentProblem, AuthIssue, CredentialKind, DisconnectReason, HostKeyMismatch, KeyFileProblem,
    LostCause, NeedsInput, ProtocolIssue, SshWarning, StartError,
};
pub use exec::{
    ExecHandle, ExecOptions, ExecReader, ExecWriter, STDERR_LIMIT, Stderr, StderrUpdate,
};
pub use manager::{
    ConnState, ConnectionInfo, ConnectionKey, KeyApprovals, PromptPolicy, SshEvent, SshManager,
    Waker,
};
pub use params::{
    AuthMethod, ForeignKeyFile, HostParams, IdentityAgent, KeyOrigin, StrictHostKeyChecking,
    alias_with_host,
};
pub use prompt::{
    HostKeyDecision, KbdPrompt, PromptId, PromptKind, PromptRequest, Remember, Secret, StoredSource,
};
pub use shell::{
    OpenFailure, PtySize, ShellExit, ShellHandle, ShellOptions, ShellReader, ShellStatus,
    sanitize_banner,
};
