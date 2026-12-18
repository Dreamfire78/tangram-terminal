//! Passwords of RDP connections.
//!
//! * [`rdp_credentials`] and [`remember_after_login`] are what the RDP block calls: the
//!   first says with which user, domain and password a connection logs in (or that the password has
//!   to be asked), the second stores the typed password after a successful login if the user ticked
//!   "merken".
//! * [`apply_password_change`], [`move_password`] and [`forget_password`] keep the secret
//!   `tangram:rdp-password:<connection>` in step with the connection in `connections.toml`
//!   (create, rename, delete).
//!
//! Everything works on a [`SecretStore`], so tests use the in-memory store.

use tangram_config::OwnRdp;
use tangram_i18n::{Text, t};
use tangram_secrets::{SecretKey, SecretStore};
use zeroize::Zeroizing;

/// A password that is never printed (the forms and commands derive `Debug`).
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct RdpSecret(pub Zeroizing<String>);

impl std::fmt::Debug for RdpSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RdpSecret(..)")
    }
}

/// What saving the editor does with the remembered password.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PasswordChange {
    /// Leave it as it is (it follows a rename).
    Keep,
    /// Remember this password.
    Set(RdpSecret),
    /// Delete the remembered password.
    Forget,
}

/// What saving the editor does with the password for the next connection attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum OneShotChange {
    /// Leave it as it is (it follows a rename).
    Keep,
    /// Use this password for the next connection attempt only (typed without "merken").
    Set(RdpSecret),
    /// Drop it (a remembered password replaces it).
    Clear,
}

/// Passwords typed into the editor without "merken": each one is used for exactly one connection attempt
/// and then dropped, whatever the outcome. Memory only (never written to disk, never logged), keyed by
/// the connection name without regard to letter case; the values are wiped when dropped (`Zeroizing`).
#[derive(Default)]
pub(crate) struct OneShotPasswords(std::collections::BTreeMap<String, Zeroizing<String>>);

impl std::fmt::Debug for OneShotPasswords {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.0.keys()).finish()
    }
}

impl OneShotPasswords {
    fn key(name: &str) -> String {
        name.to_lowercase()
    }

    /// Takes the password of `name` out: the next attempt uses it, no later one can.
    pub fn take(&mut self, name: &str) -> Option<Zeroizing<String>> {
        self.0.remove(&Self::key(name))
    }

    #[cfg(test)]
    pub fn get(&self, name: &str) -> Option<&Zeroizing<String>> {
        self.0.get(&Self::key(name))
    }

    pub fn set(&mut self, name: &str, password: Zeroizing<String>) {
        self.0.insert(Self::key(name), password);
    }

    pub fn remove(&mut self, name: &str) {
        self.0.remove(&Self::key(name));
    }

    /// Names (in lower case) of the connections with such a password.
    pub fn names(&self) -> Vec<String> {
        self.0.keys().cloned().collect()
    }

    /// Saving the editor: the password follows a rename (`original` → `name`), then `change` applies.
    pub fn apply(&mut self, original: Option<&str>, name: &str, change: &OneShotChange) {
        if let Some(o) = original
            && let Some(p) = self.0.remove(&Self::key(o))
        {
            self.0.insert(Self::key(name), p);
        }
        match change {
            OneShotChange::Keep => {}
            OneShotChange::Set(p) => self.set(name, p.0.clone()),
            OneShotChange::Clear => self.remove(name),
        }
    }
}

/// Where the password of a connection comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PasswordSource {
    /// `password_secret` of the entry names a stored secret.
    NamedSecret,
    /// Typed into the editor without "merken"; used for one attempt only ([`OneShotPasswords`]).
    OneShot,
    /// Remembered with "merken" (`rdp-password:<connection>`).
    Remembered,
    /// Nothing stored: the block asks.
    Ask,
}

/// The login data of an RDP connection.
pub(crate) struct RdpCredentials {
    pub user: String,
    pub domain: Option<String>,
    /// `None` when the block has to ask ([`PasswordSource::Ask`]).
    pub password: Option<Zeroizing<String>>,
    pub source: PasswordSource,
}

