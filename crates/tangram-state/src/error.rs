//! Error and notice types of the crate. They are structured kinds; `Display` is English (logs, tests). The app
//! words them for the user from its catalogs.

use std::fmt;
use std::path::{Path, PathBuf};

/// What was attempted when a file operation failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IoAction {
    /// Writing a file.
    Write,
    /// Renaming a file onto its target.
    RenameTo,
    /// Creating a folder.
    Create,
    /// Reading a file or folder.
    Read,
    /// Deleting a file.
    Remove,
}

/// Errors of the state store.
#[derive(Debug)]
pub enum StateError {
    /// A file operation failed.
    Io {
        /// What was attempted.
        action: IoAction,
        /// The file or folder concerned.
        path: PathBuf,
        /// The underlying error.
        source: std::io::Error,
    },
    /// Serialising the session failed.
    Serialize(serde_json::Error),
    /// Another instance owns the state folder; this store may only read.
    InUse,
}

impl StateError {
    pub(crate) fn io(action: IoAction, path: &Path, source: std::io::Error) -> Self {
        Self::Io {
            action,
            path: path.to_path_buf(),
            source,
        }
    }
}

impl fmt::Display for StateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io {
                action,
                path,
                source,
            } => {
                let what = match action {
                    IoAction::Write => "writing",
                    IoAction::RenameTo => "renaming to",
                    IoAction::Create => "creating",
                    IoAction::Read => "reading",
                    IoAction::Remove => "deleting",
                };
                write!(f, "{what} {} failed: {source}", path.display())
            }
            Self::Serialize(e) => write!(f, "the session could not be serialized: {e}"),
            Self::InUse => write!(
                f,
                "the state folder is in use by another instance; nothing is saved"
            ),
        }
    }
}

impl std::error::Error for StateError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Serialize(e) => Some(e),
            Self::InUse => None,
        }
    }
}

/// A hint for the user about loading the session ([`crate::LoadOutcome::notices`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StateNotice {
    /// The session file was missing; the backup was restored.
    BackupRestored,
    /// The session file was unusable; the backup was loaded instead (the last changes may be missing).
    BackupLoadedInstead,
    /// Neither file was usable; started with an empty session.
    NothingRestorable,
    /// The session was written by a newer program version; saving may lose data.
    NewerVersion,
    /// The session was inconsistent; this many problems were repaired.
    Repaired(usize),
    /// An unusable file was moved aside.
    Quarantined {
        /// File name.
        file: String,
        /// What was wrong (the parser's description).
        why: String,
        /// Where it was kept.
        kept_as: PathBuf,
    },
    /// An unusable file could not be moved aside.
    QuarantineFailed {
        /// File name.
        file: String,
        /// What was wrong (the parser's description).
        why: String,
        /// Why moving failed.
        error: String,
    },
    /// The folder is in use by another instance (process id); this one does not save.
    InUse {
        /// Process id of the other instance.
        pid: u32,
    },
}

impl fmt::Display for StateNotice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BackupRestored => {
                write!(f, "the saved session was missing; the backup was restored")
            }
            Self::BackupLoadedInstead => write!(
                f,
                "the backup of the session was loaded instead; the last changes may be missing"
            ),
            Self::NothingRestorable => {
                write!(
                    f,
                    "no session could be restored; starting with an empty session"
                )
            }
            Self::NewerVersion => write!(
                f,
                "the session comes from a newer program version; saving may lose data"
            ),
            Self::Repaired(n) => write!(
                f,
                "the saved session was inconsistent; {n} problem(s) repaired"
            ),
            Self::Quarantined { file, why, kept_as } => write!(
                f,
                "{file} was damaged ({why}) and kept as {}",
                kept_as.display()
            ),
            Self::QuarantineFailed { file, why, error } => write!(
                f,
                "{file} is damaged ({why}) and could not be set aside: {error}"
            ),
            Self::InUse { pid } => write!(
                f,
                "the state is in use by another instance (process {pid}); this instance does not save"
            ),
        }
    }
}
