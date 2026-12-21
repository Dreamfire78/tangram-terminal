//! In-memory store for tests of other crates.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard};
use std::time::SystemTime;

use zeroize::Zeroizing;

use crate::error::{Result, SecretError};
use crate::key::{SecretKey, validate_name};
use crate::store::{SecretEntry, SecretStore};

struct Item {
    value: Zeroizing<String>,
    description: String,
    modified: SystemTime,
}

/// Non-persistent [`SecretStore`].
#[derive(Default)]
pub struct MemoryStore {
    items: Mutex<BTreeMap<SecretKey, Item>>,
}

impl MemoryStore {
    /// Creates an empty store.
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, BTreeMap<SecretKey, Item>> {
        tangram_base::lock(&self.items)
    }
}

impl std::fmt::Debug for MemoryStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoryStore")
            .field("entries", &self.lock().len())
            .finish()
    }
}

impl SecretStore for MemoryStore {
    fn get(&self, key: &SecretKey) -> Result<Option<Zeroizing<String>>> {
        Ok(self.lock().get(key).map(|i| i.value.clone()))
    }

    fn set(&self, key: &SecretKey, value: &str, description: &str) -> Result<()> {
        key.validate("")?;
        self.lock().insert(
            key.clone(),
            Item {
                value: Zeroizing::new(value.to_owned()),
                description: description.to_owned(),
                modified: SystemTime::now(),
            },
        );
        Ok(())
    }

    fn delete(&self, key: &SecretKey) -> Result<()> {
        self.lock().remove(key);
        Ok(())
    }

    fn rename(&self, from: &str, to: &str) -> Result<()> {
        validate_name(to)?;
        let from = SecretKey::Named(from.to_owned());
        let to = SecretKey::Named(to.to_owned());
        let mut items = self.lock();
        if !items.contains_key(&from) {
            return Err(SecretError::NotFound);
        }
        if from != to && items.contains_key(&to) {
            return Err(SecretError::AlreadyExists);
        }
        if let Some(item) = items.remove(&from) {
            items.insert(to, item);
        }
        Ok(())
    }

    fn list(&self) -> Result<Vec<SecretEntry>> {
        Ok(self
            .lock()
            .iter()
            .map(|(k, i)| SecretEntry {
                key: k.clone(),
                description: i.description.clone(),
                modified: Some(i.modified),
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(n: &str) -> SecretKey {
        SecretKey::Named(n.into())
    }

    #[test]
    fn set_get_list_delete() {
        let s = MemoryStore::new();
        assert!(s.get(&named("a")).unwrap().is_none());
        s.set(&named("a"), "pw", "desc").unwrap();
        s.set(&named("e"), "", "").unwrap();
        assert_eq!(s.get(&named("a")).unwrap().unwrap().as_str(), "pw");
        assert_eq!(s.get(&named("e")).unwrap().unwrap().as_str(), "");
        let l = s.list().unwrap();
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].description, "desc");
        s.delete(&named("a")).unwrap();
        s.delete(&named("a")).unwrap(); // idempotent
        assert!(s.get(&named("a")).unwrap().is_none());
    }

    #[test]
    fn rename_rules() {
        let s = MemoryStore::new();
        s.set(&named("a"), "1", "d").unwrap();
        s.set(&named("b"), "2", "").unwrap();
        assert_eq!(s.rename("x", "y"), Err(SecretError::NotFound));
        assert_eq!(s.rename("a", "b"), Err(SecretError::AlreadyExists));
        assert!(matches!(
            s.rename("a", ""),
            Err(SecretError::InvalidName(_))
        ));
        s.rename("a", "c").unwrap();
        assert!(s.get(&named("a")).unwrap().is_none());
        assert_eq!(s.get(&named("c")).unwrap().unwrap().as_str(), "1");
        let l = s.list().unwrap();
        assert_eq!(
            l.iter().find(|e| e.key == named("c")).unwrap().description,
            "d"
        );
    }

    #[test]
    fn invalid_name_rejected() {
        let s = MemoryStore::new();
        assert!(s.set(&named(""), "x", "").is_err());
    }

    #[test]
    fn debug_has_no_values() {
        let s = MemoryStore::new();
        s.set(&named("a"), "topsecret", "").unwrap();
        assert!(!format!("{s:?}").contains("topsecret"));
    }
}