/// Key of the remembered password of connection `name`.
pub(crate) fn key(name: &str) -> SecretKey {
    SecretKey::RdpPassword {
        name: name.to_owned(),
    }
}

/// User, domain and password for `entry`: the named secret of `password_secret` first, then `one_shot`
/// (the password typed into the editor without "merken", already taken out of [`OneShotPasswords`]), then
/// the remembered password, otherwise "ask" (`password: None`). A named secret that does not exist, or a
/// store that cannot be read, is an error as a `Text` (the block shows it instead of silently asking).
pub(crate) fn rdp_credentials(
    entry: &OwnRdp,
    store: Option<&dyn SecretStore>,
    one_shot: Option<Zeroizing<String>>,
) -> Result<RdpCredentials, Text> {
    let user = entry.user.clone().unwrap_or_default();
    let domain = entry.domain.clone().filter(|d| !d.is_empty());
    let mut out = RdpCredentials {
        user,
        domain,
        password: None,
        source: PasswordSource::Ask,
    };
    if let Some(secret) = entry.password_secret.as_deref().filter(|s| !s.is_empty()) {
        let store = store.ok_or_else(no_store)?;
        let value = store
            .get(&SecretKey::Named(secret.to_owned()))
            .map_err(|e| crate::conntext::secret_error_text(&e))?
            .ok_or_else(|| t::rdpcred::secret_missing(Text::data(secret.to_owned())))?;
        out.password = Some(value);
        out.source = PasswordSource::NamedSecret;
        return Ok(out);
    }
    if let Some(value) = one_shot {
        out.password = Some(value);
        out.source = PasswordSource::OneShot;
        return Ok(out);
    }
    // For a connection of a linked file the remembered password belongs to its target (a colleague may point it elsewhere): when the file
    // points the connection elsewhere, nothing is found and the block asks.
    if let Some(store) = store
        && let Some(value) = store
            .get(&key(&tangram_config::rdp_secret_name(entry)))
            .map_err(|e| crate::conntext::secret_error_text(&e))?
    {
        out.password = Some(value);
        out.source = PasswordSource::Remembered;
    }
    Ok(out)
}

/// After a successful login: remembers `password` for connection `name` if `remember` (the tick of
/// the password dialog). Without the tick nothing is changed (an already remembered password stays).
pub(crate) fn remember_after_login(
    store: Option<&dyn SecretStore>,
    name: &str,
    password: &str,
    remember: bool,
) -> Result<(), Text> {
    if !remember {
        return Ok(());
    }
    let store = store.ok_or_else(no_store)?;
    store
        .set(
            &key(name),
            password,
            &t::secret_desc::rdp_password(name).resolve(),
        )
        .map_err(|e| crate::conntext::secret_error_text(&e))
}

/// How the password of a running login attempt was found; kept by the RDP block until the session is up or
/// has failed.
pub(crate) struct LoginAttempt {
    /// Where the password came from: stored ones are tried once; if the server refuses them, the next
    /// connect asks instead of sending the same password again.
    pub source: PasswordSource,
    /// The user ticked "merken" in the dialog: store the typed password once the login worked.
    pub remember: bool,
    /// The typed password, only while `remember` is set (never for stored passwords).
    pub password: Option<Zeroizing<String>>,
    /// The name it is remembered under when it is not the connection's name: a connection of a linked file
    /// together with the target the password was sent to (`tangram_config::rdp_secret_name`).
    pub secret_name: Option<String>,
}

impl LoginAttempt {
    /// A login with the stored (named or remembered) password.
    pub fn stored(source: PasswordSource) -> Self {
        Self {
            source,
            remember: false,
            password: None,
            secret_name: None,
        }
    }

    /// A login with the password typed into the dialog; it is kept only if `remember`.
    pub fn typed(password: &str, remember: bool) -> Self {
        Self {
            source: PasswordSource::Ask,
            remember,
            password: remember.then(|| Zeroizing::new(password.to_owned())),
            secret_name: None,
        }
    }
}

