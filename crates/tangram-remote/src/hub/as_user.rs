//! Helpers as another user: per (connection, [`RunAs`]) a helper started over `sudo`/`su`
//! with [`crate::run_as::Launch`], its state ([`RunAsState`]) and its rules.
//!
//! - The login user's helper must be installed (it is the source of the copy); it need not run. Checking and
//!   installing stay per connection; durable sessions and the daemon are only ever the login user's.
//! - **Automatic start** (first use, a restored block, after the helper ended, after a reconnect): `sudo -n`
//!   (never a PAM attempt) and, if sudo wants a password, the remembered sudo password **once**; for su only a
//!   remembered su password (su is never started without one). Everything else waits for the user: the state
//!   says why ([`RunAsState::NeedsPassword`], ...) and nothing pops up.
//! - **Never repeated**: a remembered password that was refused is not sent again (per secret, so also not for
//!   another target of the same login, not after a reconnect); one whose attempt ended without a clear result
//!   (connection lost, time limit) neither, until the user acts ([`Helpers::retry_run_as`],
//!   [`Helpers::submit_password`], [`Helpers::forget_password`]). The latches are set **before** the password
//!   leaves and live outside the per-connection state, so reconnecting does not clear them.
//! - **One attempt at a time** per (connection, target user), whatever the way (sudo or su): a second start
//!   waits for the first; blocks of the same key share one helper and wait for its start.
//! - A typed password lives only for its attempt; with "remember" it is stored only after the start worked **and**
//!   the password was actually sent (`Launched::password_sent`), replacing an older entry.

use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use tangram_proto::{Connection, HandshakeFault};
use tangram_secrets::{SecretKey, SecretStore};
use tangram_ssh::{ConnectionKey, Secret};

use super::target::bridge_of;
use super::{Helpers, Inner, Link, Slot, lock, note_start};
use crate::exec::{Channel, ChannelCtl};
use crate::issue::ForgetError;
use crate::run_as::{Auth, Launch, LaunchError, LaunchOptions, Launcher, RunAsError};
use crate::state::HelperState;

// ---------------------------------------------------------------------------------------------------------------
// Keys and states

/// How the target user is reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Via {
    /// `sudo -u <user>` with the login user's password.
    Sudo,
    /// `su <user>` with the target user's password.
    Su,
}

/// The user a helper runs as instead of the login user.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RunAs {
    /// Name of the target user.
    pub user: String,
    /// How the target user is reached.
    pub via: Via,
}

impl RunAs {
    /// A target `user` reached `via` sudo or su.
    pub fn new(user: impl Into<String>, via: Via) -> Self {
        Self {
            user: user.into(),
            via,
        }
    }
}

/// Identifies one helper: the connection's (`run_as == None`, the login user) or one as another user.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct HelperKey {
    /// The connection the helper runs on.
    pub conn: ConnectionKey,
    /// The target user; `None`: the login user.
    pub run_as: Option<RunAs>,
}

impl HelperKey {
    /// The login user's helper of `conn`.
    pub fn login(conn: ConnectionKey) -> Self {
        Self { conn, run_as: None }
    }

    /// The helper of `conn` as `run_as`.
    pub fn as_user(conn: ConnectionKey, run_as: RunAs) -> Self {
        Self {
            conn,
            run_as: Some(run_as),
        }
    }

    /// Where the password of this key is remembered: the login user's sudo password, or the
    /// target's su password for this login. `None` for the login user's helper.
    pub fn secret_key(&self) -> Option<SecretKey> {
        let r = self.run_as.as_ref()?;
        let c = &self.conn;
        Some(match r.via {
            Via::Sudo => SecretKey::SudoPassword {
                login: c.user.clone(),
                host: c.host.clone(),
                port: c.port,
            },
            Via::Su => SecretKey::SuPassword {
                target: r.user.clone(),
                host: c.host.clone(),
                port: c.port,
                login: c.user.clone(),
            },
        })
    }
}

