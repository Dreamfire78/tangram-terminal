//! Stored passwords and passphrases during the login.
//!
//! Per login step the order is: the named secret the connection refers to, then the entry
//! remembered with the checkbox of an earlier dialog, then the dialog. A stored value the server
//! (or the key file) refuses is not deleted; it is replaced only when a new value was accepted
//! with the checkbox ticked. A named secret is never written here.
//!
//! The store calls run on the blocking pool of the runtime, never on its worker threads: on Linux
//! a locked keyring waits for the desktop's unlock dialog (up to minutes), and the other
//! connections of the manager must go on meanwhile. No value ever appears in a message: errors of
//! the store only carry their own text, never the secret.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::Arc;

use tangram_secrets::{SecretError, SecretKey, SecretStore, Zeroizing};

use crate::error::{CredentialKind as What, SshWarning};
use crate::params::HostParams;
use crate::prompt::{Remember, Secret, StoredSource};

/// A stored value to try.
pub(crate) struct Candidate {
    pub(crate) value: Secret,
    pub(crate) source: StoredSource,
}

/// Something that receives warnings during the login (shared across awaits).
pub(crate) type Warn<'w> = &'w (dyn Fn(SshWarning) + Sync);

/// Runs one store call on the blocking pool and waits for it without holding a worker thread.
async fn off_worker<T, F>(store: &Arc<dyn SecretStore>, call: F) -> tangram_secrets::Result<T>
where
    T: Send + 'static,
    F: FnOnce(&dyn SecretStore) -> tangram_secrets::Result<T> + Send + 'static,
{
    let store = Arc::clone(store);
    match tokio::task::spawn_blocking(move || call(store.as_ref())).await {
        Ok(result) => result,
        Err(_) => Err(SecretError::Internal {
            what: "the store call was aborted",
        }),
    }
}

/// Reads one entry off the worker threads.
async fn get(
    store: &Arc<dyn SecretStore>,
    key: SecretKey,
) -> tangram_secrets::Result<Option<Zeroizing<String>>> {
    off_worker(store, move |s| s.get(&key)).await
}

/// The stored values of one login step (password of a host, passphrase of a key file) and
/// what happened to them.
pub(crate) struct Slot {
    store: Option<Arc<dyn SecretStore>>,
    what: What,
    /// Key of the remembered entry.
    key: SecretKey,
    /// Clear-text description of the remembered entry (never a secret).
    description: String,
    /// Values still to try, in order.
    pending: VecDeque<Candidate>,
    /// A remembered entry exists (the checkbox starts ticked).
    remembered: bool,
    /// The last stored value that was refused (for the next dialog's hint).
    rejected: Option<StoredSource>,
}

/// Key of the remembered password of `params` (user, real host name, port).
pub(crate) fn password_key(params: &HostParams) -> SecretKey {
    SecretKey::SshPassword {
        user: params.user.clone(),
        host: params.hostname.clone(),
        port: params.port,
    }
}

/// Key of the remembered passphrase of a key file (absolute path).
pub(crate) fn passphrase_key(path: &Path) -> SecretKey {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    SecretKey::KeyPassphrase {
        path: abs.display().to_string(),
    }
}

impl Slot {
    /// Reads the candidates. `named`: the named secret the connection refers to; `warn` gets
    /// structured warnings about missing or unreadable entries (without values).
    pub(crate) async fn load(
        store: Option<Arc<dyn SecretStore>>,
        what: What,
        named: Option<&str>,
        key: SecretKey,
        description: String,
        warn: Warn<'_>,
    ) -> Slot {
        let mut slot = Slot {
            store: store.clone(),
            what,
            key,
            description,
            pending: VecDeque::new(),
            remembered: false,
            rejected: None,
        };
        let Some(store) = store else {
            return slot;
        };
        if let Some(name) = named.map(str::trim).filter(|n| !n.is_empty()) {
            match get(&store, SecretKey::Named(name.to_owned())).await {
                Ok(Some(v)) => slot.pending.push_back(Candidate {
                    value: Secret::new(v.as_str()),
                    source: StoredSource::Named(name.to_owned()),
                }),
                Ok(None) => warn(SshWarning::NamedSecretMissing {
                    name: name.to_owned(),
                    what: slot.what,
                }),
                Err(error) => warn(SshWarning::NamedSecretUnreadable {
                    name: name.to_owned(),
                    error,
                }),
            }
        }
        match get(&store, slot.key.clone()).await {
            Ok(Some(v)) => {
                slot.remembered = true;
                // The same value as the named secret would only be refused twice.
                if !slot.pending.iter().any(|c| c.value.expose() == v.as_str()) {
                    slot.pending.push_back(Candidate {
                        value: Secret::new(v.as_str()),
                        source: StoredSource::Remembered,
                    });
                }
            }
            Ok(None) => {}
            Err(error) => warn(SshWarning::RememberedUnreadable {
                what: slot.what,
                error,
            }),
        }
        slot
    }

