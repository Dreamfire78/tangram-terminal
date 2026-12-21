//! The `SecretStore` trait.

use std::time::SystemTime;

use zeroize::Zeroizing;

use crate::error::Result;
use crate::key::{SecretKey, SecretKind};

/// Metadata of a stored secret. Never contains the value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretEntry {
    /// Which secret this entry describes.
    pub key: SecretKey,
    /// Free text stored next to the secret (never the value); may be empty.
    pub description: String,
    /// Time of the last write as the store reports it; `None` if it does not say.
    pub modified: Option<SystemTime>,
}

impl SecretEntry {
    /// The [`SecretKind`] of this entry's key.
    pub fn kind(&self) -> SecretKind {
        self.key.kind()
    }
}

/// Storage for secrets (passwords, passphrases, named secrets).
pub trait SecretStore: Send + Sync {
    /// Reads a secret; `Ok(None)` if it does not exist.
    fn get(&self, key: &SecretKey) -> Result<Option<Zeroizing<String>>>;
    /// Creates or replaces a secret. `description` is stored in clear text (no secrets in it).
    fn set(&self, key: &SecretKey, value: &str, description: &str) -> Result<()>;
    /// Deletes a secret; deleting a missing one is not an error.
    fn delete(&self, key: &SecretKey) -> Result<()>;
    /// Renames a named secret (value and description are kept).
    fn rename(&self, from: &str, to: &str) -> Result<()>;
    /// Lists all entries of this store (values are never returned).
    fn list(&self) -> Result<Vec<SecretEntry>>;
}