/// Stored passwords the server refused, per connection name, until the user typed a new one that was
/// remembered (or the entry changed). In memory only: a restart tries the stored password once more.
pub(crate) type Rejected = std::collections::BTreeMap<String, PasswordSource>;

/// The session of `attempt` is up. A typed password is stored if the user ticked "merken"; that replaces a
/// refused remembered password (the refusal is forgotten). A failure to store is returned (a `Text`) for
/// a notice; the session goes on.
pub(crate) fn login_succeeded(
    attempt: LoginAttempt,
    name: &str,
    store: Option<&dyn SecretStore>,
    rejected: &mut Rejected,
) -> Result<(), Text> {
    // A refused one-shot password is gone already: any login that works settles the note.
    if rejected.get(name) == Some(&PasswordSource::OneShot) {
        rejected.remove(name);
    }
    let secret_name = attempt.secret_name.as_deref().unwrap_or(name);
    let Some(password) = attempt.password.as_ref().filter(|_| attempt.remember) else {
        return Ok(());
    };
    remember_after_login(store, secret_name, password, true)?;
    // Remembered for the target the linked file names now: the ones of its former targets go.
    if attempt.secret_name.is_some() {
        forget_other_targets(store, name, Some(secret_name))?;
    }
    if rejected.get(name) == Some(&PasswordSource::Remembered) {
        rejected.remove(name);
    }
    Ok(())
}

/// The session of `attempt` ended before it was up. `refused`: the server refused the credentials (not a
/// network, certificate or server problem). A refused stored password makes the next connect ask; a refused
/// one-shot password (gone already) is noted so that the login dialog says why it asks. Nothing is
/// remembered.
pub(crate) fn login_failed(
    attempt: LoginAttempt,
    name: &str,
    refused: bool,
    rejected: &mut Rejected,
) {
    if refused && attempt.source != PasswordSource::Ask {
        rejected.insert(name.to_owned(), attempt.source);
    }
}

/// Whether the next connect must ask although a stored password exists, and which one was refused.
pub(crate) fn refused_source(rejected: &Rejected, name: &str) -> Option<PasswordSource> {
    rejected.get(name).copied()
}

/// Whether a password is remembered for connection `name`.
#[cfg(test)]
pub(crate) fn has_password(store: &dyn SecretStore, name: &str) -> bool {
    store.get(&key(name)).ok().flatten().is_some()
}

/// Deletes the remembered password of connection `name` (a missing one is fine).
pub(crate) fn forget_password(store: Option<&dyn SecretStore>, name: &str) -> Result<(), Text> {
    let store = store.ok_or_else(no_store)?;
    store
        .delete(&key(name))
        .map_err(|e| crate::conntext::secret_error_text(&e))
}

/// Deletes the passwords remembered for connection `id` of a linked file for other targets than `keep` (the
/// file pointed it elsewhere since): they could never be offered again. `keep: None` deletes all of them.
/// Works from the list of the store only, so it never depends on the file being readable.
pub(crate) fn forget_other_targets(
    store: Option<&dyn SecretStore>,
    id: &str,
    keep: Option<&str>,
) -> Result<usize, Text> {
    let prefix = format!("{id}#");
    forget_where(store, |name| {
        starts_with_ci(name, &prefix) && keep.is_none_or(|k| !name.eq_ignore_ascii_case(k))
    })
}

/// Deletes the passwords remembered for the connections of linked file `file` (the file is unlinked; a new link
/// gets a new id, so they could never be offered again).
pub(crate) fn forget_file_passwords(
    store: Option<&dyn SecretStore>,
    file: &str,
) -> Result<usize, Text> {
    let prefix = tangram_config::linked_id(file, "");
    forget_where(store, |name| {
        starts_with_ci(name, &prefix) && name.contains('#')
    })
}

/// Moves the passwords remembered for connection `old` of a linked file (one per target) to `new` (the
/// connection was renamed in the file).
pub(crate) fn move_targets(
    store: Option<&dyn SecretStore>,
    old: &str,
    new: &str,
) -> Result<usize, Text> {
    let store = store.ok_or_else(no_store)?;
    let prefix = format!("{old}#");
    let list = store
        .list()
        .map_err(|e| crate::conntext::secret_error_text(&e))?;
    let mut n = 0;
    for entry in list {
        if let SecretKey::RdpPassword { name } = &entry.key
            && starts_with_ci(name, &prefix)
        {
            let to = format!("{new}#{}", &name[prefix.len()..]);
            move_password(Some(store), name, &to)?;
            n += 1;
        }
    }
    Ok(n)
}

