//! The app's access to the secret store: opened on first use (never at
//! program start), handed to the SSH manager, and asked by the connections block which named
//! secrets exist and which connections have a remembered password.
//!
//! Listing goes through a short-lived cache, so the connections block does not enumerate the
//! store (Windows Credential Manager, Linux Secret Service) every frame. Values are never read here.
//!
//! On Linux the store waits only briefly for the keyring; the SSH manager and the remote helpers get a
//! patient handle of the same store ([`AppSecrets::background_store`]) that also waits for the desktop's
//! unlock prompt (they run off the UI thread).

use std::sync::Arc;
use std::time::{Duration, Instant};

use tangram_i18n::{Text, t};
use tangram_secrets::{SecretEntry, SecretKey, SecretStore};

/// How long a listing of the store is reused.
const CACHE_TTL: Duration = Duration::from_secs(2);

/// The store for the UI thread and the one for background work (the same on Windows).
type Stores = (Arc<dyn SecretStore>, Arc<dyn SecretStore>);

/// The secret store and a cached listing of its entries.
#[derive(Default)]
pub(crate) struct AppSecrets {
    /// `None`: not opened yet; `Some(None)`: no store on this system.
    store: Option<Option<Stores>>,
    cache: Option<(Instant, Vec<SecretEntry>)>,
    /// Counts the changes announced with `invalidate`: lists of the secrets section (one per place)
    /// compare it to see that another place changed something.
    generation: u64,
}

/// The platform store, if this system has one. Never talks to a service (that happens on first use).
fn open_store() -> Option<Stores> {
    #[cfg(windows)]
    {
        let s: Arc<dyn SecretStore> = Arc::from(tangram_secrets::default_store());
        Some((Arc::clone(&s), s))
    }
    #[cfg(target_os = "linux")]
    {
        // Without a session bus no keyring can answer (checked without D-Bus traffic).
        if !tangram_secrets::session_bus_present() {
            return None;
        }
        let ui = tangram_secrets::SecretServiceStore::new();
        let background: Arc<dyn SecretStore> = Arc::new(ui.patient());
        Some((Arc::new(ui), background))
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        None
    }
}

/// Key of the remembered password of a connection (as `tangram-ssh` uses it).
pub(crate) fn password_key(user: &str, host: &str, port: u16) -> SecretKey {
    SecretKey::SshPassword {
        user: user.to_owned(),
        host: host.to_owned(),
        port,
    }
}

impl AppSecrets {
    /// With a given store (tests).
    #[cfg(test)]
    pub fn with_store(store: Option<Arc<dyn SecretStore>>) -> Self {
        Self {
            store: Some(store.map(|s| (Arc::clone(&s), s))),
            cache: None,
            generation: 0,
        }
    }

    /// The store for the UI thread, opened on first use; `None` if this system has none. It never waits
    /// for the user (a locked keyring is reported as such).
    pub fn store(&mut self) -> Option<Arc<dyn SecretStore>> {
        self.store
            .get_or_insert_with(open_store)
            .as_ref()
            .map(|(ui, _)| Arc::clone(ui))
    }

    /// The same store for work off the UI thread (SSH sign-in, remote helpers): may wait until the user
    /// has answered the desktop's unlock prompt.
    pub fn background_store(&mut self) -> Option<Arc<dyn SecretStore>> {
        self.store
            .get_or_insert_with(open_store)
            .as_ref()
            .map(|(_, bg)| Arc::clone(bg))
    }

    /// Forgets the cached listing (after something may have been stored or deleted).
    pub fn invalidate(&mut self) {
        self.cache = None;
        self.generation += 1;
    }

    /// Changes with every `invalidate`.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    fn entries(&mut self) -> &[SecretEntry] {
        let fresh = self
            .cache
            .as_ref()
            .is_some_and(|(at, _)| at.elapsed() < CACHE_TTL);
        if !fresh {
            // A failing listing counts as empty (the store reports problems when used).
            let list = self.store().and_then(|s| s.list().ok()).unwrap_or_default();
            self.cache = Some((Instant::now(), list));
        }
        self.cache.as_ref().map_or(&[], |(_, l)| l.as_slice())
    }

    /// Names of the named secrets, sorted (ignoring case).
    pub fn named(&mut self) -> Vec<String> {
        let mut names: Vec<String> = self
            .entries()
            .iter()
            .filter_map(|e| match &e.key {
                SecretKey::Named(n) => Some(n.clone()),
                _ => None,
            })
            .collect();
        names.sort_by_key(|n| n.to_lowercase());
        names
    }

    /// Names of the RDP connections with a remembered password.
    pub fn rdp_remembered(&mut self) -> Vec<String> {
        self.entries()
            .iter()
            .filter_map(|e| match &e.key {
                SecretKey::RdpPassword { name } => Some(name.clone()),
                _ => None,
            })
            .collect()
    }

    /// Whether a password is remembered for `user@host:port`.
    pub fn has_password(&mut self, user: &str, host: &str, port: u16) -> bool {
        let key = password_key(user, host, port);
        self.entries().iter().any(|e| e.key == key)
    }

    /// Deletes the remembered password of `user@host:port`.
    pub fn forget_password(&mut self, user: &str, host: &str, port: u16) -> Result<(), Text> {
        let store = self.store().ok_or_else(t::rdpcred::no_store)?;
        self.invalidate();
        store
            .delete(&password_key(user, host, port))
            .map_err(|e| crate::conntext::secret_error_text(&e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tangram_secrets::MemoryStore;

    #[test]
    fn lists_named_and_remembered_and_forgets() {
        let mem = Arc::new(MemoryStore::new());
        mem.set(&SecretKey::Named("b-db".into()), "x", "").unwrap();
        mem.set(&SecretKey::Named("A-build".into()), "y", "")
            .unwrap();
        mem.set(&password_key("u", "h", 22), "z", "").unwrap();
        let s: Arc<dyn SecretStore> = mem.clone();
        let mut a = AppSecrets::with_store(Some(s));
        assert_eq!(a.named(), vec!["A-build".to_owned(), "b-db".to_owned()]);
        assert!(a.has_password("u", "h", 22));
        assert!(!a.has_password("u", "h", 23));
        a.forget_password("u", "h", 22).unwrap();
        assert!(!a.has_password("u", "h", 22));
        assert!(mem.get(&password_key("u", "h", 22)).unwrap().is_none());
        // Forgetting a missing entry is fine.
        a.forget_password("u", "h", 22).unwrap();
    }

    #[test]
    fn listing_is_cached_until_invalidated() {
        let mem = Arc::new(MemoryStore::new());
        let s: Arc<dyn SecretStore> = mem.clone();
        let mut a = AppSecrets::with_store(Some(s));
        assert!(a.named().is_empty());
        mem.set(&SecretKey::Named("n".into()), "x", "").unwrap();
        assert!(a.named().is_empty(), "cached");
        a.invalidate();
        assert_eq!(a.named(), vec!["n".to_owned()]);
    }

    #[test]
    fn without_store_nothing_is_listed() {
        let mut a = AppSecrets::with_store(None);
        assert!(a.store().is_none());
        assert!(a.background_store().is_none());
        assert!(a.named().is_empty());
        assert!(!a.has_password("u", "h", 22));
        assert!(a.forget_password("u", "h", 22).is_err());
    }
}
