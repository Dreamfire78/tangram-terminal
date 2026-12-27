//! The remembered password for `tt sudo` / `tt su` in durable sessions: once per switch, handed to the session daemon,
//! which types it only if really that `tt` waits for it.
//!
//! - **Which one** ([`choose`]): in the login shell the passwords "Ausführen als" remembers for the target. In the
//!   shell of another user sudo asks for *that* user's password, so only the one remembered for `su` to that user fits;
//!   never the login account's sudo password.
//! - **Wrong or right**: the same sudo asking again (same nonce) means wrong, a new shell of the target means right.
//!   Without either the password stays latched "unsure" and is not sent again in this run: a wrong
//!   one must not lock the account.
//! - **Nothing to insert**: silent, the user types. The reason goes to [`LOG_FILE`], never the password.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tangram_layout::RunAs;
use tangram_proto::session::SessionErrorKind;
use tangram_proto::switch::{Prompt, SwitchVia};
use tangram_proto::{RemoteError, SecretBytes};
use tangram_remote::{HelperKey, PasswordOutcome, TargetShellChange};
use tangram_ssh::ConnectionKey;

use crate::app::TangramApp;
use crate::durable::Durable;
use crate::run_as_term::Latches;
use crate::sync::lock;

/// Log in the state folder: why no password was inserted.
const LOG_FILE: &str = "tt-switch.log";
/// How long the daemon waits for the prompt (the marker comes just before it).
const PROMPT_WAIT: Duration = Duration::from_secs(3);

/// The password for one switch: where it is remembered, and whose shell asks (`None`: the login shell).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Choice {
    key: HelperKey,
    asker: Option<String>,
}

/// Why there is none to send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum No {
    BadTarget,
    /// The session itself runs as another user ("Ausführen als").
    OtherSession,
    /// It would be the login account's password.
    LoginPassword,
}

impl No {
    fn text(self) -> &'static str {
        match self {
            No::BadTarget => "not a user name",
            No::OtherSession => "the session itself runs as another user",
            No::LoginPassword => "the login account's password is not sent in another user's shell",
        }
    }
}

/// The password for a switch (`via`, `target`) in a session of `conn` with `shells` (the outer ones first).
fn choose(
    conn: &ConnectionKey,
    shells: &[RunAs],
    own_session: bool,
    via: SwitchVia,
    target: &str,
) -> Result<Choice, No> {
    if !own_session {
        return Err(No::OtherSession);
    }
    if !tangram_remote::run_as::valid_user(target) {
        return Err(No::BadTarget);
    }
    let inner = shells.last().map(|r| r.user.as_str());
    let (user, by, asker) = match (via, inner) {
        // su asks for the target's password, whoever calls it.
        (SwitchVia::Su, _) => (target, tangram_layout::Via::Su, None),
        (SwitchVia::Sudo, None) => (target, tangram_layout::Via::Sudo, None),
        // sudo asks for the password of the shell's user.
        (SwitchVia::Sudo, Some(u)) => (u, tangram_layout::Via::Su, Some(u.to_owned())),
    };
    if by == tangram_layout::Via::Su && user == conn.user {
        return Err(No::LoginPassword);
    }
    let run_as = crate::view::remote_app::run_as_of(&RunAs::new(user, by));
    Ok(Choice {
        key: HelperKey::as_user(conn.clone(), run_as),
        asker,
    })
}

/// What the daemon did with the password.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sent {
    Written,
    NotWritten,
    /// No clear answer: it may have been typed.
    Unclear,
}

