//! Language-neutral descriptions of what went wrong with a helper: the program words them in
//! the user's language; `Display` is English and for logs only.

use std::fmt;
use tangram_proto::HandshakeFault;

use crate::exec::ChannelEnd;

/// Why a target cannot get a helper (nothing is offered).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unsupported {
    /// Not Linux. `os` is empty if the target did not say.
    NotLinux {
        /// Name the target gave (`uname -s`).
        os: String,
    },
    /// An architecture without a helper build anywhere.
    UnknownArch {
        /// Architecture the target gave (`uname -m`).
        arch: String,
    },
    /// A known architecture, but this program carries no helper for it.
    NotBuilt {
        /// Architecture the target gave (`uname -m`).
        arch: String,
    },
}

impl fmt::Display for Unsupported {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Unsupported::NotLinux { os } if os.is_empty() => {
                write!(f, "the helper exists for Linux only (target: unknown)")
            }
            Unsupported::NotLinux { os } => {
                write!(f, "the helper exists for Linux only (target: {os})")
            }
            Unsupported::UnknownArch { arch } => {
                write!(f, "no helper for the architecture \"{arch}\"")
            }
            Unsupported::NotBuilt { arch } => {
                write!(
                    f,
                    "this Tangram Terminal version carries no helper for {arch}"
                )
            }
        }
    }
}

/// What a script (install, removal) did instead of the expected result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptEnd {
    /// Exit 0 without the confirmation line; `output` is the shortened stdout.
    NoConfirmation {
        /// The end of the script's stdout.
        output: String,
    },
    /// An unexpected exit code; `stderr` is shortened and may be empty.
    Code {
        /// Exit code of the script.
        code: u32,
        /// The end of the script's stderr; may be empty.
        stderr: String,
    },
    /// Killed, closed or the connection ended.
    Ended(ChannelEnd),
    /// Ended without any exit status.
    Silent,
}

impl fmt::Display for ScriptEnd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ScriptEnd::NoConfirmation { output } => write!(f, "no confirmation: {output}"),
            ScriptEnd::Code { code, stderr } if stderr.is_empty() => write!(f, "code {code}"),
            ScriptEnd::Code { code, stderr } => write!(f, "code {code}: {stderr}"),
            ScriptEnd::Ended(e) => e.fmt(f),
            ScriptEnd::Silent => f.write_str("ended without a status"),
        }
    }
}

/// Why looking at the target (the probe) failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeFault {
    /// No answer in time.
    NoAnswer,
    /// The channel ended without an exit code.
    Ended(ChannelEnd),
    /// The output was not a probe result (the start of it, shortened).
    Output(String),
    /// Nothing usable on stdout; the end of stderr, shortened (may be empty).
    Stderr(String),
}

/// Why removing the helper failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoveKind {
    /// The connection is not connected.
    NotConnected,
    /// The script did not end in time.
    Timeout,
    /// The folder is no valid absolute path (`$HOME` unset?); nothing was removed.
    BadDir {
        /// The folder as given to the script.
        dir: String,
    },
    /// The folder is a symbolic link; nothing was removed.
    Symlink {
        /// The folder as given to the script.
        dir: String,
    },
    /// The folder is no directory or belongs to someone else; nothing was removed.
    NotOwn {
        /// The folder as given to the script.
        dir: String,
    },
    /// Folders could not be removed completely; no process of the program runs any more.
    Left {
        /// The folders that are left (`, ` between them).
        dir: String,
    },
    /// Processes of this program could not be ended; nothing was removed.
    Processes {
        /// The processes that still run.
        pids: Vec<u32>,
    },
    /// The target has no `/proc`: the folder was removed, but whether processes still run is not known.
    Unchecked {
        /// The folder as given to the script.
        dir: String,
    },
    /// Another end of the script.
    Other(ScriptEnd),
    /// Durable sessions still run on the target (this many); nothing was removed.
    Busy {
        /// Number of durable sessions that still run.
        sessions: usize,
    },
    /// Whether durable sessions run could not be asked; nothing was removed.
    SessionsUnknown,
}

/// A failed removal of the helper from `host`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoveError {
    /// Host name as shown to the user.
    pub host: String,
    /// What went wrong.
    pub kind: RemoveKind,
}