/// State of a helper as another user ([`Helpers::run_as_state`]). Cheap to clone; never holds a password.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunAsState {
    /// The connection's side keeps it from starting: not connected, checking, helper missing or switched off,
    /// failed, ... (the login user's [`HelperState`]).
    Login(HelperState),
    /// Starts on first use: `sudo -n`, or a remembered password (once).
    Idle,
    /// Logging in as the target user and starting its helper; further calls wait for it.
    Authenticating,
    /// Running. `generation` grows with every start (streams of an older one have ended).
    Ready {
        /// Number of the start; grows with every start.
        generation: u64,
    },
    /// A password is needed (sudo asked for one, su always) and none may be sent automatically: nothing was
    /// tried with a password. Waits for [`Helpers::submit_password`] (no popup).
    NeedsPassword,
    /// The password the user typed was refused (one failed attempt). Waits for another one.
    WrongPassword,
    /// The remembered password was refused; it is not sent again until it is replaced (a typed password with
    /// "remember" that works) or deleted ([`Helpers::forget_password`]).
    StoredPasswordRejected,
    /// sudo does not allow it: no sudo rights, or rules for other commands only (`asked`: after the password),
    /// or it refused without asking (`requiretty`, NOPASSWD for other commands, a locked account). The way out
    /// is su with the **target's** password (a source with [`Via::Su`]); the sudo password is never offered to
    /// su. `details`: end of stderr for a details area.
    Refused {
        /// Whether sudo asked for a password before it refused.
        asked: bool,
        /// End of stderr, for a details area.
        details: String,
    },
    /// Any other failure ([`RunAsError`]); `details`: end of stderr or the system's message (shown as it is).
    /// Waits for [`Helpers::retry_run_as`].
    Failed {
        /// The class of the failure.
        error: RunAsError,
        /// End of stderr or the system's message, shown as it is.
        details: String,
    },
    /// The helper as the target user started, but its handshake failed (as data, worded by the program).
    /// Waits for [`Helpers::retry_run_as`] like `Failed`.
    Handshake(HandshakeFault),
}

impl RunAsState {
    /// Whether the helper runs.
    pub fn is_ready(&self) -> bool {
        matches!(self, RunAsState::Ready { .. })
    }

    /// Something is going on that will end by itself.
    pub fn is_busy(&self) -> bool {
        match self {
            RunAsState::Login(h) => h.is_busy(),
            RunAsState::Authenticating => true,
            _ => false,
        }
    }

    /// Waits for the user (password, su, retry): the program must not start anything by itself.
    pub fn waits_for_user(&self) -> bool {
        matches!(
            self,
            RunAsState::NeedsPassword
                | RunAsState::WrongPassword
                | RunAsState::StoredPasswordRejected
                | RunAsState::Refused { .. }
                | RunAsState::Failed { .. }
                | RunAsState::Handshake(_)
        )
    }
}

/// English text for logs and diagnostics (the program words the state itself).
impl std::fmt::Display for RunAsState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RunAsState::Login(h) => h.fmt(f),
            RunAsState::Idle => f.write_str("switches user on demand"),
            RunAsState::Authenticating => f.write_str("logging in as the target user"),
            RunAsState::Ready { .. } => f.write_str("running as the target user"),
            RunAsState::NeedsPassword => f.write_str("password needed"),
            RunAsState::WrongPassword => f.write_str("password refused"),
            RunAsState::StoredPasswordRejected => f.write_str("remembered password refused"),
            RunAsState::Refused { .. } => f.write_str("sudo refused"),
            RunAsState::Failed { error, .. } => error.fmt(f),
            RunAsState::Handshake(e) => e.fmt(f),
        }
    }
}

/// Why [`Helpers::submit_password`] did not start an attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubmitError {
    /// The key is the login user's (no password to give).
    NotRunAs,
    /// An attempt runs already (one at a time); nothing was started.
    Busy,
    /// It runs already.
    Ready,
    /// The connection's side keeps it from starting (its state).
    Blocked(HelperState),
    /// sudo refused: a sudo password does not help; switch to su (or retry).
    Refused,
}

/// What became of a password a terminal as another user sent ([`Helpers::report_password`]). An outcome without
/// a clear result is not reported: the "unsure" latch of a remembered password simply stays.
#[derive(Debug)]
pub enum PasswordOutcome {
    /// It worked (sudo `-v` passed, or su logged in). `remember`: a typed password to store (replaces an older
    /// entry).
    Accepted {
        /// The typed password to store; `None` if it was not typed or is not to be remembered.
        remember: Option<Secret>,
    },
    /// It was refused (a second prompt, su failed). `stored`: it was the remembered one (never sent again).
    Rejected {
        /// Whether it was the remembered password.
        stored: bool,
    },
    /// The attempt ended for a reason that does not put the password in doubt (sudo refused after it).
    NotInDoubt,
}

// ---------------------------------------------------------------------------------------------------------------
// Shared parts

/// What the hub keeps for all helpers as other users, outside the per-connection slots (so `connected` /
/// `disconnected` never reset it).
pub(crate) struct Shared {
    launch: Mutex<Arc<dyn Launch>>,
    secrets: Mutex<Option<Arc<dyn SecretStore>>>,
    latches: Mutex<Latches>,
    /// Attempts running.
    attempts: Mutex<Attempts>,
    attempt_done: Condvar,
}

#[derive(Default)]
struct Attempts {
    /// (connection, target user) with an attempt running.
    places: HashSet<(ConnectionKey, String)>,
    /// Remembered passwords on their way (the sudo password serves every target of a login: two targets never
    /// send it at the same time, so a wrong one costs one attempt, not two).
    secrets: HashSet<SecretKey>,
}