fn starts_with_ci(s: &str, prefix: &str) -> bool {
    s.get(..prefix.len())
        .is_some_and(|p| p.eq_ignore_ascii_case(prefix))
}

fn forget_where(
    store: Option<&dyn SecretStore>,
    pick: impl Fn(&str) -> bool,
) -> Result<usize, Text> {
    let store = store.ok_or_else(no_store)?;
    let list = store
        .list()
        .map_err(|e| crate::conntext::secret_error_text(&e))?;
    let mut n = 0;
    for entry in list {
        if let SecretKey::RdpPassword { name } = &entry.key
            && pick(name)
        {
            store
                .delete(&entry.key)
                .map_err(|e| crate::conntext::secret_error_text(&e))?;
            n += 1;
        }
    }
    Ok(n)
}

/// Moves the remembered password from connection `from` to `to` (rename). Without one nothing
/// happens. A change of letter case only keeps the entry: the store may treat both names as the same
/// target, so the old one is deleted first and the secret written again, and restored if that fails.
pub(crate) fn move_password(
    store: Option<&dyn SecretStore>,
    from: &str,
    to: &str,
) -> Result<(), Text> {
    if from == to {
        return Ok(());
    }
    let Some(store) = store else {
        return Ok(());
    };
    let Some(value) = store
        .get(&key(from))
        .map_err(|e| crate::conntext::secret_error_text(&e))?
    else {
        return Ok(());
    };
    let description = t::secret_desc::rdp_password(to).resolve();
    if from.eq_ignore_ascii_case(to) {
        store
            .delete(&key(from))
            .map_err(|e| crate::conntext::secret_error_text(&e))?;
        if let Err(e) = store.set(&key(to), &value, &description) {
            // Put the secret back under its old name.
            let _ = store.set(
                &key(from),
                &value,
                &t::secret_desc::rdp_password(from).resolve(),
            );
            return Err(crate::conntext::secret_error_text(&e));
        }
        return Ok(());
    }
    store
        .set(&key(to), &value, &description)
        .map_err(|e| crate::conntext::secret_error_text(&e))?;
    store
        .delete(&key(from))
        .map_err(|e| crate::conntext::secret_error_text(&e))
}

/// Saving the editor: the remembered password follows a rename (`original` → `name`), then the
/// change the user asked for is applied to `name`.
pub(crate) fn apply_password_change(
    store: Option<&dyn SecretStore>,
    original: Option<&str>,
    name: &str,
    change: &PasswordChange,
) -> Result<(), Text> {
    if let Some(o) = original {
        move_password(store, o, name)?;
    }
    match change {
        PasswordChange::Keep => Ok(()),
        PasswordChange::Set(p) => remember_after_login(store, name, &p.0, true),
        PasswordChange::Forget => forget_password(store, name),
    }
}