    /// The next stored value to try, if any.
    pub(crate) fn next(&mut self) -> Option<Candidate> {
        self.pending.pop_front()
    }

    /// Puts an accepted stored value back (a later attempt of the same step may need it again,
    /// e.g. keyboard-interactive after a wrong one-time code).
    pub(crate) fn put_back(&mut self, c: Candidate) {
        self.pending.push_front(c);
    }

    /// Number of stored values left to try.
    pub(crate) fn pending_len(&self) -> usize {
        self.pending.len()
    }

    /// A stored value was refused.
    pub(crate) fn refused(&mut self, source: StoredSource) {
        self.rejected = Some(source);
    }

    /// What the next dialog offers (takes the "refused" hint: it is shown once).
    pub(crate) fn offer(&mut self) -> Remember {
        let rejected = self.rejected.take();
        Remember {
            available: self.store.is_some(),
            checked: self.remembered || rejected == Some(StoredSource::Remembered),
            rejected,
        }
    }

    /// A typed value was accepted: store it (`remember`), or forget the remembered one when
    /// the preselected checkbox was unticked. Problems go to `warn`.
    pub(crate) async fn typed_accepted(&mut self, value: &Secret, remember: bool, warn: Warn<'_>) {
        let Some(store) = self.store.clone() else {
            return;
        };
        let key = self.key.clone();
        if remember {
            let value = value.clone();
            let description = self.description.clone();
            let stored = off_worker(&store, move |s| s.set(&key, value.expose(), &description));
            match stored.await {
                Ok(()) => self.remembered = true,
                Err(error) => warn(SshWarning::NotRemembered {
                    what: self.what,
                    error,
                }),
            }
        } else if self.remembered {
            match off_worker(&store, move |s| s.delete(&key)).await {
                Ok(()) => self.remembered = false,
                Err(error) => warn(SshWarning::NotRemoved {
                    what: self.what,
                    error,
                }),
            }
        }
    }
}

/// Description of the remembered password of `params` (clear text, no secret), in the language of this moment.
pub(crate) fn password_description(params: &HostParams) -> String {
    tangram_i18n::t::secret_desc::ssh_password(&params.hostname, params.port, &params.user)
        .resolve()
}

/// Description of the remembered passphrase of a key file.
pub(crate) fn passphrase_description(path: &Path) -> String {
    tangram_i18n::t::secret_desc::ssh_passphrase(path.display()).resolve()
}