#[derive(Default)]
struct Latches {
    /// Remembered passwords that were refused: never sent again in this run.
    rejected: HashSet<SecretKey>,
    /// Remembered passwords sent automatically whose attempt has no clear result yet (or never got one).
    unsure: HashSet<SecretKey>,
}

impl Shared {
    pub fn new(exec: Arc<dyn crate::exec::Exec>) -> Self {
        Self {
            launch: Mutex::new(Arc::new(Launcher::new(exec))),
            secrets: Mutex::new(None),
            latches: Mutex::new(Latches::default()),
            attempts: Mutex::new(Attempts::default()),
            attempt_done: Condvar::new(),
        }
    }

    fn store(&self) -> Option<Arc<dyn SecretStore>> {
        lock(&self.secrets).clone()
    }

    /// The remembered password of `key`, if one may be sent automatically.
    fn stored_for_auto(&self, key: &SecretKey) -> Option<Secret> {
        {
            let l = lock(&self.latches);
            if l.rejected.contains(key) || l.unsure.contains(key) {
                return None;
            }
        }
        let v = self.store()?.get(key).ok()??;
        Some(Secret::new(v.as_str()))
    }

    fn is_rejected(&self, key: &SecretKey) -> bool {
        lock(&self.latches).rejected.contains(key)
    }

    /// Waits until no attempt for (connection, user) runs, then holds that place until the guard drops.
    fn attempt(&self, conn: &ConnectionKey, user: &str) -> AttemptGuard<'_> {
        let place = (conn.clone(), user.to_owned());
        let mut a = lock(&self.attempts);
        while a.places.contains(&place) {
            a = self.attempt_done.wait(a).unwrap_or_else(|e| e.into_inner());
        }
        a.places.insert(place.clone());
        AttemptGuard {
            shared: self,
            held: Held::Place(place),
        }
    }

    /// Waits until the remembered password `key` is not on its way for another target, then holds it until the
    /// guard drops. Taken after the place, given back before it (no cycles).
    fn claim_secret(&self, key: &SecretKey) -> AttemptGuard<'_> {
        let mut a = lock(&self.attempts);
        while a.secrets.contains(key) {
            a = self.attempt_done.wait(a).unwrap_or_else(|e| e.into_inner());
        }
        a.secrets.insert(key.clone());
        AttemptGuard {
            shared: self,
            held: Held::Secret(key.clone()),
        }
    }
}

enum Held {
    Place((ConnectionKey, String)),
    Secret(SecretKey),
}

struct AttemptGuard<'a> {
    shared: &'a Shared,
    held: Held,
}

impl Drop for AttemptGuard<'_> {
    fn drop(&mut self) {
        let mut a = lock(&self.shared.attempts);
        match &self.held {
            Held::Place(p) => a.places.remove(p),
            Held::Secret(k) => a.secrets.remove(k),
        };
        drop(a);
        self.shared.attempt_done.notify_all();
    }
}

/// One helper as another user (inside the connection's [`Slot`]). `state` is never [`RunAsState::Login`].
pub(crate) struct AsSlot {
    state: RunAsState,
    /// Grows with every reset, cancel and reconnect: results of older workers are dropped.
    epoch: u64,
    link: Option<Link>,
    generation: u64,
    home: Option<String>,
    starts: VecDeque<Instant>,
}

impl AsSlot {
    /// The number for something new that serves this user: a start of its helper, or a bridge.
    pub(super) fn next_generation(&mut self) -> u64 {
        self.generation += 1;
        self.generation
    }

    pub(super) fn new() -> Self {
        Self {
            state: RunAsState::Idle,
            epoch: 0,
            link: None,
            generation: 0,
            home: None,
            starts: VecDeque::new(),
        }
    }

    fn drop_link(&mut self) {
        if let Some(l) = self.link.take() {
            l.channel.close();
        }
    }

    /// Its helper, while that runs.
    fn running(&self) -> Option<&Link> {
        self.link
            .as_ref()
            .filter(|l| self.state.is_ready() && !l.conn.is_closed())
    }

    /// PID of the running helper (from its `WELCOME`).
    pub(crate) fn pid(&self) -> Option<u32> {
        match (&self.state, &self.link) {
            (RunAsState::Ready { .. }, Some(l)) => Some(l.conn.welcome().pid),
            _ => None,
        }
    }

    /// The SSH connection ended or connected again, or the helpers were switched off or removed: the helper is
    /// gone, results of running workers are dropped. A start that was under way (or running) starts again by
    /// itself (with the same rules: `sudo -n`, a remembered password only if allowed); a state that waits for
    /// the user stays.
    pub(crate) fn reset(&mut self) {
        self.epoch += 1;
        self.drop_link();
        // A new connection is not a crash of the helper (as for the login user's in `connected`).
        self.starts.clear();
        if matches!(
            self.state,
            RunAsState::Ready { .. } | RunAsState::Authenticating | RunAsState::Idle
        ) {
            self.state = RunAsState::Idle;
        }
    }
}