/// The daemon's answer and, unless it was written, the reason for the log.
fn sent(result: &Result<(), RemoteError>) -> (Sent, &'static str) {
    use SessionErrorKind as K;
    let e = match result {
        Ok(()) => return (Sent::Written, ""),
        Err(e) => e,
    };
    match e {
        RemoteError::Unsupported(_) => (Sent::NotWritten, "the helper on the target is too old"),
        RemoteError::Session(e) => match e.kind {
            K::NotFound => (Sent::NotWritten, "the session is gone"),
            K::NoPrompt => (Sent::NotWritten, "nothing waited for a password"),
            K::OtherSwitch => (Sent::NotWritten, "another switch waits for a password"),
            K::Unverified => (Sent::NotWritten, "the daemon cannot verify who asks"),
            K::AlreadySent => (Sent::NotWritten, "this switch got a password already"),
            K::OtherAsker => (Sent::NotWritten, "another user's password is asked for"),
            _ => (Sent::Unclear, "the daemon failed"),
        },
        _ => (Sent::Unclear, "no clear answer from the target"),
    }
}

/// What happened in the terminal after the question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Then {
    AskedAgain,
    ShellCame,
}

/// How far one switch is; the daemon's answer and what the terminal shows come in any order.
#[derive(Debug, Default)]
struct Progress {
    sent: Option<Sent>,
    then: Option<Then>,
}

impl Progress {
    /// The verdict on the password; the first event counts (after a wrong one the user types).
    fn verdict(&self) -> Option<PasswordOutcome> {
        match (self.sent?, self.then) {
            (Sent::NotWritten, _) => Some(PasswordOutcome::NotInDoubt),
            (Sent::Written, Some(Then::AskedAgain)) => {
                Some(PasswordOutcome::Rejected { stored: true })
            }
            (Sent::Written, Some(Then::ShellCame)) => {
                Some(PasswordOutcome::Accepted { remember: None })
            }
            (Sent::Written, None) | (Sent::Unclear, _) => None,
        }
    }
}

/// One switch that asked for a password.
#[derive(Debug)]
struct Switch {
    nonce: String,
    target: String,
    /// `None`: there was nothing to send.
    key: Option<HelperKey>,
    progress: Mutex<Progress>,
}

impl Switch {
    /// Notes the daemon's answer and reports the verdict if it is clear now.
    fn on_sent(&self, latches: &dyn Latches, sent: Sent) {
        self.step(latches, |p| match p.sent {
            Some(_) => false,
            None => {
                p.sent = Some(sent);
                true
            }
        });
    }

    /// Notes what the terminal shows; only the first such event counts.
    fn on_then(&self, latches: &dyn Latches, then: Then) {
        self.step(latches, |p| match p.then {
            Some(_) => false,
            None => {
                p.then = Some(then);
                true
            }
        });
    }

    fn step(&self, latches: &dyn Latches, change: impl FnOnce(&mut Progress) -> bool) {
        let verdict = {
            let mut p = lock(&self.progress);
            // A password that was not written has its verdict already.
            let old = p.verdict().is_some();
            if !change(&mut p) || old {
                return;
            }
            p.verdict()
        };
        if let (Some(key), Some(v)) = (&self.key, verdict) {
            latches.report_password(key, v);
        }
    }
}

/// The last switch of each session that asked for a password.
#[derive(Debug, Default)]
pub(crate) struct TtPasswords {
    last: HashMap<String, Arc<Switch>>,
}

impl TtPasswords {
    /// Whether session `id`'s question with `nonce` is a repeated one of the switch before (then nothing is sent).
    fn asked_again(&self, id: &str, nonce: &str, latches: &dyn Latches) -> bool {
        let Some(s) = self.last.get(id).filter(|s| s.nonce == nonce) else {
            return false;
        };
        s.on_then(latches, Then::AskedAgain);
        true
    }

    /// A new shell of `user` came in session `id`.
    fn shell_came(&self, id: &str, user: &str, latches: &dyn Latches) {
        if let Some(s) = self.last.get(id).filter(|s| s.target == user) {
            s.on_then(latches, Then::ShellCame);
        }
    }

    fn start(&mut self, id: &str, prompt: &Prompt, key: Option<HelperKey>) -> Arc<Switch> {
        let s = Arc::new(Switch {
            nonce: prompt.nonce.clone(),
            target: prompt.target.clone(),
            key,
            progress: Mutex::default(),
        });
        self.last.insert(id.to_owned(), s.clone());
        s
    }
}

