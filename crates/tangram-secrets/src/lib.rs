//! Secret storage for Tangram: Windows Credential Manager via the Win32 `Cred*` API, on Linux the
//! Secret Service (D-Bus) of the desktop's keyring.
//!
//! Values are handled as [`zeroize::Zeroizing`] strings; no `Debug` output or error message
//! ever contains a value.

#![warn(missing_docs)]

mod error;
mod key;
mod memory;
#[cfg(target_os = "linux")]
mod secret_service;
mod store;
mod unavailable;
#[cfg(windows)]
mod windows;

pub use error::{NameProblem, Result, SecretError};
pub use key::{MAX_NAME_CHARS, SecretKey, SecretKind, default_prefix, validate_name};
pub use memory::MemoryStore;
#[cfg(target_os = "linux")]
pub use secret_service::{SecretServiceStore, Timeouts, session_bus_present};
pub use store::{SecretEntry, SecretStore};
pub use unavailable::UnavailableStore;
#[cfg(windows)]
pub use windows::WindowsStore;
pub use zeroize::Zeroizing;

/// The platform store with the default prefix (see [`default_prefix`]). On Linux the Secret Service if a
/// session bus can be there (checked without D-Bus traffic), else [`UnavailableStore`].
pub fn default_store() -> Box<dyn SecretStore> {
    #[cfg(windows)]
    {
        Box::new(WindowsStore::new())
    }
    #[cfg(target_os = "linux")]
    {
        if session_bus_present() {
            Box::new(SecretServiceStore::new())
        } else {
            Box::new(UnavailableStore)
        }
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Box::new(UnavailableStore)
    }
}