/// Whether the login user's helper is usable as the source of the copy (installed and current).
fn login_usable(s: &HelperState) -> bool {
    matches!(
        s,
        HelperState::Idle | HelperState::Starting | HelperState::Ready { .. }
    )
}

/// What a worker does.
enum Attempt {
    /// The automatic start (see the module docs).
    Auto,
    /// A password the user gave, with "remember".
    Typed(Secret, bool),
}

/// Why a call cannot get a connection right now: an English text for logs (the views word the error kind) and
/// whether waiting may help.
#[derive(Debug, Clone)]
pub(crate) struct Blocked {
    pub text: String,
    pub waiting_helps: bool,
}

// ---------------------------------------------------------------------------------------------------------------
// The interface

impl Helpers {
    /// Where remembered sudo/su passwords are read from and written to; `None`: nothing is
    /// remembered (the program asks every time).
    pub fn set_secret_store(&self, store: Option<Arc<dyn SecretStore>>) {
        *lock(&self.inner.as_user.secrets) = store;
    }

    /// Replaces how helpers are started as other users (tests script the outcomes).
    pub fn set_launch(&self, launch: Arc<dyn Launch>) {
        *lock(&self.inner.as_user.launch) = launch;
    }

    /// State of the helper of `key`. For the login user's key: `Ready`/`Idle` as its [`HelperState`], else
    /// [`RunAsState::Login`]. Never blocks, starts nothing.
    pub fn run_as_state(&self, key: &HelperKey) -> RunAsState {
        let slots = lock(&self.inner.slots);
        let Some(slot) = slots.get(&key.conn) else {
            return RunAsState::Login(HelperState::NotConnected);
        };
        let Some(r) = &key.run_as else {
            return match &slot.state {
                HelperState::Ready { generation } => RunAsState::Ready {
                    generation: *generation,
                },
                HelperState::Idle => RunAsState::Idle,
                s => RunAsState::Login(s.clone()),
            };
        };
        effective(slot, r)
    }

    /// Starts the helper of `key` now if it waits for its first use (else nothing). Never blocks.
    pub fn ensure_key(&self, key: &HelperKey) {
        let Some(r) = &key.run_as else {
            return self.ensure(&key.conn);
        };
        let mut slots = lock(&self.inner.slots);
        if let Some(slot) = slots.get_mut(&key.conn)
            && login_usable(&slot.state)
            && bridge_of(slot, r).is_none()
        {
            let a = slot.as_users.entry(r.clone()).or_insert_with(AsSlot::new);
            self.inner.kick_as(key, a);
        }
        drop(slots);
        self.inner.wake();
    }

    /// The user gives the password for `key` (sudo: the login user's, su: the target's), with "remember". Starts
    /// one attempt on a worker thread and returns at once; the password lives only for that attempt (with
    /// `remember` it is stored once the start worked and the password was really asked for). Refused while an
    /// attempt runs.
    pub fn submit_password(
        &self,
        key: &HelperKey,
        password: Secret,
        remember: bool,
    ) -> Result<(), SubmitError> {
        let Some(r) = &key.run_as else {
            return Err(SubmitError::NotRunAs);
        };
        let mut slots = lock(&self.inner.slots);
        let Some(slot) = slots.get_mut(&key.conn) else {
            return Err(SubmitError::Blocked(HelperState::NotConnected));
        };
        if !login_usable(&slot.state) {
            return Err(SubmitError::Blocked(slot.state.clone()));
        }
        if bridge_of(slot, r).is_some() {
            return Err(SubmitError::Ready);
        }
        let a = slot.as_users.entry(r.clone()).or_insert_with(AsSlot::new);
        match &a.state {
            RunAsState::Authenticating => return Err(SubmitError::Busy),
            RunAsState::Ready { .. } if a.link.as_ref().is_some_and(|l| !l.conn.is_closed()) => {
                return Err(SubmitError::Ready);
            }
            RunAsState::Refused { .. } => return Err(SubmitError::Refused),
            _ => {}
        }
        a.starts.clear();
        self.inner
            .spawn_as(key, a, Attempt::Typed(password, remember));
        drop(slots);
        self.inner.wake();
        Ok(())
    }