/// Claims the password and hands it to `send`; returns why nothing was typed.
fn insert(
    switch: &Switch,
    latches: &dyn Latches,
    send: impl FnOnce(&SecretBytes) -> Result<(), RemoteError>,
) -> Result<(), &'static str> {
    let Some(key) = &switch.key else {
        return Ok(());
    };
    let secret = match latches.claim_stored_password(key) {
        Ok(s) => SecretBytes::new(s.expose().as_bytes().to_vec()),
        Err(true) => return Err("the remembered password was refused before"),
        Err(false) => {
            return Err("no password is remembered, or it is not clear whether it is right");
        }
    };
    let (sent, why) = sent(&send(&secret));
    switch.on_sent(latches, sent);
    if sent == Sent::Written {
        Ok(())
    } else {
        Err(why)
    }
}

/// The log entry; without the target if that is no user name (it comes from the terminal's output).
fn log_text(server: &str, prompt: &Prompt, why: &str) -> String {
    let tool = match prompt.via {
        SwitchVia::Sudo => "tt sudo",
        SwitchVia::Su => "tt su",
    };
    let target = if tangram_remote::run_as::valid_user(&prompt.target) {
        prompt.target.as_str()
    } else {
        "?"
    };
    format!("{tool} to {target} on {server}: no password inserted: {why}")
}

impl TangramApp {
    /// `tt sudo` / `tt su` in `session` of `key` asks for a password: inserts the remembered one, once.
    pub(crate) fn tt_password_asked(
        &mut self,
        key: &ConnectionKey,
        session: &str,
        prompt: &Prompt,
    ) {
        let Some(helpers) = self.remote.helpers_if_running().cloned() else {
            return;
        };
        if (self.remote.tt_passwords).asked_again(session, &prompt.nonce, &helpers) {
            return;
        }
        let shells = self.remote.watch.last.known_shells().users(session);
        let own = self.known_session_user(session).is_none();
        let choice = choose(key, &shells, own, prompt.via, &prompt.target);
        let hkey = choice.as_ref().ok().map(|c| c.key.clone());
        let switch = self.remote.tt_passwords.start(session, prompt, hkey);
        let log = self.config.paths.state_file(LOG_FILE);
        let server = self.helper_name(key);
        let durable = self.durable_of_session(key, session);
        let (choice, durable) = match (choice, durable) {
            (Ok(c), Some(d)) => (c, d),
            (Err(no), _) => return write_log(&log, &server, prompt, no.text()),
            (_, None) => return write_log(&log, &server, prompt, "no terminal shows the session"),
        };
        let (id, prompt) = (session.to_owned(), prompt.clone());
        // The store of the passwords and the daemon may take their time.
        let spawned = std::thread::Builder::new()
            .name("tt-password".into())
            .spawn(move || {
                let done = insert(&switch, &helpers, |secret| {
                    let asker = choice.asker.as_deref();
                    let to = (prompt.via, prompt.target.as_str());
                    durable.send_switch_password(&id, secret, PROMPT_WAIT, to, asker)
                });
                if let Err(why) = done {
                    write_log(&log, &server, &prompt, why);
                }
            });
        if let Err(e) = spawned {
            eprintln!("tangram: no thread for a password: {e}");
        }
    }

    /// A bridge changed; `new`: it belongs to a shell that was not known: the password was right.
    pub(crate) fn tt_switch_done(
        &mut self,
        shell: &tangram_remote::TargetShell,
        change: TargetShellChange,
        new: bool,
    ) {
        if change == TargetShellChange::Up
            && new
            && let Some(helpers) = self.remote.helpers_if_running()
        {
            let user = &shell.run_as.user;
            (self.remote.tt_passwords).shell_came(&shell.session, user, helpers);
        }
    }

    /// The attached terminal of session `id` on `key`.
    fn durable_of_session(&self, key: &ConnectionKey, id: &str) -> Option<Arc<Durable>> {
        self.blocks_on(key)
            .iter()
            .filter_map(|b| self.blocks.term(b)?.durable())
            .find(|d| d.is_attached() && d.id().as_deref() == Some(id))
    }
}