/// Whether a keyboard-interactive question asks for the login password (and not for a
/// one-time code, a new password, …): hidden input whose text names a password.
pub(crate) fn is_password_question(text: &str, echo: bool) -> bool {
    if echo {
        return false;
    }
    let t = text.to_lowercase();
    let names_password = ["password", "passwort", "kennwort"]
        .iter()
        .any(|w| t.contains(w));
    let other = [
        "one-time",
        "one time",
        "otp",
        "einmal",
        "code",
        "token",
        "pin",
        "new ",
        "neues",
        "neue ",
        "retype",
        "again",
        "erneut",
        "wiederhol",
        "confirm",
        "best{e4}tig",
    ]
    .iter()
    .any(|w| t.contains(w));
    names_password && !other
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use tangram_secrets::MemoryStore;

    fn params() -> HostParams {
        let mut p = HostParams::new("10.0.0.1");
        p.user = "u".into();
        p.port = 2222;
        p
    }

    async fn load(
        store: &Arc<MemoryStore>,
        named: Option<&str>,
        log: &Mutex<Vec<SshWarning>>,
    ) -> Slot {
        let p = params();
        let store: Arc<dyn SecretStore> = store.clone();
        Slot::load(
            Some(store),
            What::Password,
            named,
            password_key(&p),
            password_description(&p),
            &|t| log.lock().unwrap().push(t),
        )
        .await
    }

    fn mem() -> Arc<MemoryStore> {
        Arc::new(MemoryStore::new())
    }

    #[tokio::test]
    async fn order_named_then_remembered() {
        let store = mem();
        store
            .set(&SecretKey::Named("pw".into()), "named-value", "")
            .unwrap();
        store
            .set(&password_key(&params()), "remembered-value", "")
            .unwrap();
        let log = Mutex::new(Vec::new());
        let mut slot = load(&store, Some("pw"), &log).await;
        let a = slot.next().unwrap();
        assert_eq!(a.source, StoredSource::Named("pw".into()));
        assert_eq!(a.value.expose(), "named-value");
        let b = slot.next().unwrap();
        assert_eq!(b.source, StoredSource::Remembered);
        assert!(slot.next().is_none());
        assert!(log.lock().unwrap().is_empty());
        let offer = slot.offer();
        assert!(offer.available && offer.checked && offer.rejected.is_none());
    }

    #[tokio::test]
    async fn missing_named_secret_warns_without_value() {
        let store = mem();
        let log = Mutex::new(Vec::new());
        let mut slot = load(&store, Some("gone"), &log).await;
        assert!(slot.next().is_none());
        assert_eq!(log.lock().unwrap().len(), 1);
        assert_eq!(
            log.lock().unwrap()[0],
            SshWarning::NamedSecretMissing {
                name: "gone".into(),
                what: What::Password
            }
        );
        let offer = slot.offer();
        assert!(offer.available && !offer.checked);
    }

    #[tokio::test]
    async fn same_value_is_tried_once() {
        let store = mem();
        store
            .set(&SecretKey::Named("pw".into()), "same", "")
            .unwrap();
        store.set(&password_key(&params()), "same", "").unwrap();
        let log = Mutex::new(Vec::new());
        let mut slot = load(&store, Some("pw"), &log).await;
        assert!(slot.next().is_some());
        assert!(slot.next().is_none());
    }

    #[tokio::test]
    async fn refused_hint_is_shown_once_and_ticks_the_box() {
        let store = mem();
        store.set(&password_key(&params()), "old", "").unwrap();
        let log = Mutex::new(Vec::new());
        let mut slot = load(&store, None, &log).await;
        let c = slot.next().unwrap();
        slot.refused(c.source);
        let offer = slot.offer();
        assert_eq!(offer.rejected, Some(StoredSource::Remembered));
        assert!(offer.checked);
        assert_eq!(slot.offer().rejected, None);
        // The refused entry stays until a new value is accepted.
        assert!(store.get(&password_key(&params())).unwrap().is_some());
    }

    #[tokio::test]
    async fn typed_value_is_stored_replaced_or_forgotten() {
        let store = mem();
        let key = password_key(&params());
        let log = Mutex::new(Vec::new());
        let warn = |t: SshWarning| log.lock().unwrap().push(t);
        let mut slot = load(&store, None, &log).await;
        // Not ticked, nothing remembered: nothing happens.
        slot.typed_accepted(&Secret::new("a"), false, &warn).await;
        assert!(store.get(&key).unwrap().is_none());
        slot.typed_accepted(&Secret::new("b"), true, &warn).await;
        assert_eq!(store.get(&key).unwrap().unwrap().as_str(), "b");
        let list = store.list().unwrap();
        assert_eq!(
            list[0].description,
            "Tangram Terminal: SSH password for u@10.0.0.1:2222"
        );
        slot.typed_accepted(&Secret::new("c"), true, &warn).await;
        assert_eq!(store.get(&key).unwrap().unwrap().as_str(), "c");
        // Unticked while remembered: forgotten.
        slot.typed_accepted(&Secret::new("d"), false, &warn).await;
        assert!(store.get(&key).unwrap().is_none());
        assert!(log.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn named_secret_is_never_written() {
        let store = mem();
        store
            .set(&SecretKey::Named("pw".into()), "named", "")
            .unwrap();
        let log = Mutex::new(Vec::new());
        let mut slot = load(&store, Some("pw"), &log).await;
        let c = slot.next().unwrap();
        slot.refused(c.source);
        slot.typed_accepted(&Secret::new("new"), true, &|_| {})
            .await;
        assert_eq!(
            store
                .get(&SecretKey::Named("pw".into()))
                .unwrap()
                .unwrap()
                .as_str(),
            "named"
        );
        assert_eq!(
            store
                .get(&password_key(&params()))
                .unwrap()
                .unwrap()
                .as_str(),
            "new"
        );
    }

    #[tokio::test]
    async fn without_store_nothing_is_offered() {
        let p = params();
        let mut slot = Slot::load(
            None,
            What::Password,
            Some("pw"),
            password_key(&p),
            password_description(&p),
            &|_| panic!("no warning without a store"),
        )
        .await;
        assert!(slot.next().is_none());
        assert_eq!(slot.offer(), Remember::default());
        slot.typed_accepted(&Secret::new("x"), true, &|_| panic!("nothing to store"))
            .await;
    }

    #[test]
    fn passphrase_key_is_absolute() {
        let k = passphrase_key(Path::new("rel/key"));
        let SecretKey::KeyPassphrase { path } = k else {
            panic!()
        };
        assert!(Path::new(&path).is_absolute());
    }

    #[test]
    fn password_questions() {
        assert!(is_password_question("Password: ", false));
        assert!(is_password_question("tangramtest@host's password:", false));
        assert!(is_password_question("Passwort: ", false));
        assert!(!is_password_question("Password: ", true));
        assert!(!is_password_question("Verification code: ", false));
        assert!(!is_password_question(
            "One-time password (OATH) for `u': ",
            false
        ));
        assert!(!is_password_question("New password: ", false));
        assert!(!is_password_question("Retype new password: ", false));
        assert!(!is_password_question("Neues Passwort: ", false));
        assert!(!is_password_question("PIN: ", false));
    }
}