    /// "Erneut versuchen" for `key` (a user action): an attempt whose result was unclear no longer keeps the
    /// remembered password back, and the automatic start runs once more. A refused remembered password stays
    /// refused.
    pub fn retry_run_as(&self, key: &HelperKey) {
        let Some(r) = &key.run_as else {
            return self.retry(&key.conn);
        };
        let mut slots = lock(&self.inner.slots);
        if let Some(slot) = slots.get_mut(&key.conn)
            && login_usable(&slot.state)
            && let Some(a) = slot.as_users.get_mut(r)
            && a.state.waits_for_user()
        {
            // Only here, for a key that waits for the user: never while an attempt with that password runs.
            if let Some(sk) = key.secret_key() {
                lock(&self.inner.as_user.latches).unsure.remove(&sk);
            }
            a.starts.clear();
            a.state = RunAsState::Idle;
            self.inner.kick_as(key, a);
        } else if let Some(slot) = slots.get_mut(&key.conn)
            && matches!(slot.state, HelperState::Failed(_))
        {
            // The connection's side failed: look at the target again.
            slot.starts.clear();
            self.inner.begin(&key.conn, slot);
        }
        drop(slots);
        self.inner.wake();
    }

    /// The user does not want to go on: a running attempt is abandoned (its result is dropped, a started helper
    /// closed) and the key waits for a password. Nothing starts by itself afterwards.
    pub fn cancel(&self, key: &HelperKey) {
        let Some(r) = &key.run_as else { return };
        let mut slots = lock(&self.inner.slots);
        if let Some(a) = slots.get_mut(&key.conn).and_then(|s| s.as_users.get_mut(r))
            && matches!(a.state, RunAsState::Authenticating | RunAsState::Idle)
        {
            a.epoch += 1;
            a.state = RunAsState::NeedsPassword;
        }
        drop(slots);
        self.inner.changed.notify_all();
        self.inner.wake();
    }

    /// Deletes the remembered password of `key` (sudo: of the login user on that host, for all targets; su: of
    /// the target) and lifts its latches.
    pub fn forget_password(&self, key: &HelperKey) -> Result<(), ForgetError> {
        let sk = key.secret_key().ok_or(ForgetError::NoRunAs)?;
        {
            let mut l = lock(&self.inner.as_user.latches);
            l.rejected.remove(&sk);
            l.unsure.remove(&sk);
        }
        let Some(store) = self.inner.as_user.store() else {
            return Ok(());
        };
        store.delete(&sk).map_err(ForgetError::Store)
    }

    /// The remembered password of `key` for **one** automatic send by a terminal as another user, under
    /// the same latches as the helpers: `Err(true)` if it was refused in this run, `Err(false)` if there is none
    /// or an earlier automatic send has no clear result yet. On `Ok` the password is latched "unsure" before it
    /// is returned; the terminal reports the outcome with [`Helpers::report_password`].
    pub fn claim_stored_password(&self, key: &HelperKey) -> Result<Secret, bool> {
        let sk = key.secret_key().ok_or(false)?;
        let shared = &self.inner.as_user;
        let _one = shared.claim_secret(&sk);
        if shared.is_rejected(&sk) {
            return Err(true);
        }
        let pw = shared.stored_for_auto(&sk).ok_or(false)?;
        lock(&shared.latches).unsure.insert(sk);
        Ok(pw)
    }

    /// What became of a password a terminal as another user sent; updates the latches like a helper's
    /// attempt and remembers a typed password that worked when asked to.
    pub fn report_password(&self, key: &HelperKey, outcome: PasswordOutcome) {
        let Some(sk) = key.secret_key() else { return };
        let shared = &self.inner.as_user;
        match outcome {
            PasswordOutcome::Accepted { remember } => {
                {
                    let mut l = lock(&shared.latches);
                    l.unsure.remove(&sk);
                    l.rejected.remove(&sk);
                }
                if let Some(pw) = remember {
                    self.inner.remember(key, &sk, &pw);
                }
            }
            PasswordOutcome::Rejected { stored } => {
                let mut l = lock(&shared.latches);
                if stored {
                    l.unsure.remove(&sk);
                    l.rejected.insert(sk);
                }
            }
            PasswordOutcome::NotInDoubt => {
                lock(&shared.latches).unsure.remove(&sk);
            }
        }
    }

    /// Whether the remembered password of `key` was refused in this run (it is not sent again).
    pub fn stored_password_rejected(&self, key: &HelperKey) -> bool {
        key.secret_key()
            .is_some_and(|sk| self.inner.as_user.is_rejected(&sk))
    }

    /// File system of `key`'s target (see [`Helpers::file_system`]; as another user: that user's view).
    pub fn file_system_of(&self, key: &HelperKey) -> Arc<dyn tangram_fs::FileSystem> {
        Arc::new(crate::delegate::HelperFs::new(self.clone(), key.clone()))
    }

    /// System data of `key`'s target (see [`Helpers::system`]).
    pub fn system_of(&self, key: &HelperKey) -> Arc<dyn tangram_sys::SystemSource> {
        Arc::new(crate::delegate::HelperSys::new(self.clone(), key.clone()))
    }

