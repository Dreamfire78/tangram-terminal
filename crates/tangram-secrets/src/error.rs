//! Error type of the secret store. The `Display` texts are English and meant for logs; the app maps the
//! structured kinds to texts in the user's language. Never contains secret values.

use std::fmt;

/// Result alias for secret store operations.
pub type Result<T> = std::result::Result<T, SecretError>;

/// Why a name for a named secret is not acceptable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameProblem {
    /// The name is empty or only white space.
    Empty,
    /// The name is longer than `max` characters.
    TooLong {
        /// The limit in characters.
        max: usize,
    },
    /// The name contains control characters.
    ControlChars,
    /// The target name does not start with the store prefix.
    BadPrefix,
}

/// Errors of the secret store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretError {
    /// The name of a named secret is not acceptable.
    InvalidName(NameProblem),
    /// The value does not fit into a credential (limit in bytes).
    ValueTooLarge {
        /// Largest value size the store accepts, in bytes.
        max_bytes: usize,
    },
    /// The target name would exceed the platform limit.
    KeyTooLong,
    /// Rename: source does not exist.
    NotFound,
    /// Rename: destination already exists.
    AlreadyExists,
    /// The platform store reported an error (Win32 error code).
    Os {
        /// Win32 error code (`GetLastError`) of the failed credential call.
        code: u32,
    },
    /// Delete: the entry is still readable after the store reported the delete (and repeated tries).
    StillPresent,
    /// No store on this platform yet.
    Unavailable,
    /// No Secret Service (keyring) answers on the session bus (Linux).
    NoService,
    /// The keyring is locked: unlocking was declined, or the desktop is still asking (Linux).
    Locked,
    /// The keyring did not answer within `secs` seconds (Linux).
    Timeout {
        /// Seconds waited for the keyring before giving up.
        secs: u64,
    },
    /// The keyring has no default collection to store into (Linux).
    NoDefaultCollection,
    /// The keyring reported an error (Linux; the D-Bus error, never a value).
    Service {
        /// Text of the D-Bus error; never contains a secret value.
        detail: String,
    },
    /// The access to the keyring failed inside this program (Linux; `what` is for logs only).
    Internal {
        /// Short static description of the failing step, for the log only.
        what: &'static str,
    },
}

impl fmt::Display for NameProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("the name is empty"),
            Self::TooLong { max } => write!(f, "at most {max} characters are allowed"),
            Self::ControlChars => f.write_str("control characters are not allowed"),
            Self::BadPrefix => f.write_str("invalid prefix"),
        }
    }
}

impl fmt::Display for SecretError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidName(why) => write!(f, "Invalid name for the secret: {why}."),
            Self::ValueTooLarge { max_bytes } => write!(
                f,
                "The value is too long for the credential store (at most {} characters).",
                max_bytes / 2
            ),
            Self::KeyTooLong => {
                f.write_str("The name of the entry is too long for the credential store.")
            }
            Self::NotFound => f.write_str("The secret was not found."),
            Self::AlreadyExists => f.write_str("A secret with this name already exists."),
            Self::Os { code } => write!(
                f,
                "Windows credential store not reachable (error 0x{code:08X})."
            ),
            Self::StillPresent => {
                f.write_str("The credential store did not delete the entry; it may still be there (after a rename, both entries).")
            }
            Self::Unavailable => f.write_str("The secret store is not available on this system."),
            Self::NoService => f.write_str("No Secret Service answers on the session bus."),
            Self::Locked => f.write_str("The keyring is locked."),
            Self::Timeout { secs } => write!(f, "The keyring did not answer within {secs} s."),
            Self::NoDefaultCollection => f.write_str("The keyring has no default collection."),
            Self::Service { detail } => write!(f, "Secret Service error: {detail}"),
            Self::Internal { what } => write!(f, "Secret store: {what}."),
        }
    }
}

impl std::error::Error for SecretError {}