fn no_store() -> Text {
    t::rdpcred::no_store()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tangram_i18n::Lang;
    use tangram_secrets::MemoryStore;

    fn entry() -> OwnRdp {
        OwnRdp {
            name: "pc".into(),
            host: Some("h".into()),
            user: Some("ich".into()),
            domain: Some("FIRMA".into()),
            ..OwnRdp::default()
        }
    }

    /// A password remembered for a connection of a linked file is found only while the file points the connection
    /// to the same target (host, port, user, domain); a changed target asks again.
    #[test]
    fn a_remembered_password_of_a_linked_connection_stays_with_its_target() {
        let store = MemoryStore::new();
        let mut e = OwnRdp {
            name: "team:ops1/desk".into(),
            ..entry()
        };
        let mut attempt = LoginAttempt::typed("pw", true);
        attempt.secret_name = Some(tangram_config::rdp_secret_name(&e));
        login_succeeded(attempt, &e.name, Some(&store), &mut Rejected::new()).unwrap();
        let found = rdp_credentials(&e, Some(&store), None).unwrap();
        assert_eq!(found.source, PasswordSource::Remembered);
        assert_eq!(found.password.as_deref().map(String::as_str), Some("pw"));
        for change in [
            |e: &mut OwnRdp| e.host = Some("elsewhere".into()),
            |e: &mut OwnRdp| e.port = Some(3390),
            |e: &mut OwnRdp| e.user = Some("root".into()),
            |e: &mut OwnRdp| e.domain = Some("OTHER".into()),
        ] {
            let mut moved = e.clone();
            change(&mut moved);
            let c = rdp_credentials(&moved, Some(&store), None).unwrap();
            assert_eq!(c.source, PasswordSource::Ask);
            assert!(c.password.is_none());
        }
        // Back at the old target: found again.
        e.host = Some("h".into());
        assert_eq!(
            rdp_credentials(&e, Some(&store), None).unwrap().source,
            PasswordSource::Remembered
        );
    }

    #[test]
    fn credentials_ask_when_nothing_is_stored() {
        let store = MemoryStore::new();
        let c = rdp_credentials(&entry(), Some(&store), None).unwrap();
        assert_eq!(
            (c.user.as_str(), c.domain.as_deref()),
            ("ich", Some("FIRMA"))
        );
        assert!(c.password.is_none());
        assert_eq!(c.source, PasswordSource::Ask);
        // No store at all: still asks.
        assert_eq!(
            rdp_credentials(&entry(), None, None).unwrap().source,
            PasswordSource::Ask
        );
    }

    #[test]
    fn remembered_password_is_used_and_named_secret_wins() {
        let store = MemoryStore::new();
        remember_after_login(Some(&store), "pc", "gemerkt", true).unwrap();
        let c = rdp_credentials(&entry(), Some(&store), None).unwrap();
        assert_eq!(c.source, PasswordSource::Remembered);
        assert_eq!(c.password.as_deref().map(String::as_str), Some("gemerkt"));

        store
            .set(&SecretKey::Named("buero".into()), "benannt", "")
            .unwrap();
        let e = OwnRdp {
            password_secret: Some("buero".into()),
            ..entry()
        };
        let c = rdp_credentials(&e, Some(&store), None).unwrap();
        assert_eq!(c.source, PasswordSource::NamedSecret);
        assert_eq!(c.password.as_deref().map(String::as_str), Some("benannt"));

        let e = OwnRdp {
            password_secret: Some("fehlt".into()),
            ..entry()
        };
        let err = rdp_credentials(&e, Some(&store), None).err().unwrap();
        assert!(
            err.resolve_in(Lang::De).contains("fehlt"),
            "missing secret not named"
        );
        assert!(rdp_credentials(&e, None, None).is_err());
    }

    #[test]
    fn empty_domain_counts_as_none() {
        let e = OwnRdp {
            domain: Some(String::new()),
            ..entry()
        };
        assert_eq!(rdp_credentials(&e, None, None).unwrap().domain, None);
    }

    #[test]
    fn remembering_needs_the_tick_and_keeps_an_older_password_otherwise() {
        let store = MemoryStore::new();
        remember_after_login(Some(&store), "pc", "x", false).unwrap();
        assert!(!has_password(&store, "pc"));
        remember_after_login(Some(&store), "pc", "alt", true).unwrap();
        remember_after_login(Some(&store), "pc", "neu", false).unwrap();
        assert_eq!(store.get(&key("pc")).unwrap().unwrap().as_str(), "alt");
        assert!(remember_after_login(None, "pc", "x", true).is_err());
        assert!(remember_after_login(None, "pc", "x", false).is_ok());
    }

    #[test]
    fn secret_lifecycle_create_rename_case_rename_delete() {
        let store = MemoryStore::new();
        let secret = |s: &str| RdpSecret(Zeroizing::new(s.to_owned()));
        // Create.
        apply_password_change(Some(&store), None, "pc", &PasswordChange::Set(secret("p1")))
            .unwrap();
        assert!(has_password(&store, "pc"));
        // Rename: the secret follows, the old one is gone.
        apply_password_change(Some(&store), Some("pc"), "buero", &PasswordChange::Keep).unwrap();
        assert!(!has_password(&store, "pc"));
        assert_eq!(store.get(&key("buero")).unwrap().unwrap().as_str(), "p1");
        // Rename with a new password.
        apply_password_change(
            Some(&store),
            Some("buero"),
            "Büro",
            &PasswordChange::Set(secret("p2")),
        )
        .unwrap();
        assert!(!has_password(&store, "buero"));
        assert_eq!(store.get(&key("Büro")).unwrap().unwrap().as_str(), "p2");
        // Case-only rename keeps the secret.
        apply_password_change(Some(&store), Some("Büro"), "büro", &PasswordChange::Keep).unwrap();
        assert_eq!(store.get(&key("büro")).unwrap().unwrap().as_str(), "p2");
        // Rename of an entry without a remembered password does nothing.
        apply_password_change(Some(&store), Some("x"), "y", &PasswordChange::Keep).unwrap();
        assert!(!has_password(&store, "y"));
        // Forget (also twice) and delete.
        apply_password_change(Some(&store), None, "büro", &PasswordChange::Forget).unwrap();
        assert!(!has_password(&store, "büro"));
        forget_password(Some(&store), "büro").unwrap();
        assert!(forget_password(None, "büro").is_err());
    }

    #[test]
    fn passwords_of_former_targets_of_a_linked_connection_are_cleaned_up() {
        let store = MemoryStore::new();
        let put = |n: &str| store.set(&key(n), "pw", "test").unwrap();
        let id = "team:abc/db";
        put("team:abc/db#me@old.example.test:3389");
        put("team:ABC/db#me@older.example.test:3389");
        put("team:abc/db2#me@x.example.test:3389");
        put("team:xyz/db#me@x.example.test:3389");
        put("own");
        // Remembering for the new target after a login drops the old ones of this connection only.
        let attempt = LoginAttempt {
            source: PasswordSource::Ask,
            remember: true,
            password: Some(Zeroizing::new("new".to_owned())),
            secret_name: Some("team:abc/db#me@new.example.test:3389".into()),
        };
        login_succeeded(attempt, id, Some(&store), &mut Rejected::new()).unwrap();
        assert!(has_password(&store, "team:abc/db#me@new.example.test:3389"));
        assert!(!has_password(
            &store,
            "team:abc/db#me@old.example.test:3389"
        ));
        assert!(!has_password(
            &store,
            "team:ABC/db#me@older.example.test:3389"
        ));
        assert!(has_password(&store, "team:abc/db2#me@x.example.test:3389"));
        // Removing the overrides drops all of the connection.
        assert_eq!(forget_other_targets(Some(&store), id, None).unwrap(), 1);
        // Unlinking the file drops those of its connections, never others.
        assert_eq!(forget_file_passwords(Some(&store), "abc").unwrap(), 1);
        assert!(has_password(&store, "team:xyz/db#me@x.example.test:3389"));
        assert!(has_password(&store, "own"));
        assert!(forget_file_passwords(None, "abc").is_err());
    }

    #[test]
    fn a_renamed_linked_connection_takes_its_remembered_passwords_along() {
        let store = MemoryStore::new();
        let put = |n: &str| store.set(&key(n), "pw", "test").unwrap();
        put("team:abc/db#me@a.example.test:3389");
        put("team:abc/db2#me@b.example.test:3389");
        assert_eq!(
            move_targets(Some(&store), "team:abc/db", "team:abc/sql").unwrap(),
            1
        );
        assert!(has_password(&store, "team:abc/sql#me@a.example.test:3389"));
        assert!(!has_password(&store, "team:abc/db#me@a.example.test:3389"));
        // Another connection whose name starts the same stays.
        assert!(has_password(&store, "team:abc/db2#me@b.example.test:3389"));
        assert!(move_targets(None, "team:abc/db", "team:abc/x").is_err());
    }

    #[test]
    fn the_password_never_shows_in_debug_output() {
        let c = PasswordChange::Set(RdpSecret(Zeroizing::new("geheim123".to_owned())));
        assert!(!format!("{c:?}").contains("geheim123"));
    }

    #[test]
    fn test_prefix_is_used_for_the_target_name() {
        // The store adds its prefix (`tangram:` or the dev prefix); the key itself is `rdp-password:<name>`.
        assert_eq!(key("pc").target_name("tangram:"), "tangram:rdp-password:pc");
    }

    #[test]
    fn typed_password_is_remembered_only_after_the_login_worked() {
        let store = MemoryStore::new();
        let mut rejected = Rejected::new();
        // Ticked, login worked: stored.
        let a = LoginAttempt::typed("geheim", true);
        login_succeeded(a, "pc", Some(&store), &mut rejected).unwrap();
        assert!(has_password(&store, "pc"));
        // Not ticked: nothing is stored, nothing changed.
        let store = MemoryStore::new();
        login_succeeded(
            LoginAttempt::typed("geheim", false),
            "pc",
            Some(&store),
            &mut rejected,
        )
        .unwrap();
        assert!(!has_password(&store, "pc"));
        // Ticked, but the login failed: not stored (and a typed password is never "refused").
        let a = LoginAttempt::typed("falsch", true);
        login_failed(a, "pc", true, &mut rejected);
        assert!(!has_password(&store, "pc"));
        assert!(rejected.is_empty());
    }

    #[test]
    fn typed_password_is_not_kept_without_the_tick() {
        assert!(LoginAttempt::typed("x", false).password.is_none());
        assert!(LoginAttempt::typed("x", true).password.is_some());
        assert!(
            LoginAttempt::stored(PasswordSource::Remembered)
                .password
                .is_none()
        );
    }

    #[test]
    fn refused_stored_password_makes_the_next_connect_ask_until_replaced() {
        let store = MemoryStore::new();
        store.set(&key("pc"), "alt", "RDP-Passwort für pc").unwrap();
        let mut rejected = Rejected::new();
        // The server refuses the remembered password.
        login_failed(
            LoginAttempt::stored(PasswordSource::Remembered),
            "pc",
            true,
            &mut rejected,
        );
        assert_eq!(
            refused_source(&rejected, "pc"),
            Some(PasswordSource::Remembered)
        );
        assert_eq!(refused_source(&rejected, "other"), None);
        // The stored password stays until a new one is remembered.
        assert!(has_password(&store, "pc"));
        // A new login without the tick does not replace it: the next connect still asks.
        login_succeeded(
            LoginAttempt::typed("neu", false),
            "pc",
            Some(&store),
            &mut rejected,
        )
        .unwrap();
        assert_eq!(store.get(&key("pc")).unwrap().unwrap().as_str(), "alt");
        assert!(refused_source(&rejected, "pc").is_some());
        // With the tick it replaces the old one and the next connect uses it.
        login_succeeded(
            LoginAttempt::typed("neu", true),
            "pc",
            Some(&store),
            &mut rejected,
        )
        .unwrap();
        assert_eq!(store.get(&key("pc")).unwrap().unwrap().as_str(), "neu");
        assert_eq!(refused_source(&rejected, "pc"), None);
    }

    #[test]
    fn only_a_refusal_counts_not_a_network_failure() {
        let mut rejected = Rejected::new();
        login_failed(
            LoginAttempt::stored(PasswordSource::NamedSecret),
            "pc",
            false,
            &mut rejected,
        );
        assert!(rejected.is_empty());
        login_failed(
            LoginAttempt::stored(PasswordSource::NamedSecret),
            "pc",
            true,
            &mut rejected,
        );
        assert_eq!(
            refused_source(&rejected, "pc"),
            Some(PasswordSource::NamedSecret)
        );
        // A new typed password with the tick does not clear a refused named secret (it would be tried again).
        let store = MemoryStore::new();
        login_succeeded(
            LoginAttempt::typed("neu", true),
            "pc",
            Some(&store),
            &mut rejected,
        )
        .unwrap();
        assert_eq!(
            refused_source(&rejected, "pc"),
            Some(PasswordSource::NamedSecret)
        );
    }

    #[test]
    fn one_shot_password_is_used_exactly_once_and_never_stored() {
        let store = MemoryStore::new();
        let mut once = OneShotPasswords::default();
        // Saving the editor without "merken": the typed password is for the next attempt.
        once.apply(
            None,
            "PC",
            &OneShotChange::Set(RdpSecret(Zeroizing::new("neu".into()))),
        );
        assert!(!format!("{once:?}").contains("neu"));
        let c = rdp_credentials(&entry(), Some(&store), once.take("pc")).unwrap();
        assert_eq!(c.source, PasswordSource::OneShot);
        assert_eq!(c.password.as_deref().map(|p| p.as_str()), Some("neu"));
        // Gone after that one use, and nothing was written to the store: the next attempt asks.
        assert!(once.names().is_empty());
        assert!(store.get(&key("pc")).unwrap().is_none());
        let c = rdp_credentials(&entry(), Some(&store), once.take("pc")).unwrap();
        assert_eq!(c.source, PasswordSource::Ask);
        assert!(c.password.is_none());
        // With a remembered password, the next attempt falls back to that one.
        store.set(&key("pc"), "alt", "RDP-Passwort für pc").unwrap();
        once.set("pc", Zeroizing::new("neu".into()));
        let c = rdp_credentials(&entry(), Some(&store), once.take("pc")).unwrap();
        assert_eq!(c.password.as_deref().map(|p| p.as_str()), Some("neu"));
        let c = rdp_credentials(&entry(), Some(&store), once.take("pc")).unwrap();
        assert_eq!(c.source, PasswordSource::Remembered);
        // A named secret still wins.
        let mut e = entry();
        e.password_secret = Some("buero".into());
        store
            .set(&SecretKey::Named("buero".into()), "geheim", "x")
            .unwrap();
        let c = rdp_credentials(&e, Some(&store), Some(Zeroizing::new("neu".into()))).unwrap();
        assert_eq!(c.source, PasswordSource::NamedSecret);
    }

    #[test]
    fn one_shot_password_follows_a_rename_and_goes_with_delete_forget_and_merken() {
        let mut once = OneShotPasswords::default();
        once.set("pc", Zeroizing::new("neu".into()));
        // Rename: it follows, the old name has none.
        once.apply(Some("pc"), "buero-pc", &OneShotChange::Keep);
        assert!(once.get("pc").is_none());
        assert!(once.get("Buero-PC").is_some());
        assert_eq!(once.names(), vec!["buero-pc".to_owned()]);
        // "merken" with a new password drops it.
        once.apply(None, "buero-pc", &OneShotChange::Clear);
        assert!(once.names().is_empty());
        // Deleting the entry and "Passwort vergessen" drop it.
        once.set("pc", Zeroizing::new("neu".into()));
        once.remove("PC");
        assert!(once.take("pc").is_none());
    }

    #[test]
    fn refused_one_shot_password_is_noted_for_the_login_dialog() {
        let mut rejected = Rejected::new();
        // A network failure is no refusal.
        login_failed(
            LoginAttempt::stored(PasswordSource::OneShot),
            "pc",
            false,
            &mut rejected,
        );
        assert_eq!(refused_source(&rejected, "pc"), None);
        login_failed(
            LoginAttempt::stored(PasswordSource::OneShot),
            "pc",
            true,
            &mut rejected,
        );
        assert_eq!(
            refused_source(&rejected, "pc"),
            Some(PasswordSource::OneShot)
        );
        // The next login that works (typed into the dialog) settles it.
        login_succeeded(LoginAttempt::typed("x", false), "pc", None, &mut rejected).unwrap();
        assert_eq!(refused_source(&rejected, "pc"), None);
    }

    #[test]
    fn no_store_is_reported_when_remembering() {
        let mut rejected = Rejected::new();
        assert!(
            login_succeeded(LoginAttempt::typed("x", true), "pc", None, &mut rejected).is_err()
        );
        assert!(
            login_succeeded(LoginAttempt::typed("x", false), "pc", None, &mut rejected).is_ok()
        );
    }
}
