//! Placeholder store for platforms without a backend yet (Linux until M9).

use zeroize::Zeroizing;

use crate::error::{Result, SecretError};
use crate::key::SecretKey;
use crate::store::{SecretEntry, SecretStore};

/// Every call fails with [`SecretError::Unavailable`]; `list` is empty.
#[derive(Debug, Default)]
pub struct UnavailableStore;

impl SecretStore for UnavailableStore {
    fn get(&self, _: &SecretKey) -> Result<Option<Zeroizing<String>>> {
        Err(SecretError::Unavailable)
    }
    fn set(&self, _: &SecretKey, _: &str, _: &str) -> Result<()> {
        Err(SecretError::Unavailable)
    }
    fn delete(&self, _: &SecretKey) -> Result<()> {
        Err(SecretError::Unavailable)
    }
    fn rename(&self, _: &str, _: &str) -> Result<()> {
        Err(SecretError::Unavailable)
    }
    fn list(&self) -> Result<Vec<SecretEntry>> {
        Ok(Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_fail_but_list() {
        let s = UnavailableStore;
        let k = SecretKey::Named("a".into());
        assert_eq!(s.get(&k), Err(SecretError::Unavailable));
        assert_eq!(s.set(&k, "x", ""), Err(SecretError::Unavailable));
        assert!(s.list().unwrap().is_empty());
    }
}