impl fmt::Display for RemoveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let host = &self.host;
        match &self.kind {
            RemoveKind::NotConnected => write!(f, "not connected"),
            RemoveKind::Timeout => write!(f, "removing the helper on {host} timed out"),
            RemoveKind::BadDir { dir } => write!(f, "{dir} on {host} is not a valid path"),
            RemoveKind::Symlink { dir } => write!(f, "{dir} on {host} is a symbolic link"),
            RemoveKind::NotOwn { dir } => {
                write!(f, "{dir} on {host} is no folder or belongs to someone else")
            }
            RemoveKind::Left { dir } => {
                write!(f, "{dir} on {host} could not be removed completely")
            }
            RemoveKind::Processes { pids } => {
                write!(f, "processes {pids:?} on {host} could not be ended")
            }
            RemoveKind::Unchecked { dir } => {
                write!(
                    f,
                    "{dir} on {host} removed, processes not checked (no /proc)"
                )
            }
            RemoveKind::Other(e) => write!(f, "removing the helper on {host} failed ({e})"),
            RemoveKind::Busy { sessions } => {
                write!(f, "{sessions} durable sessions still run on {host}")
            }
            RemoveKind::SessionsUnknown => {
                write!(f, "the durable sessions on {host} could not be asked")
            }
        }
    }
}

impl std::error::Error for RemoveError {}

/// Why the helper of a connection is in the "failed" state (or why a notice reports an error).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HelperFailure {
    /// The installation failed; `dir` is the folder as shown.
    Install {
        /// Host name as shown to the user.
        host: String,
        /// Folder on the target the helper goes to, as shown.
        dir: String,
        /// What went wrong.
        error: crate::script::InstallError,
    },
    /// Looking at the target failed.
    Probe {
        /// Host name as shown to the user.
        host: String,
        /// What went wrong.
        fault: ProbeFault,
    },
    /// The helper ended several times in a row.
    CrashLoop {
        /// Host name as shown to the user.
        host: String,
    },
    /// No worker thread (`detail`: the operating system's message).
    NoThread {
        /// The operating system's message.
        detail: String,
    },
    /// The helper's channel could not be used.
    NotStarted,
    /// The handshake failed (as data, worded by the program).
    Handshake {
        /// Host name as shown to the user.
        host: String,
        /// What went wrong.
        fault: HandshakeFault,
    },
}

impl fmt::Display for HelperFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HelperFailure::Install { host, error, .. } => {
                write!(f, "installing the helper on {host} failed: {error}")
            }
            HelperFailure::Probe { host, fault } => match fault {
                ProbeFault::NoAnswer => write!(f, "{host} does not answer the helper check"),
                ProbeFault::Ended(e) => {
                    write!(f, "the helper on {host} could not be checked ({e})")
                }
                ProbeFault::Output(m) | ProbeFault::Stderr(m) => {
                    write!(f, "the helper on {host} could not be checked ({m})")
                }
            },
            HelperFailure::CrashLoop { host } => {
                write!(f, "the helper on {host} ended several times in a row")
            }
            HelperFailure::NoThread { detail } => write!(f, "no worker thread ({detail})"),
            HelperFailure::NotStarted => write!(f, "the helper could not be started"),
            HelperFailure::Handshake { host, fault } => write!(f, "{fault} (on {host})"),
        }
    }
}

/// A short message for the program ([`crate::HelperEvent::Notice`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoticeKind {
    /// An update waits for running durable sessions.
    Deferred {
        /// Host name as shown to the user.
        host: String,
    },
    /// The helper was installed (`update == false`) or replaced (`update == true`; `auto`: without asking).
    Installed {
        /// Host name as shown to the user.
        host: String,
        /// Folder on the target the helper went to, as shown.
        dir: String,
        /// A different version was replaced.
        update: bool,
        /// It was done without asking.
        auto: bool,
    },
    /// The installation failed.
    Failed(HelperFailure),
    /// A password that worked could not be stored.
    PasswordNotStored {
        /// Why storing failed.
        error: tangram_secrets::SecretError,
    },
}

/// Why [`crate::Helpers::forget_password`] failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForgetError {
    /// The key is the login user's: no switch of user.
    NoRunAs,
    /// The secret store refused.
    Store(tangram_secrets::SecretError),
}

impl fmt::Display for ForgetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ForgetError::NoRunAs => f.write_str("no user switch"),
            ForgetError::Store(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for ForgetError {}
