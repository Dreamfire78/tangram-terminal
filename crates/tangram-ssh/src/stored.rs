//! Stored passwords and passphrases during the login.
//!
//! Per login step the order is: the named secret the connection refers to, then the entry
//! remembered with the checkbox of an earlier dialog, then the dialog. A stored value the server
//! (or the key file) refuses is not deleted; it is replaced only when a new value was accepted
//! with the checkbox ticked. A named secret is never written here.
//!
//! The store calls are short local calls (Windows Credential Manager); they run on the runtime
//! thread of the attempt. No value ever appears in a message: errors of the store only carry
//! their own text, never the secret.

use std::collections::VecDeque;
use std::path::Path;

use tangram_secrets::{SecretKey, SecretStore};

use crate::error::{CredentialKind as What, SshWarning};
use crate::params::HostParams;
use crate::prompt::{Remember, Secret, StoredSource};

/// A stored value to try.
pub(crate) struct Candidate {
    pub(crate) value: Secret,
    pub(crate) source: StoredSource,
}

/// The stored values of one login step (password of a host, passphrase of a key file) and
/// what happened to them.
pub(crate) struct Slot<'a> {
    store: Option<&'a dyn SecretStore>,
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

impl<'a> Slot<'a> {
    /// Reads the candidates. `named`: the named secret the connection refers to; `warn` gets
    /// structured warnings about missing or unreadable entries (without values).
    pub(crate) fn load(
        store: Option<&'a dyn SecretStore>,
        what: What,
        named: Option<&str>,
        key: SecretKey,
        description: String,
        warn: &dyn Fn(SshWarning),
    ) -> Slot<'a> {
        let mut slot = Slot {
            store,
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
            match store.get(&SecretKey::Named(name.to_owned())) {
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
        match store.get(&slot.key) {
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
    pub(crate) fn typed_accepted(
        &mut self,
        value: &Secret,
        remember: bool,
        warn: &dyn Fn(SshWarning),
    ) {
        let Some(store) = self.store else {
            return;
        };
        if remember {
            match store.set(&self.key, value.expose(), &self.description) {
                Ok(()) => self.remembered = true,
                Err(error) => warn(SshWarning::NotRemembered {
                    what: self.what,
                    error,
                }),
            }
        } else if self.remembered {
            match store.delete(&self.key) {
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
    use std::cell::RefCell;
    use tangram_secrets::MemoryStore;

    fn params() -> HostParams {
        let mut p = HostParams::new("10.0.0.1");
        p.user = "u".into();
        p.port = 2222;
        p
    }

    fn load<'a>(
        store: &'a MemoryStore,
        named: Option<&str>,
        log: &RefCell<Vec<SshWarning>>,
    ) -> Slot<'a> {
        let p = params();
        Slot::load(
            Some(store),
            What::Password,
            named,
            password_key(&p),
            password_description(&p),
            &|t| log.borrow_mut().push(t),
        )
    }

    #[test]
    fn order_named_then_remembered() {
        let store = MemoryStore::new();
        store
            .set(&SecretKey::Named("pw".into()), "named-value", "")
            .unwrap();
        store
            .set(&password_key(&params()), "remembered-value", "")
            .unwrap();
        let log = RefCell::new(Vec::new());
        let mut slot = load(&store, Some("pw"), &log);
        let a = slot.next().unwrap();
        assert_eq!(a.source, StoredSource::Named("pw".into()));
        assert_eq!(a.value.expose(), "named-value");
        let b = slot.next().unwrap();
        assert_eq!(b.source, StoredSource::Remembered);
        assert!(slot.next().is_none());
        assert!(log.borrow().is_empty());
        let offer = slot.offer();
        assert!(offer.available && offer.checked && offer.rejected.is_none());
    }

    #[test]
    fn missing_named_secret_warns_without_value() {
        let store = MemoryStore::new();
        let log = RefCell::new(Vec::new());
        let mut slot = load(&store, Some("gone"), &log);
        assert!(slot.next().is_none());
        assert_eq!(log.borrow().len(), 1);
        assert_eq!(
            log.borrow()[0],
            SshWarning::NamedSecretMissing {
                name: "gone".into(),
                what: What::Password
            }
        );
        let offer = slot.offer();
        assert!(offer.available && !offer.checked);
    }

    #[test]
    fn same_value_is_tried_once() {
        let store = MemoryStore::new();
        store
            .set(&SecretKey::Named("pw".into()), "same", "")
            .unwrap();
        store.set(&password_key(&params()), "same", "").unwrap();
        let log = RefCell::new(Vec::new());
        let mut slot = load(&store, Some("pw"), &log);
        assert!(slot.next().is_some());
        assert!(slot.next().is_none());
    }

    #[test]
    fn refused_hint_is_shown_once_and_ticks_the_box() {
        let store = MemoryStore::new();
        store.set(&password_key(&params()), "old", "").unwrap();
        let log = RefCell::new(Vec::new());
        let mut slot = load(&store, None, &log);
        let c = slot.next().unwrap();
        slot.refused(c.source);
        let offer = slot.offer();
        assert_eq!(offer.rejected, Some(StoredSource::Remembered));
        assert!(offer.checked);
        assert_eq!(slot.offer().rejected, None);
        // The refused entry stays until a new value is accepted.
        assert!(store.get(&password_key(&params())).unwrap().is_some());
    }

    #[test]
    fn typed_value_is_stored_replaced_or_forgotten() {
        let store = MemoryStore::new();
        let key = password_key(&params());
        let log = RefCell::new(Vec::new());
        let warn = |t: SshWarning| log.borrow_mut().push(t);
        let mut slot = load(&store, None, &log);
        // Not ticked, nothing remembered: nothing happens.
        slot.typed_accepted(&Secret::new("a"), false, &warn);
        assert!(store.get(&key).unwrap().is_none());
        slot.typed_accepted(&Secret::new("b"), true, &warn);
        assert_eq!(store.get(&key).unwrap().unwrap().as_str(), "b");
        let list = store.list().unwrap();
        assert_eq!(
            list[0].description,
            "Tangram Terminal: SSH password for u@10.0.0.1:2222"
        );
        slot.typed_accepted(&Secret::new("c"), true, &warn);
        assert_eq!(store.get(&key).unwrap().unwrap().as_str(), "c");
        // Unticked while remembered: forgotten.
        slot.typed_accepted(&Secret::new("d"), false, &warn);
        assert!(store.get(&key).unwrap().is_none());
        assert!(log.borrow().is_empty());
    }

    #[test]
    fn named_secret_is_never_written() {
        let store = MemoryStore::new();
        store
            .set(&SecretKey::Named("pw".into()), "named", "")
            .unwrap();
        let log = RefCell::new(Vec::new());
        let mut slot = load(&store, Some("pw"), &log);
        let c = slot.next().unwrap();
        slot.refused(c.source);
        slot.typed_accepted(&Secret::new("new"), true, &|_| {});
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

    #[test]
    fn without_store_nothing_is_offered() {
        let p = params();
        let mut slot = Slot::load(
            None,
            What::Password,
            Some("pw"),
            password_key(&p),
            password_description(&p),
            &|_| panic!("no warning without a store"),
        );
        assert!(slot.next().is_none());
        assert_eq!(slot.offer(), Remember::default());
        slot.typed_accepted(&Secret::new("x"), true, &|_| panic!("nothing to store"));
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
