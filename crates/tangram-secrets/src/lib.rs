//! Secret storage for Tangram: Windows Credential Manager via the Win32 `Cred*` API.
//!
//! Values are handled as [`zeroize::Zeroizing`] strings; no `Debug` output or error message
//! ever contains a value.

mod error;
mod key;
mod memory;
mod store;
mod unavailable;
#[cfg(windows)]
mod windows;

pub use error::{NameProblem, Result, SecretError};
pub use key::{MAX_NAME_CHARS, SecretKey, SecretKind, default_prefix, validate_name};
pub use memory::MemoryStore;
pub use store::{SecretEntry, SecretStore};
pub use unavailable::UnavailableStore;
#[cfg(windows)]
pub use windows::WindowsStore;
pub use zeroize::Zeroizing;

/// The platform store with the default prefix (see [`default_prefix`]).
pub fn default_store() -> Box<dyn SecretStore> {
    #[cfg(windows)]
    {
        Box::new(WindowsStore::new())
    }
    #[cfg(not(windows))]
    {
        Box::new(UnavailableStore)
    }
}