    /// Home folder of `key`'s user, once its helper ran (as another user: the target's, e.g. `/root`).
    pub fn home_of(&self, key: &HelperKey) -> Option<String> {
        let Some(r) = &key.run_as else {
            return self.home(&key.conn);
        };
        let slots = lock(&self.inner.slots);
        let slot = slots.get(&key.conn)?;
        let own = slot.as_users.get(r).and_then(|a| a.home.clone());
        own.or_else(|| bridge_of(slot, r)?.conn.welcome().home.clone())
    }

    /// PID of `key`'s running helper (`None` while none runs). Never blocks.
    pub fn helper_pid_of(&self, key: &HelperKey) -> Option<u32> {
        let Some(r) = &key.run_as else {
            return self.helper_pid(&key.conn);
        };
        let slots = lock(&self.inner.slots);
        let slot = slots.get(&key.conn)?;
        let own = slot.as_users.get(r).and_then(AsSlot::pid);
        own.or_else(|| Some(bridge_of(slot, r)?.conn.welcome().pid))
    }

    /// The connection of `key`'s helper, started if needed (as another user: the automatic start only),
    /// waiting up to `wait` for a start in progress. Blocks; not on the UI thread.
    pub(crate) fn connection_of(
        &self,
        key: &HelperKey,
        wait: Duration,
    ) -> Result<Connection, Blocked> {
        let Some(r) = &key.run_as else {
            return self.connection(&key.conn, wait).map_err(|s| Blocked {
                text: s.to_string(),
                waiting_helps: crate::delegate::waiting_helps(&s),
            });
        };
        let deadline = Instant::now() + wait;
        let mut slots = lock(&self.inner.slots);
        loop {
            // A running helper as another user is used whatever the login user's side says (as in
            // `effective`: it was copied already).
            // Without one, the bridge to a shell of that user serves it.
            let live = slots.get(&key.conn).and_then(|s| {
                let own = s.as_users.get(r).and_then(AsSlot::running);
                own.or_else(|| bridge_of(s, r)).map(|l| l.conn.clone())
            });
            if let Some(c) = live {
                return Ok(c);
            }
            let state = match slots.get_mut(&key.conn) {
                None => RunAsState::Login(HelperState::NotConnected),
                Some(slot) if !login_usable(&slot.state) => RunAsState::Login(slot.state.clone()),
                Some(slot) => {
                    let a = slot.as_users.entry(r.clone()).or_insert_with(AsSlot::new);
                    if let RunAsState::Ready { .. } = a.state {
                        match &a.link {
                            Some(l) if !l.conn.is_closed() => return Ok(l.conn.clone()),
                            _ => {
                                // Ended; the monitor may not have noticed yet.
                                a.drop_link();
                                a.state = RunAsState::Idle;
                            }
                        }
                    }
                    if matches!(a.state, RunAsState::Idle) {
                        self.inner.kick_as(key, a);
                        self.inner.wake();
                    }
                    a.state.clone()
                }
            };
            if !state.is_busy() {
                let waiting_helps = match &state {
                    RunAsState::Login(h) => crate::delegate::waiting_helps(h),
                    _ => true,
                };
                return Err(Blocked {
                    text: state.to_string(),
                    waiting_helps,
                });
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(Blocked {
                    text: state.to_string(),
                    waiting_helps: true,
                });
            }
            slots = self
                .inner
                .changed
                .wait_timeout(slots, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
}

/// The state of the helper as `r` from the connection's slot and its own.
fn effective(slot: &Slot, r: &RunAs) -> RunAsState {
    let a = slot.as_users.get(r);
    // A running helper as another user survives a failing check of the login user's (it was copied), and so does a
    // bridge, which serves the key as long as it has no helper of its own.
    if let Some(l) = a.and_then(AsSlot::running).or_else(|| bridge_of(slot, r)) {
        return RunAsState::Ready {
            generation: l.generation,
        };
    }
    if !login_usable(&slot.state) {
        return RunAsState::Login(slot.state.clone());
    }
    match a {
        None => RunAsState::Idle,
        Some(a) => match (&a.state, &a.link) {
            (RunAsState::Ready { .. }, Some(l)) if l.conn.is_closed() => RunAsState::Idle,
            (s, _) => s.clone(),
        },
    }
}

// ---------------------------------------------------------------------------------------------------------------
// The workers

/// What an attempt ended with (before the handshake).
enum Outcome {
    Launched(crate::run_as::Launched),
    /// A state that waits for the user (or `Idle` never: every outcome but a start rests).
    Rest(RunAsState),
}

impl Inner {
    /// Starts the automatic start if `a` is `Idle`, unless its helper keeps ending (then `Failed`).
    fn kick_as(self: &Arc<Self>, key: &HelperKey, a: &mut AsSlot) {
        if let (RunAsState::Ready { .. }, true) =
            (&a.state, a.link.as_ref().is_none_or(|l| l.conn.is_closed()))
        {
            a.drop_link();
            a.state = RunAsState::Idle;
        }
        if !matches!(a.state, RunAsState::Idle) {
            return;
        }
        let window = self.opts.crash_window;
        if !note_start(
            &mut a.starts,
            Instant::now(),
            window,
            self.opts.crash_starts,
        ) {
            a.state = RunAsState::Failed {
                error: RunAsError::CrashLoop,
                details: String::new(),
            };
            self.changed.notify_all();
            return;
        }
        self.spawn_as(key, a, Attempt::Auto);
    }

    fn spawn_as(self: &Arc<Self>, key: &HelperKey, a: &mut AsSlot, attempt: Attempt) {
        a.epoch += 1;
        a.drop_link();
        a.state = RunAsState::Authenticating;
        let epoch = a.epoch;
        let me = Arc::clone(self);
        let k = key.clone();
        let res = std::thread::Builder::new()
            .name("tangram-runas-worker".into())
            .spawn(move || me.run_as_work(&k, epoch, attempt));
        if let Err(e) = res {
            a.state = RunAsState::Failed {
                error: RunAsError::Failed,
                details: e.to_string(),
            };
        }
        self.changed.notify_all();
    }

    /// Sets the state of `key`'s slot if it is still at `epoch`; `false` if the result is stale.
    fn finish_as(&self, key: &HelperKey, epoch: u64, f: impl FnOnce(&mut AsSlot)) -> bool {
        let mut slots = lock(&self.slots);
        let ok = match key
            .run_as
            .as_ref()
            .and_then(|r| slots.get_mut(&key.conn)?.as_users.get_mut(r))
        {
            Some(a) if a.epoch == epoch => {
                f(a);
                true
            }
            _ => false,
        };
        drop(slots);
        self.changed.notify_all();
        self.wake();
        ok
    }

    fn run_as_work(self: Arc<Self>, key: &HelperKey, epoch: u64, attempt: Attempt) {
        let Some(r) = key.run_as.clone() else { return };
        let Some(sk) = key.secret_key() else { return };
        let outcome = {
            let _place = self.as_user.attempt(&key.conn, &r.user);
            self.attempt_as(key, &r, &sk, attempt)
        };
        match outcome {
            Outcome::Rest(state) => {
                self.finish_as(key, epoch, |a| a.state = state);
            }
            Outcome::Launched(l) => self.connect_as(key, epoch, l),
        }
    }

    /// One attempt under the (connection, user) place: the automatic sequence or a typed password. Updates the
    /// latches and the store; never retries.
    fn attempt_as(&self, key: &HelperKey, r: &RunAs, sk: &SecretKey, attempt: Attempt) -> Outcome {
        let opts = LaunchOptions {
            helper_dir: self.dir.clone(),
            ..LaunchOptions::default()
        };
        let launch = Arc::clone(&*lock(&self.as_user.launch));
        let go = |auth: Auth| launch.launch(&key.conn, &r.user, auth, &opts);
        match attempt {
            Attempt::Auto => {
                if r.via == Via::Sudo {
                    match go(Auth::SudoNoPassword) {
                        Ok(l) => return Outcome::Launched(l),
                        Err(e) if e.kind == RunAsError::PasswordNeeded => {}
                        Err(e) => return Outcome::Rest(rest_of(&e)),
                    }
                }
                // One target at a time with this remembered password; the latches are read after waiting.
                let _secret = self.as_user.claim_secret(sk);
                if self.as_user.is_rejected(sk) {
                    return Outcome::Rest(RunAsState::StoredPasswordRejected);
                }
                let Some(pw) = self.as_user.stored_for_auto(sk) else {
                    return Outcome::Rest(RunAsState::NeedsPassword);
                };
                // Latched before the password leaves: an attempt without a clear result never repeats by
                // itself (also not after a reconnect).
                lock(&self.as_user.latches).unsure.insert(sk.clone());
                let res = go(auth_for(r.via, pw));
                let mut l = lock(&self.as_user.latches);
                match &res {
                    Ok(_) => {
                        l.unsure.remove(sk);
                        l.rejected.remove(sk);
                    }
                    Err(e) if e.kind.password_rejected() => {
                        l.unsure.remove(sk);
                        l.rejected.insert(sk.clone());
                    }
                    Err(e) if clear_without_password_doubt(e.kind) => {
                        l.unsure.remove(sk);
                    }
                    // No clear result: stays latched (again, should a user action have lifted it meanwhile).
                    Err(_) => {
                        l.unsure.insert(sk.clone());
                    }
                }
                drop(l);
                match res {
                    Ok(l) => Outcome::Launched(l),
                    Err(e) if e.kind.password_rejected() => {
                        Outcome::Rest(RunAsState::StoredPasswordRejected)
                    }
                    Err(e) => Outcome::Rest(rest_of(&e)),
                }
            }
            Attempt::Typed(pw, remember) => {
                let keep = remember.then(|| pw.clone());
                match go(auth_for(r.via, pw)) {
                    Ok(l) => {
                        if let Some(pw) = keep
                            && l.password_sent
                        {
                            self.remember(key, sk, &pw);
                        }
                        Outcome::Launched(l)
                    }
                    Err(e) if e.kind.password_rejected() => {
                        Outcome::Rest(RunAsState::WrongPassword)
                    }
                    Err(e) => Outcome::Rest(rest_of(&e)),
                }
            }
        }
    }

    /// Stores a password that just worked (replacing an older entry) and lifts its latches.
    fn remember(&self, key: &HelperKey, sk: &SecretKey, pw: &Secret) {
        let Some(store) = self.as_user.store() else {
            return;
        };
        let (host, port, user) = (&key.conn.host, key.conn.port, &key.conn.user);
        let description = match key.run_as.as_ref().map(|r| r.via) {
            Some(Via::Su) => tangram_i18n::t::secret_desc::su_password(host, port, user),
            _ => tangram_i18n::t::secret_desc::sudo_password(host, port, user),
        }
        .resolve();
        match store.set(sk, pw.expose(), &description) {
            Ok(()) => {
                let mut l = lock(&self.as_user.latches);
                l.rejected.remove(sk);
                l.unsure.remove(sk);
            }
            Err(e) => {
                self.push_event(crate::state::HelperEvent::Notice {
                    key: key.conn.clone(),
                    kind: crate::issue::NoticeKind::PasswordNotStored { error: e },
                    error: true,
                });
            }
        }
    }

    /// Handshake with a helper started as another user; stores the link and watches its end.
    fn connect_as(self: &Arc<Self>, key: &HelperKey, epoch: u64, l: crate::run_as::Launched) {
        let ch: Arc<dyn Channel> = Arc::clone(&l.channel);
        let opts = self.opts.client_options();
        let conn = match Connection::connect_with(
            l.reader,
            l.writer,
            opts,
            &ChannelCtl(Arc::clone(&ch)),
        ) {
            Ok(c) => c,
            Err(e) => {
                ch.close();
                let fault = e.fault();
                self.finish_as(key, epoch, |a| a.state = RunAsState::Handshake(fault));
                return;
            }
        };
        let home = conn.welcome().home.clone();
        let mut generation = 0;
        let stored = self.finish_as(key, epoch, |a| {
            generation = a.next_generation();
            a.home = home;
            a.link = Some(Link {
                conn,
                channel: Arc::clone(&ch),
                generation,
            });
            a.state = RunAsState::Ready { generation };
        });
        if !stored {
            ch.close();
            return;
        }
        let me = Arc::clone(self);
        let k = key.clone();
        let _ = std::thread::Builder::new()
            .name("tangram-runas-monitor".into())
            .spawn(move || {
                while ch.wait_exit(Duration::from_secs(3600)).is_none() {}
                me.finish_as(&k, epoch, |a| {
                    if a.link.as_ref().is_some_and(|l| l.generation == generation) {
                        a.link = None;
                        a.state = RunAsState::Idle;
                    }
                });
            });
    }
}

fn auth_for(via: Via, pw: Secret) -> Auth {
    match via {
        Via::Sudo => Auth::Sudo(pw),
        Via::Su => Auth::Su(pw),
    }
}

/// Outcomes after which a remembered password is known not to be in doubt: it was not sent (refused without
/// asking, stage errors, su without a prompt) or it was accepted (sudo refused after it).
fn clear_without_password_doubt(kind: RunAsError) -> bool {
    matches!(
        kind,
        RunAsError::Refused
            | RunAsError::RefusedWithoutPrompt
            | RunAsError::NoHelper
            | RunAsError::NoTool
            | RunAsError::NoSuchUser
            | RunAsError::NoExecDir
            | RunAsError::InvalidRequest
            | RunAsError::SuWithoutPrompt
    )
}

/// The resting state after a failed attempt.
fn rest_of(e: &LaunchError) -> RunAsState {
    match e.kind {
        RunAsError::PasswordNeeded => RunAsState::NeedsPassword,
        // sudo asked (our prompt), took the password and still did not start.
        RunAsError::Refused => RunAsState::Refused {
            asked: true,
            details: e.details.clone(),
        },
        RunAsError::RefusedWithoutPrompt => RunAsState::Refused {
            asked: false,
            details: e.details.clone(),
        },
        k if k.password_rejected() => RunAsState::WrongPassword,
        k => RunAsState::Failed {
            error: k,
            details: e.details.clone(),
        },
    }
}