fn write_log(path: &Path, server: &str, prompt: &Prompt, why: &str) {
    crate::errlog::note(path, &log_text(server, prompt, why));
}

#[cfg(test)]
mod tests {
    use super::*;
    use tangram_layout::Via;
    use tangram_proto::session::SessionError;
    use tangram_ssh::Secret;

    /// The remembered passwords by key, with the hub's latches.
    #[derive(Default)]
    struct Fake {
        stored: Vec<HelperKey>,
        reports: Mutex<Vec<String>>,
    }

    impl Latches for Fake {
        fn claim_stored_password(&self, key: &HelperKey) -> Result<Secret, bool> {
            if self.stored.contains(key) {
                Ok(Secret::new("not-a-real-one"))
            } else {
                Err(false)
            }
        }
        fn report_password(&self, _: &HelperKey, outcome: PasswordOutcome) {
            let name = match outcome {
                PasswordOutcome::Accepted { remember } => {
                    assert!(remember.is_none());
                    "right"
                }
                PasswordOutcome::Rejected { stored } => {
                    assert!(stored);
                    "wrong"
                }
                PasswordOutcome::NotInDoubt => "unused",
            };
            lock(&self.reports).push(name.into());
        }
    }

    fn conn() -> ConnectionKey {
        ConnectionKey::new("web", "login", "web", 22)
    }

    fn hkey(user: &str, via: Via) -> HelperKey {
        let run_as = crate::view::remote_app::run_as_of(&RunAs::new(user, via));
        HelperKey::as_user(conn(), run_as)
    }

    fn pick(
        shells: &[&str],
        via: SwitchVia,
        target: &str,
    ) -> Result<(HelperKey, Option<String>), No> {
        let shells: Vec<RunAs> = shells.iter().map(|u| RunAs::new(*u, Via::Sudo)).collect();
        choose(&conn(), &shells, true, via, target).map(|c| (c.key, c.asker))
    }

    fn prompt(nonce: &str) -> Prompt {
        Prompt {
            nonce: nonce.into(),
            via: SwitchVia::Sudo,
            target: "root".into(),
        }
    }

    #[test]
    fn the_login_shell_uses_what_run_as_remembers() {
        use SwitchVia::{Su, Sudo};
        assert_eq!(pick(&[], Sudo, "root"), Ok((hkey("root", Via::Sudo), None)));
        assert_eq!(pick(&[], Su, "oracle"), Ok((hkey("oracle", Via::Su), None)));
        // `tt sudo -u login` still asks for the login user's own sudo password.
        assert_eq!(
            pick(&[], Sudo, "login"),
            Ok((hkey("login", Via::Sudo), None))
        );
    }

    /// In another user's shell the login account's sudo password is never chosen, whatever the command.
    #[test]
    fn another_users_shell_never_gets_the_login_sudo_password() {
        use SwitchVia::{Su, Sudo};
        let login_sudo = hkey("root", Via::Sudo).secret_key();
        for shells in [
            &["oracle"][..],
            &["root", "oracle"],
            &["login"],
            &["root", "login"],
        ] {
            for via in [Sudo, Su] {
                for target in ["root", "oracle", "login", "other"] {
                    if let Ok((key, asker)) = pick(shells, via, target) {
                        assert_ne!(key.secret_key(), login_sudo, "{shells:?} {via:?} {target}");
                        assert_eq!(asker.is_some(), via == Sudo);
                    }
                }
            }
        }
        // sudo: the password of the shell's user, with the daemon comparing who is asked.
        assert_eq!(
            pick(&["root", "oracle"], Sudo, "root"),
            Ok((hkey("oracle", Via::Su), Some("oracle".into())))
        );
        // su: the target's, except the login account's.
        assert_eq!(
            pick(&["oracle"], Su, "root"),
            Ok((hkey("root", Via::Su), None))
        );
        assert_eq!(pick(&["oracle"], Su, "login"), Err(No::LoginPassword));
        assert_eq!(pick(&["login"], Sudo, "root"), Err(No::LoginPassword));
    }

