//! Error type of the file layer. The UI maps `ErrorKind` to a message in the user's language; the texts here are English (for logs).

use std::fmt;

/// Machine-readable error class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorKind {
    /// The path does not exist.
    NotFound,
    /// The OS or the remote side refuses access.
    PermissionDenied,
    /// The target of a create or rename exists already.
    AlreadyExists,
    /// A directory was expected, the path is something else.
    NotADirectory,
    /// A file was expected, the path is a directory.
    IsADirectory,
    /// The file is marked read-only (attribute or missing write permission).
    ReadOnly,
    /// The file is larger than the limit given by the caller.
    TooLarge,
    /// The file is not text (or not in a supported encoding).
    NotText,
    /// The file changed on disk since it was read (conflict on save).
    Conflict,
    /// The path is malformed or not allowed for this file system.
    InvalidPath,
    /// The operation is not available (e.g. no trash on this system).
    Unsupported,
    /// The directory is not empty (non-recursive removal).
    NotEmpty,
    /// A remote file system lost its connection (helper ended, SSH channel or connection closed).
    Disconnected,
    /// Any other failure; the detail text has the OS message.
    Other,
}

impl ErrorKind {
    /// Stable short code, e.g. for logging or message lookup.
    pub fn code(self) -> &'static str {
        match self {
            ErrorKind::NotFound => "not_found",
            ErrorKind::PermissionDenied => "permission_denied",
            ErrorKind::AlreadyExists => "already_exists",
            ErrorKind::NotADirectory => "not_a_directory",
            ErrorKind::IsADirectory => "is_a_directory",
            ErrorKind::ReadOnly => "read_only",
            ErrorKind::TooLarge => "too_large",
            ErrorKind::NotText => "not_text",
            ErrorKind::Conflict => "conflict",
            ErrorKind::InvalidPath => "invalid_path",
            ErrorKind::Unsupported => "unsupported",
            ErrorKind::NotEmpty => "not_empty",
            ErrorKind::Disconnected => "disconnected",
            ErrorKind::Other => "other",
        }
    }
}

/// Structured reason of an error, for the cases the UI treats specially (instead of comparing detail texts).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Cause {
    /// A remote helper lacks the capability (e.g. `fs.write_stream`) because it is older than this program.
    HelperTooOld {
        /// Name of the missing capability, e.g. `fs.write_stream`.
        capability: &'static str,
    },
}

/// Error of a file operation: class, affected path and detail text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FsError {
    kind: ErrorKind,
    path: String,
    detail: String,
    cause: Option<Cause>,
}

/// Result of the file operations of this crate.
pub type Result<T> = std::result::Result<T, FsError>;

impl FsError {
    /// An error of class `kind` for `path`; `detail` is an English text for the log.
    pub fn new(kind: ErrorKind, path: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            kind,
            path: path.into(),
            detail: detail.into(),
            cause: None,
        }
    }

    /// Attach a structured reason.
    #[must_use]
    pub fn with_cause(mut self, cause: Cause) -> Self {
        self.cause = Some(cause);
        self
    }

    /// Structured reason, if the error has one.
    pub fn cause(&self) -> Option<Cause> {
        self.cause
    }

    /// The remote helper is older than this program and lacks `capability` (kind `Unsupported`).
    pub fn helper_too_old(
        path: impl Into<String>,
        capability: &'static str,
        detail: impl Into<String>,
    ) -> Self {
        Self::new(ErrorKind::Unsupported, path, detail)
            .with_cause(Cause::HelperTooOld { capability })
    }

    /// Class of the error, for the UI to choose a message.
    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// Path the operation was about (may be empty).
    pub fn path(&self) -> &str {
        &self.path
    }

    /// English detail text (usually the OS message); for logs, not for the user.
    pub fn detail(&self) -> &str {
        &self.detail
    }

    /// Convert an I/O error, keeping the OS message as detail.
    pub fn from_io(err: &std::io::Error, path: &str) -> Self {
        use std::io::ErrorKind as K;
        let kind = match err.kind() {
            K::NotFound => ErrorKind::NotFound,
            K::PermissionDenied => ErrorKind::PermissionDenied,
            K::AlreadyExists => ErrorKind::AlreadyExists,
            K::NotADirectory => ErrorKind::NotADirectory,
            K::IsADirectory => ErrorKind::IsADirectory,
            K::DirectoryNotEmpty => ErrorKind::NotEmpty,
            K::InvalidInput | K::InvalidFilename => ErrorKind::InvalidPath,
            K::ReadOnlyFilesystem => ErrorKind::ReadOnly,
            _ => ErrorKind::Other,
        };
        Self::new(kind, path, err.to_string())
    }
}

impl fmt::Display for FsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind.code(), self.path)?;
        if !self.detail.is_empty() {
            write!(f, " ({})", self.detail)?;
        }
        Ok(())
    }
}

impl std::error::Error for FsError {}
