//! Error type of the system layer. The UI maps `ErrorKind` to a localized message; texts here are English (logs).

use std::fmt;

/// Machine-readable error class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorKind {
    /// No process with this PID (any more).
    NotFound,
    /// Access denied (not our process, protected process).
    PermissionDenied,
    /// The request is refused (PID 0, the own process, PID out of range).
    InvalidArgument,
    /// The operation is not available on this system or source.
    Unsupported,
    /// A remote source lost its connection (helper ended, SSH channel or connection closed).
    Disconnected,
    /// Any other failure; the message has the detail.
    Other,
}

impl ErrorKind {
    /// Stable short code, e.g. for logging or message lookup.
    pub fn code(self) -> &'static str {
        match self {
            ErrorKind::NotFound => "not_found",
            ErrorKind::PermissionDenied => "permission_denied",
            ErrorKind::InvalidArgument => "invalid_argument",
            ErrorKind::Unsupported => "unsupported",
            ErrorKind::Disconnected => "disconnected",
            ErrorKind::Other => "other",
        }
    }
}

/// Error with class, optional OS error code (Win32 error / errno) and an English detail text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SysError {
    /// Class of the failure, for programs to branch on.
    pub kind: ErrorKind,
    /// Win32 error code or errno behind the failure; `None` if there is none.
    pub os_code: Option<i32>,
    /// English detail text for the log; not shown to the user as it is.
    pub message: String,
}

impl SysError {
    /// An error without OS code.
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            os_code: None,
            message: message.into(),
        }
    }

    /// An error that carries the Win32 error code or errno.
    pub fn with_code(kind: ErrorKind, os_code: i32, message: impl Into<String>) -> Self {
        Self {
            kind,
            os_code: Some(os_code),
            message: message.into(),
        }
    }
}

impl fmt::Display for SysError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind.code(), self.message)?;
        if let Some(c) = self.os_code {
            write!(f, " (os error {c})")?;
        }
        Ok(())
    }
}

impl std::error::Error for SysError {}

/// Result of the operations of this crate.
pub type Result<T> = std::result::Result<T, SysError>;