    #[test]
    fn odd_targets_and_foreign_sessions_get_nothing() {
        assert_eq!(pick(&[], SwitchVia::Su, "a b;c"), Err(No::BadTarget));
        let other = choose(&conn(), &[], false, SwitchVia::Sudo, "root");
        assert_eq!(other, Err(No::OtherSession));
    }

    fn started(latches: &Fake) -> (TtPasswords, Arc<Switch>) {
        let mut p = TtPasswords::default();
        assert!(!p.asked_again("s", "1", latches));
        let s = p.start("s", &prompt("1"), Some(hkey("root", Via::Sudo)));
        (p, s)
    }

    fn with_password() -> Fake {
        Fake {
            stored: vec![hkey("root", Via::Sudo)],
            ..Fake::default()
        }
    }

    fn reports(f: &Fake) -> Vec<String> {
        lock(&f.reports).clone()
    }

    #[test]
    fn a_new_shell_means_right_and_a_second_question_wrong() {
        let f = with_password();
        let (p, s) = started(&f);
        assert_eq!(insert(&s, &f, |_| Ok(())), Ok(()));
        p.shell_came("s", "oracle", &f);
        p.shell_came("other", "root", &f);
        assert!(reports(&f).is_empty());
        p.shell_came("s", "root", &f);
        assert_eq!(reports(&f), ["right"]);

        let f = with_password();
        let (p, s) = started(&f);
        assert_eq!(insert(&s, &f, |_| Ok(())), Ok(()));
        // Asked again: wrong, never sent again; the shell comes from what the user typed.
        assert!(p.asked_again("s", "1", &f));
        assert!(p.asked_again("s", "1", &f));
        p.shell_came("s", "root", &f);
        assert_eq!(reports(&f), ["wrong"]);
        assert!(!p.asked_again("s", "2", &f), "a new switch");
    }

    /// The terminal may show the consequence before the daemon's answer is here.
    #[test]
    fn the_order_of_answer_and_consequence_does_not_matter() {
        let f = with_password();
        let (p, s) = started(&f);
        let got = insert(&s, &f, |_| {
            assert!(p.asked_again("s", "1", &f));
            Ok(())
        });
        assert_eq!((got, reports(&f)), (Ok(()), vec!["wrong".to_owned()]));
    }

    #[test]
    fn what_was_not_typed_is_not_in_doubt_and_the_unclear_stays_latched() {
        let refused = |kind| Err(RemoteError::Session(SessionError::new(kind, "x")));
        for (result, want) in [
            (refused(SessionErrorKind::Unverified), &["unused"][..]),
            (refused(SessionErrorKind::OtherAsker), &["unused"]),
            (Err(RemoteError::Unsupported("x".into())), &["unused"]),
            (Err(RemoteError::Disconnected("x".into())), &[]),
            (Err(RemoteError::Cancelled), &[]),
            (refused(SessionErrorKind::Other), &[]),
        ] {
            let f = with_password();
            let (p, s) = started(&f);
            assert!(insert(&s, &f, |_| result).is_err());
            p.shell_came("s", "root", &f);
            assert_eq!(reports(&f), want);
        }
    }

    #[test]
    fn without_a_remembered_password_nothing_is_sent() {
        let f = Fake::default();
        let (p, s) = started(&f);
        let got = insert(&s, &f, |_| panic!("nothing to send"));
        assert!(got.is_err());
        p.shell_came("s", "root", &f);
        assert!(reports(&f).is_empty());
    }

    #[test]
    fn the_log_names_the_reason_only() {
        let mut p = prompt("1");
        assert_eq!(
            log_text("web", &p, No::OtherSession.text()),
            "tt sudo to root on web: no password inserted: the session itself runs as another user"
        );
        p.target = "x\ny".into();
        assert!(log_text("web", &p, "z").starts_with("tt sudo to ? on web"));
    }
}
