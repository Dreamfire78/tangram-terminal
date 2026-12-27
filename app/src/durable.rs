//! Durable SSH terminals: the shell runs in the session daemon on the target and outlives the
//! SSH connection and this program.
//!
//! A [`DurableStarter`] gives the terminal a [`DurableBackend`] whose output never ends because the connection
//! dropped: a worker thread per block (blocking calls are fine there) attaches to the session, reattaches with
//! backoff (1, 2, 4, 8, 16, 30 s) after a drop, without prompts, and replays from the last offset so
//! nothing is lost or doubled. The output ends only when the shell ended, the session was closed or lost (host
//! restarted), or the block let go of it.
//!
//! How a new block starts ([`StartMode`]): it asks first ([`Phase::Asking`]) when a durable session is
//! possible (main helper ready with the `session` capability; without one it runs a normal shell through the same
//! backend, [`Phase::Plain`], without asking), or durable was chosen explicitly (block menu, the answer, `durable =
//! true`). An explicit choice does not fall back to a normal shell: it waits for the helper ([`Phase::Waiting`]) or
//! ends with the reason. One exception: the helper is not installed and the question to install it was
//! declined or the helper removed ("Nicht jetzt", "Hilfsprogramm entfernen"), so nothing would end the wait; the
//! block then runs a normal shell and its first line says why. A block that has a session ID never falls back (it
//! shows "getrennt").
//!
//! The UI reads [`Durable`] (phase, ID for the block's spec, hint after dropped input) and calls
//! [`Durable::retry_now`], [`Durable::close_session`].

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::io::{self, Read};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use tangram_i18n::{Text, t};
use tangram_proto::session::{
    AttachSession, CreateSession, DEFAULT_RING, DEFAULT_WINDOW, EndReason, MAX_INPUT,
    SessionErrorKind,
};
use tangram_proto::{Connection, Item, RemoteError, Reply, Request, SessionInfo, StreamMsg, caps};
use tangram_remote::{HelperState, MarkFilter, SessionLinkError};
use tangram_ssh::{ConnState, DisconnectReason, NeedsInput};

use crate::durable_pick::{Offer, Pick};
use crate::remote_text;
use crate::sync::lock;
use tangram_term::{Backend, ExitStatus, Replay, TermError, TermSize, Waker};

/// Why a durable block is in the state it shows. The words are made when drawn (so they follow the language);
/// [`Why::text`] words it. Compared in tests, never parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Why {
    /// A normal shell was chosen (the answer "Normal", or the block's setting).
    Chosen,
    /// A block chosen durable runs a normal shell when the helper is not installed and no question will come.
    NotInstalled,
    /// The session daemon did not answer in time.
    DaemonSilent,
    /// No session link (the helper's state or a failed start).
    Link(SessionLinkError),
    /// Waiting for the helper in this state.
    WaitsFor(HelperState),
    /// The SSH connection is not up and nothing more is known.
    NotConnected,
    /// The SSH connection ended (by the user).
    Disconnected,
    /// The SSH connection needs input (a restored block does not ask by itself).
    NeedsInput(NeedsInput),
    /// The SSH connection was lost or failed.
    SshLost(DisconnectReason),
    /// The user chose "Trennen" in the block menu.
    DetachedByUser,
    /// The session was opened in another place.
    TakenOver,
    /// The attach stream's connection was interrupted.
    LinkBroken,
    /// The stream ended because the session was detached.
    DetachedRemote,
    /// The stream ended with a reply that does not belong there (its name in the protocol, e.g. `Unit`: an
    /// identifier, shown as data).
    Unexpected(String),
    /// The shell does not start on the remote host.
    CreateSpawn,
    /// The folder for the sessions has unsafe permissions.
    CreateUnsafe,
    /// The session daemon does not start.
    CreateDaemon,
    /// Too many sessions.
    CreateLimit,
    /// Another failed request of the helper protocol (worded by its code, [`remote_text::remote_error`]).
    Remote(RemoteError),
}

impl Why {
    /// The words for the bar, the menu and the terminal line.
    pub(crate) fn text(&self) -> Text {
        match self {
            Why::Chosen => t::durable::why_chosen(),
            Why::NotInstalled => t::durable::why_not_installed(),
            Why::DaemonSilent => t::durable::why_daemon_silent(),
            Why::Link(e) => remote_text::session_link_error(e),
            Why::WaitsFor(s) => match s {
                HelperState::NeedsInstall { update: false } => t::durable::waiting_needs_install(),
                HelperState::NeedsInstall { update: true } => t::durable::waiting_needs_update(),
                HelperState::NotConnected => t::durable::waiting_connection(),
                s => t::durable::waiting_helper(remote_text::helper_state(s)),
            },
            Why::NotConnected => t::durable::why_not_connected(),
            Why::Disconnected => t::durable::why_disconnected(),
            Why::NeedsInput(n) => remote_text::ssh_needs(n),
            Why::SshLost(r) => remote_text::ssh_reason(r),
            Why::DetachedByUser => t::durable::why_detached_by_you(),
            Why::TakenOver => t::durable::why_taken_over(),
            Why::LinkBroken => t::durable::why_link_broken(),
            Why::DetachedRemote => t::durable::why_detached_remote(),
            Why::Unexpected(name) => t::durable::why_unexpected(Text::data(name.as_str())),
            Why::CreateSpawn => t::durable::why_create_spawn(),
            Why::CreateUnsafe => t::durable::why_create_unsafe(),
            Why::CreateDaemon => t::durable::why_create_daemon(),
            Why::CreateLimit => t::durable::why_create_limit(),
            Why::Remote(e) => remote_text::remote_error(e),
        }
    }
}

/// Reconnect delays (seconds); the last one repeats.
const BACKOFF: [u64; 6] = [1, 2, 4, 8, 16, 30];
/// How long a new block that would ask waits for the helper to decide (checked, started) before it runs a normal
/// shell without asking.
pub(crate) const DECIDE_WAIT: Duration = Duration::from_secs(10);
/// How long a reconnect waits for the helper of a connection that is up.
const LINK_WAIT: Duration = Duration::from_secs(30);
/// How long `SessionCreate` waits for the session daemon on the target: a daemon that hangs would otherwise
/// leave the block waiting forever.
pub(crate) const CREATE_WAIT: Duration = Duration::from_secs(30);
/// Output chunks queued for the terminal before the worker waits (backpressure up to the shell).
const OUT_QUEUE: usize = 32;
/// How long the hint "Eingabe verworfen" stays.
pub(crate) const DROPPED_HINT: Duration = Duration::from_secs(4);

/// A new session ID: 128 bits from SipHash with keys the standard library takes from the OS's random source,
/// over time, process and a counter. IDs are no secrets; they only have to be unique.
pub(crate) fn new_session_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let mut out = String::with_capacity(32);
    for half in 0..2u8 {
        let mut h = RandomState::new().build_hasher();
        h.write_u128(nanos);
        h.write_u32(std::process::id());
        h.write_u64(n);
        h.write_u8(half);
        out.push_str(&format!("{:016x}", h.finish()));
    }
    out
}

/// Delays between reconnect attempts.
#[derive(Debug, Default, Clone)]
pub(crate) struct Backoff {
    step: usize,
}

impl Backoff {
    /// The next delay (grows up to 30 s).
    pub fn next(&mut self) -> Duration {
        let s = BACKOFF[self.step.min(BACKOFF.len() - 1)];
        self.step += 1;
        Duration::from_secs(s)
    }

    pub fn reset(&mut self) {
        self.step = 0;
    }
}

/// What a durable block is doing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Phase {
    /// Connecting, or waiting for the helper to decide (new block).
    Starting,
    /// The attach stream runs.
    Attached,
    /// No link to the session. `retry_at`: next automatic attempt; `None` with `needs_input`: waits for the
    /// user (password needed, disconnected by the user, taken over by another window).
    Disconnected {
        reason: Why,
        retry_at: Option<Instant>,
        needs_input: bool,
    },
    /// The session ended (shell exited, closed elsewhere); the output has ended.
    Ended,
    /// The session is gone (host restarted?); the output has ended.
    Lost,
    /// The durable session could not be created; the output has ended.
    Failed(Why),
    /// A normal shell runs (why: no helper for durable sessions, or the user chose it).
    Plain(Why),
    /// The question "Dauerhafte Sitzung verwenden?": the shell starts after the answer.
    Asking,
    /// Durable was chosen explicitly and waits for the helper (checking, starting, installing, or not installed
    /// yet; always [`Why::WaitsFor`]). Never a normal shell instead.
    Waiting(Why),
    /// Free durable sessions run on the target: the list over the block asks which one to take up
    /// (`durable_pick.rs`); nothing runs before the answer.
    Choosing,
}

/// How a new block's shell starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StartMode {
    /// Ask "Dauerhafte Sitzung verwenden?" once a durable session is possible; without the helper: normal, silently.
    Ask,
    /// Durable, chosen explicitly: wait for the helper or end with the reason; a normal shell (saying so) only when
    /// installing the helper was declined or it was removed.
    Durable,
    /// A normal shell (the answer "Normal" when the block starts again).
    Normal,
}

/// How a new SSH shell starts, from what the block knows: `attach` (a session ID to attach to),
/// `block` (its own choice: block menu or an earlier answer), `setting` (`durable` of the connection), `helper`
/// (`helper` of the connection), `run` (a command block), `restored` (restored after a restart, no prompts).
/// `None`: a plain SSH shell without the durable backend.
pub(crate) fn start_mode(
    attach: bool,
    block: Option<bool>,
    setting: Option<bool>,
    helper: Option<bool>,
    run: bool,
    restored: bool,
) -> Option<StartMode> {
    if run {
        return None;
    }
    if attach {
        return Some(StartMode::Durable);
    }
    match block.or(setting) {
        Some(true) => Some(StartMode::Durable),
        Some(false) => None,
        // Nothing to ask: the helper is off for this connection, or the block comes back after a restart.
        None if helper == Some(false) || restored => None,
        None => Some(StartMode::Ask),
    }
}

/// Fixed inputs of one durable start.
#[derive(Debug, Clone)]
pub(crate) struct DurableConfig {
    /// The session to attach to (restored block); `None`: create a new one.
    pub id: Option<String>,
    /// `orphan_timeout_s` of the connection (`None` = never).
    pub orphan_s: Option<u64>,
    /// The program's own environment entries for `CREATE` (the helper adds the login's).
    pub env: Vec<(String, String)>,
    /// Connection name for texts.
    pub name: String,
    /// The first connect may ask (a new block) or not (restored after a restart).
    pub interactive: bool,
    /// Ask first, durable, or a normal shell; a block with `id` attaches whatever this says.
    pub mode: StartMode,
    /// How long a block that would ask waits for the helper after the connection is up ([`DECIDE_WAIT`]).
    pub decide_wait: Duration,
    /// How long `SessionCreate` waits for the daemon ([`CREATE_WAIT`]).
    pub create_wait: Duration,
    /// What a new session runs instead of the login shell (a terminal as another user: `/bin/sh -c
    /// <stage script>`); `plain_command` is the same for a normal shell channel (the answer "Normal").
    pub command: Option<Vec<String>>,
    pub plain_command: Option<String>,
    /// Lines shown dim when a new session starts (a session of PuTTY or SuperPuTTY: what connecting to it leaves
    /// out).
    pub notes: Vec<Text>,
    /// Before a new session is made, look for free sessions on the target to take up (`durable_pick.rs`).
    /// Off for the stages of a terminal as another user (they always make their own sessions).
    pub lookup: bool,
    /// The session the block showed when its tab or workspace was saved (taken up first if free).
    pub hint: Option<String>,
}

/// Where a durable block's worker gets its connection from (SSH and helper in the program; fakes in tests).
pub(crate) trait DurableEnv: Send + Sync {
    fn ssh_state(&self) -> Option<ConnState>;
    /// Start connecting (prompts allowed or not).
    fn connect(&self, interactive: bool);
    /// The session link of the connection (blocks up to `wait`).
    fn session_link(&self, wait: Duration) -> Result<Connection, SessionLinkError>;
    /// A normal shell on the connection (no helper); `command` instead of the login shell.
    fn open_plain(
        &self,
        size: TermSize,
        command: Option<String>,
    ) -> Result<Arc<dyn Backend>, TermError>;
    /// Whether a durable session is possible: the connection's main helper is ready and offers sessions (blocks up
    /// to `wait`). Starts no second helper and no daemon (only for asking).
    fn sessions_ready(&self, wait: Duration) -> Result<(), SessionLinkError>;
    /// Whether the helper is not installed and nobody is asked to install it: "Nicht jetzt" or
    /// "Hilfsprogramm entfernen" (no question until the next connect), or "Nie". Nothing would install it.
    fn install_declined(&self) -> bool;
    /// The durable sessions on the target, asked now (blocks up to `wait`); `None` when they cannot be asked.
    /// Starts no daemon.
    fn list_sessions(&self, _wait: Duration) -> Option<Vec<SessionInfo>> {
        None
    }
    /// Ends session `id` on the target (blocks; failures are ignored: the list is asked again).
    fn end_session(&self, _id: &str) {}
    /// The output of session `id` has the marker of a shell of `tt sudo` / `tt su`. Never blocks.
    fn shell_switched(&self, _id: &str, _ready: tangram_proto::switch::Ready) {}
    /// `tt sudo` / `tt su` in session `id` asks for a password. Never blocks.
    fn password_asked(&self, _id: &str, _prompt: tangram_proto::switch::Prompt) {}
}

/// The program's [`DurableEnv`]: the block's SSH connection, its session link and a normal shell (the answer
/// "Normal", or no helper).
pub(crate) struct SshEnv {
    pub mgr: Arc<tangram_ssh::SshManager>,
    pub links: tangram_remote::SessionLinks,
    pub slot: Arc<crate::remote::SshSlot>,
    pub name: String,
}

impl DurableEnv for SshEnv {
    fn ssh_state(&self) -> Option<ConnState> {
        self.mgr.state(&self.slot.key())
    }

    fn connect(&self, interactive: bool) {
        let (params, _) = self.slot.params();
        let policy = if interactive {
            tangram_ssh::PromptPolicy::Interactive
        } else {
            tangram_ssh::PromptPolicy::NoPrompts
        };
        self.mgr.connect(&params, policy);
    }

    fn session_link(&self, wait: Duration) -> Result<Connection, SessionLinkError> {
        self.links.connection(&self.slot.key(), wait)
    }

    fn open_plain(
        &self,
        size: TermSize,
        command: Option<String>,
    ) -> Result<Arc<dyn Backend>, TermError> {
        let mut s = crate::remote::SshStarter {
            mgr: Arc::clone(&self.mgr),
            slot: Arc::clone(&self.slot),
            name: self.name.clone(),
            command,
            // The durable block wrote them already.
            notes: Vec::new(),
        };
        tangram_term::Starter::start(&mut s, size)
    }

    fn install_declined(&self) -> bool {
        self.links.helpers().install_declined(&self.slot.key())
    }

    fn sessions_ready(&self, wait: Duration) -> Result<(), SessionLinkError> {
        let main = self
            .links
            .helpers()
            .connection(&self.slot.key(), wait)
            .map_err(SessionLinkError::Helper)?;
        if main.has(caps::SESSION) {
            Ok(())
        } else {
            Err(SessionLinkError::NoSessions)
        }
    }

    fn list_sessions(&self, wait: Duration) -> Option<Vec<SessionInfo>> {
        self.links
            .helpers()
            .list_sessions(&self.slot.key(), wait)
            .ok()
    }

    fn end_session(&self, id: &str) {
        let _ = self.links.helpers().close_sessions(
            &self.slot.key(),
            &[id.to_owned()],
            Duration::from_secs(5),
        );
    }

    fn shell_switched(&self, id: &str, ready: tangram_proto::switch::Ready) {
        self.links
            .helpers()
            .shell_switched(&self.slot.key(), id, ready);
    }

    fn password_asked(&self, id: &str, prompt: tangram_proto::switch::Prompt) {
        self.links
            .helpers()
            .password_asked(&self.slot.key(), id, prompt);
    }
}

/// `CREATE` entries of the program (the helper adds the environment of the SSH login).
pub(crate) fn session_env() -> Vec<(String, String)> {
    vec![
        ("TERM".into(), "xterm-256color".into()),
        ("COLORTERM".into(), "truecolor".into()),
    ]
}

#[derive(Default)]
struct St {
    phase: Option<Phase>,
    id: Option<String>,
    size: TermSize,
    conn: Option<Connection>,
    plain: Option<Arc<dyn Backend>>,
    /// The block let go (kill): detach and end.
    stop: bool,
    /// "Beenden": close the session on the target before ending.
    close: bool,
    /// "Trennen" of this block: the attach stream is dropped, the session runs on, the block waits
    /// for the user (Enter, "Neu verbinden").
    detach: bool,
    /// Try now (Enter in the block, "Jetzt verbinden"); `interactive`: prompts allowed.
    retry: Option<bool>,
    dropped_at: Option<Instant>,
    exit: Option<ExitStatus>,
    /// The helper says sessions may not survive a logout (`session_warning`).
    warning: Option<String>,
    /// The system says the network may be back: the automatic wait ends now.
    wake: bool,
    /// Start the backoff again from 1 s (set when `wake` ended a wait).
    reset_backoff: bool,
    /// The answer to the question: `true` = durable. Kept, so that the block starts the same way again.
    answer: Option<bool>,
    /// The session to take up first; set until the worker decided (blocks without one wait for it).
    hint: Option<String>,
    /// Free sessions the worker found, waiting for the program's [`Pick`].
    offer: Option<Offer>,
    pick: Option<Pick>,
}

/// What became of a password handed to the session daemon ([`Durable::send_secret`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SecretSent {
    /// Written at the prompt of the session's own process.
    Written,
    /// Not written: no such prompt in time, or the session is gone or not attached.
    NotWritten,
    /// The daemon is older and does not know the request (nothing written).
    Unsupported,
    /// No clear answer (connection lost): it may have been written.
    Unclear,
}

/// Shared state of a durable block (worker, backend, UI).
pub(crate) struct Durable {
    st: Mutex<St>,
    cv: Condvar,
    waker: Waker,
}

impl Durable {
    fn new(id: Option<String>, hint: Option<String>, size: TermSize, waker: Waker) -> Arc<Self> {
        Arc::new(Self {
            st: Mutex::new(St {
                phase: Some(Phase::Starting),
                id,
                hint,
                size,
                ..St::default()
            }),
            cv: Condvar::new(),
            waker,
        })
    }

    /// The state of a block that looks for session `id` and does not reach it, without a worker.
    #[cfg(test)]
    pub fn unreachable(id: &str) -> Arc<Self> {
        let d = Self::new(Some(id.into()), None, TermSize::default(), Arc::new(|| {}));
        d.set_phase(Phase::Disconnected {
            reason: Why::NotConnected,
            retry_at: None,
            needs_input: false,
        });
        d
    }

    fn update(&self, f: impl FnOnce(&mut St)) {
        f(&mut lock(&self.st));
        self.cv.notify_all();
        (self.waker)();
    }

    pub fn phase(&self) -> Phase {
        lock(&self.st).phase.clone().unwrap_or(Phase::Starting)
    }

    /// The session ID once chosen (for the block's spec); `None` for a plain shell or a lost session.
    pub fn id(&self) -> Option<String> {
        lock(&self.st).id.clone()
    }

    /// The user detaches this block from its session (block menu "Trennen"): the session keeps running on the
    /// target, the block waits until [`Self::retry_now`] / [`Self::reconnect`].
    pub fn detach_by_user(&self) {
        self.update(|s| s.detach = true);
    }

    /// "Neu verbinden": attaches to the same session again; an attached block detaches first.
    pub fn reconnect(&self) {
        self.update(|s| {
            if matches!(s.phase, Some(Phase::Attached)) {
                s.detach = true;
            }
            s.retry = Some(true);
        });
    }

    /// Whether the block is attached to its session now (only then "Trennen" does something).
    pub fn is_attached(&self) -> bool {
        matches!(lock(&self.st).phase, Some(Phase::Attached))
    }

    /// A durable session that still runs on the target (closing the block asks "Beenden / Weiterlaufen").
    pub fn is_live(&self) -> bool {
        let st = lock(&self.st);
        st.id.is_some()
            && matches!(
                st.phase,
                Some(Phase::Attached | Phase::Disconnected { .. } | Phase::Starting)
            )
    }

    /// Input was dropped while disconnected, recently.
    pub fn dropped_recently(&self, now: Instant) -> bool {
        lock(&self.st)
            .dropped_at
            .is_some_and(|t| now.saturating_duration_since(t) < DROPPED_HINT)
    }

    /// The answer to "Dauerhafte Sitzung verwenden?"; ignored unless the block asks.
    pub fn answer(&self, durable: bool) {
        self.update(|s| {
            if matches!(s.phase, Some(Phase::Asking)) && s.answer.is_none() {
                s.answer = Some(durable);
            }
        });
    }

    /// The answer given in this start, if any.
    pub fn answered(&self) -> Option<bool> {
        lock(&self.st).answer
    }

    /// Whether the block shows the question now.
    pub fn is_asking(&self) -> bool {
        matches!(lock(&self.st).phase, Some(Phase::Asking))
    }

    /// The free sessions the worker found and waits to hear about (`durable_pick.rs`).
    pub fn offer(&self) -> Option<Offer> {
        let st = lock(&self.st);
        if st.stop || st.pick.is_some() {
            return None;
        }
        st.offer.clone()
    }

    /// The block remembers a session and has not decided yet: blocks of its connection without one wait.
    pub fn awaits_hint(&self) -> bool {
        let st = lock(&self.st);
        // A block that went another way (normal shell, failed, ended) never decides.
        !st.stop
            && st.hint.is_some()
            && st.exit.is_none()
            && matches!(
                st.phase,
                Some(Phase::Starting | Phase::Waiting(_) | Phase::Disconnected { .. })
            )
    }

    /// The program's answer to the offer; ignored without one.
    pub fn pick(&self, p: Pick) {
        self.update(|s| {
            if s.offer.is_some() && s.pick.is_none() {
                // The block's spec keeps naming the session until the block starts again with it.
                if let Pick::Handover(id) = &p {
                    s.id = Some(id.clone());
                }
                s.pick = Some(p);
            }
        });
    }

    /// The list is shown over the block.
    pub fn show_choice(&self) {
        self.update(|s| {
            if s.offer.is_some() && !s.stop {
                s.phase = Some(Phase::Choosing);
            }
        });
    }

    /// Waits for the program's answer to the offer; `None` when the block let go first.
    fn wait_pick(&self) -> Option<Pick> {
        let mut st = lock(&self.st);
        loop {
            if st.stop {
                return None;
            }
            if let Some(p) = st.pick.take() {
                st.offer = None;
                return Some(p);
            }
            st = self
                .cv
                .wait_timeout(st, Duration::from_secs(3600))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    /// Waits for the answer; `None` when the block let go first.
    fn wait_answer(&self) -> Option<bool> {
        let mut st = lock(&self.st);
        loop {
            if st.stop {
                return None;
            }
            if let Some(a) = st.answer {
                return Some(a);
            }
            st = self
                .cv
                .wait_timeout(st, Duration::from_secs(3600))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    /// Try to reconnect now (Enter, "Jetzt verbinden"); `interactive`: prompts are allowed.
    pub fn retry_now(&self, interactive: bool) {
        self.update(|s| s.retry = Some(interactive || s.retry == Some(true)));
    }

    /// "Beenden": the session ends on the target (now, or at the next connect if offline: the caller keeps the
    /// ID for that). The block's output ends.
    pub fn close_session(&self) {
        self.update(|s| {
            s.close = true;
            s.stop = true;
        });
    }

    /// A normal shell runs through this backend (no helper, or the answer "Normal").
    pub fn is_plain(&self) -> bool {
        matches!(lock(&self.st).phase, Some(Phase::Plain(_)))
    }

    /// Hands `secret` to the session daemon, which writes it to the terminal only once the session's own process
    /// reads a line without echo (`SESSION_SECRET`); waits up to `wait` for that. Needs the attached
    /// session.
    pub fn send_secret(&self, secret: tangram_proto::SecretBytes, wait: Duration) -> SecretSent {
        let (conn, id) = {
            let st = lock(&self.st);
            if !matches!(st.phase, Some(Phase::Attached)) {
                return SecretSent::NotWritten;
            }
            match (st.conn.clone(), st.id.clone()) {
                (Some(c), Some(i)) => (c, i),
                _ => return SecretSent::NotWritten,
            }
        };
        let wait_ms = u32::try_from(wait.as_millis()).unwrap_or(u32::MAX);
        let req = Request::SessionSecret {
            id,
            secret,
            wait_ms,
        };
        match conn.request_timeout(&req, wait + Duration::from_secs(5)) {
            Ok(Reply::Unit) => SecretSent::Written,
            Err(RemoteError::Session(e)) if e.kind == SessionErrorKind::NoPrompt => {
                SecretSent::NotWritten
            }
            Err(RemoteError::Session(e)) if e.kind == SessionErrorKind::NotFound => {
                SecretSent::NotWritten
            }
            // An older daemon does not know the request (it wrote nothing).
            Err(RemoteError::BadRequest(_) | RemoteError::Unsupported(_)) => {
                SecretSent::Unsupported
            }
            // Connection lost on the way, or something else: it may have been written.
            _ => SecretSent::Unclear,
        }
    }

    /// Hands `password` to the daemon for the `tt sudo` / `tt su` (`to`: kind and target) that asks in session `id`
    /// (see [`tangram_proto::Connection::switch_password`]). Blocks up to `wait` and longer: not for the UI thread.
    pub fn send_switch_password(
        &self,
        id: &str,
        password: &tangram_proto::SecretBytes,
        wait: Duration,
        to: (tangram_proto::switch::SwitchVia, &str),
        asker: Option<&str>,
    ) -> Result<(), RemoteError> {
        let conn = {
            let st = lock(&self.st);
            let attached = matches!(st.phase, Some(Phase::Attached));
            let same = attached && st.id.as_deref() == Some(id);
            st.conn.clone().filter(|_| same)
        };
        match conn {
            Some(c) => c.switch_password(id, password, wait, to.0, to.1, asker),
            None => Err(RemoteError::Session(
                tangram_proto::session::SessionError::new(
                    SessionErrorKind::NotFound,
                    "not attached",
                ),
            )),
        }
    }

    /// "Beenden" was chosen and the worker has not ended yet: it still closes the session on the target (the
    /// connection must stay until then).
    pub fn closing(&self) -> bool {
        let st = lock(&self.st);
        st.close && st.exit.is_none()
    }

    /// The warning if the target ends sessions at logout (`KillUserProcesses=yes`), or another note of
    /// the helper.
    pub fn warning(&self) -> Option<Text> {
        let w = lock(&self.st).warning.clone()?;
        Some(if w == tangram_proto::session::WARN_KILL_USER_PROCESSES {
            t::durable::warning_kill_user_processes()
        } else {
            // A note code this version does not know (a newer helper): the general words, the code as data.
            t::durable::warning_other(Text::data(w))
        })
    }

    fn stopping(&self) -> bool {
        lock(&self.st).stop
    }

    fn set_phase(&self, p: Phase) {
        self.update(|s| {
            if !s.stop || matches!(p, Phase::Ended | Phase::Lost | Phase::Failed(_)) {
                s.phase = Some(p);
            }
        });
    }

    /// Back from sleep or the network changed: a block waiting for its next automatic attempt tries
    /// now, with the backoff from the start. A block that waits for the user (input needed, disconnected by
    /// the user, taken over elsewhere) is left alone. Returns whether it was woken.
    pub fn network_changed(&self) -> bool {
        let mut st = lock(&self.st);
        let waiting = !st.stop
            && matches!(
                st.phase,
                Some(
                    Phase::Disconnected {
                        needs_input: false,
                        ..
                    } | Phase::Waiting(_)
                )
            );
        if waiting {
            st.wake = true;
            drop(st);
            self.cv.notify_all();
        }
        waiting
    }

    /// Whether a system event ended the last wait: the caller starts its backoff again.
    fn take_reset(&self) -> bool {
        std::mem::take(&mut lock(&self.st).reset_backoff)
    }

    /// Waits until `deadline` (or forever), a retry request or the stop. Returns the retry request.
    fn wait(&self, deadline: Option<Instant>) -> Option<bool> {
        self.wait_until(deadline, false)
    }

    /// [`Self::wait`] for an automatic attempt: also ends when the system says the network may be back
    /// (`Some(false)`, as a retry without prompts).
    fn wait_auto(&self, deadline: Option<Instant>) -> Option<bool> {
        self.wait_until(deadline, true)
    }

    fn wait_until(&self, deadline: Option<Instant>, wakeable: bool) -> Option<bool> {
        let mut st = lock(&self.st);
        loop {
            if st.stop {
                return None;
            }
            if let Some(i) = st.retry.take() {
                return Some(i);
            }
            if wakeable && std::mem::take(&mut st.wake) {
                st.reset_backoff = true;
                return Some(false);
            }
            let left = match deadline {
                Some(d) => {
                    let left = d.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return None;
                    }
                    left
                }
                None => Duration::from_secs(3600),
            };
            st = self
                .cv
                .wait_timeout(st, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
}

/// A system event of this frame (back from sleep, network changed) wakes the durable blocks that wait
/// for their next automatic attempt. Returns how many were woken.
pub(crate) fn on_system_event(
    event: Option<crate::sysevents::SystemEvent>,
    blocks: impl Iterator<Item = Arc<Durable>>,
) -> usize {
    if event.is_none() {
        return 0;
    }
    blocks.filter(|d| d.network_changed()).count()
}

/// Starts durable sessions for a terminal block (first start and Enter after the end).
pub(crate) struct DurableStarter {
    pub env: Arc<dyn DurableEnv>,
    pub cfg: DurableConfig,
    pub waker: Waker,
    /// The block's current session state (the UI reads it; replaced on every start).
    pub current: Arc<Mutex<Option<Arc<Durable>>>>,
}

impl tangram_term::Starter for DurableStarter {
    fn start(&mut self, size: TermSize) -> Result<Arc<dyn Backend>, TermError> {
        // A restart (Enter after the end) always starts a new session; prompts are allowed then. An answer to the
        // question holds for the block's next starts.
        if let Some(a) = lock(&self.current).as_ref().and_then(|d| d.answered()) {
            self.cfg.mode = if a {
                StartMode::Durable
            } else {
                StartMode::Normal
            };
        }
        let cfg = self.cfg.clone();
        self.cfg.id = None;
        self.cfg.hint = None;
        self.cfg.interactive = true;
        let hint = cfg.hint.clone().filter(|_| cfg.lookup && cfg.id.is_none());
        let d = Durable::new(cfg.id.clone(), hint, size, Arc::clone(&self.waker));
        *lock(&self.current) = Some(Arc::clone(&d));
        let (tx, rx) = mpsc::sync_channel(OUT_QUEUE);
        let replay = Arc::new(Replay::default());
        let w = Arc::clone(&d);
        let env = Arc::clone(&self.env);
        let told = Arc::clone(&replay);
        std::thread::Builder::new()
            .name("tangram-durable".into())
            .spawn(move || {
                let out = Out {
                    tx,
                    replay: told,
                    d: Arc::clone(&w),
                };
                let end = run(&w, &*env, &cfg, &out);
                w.update(|s| {
                    s.exit = Some(end);
                    s.conn = None;
                });
                // `out` drops here: the terminal sees the end of the output.
            })
            .map_err(|e| TermError::Start(Box::new(e)))?;
        Ok(Arc::new(DurableBackend {
            d,
            reader: Mutex::new(Some(OutReader {
                rx,
                pending: Vec::new(),
                pos: 0,
            })),
            replay,
        }))
    }
}

/// The terminal's side.
pub(crate) struct DurableBackend {
    d: Arc<Durable>,
    reader: Mutex<Option<OutReader>>,
    replay: Arc<Replay>,
}

struct OutReader {
    rx: Receiver<Vec<u8>>,
    pending: Vec<u8>,
    pos: usize,
}

impl Read for OutReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        while self.pos >= self.pending.len() {
            match self.rx.recv() {
                Ok(c) => {
                    self.pending = c;
                    self.pos = 0;
                }
                Err(_) => return Ok(0),
            }
        }
        let n = buf.len().min(self.pending.len() - self.pos);
        buf[..n].copy_from_slice(&self.pending[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

impl Backend for DurableBackend {
    fn replay(&self) -> Option<Arc<Replay>> {
        Some(Arc::clone(&self.replay))
    }

    fn take_reader(&self) -> Result<Box<dyn Read + Send>, TermError> {
        lock(&self.reader)
            .take()
            .map(|r| Box::new(r) as Box<dyn Read + Send>)
            .ok_or_else(|| TermError::Start("output was already taken".into()))
    }

    fn write(&self, data: &[u8]) -> io::Result<()> {
        let (conn, plain, id, phase) = {
            let st = lock(&self.d.st);
            (
                st.conn.clone(),
                st.plain.clone(),
                st.id.clone(),
                st.phase.clone(),
            )
        };
        if let Some(p) = plain {
            return p.write(data);
        }
        match (phase, conn, id) {
            (Some(Phase::Attached), Some(conn), Some(id)) => {
                // Small requests in order: each is one frame, so they never overtake each other.
                for chunk in data.chunks(MAX_INPUT) {
                    let _ = conn.request_async(
                        &Request::SessionInput {
                            id: id.clone(),
                            bytes: chunk.to_vec(),
                        },
                        |_| {},
                    );
                }
            }
            (Some(Phase::Disconnected { needs_input, .. }), _, _) => {
                // Not sent: a key must not arrive minutes later in another situation. Enter
                // reconnects at once.
                let enter = data.contains(&b'\r');
                self.d.update(|s| {
                    s.dropped_at = Some(Instant::now());
                    if enter {
                        s.retry = Some(needs_input);
                    }
                });
            }
            _ => {}
        }
        Ok(())
    }

    fn resize(&self, size: TermSize) -> io::Result<()> {
        let (conn, plain, id) = {
            let mut st = lock(&self.d.st);
            st.size = size;
            let live = matches!(st.phase, Some(Phase::Attached));
            (
                st.conn.clone().filter(|_| live),
                st.plain.clone(),
                st.id.clone(),
            )
        };
        if let Some(p) = plain {
            return p.resize(size);
        }
        if let (Some(conn), Some(id)) = (conn, id) {
            let _ = conn.request_async(
                &Request::SessionResize {
                    id,
                    cols: size.cols,
                    rows: size.rows,
                },
                |_| {},
            );
        }
        Ok(())
    }

    fn wait_end(&self, timeout: Duration) -> Option<ExitStatus> {
        let deadline = Instant::now() + timeout;
        let mut st = lock(&self.d.st);
        loop {
            if let Some(e) = &st.exit {
                return Some(e.clone());
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            st = self
                .d
                .cv
                .wait_timeout(st, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    /// The block lets go (closed, program ends, restart): detach. The session keeps running unless
    /// [`Durable::close_session`] was called.
    fn kill(&self) {
        let plain = lock(&self.d.st).plain.clone();
        if let Some(p) = plain {
            p.kill();
        }
        self.d.update(|s| s.stop = true);
    }
}

/// Output towards the terminal (bounded: a slow terminal slows the session down through the credits).
struct Out {
    tx: SyncSender<Vec<u8>>,
    /// Told about every piece before it is sent (the terminal answers no queries of a replay).
    replay: Arc<Replay>,
    d: Arc<Durable>,
}

impl Out {
    /// Live output, or a line of the program.
    fn send(&self, bytes: Vec<u8>) -> bool {
        self.send_as(bytes, false)
    }

    /// `replayed`: old output of the session played again.
    fn send_as(&self, mut bytes: Vec<u8>, replayed: bool) -> bool {
        if bytes.is_empty() {
            return true;
        }
        self.replay.announce(bytes.len(), replayed);
        loop {
            match self.tx.try_send(bytes) {
                Ok(()) => return true,
                Err(TrySendError::Disconnected(_)) => return false,
                Err(TrySendError::Full(b)) => {
                    if self.d.stopping() {
                        return false;
                    }
                    bytes = b;
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
        }
    }

    fn line(&self, text: &str) -> bool {
        self.send(format!("\r\n\x1b[2m{text}\x1b[0m\r\n").into_bytes())
    }
}

/// How an attach stream ended.
enum Attach {
    Exited(ExitStatus),
    Closed,
    Lost,
    TakenOver,
    /// The user chose "Trennen" in the block menu.
    Detached,
    Stopped,
    Broken(Why),
}

fn exit_of(code: Option<i32>, signal: Option<String>) -> ExitStatus {
    match signal {
        Some(s) => ExitStatus::signaled(s),
        None => ExitStatus::exited(code),
    }
}

fn session_kind(e: &RemoteError) -> Option<SessionErrorKind> {
    match e {
        RemoteError::Session(s) => Some(s.kind),
        _ => None,
    }
}

/// Why a `CREATE` failed.
fn create_failure(e: &RemoteError) -> Why {
    match session_kind(e) {
        Some(SessionErrorKind::Spawn) => Why::CreateSpawn,
        Some(SessionErrorKind::Unsafe) => Why::CreateUnsafe,
        Some(SessionErrorKind::Daemon) => Why::CreateDaemon,
        Some(SessionErrorKind::Limit) => Why::CreateLimit,
        _ => Why::Remote(e.clone()),
    }
}

fn ssh_reason(state: Option<&ConnState>) -> Why {
    match state {
        Some(ConnState::Disconnected(r)) => Why::SshLost(r.clone()),
        Some(ConnState::NeedsInput(n)) => Why::NeedsInput(n.clone()),
        _ => Why::NotConnected,
    }
}

/// Whether the worker waits for the user in SSH state `s` instead of trying again by itself: input is needed,
/// the user disconnected, or the host key is not settled: changed (dialog after Enter), revoked, or not trusted
/// (`StrictHostKeyChecking yes`). Trying again by itself would only meet the same key every few seconds; Enter
/// connects again with the usual questions, and a revoked key stays refused.
pub(crate) fn waits_for_user(s: &ConnState) -> bool {
    matches!(
        s,
        ConnState::NeedsInput(_)
            | ConnState::Disconnected(
                DisconnectReason::ByUser
                    | DisconnectReason::HostKeyChanged(_)
                    | DisconnectReason::HostKeyRevoked { .. }
                    | DisconnectReason::HostKeyNotTrusted { .. }
            )
    )
}

/// The worker of one durable start. Returns how the output ended.
fn run(d: &Durable, env: &dyn DurableEnv, cfg: &DurableConfig, out: &Out) -> ExitStatus {
    let mut backoff = Backoff::default();
    let mut created = cfg.id.is_some();
    // After a restart of the program the emulator is empty: replay everything held.
    let mut offset: Option<u64> = None;
    // The session was made just now: what it wrote before the first attach is no replay, a new shell waits for
    // the answers to its first queries.
    let mut fresh = false;
    // Lives as long as the offset: it may hold back the last bytes of a lost attach.
    let mut marks = MarkFilter::default();
    let mut connected_once = false;
    let mut asked = false;
    // A new block connects with the block's policy; reconnects never ask.
    let mut interactive = cfg.interactive;
    let mut next_try = Some(Instant::now());
    // Counted from the connection being up: a login that takes long (password, host key) must not use up
    // the helper's time to decide.
    let mut decide_until: Option<Instant> = None;
    // A new block says first what connecting leaves out (also before a normal shell).
    if !created && !out.send(crate::remote::note_lines(&cfg.notes).into_bytes()) {
        return stop(d, env, &mut offset);
    }
    if !created && cfg.mode == StartMode::Normal {
        return run_plain(d, env, cfg, out, Why::Chosen);
    }
    // Ask before the first session; once answered "Dauerhaft", this is an explicit choice.
    let mut ask = !created && cfg.mode == StartMode::Ask;
    // Free sessions on the target are looked for once, before a new one would be made.
    let mut looked = !cfg.lookup;
    loop {
        if d.stopping() {
            return stop(d, env, &mut offset);
        }
        if d.take_reset() {
            // Back from sleep or a new network: short waits again.
            backoff.reset();
        }
        // 1. The SSH connection.
        let state = env.ssh_state();
        match &state {
            Some(ConnState::Connected) => {
                connected_once = true;
                asked = false;
                // The user's wish to connect (Enter) is fulfilled: only the attempt they asked for may ask.
                // Without this a "yes" given while SSH stood would make the first automatic attempt after a
                // later drop ask, too.
                interactive = false;
            }
            Some(ConnState::Connecting | ConnState::WaitingForInput) => {
                let _ = d.wait(Some(Instant::now() + Duration::from_millis(50)));
                continue;
            }
            Some(s) if waits_for_user(s) && (asked || connected_once || created) => {
                // Never ask by itself: the user presses Enter (or "Jetzt verbinden").
                let reason = match &state {
                    Some(ConnState::Disconnected(DisconnectReason::ByUser)) => Why::Disconnected,
                    s => ssh_reason(s.as_ref()),
                };
                if !created {
                    return plain_end(&state, &cfg.name);
                }
                d.set_phase(Phase::Disconnected {
                    reason,
                    retry_at: None,
                    needs_input: true,
                });
                match d.wait(None) {
                    Some(i) => {
                        // The user's Enter may ask; the automatic attempts after it never do.
                        env.connect(i);
                        interactive = false;
                        asked = true;
                    }
                    None => continue,
                }
                continue;
            }
            _ => {
                if asked && !created && !connected_once {
                    // A new block that cannot connect ends like a normal one.
                    return plain_end(&state, &cfg.name);
                }
                let now = Instant::now();
                if next_try.is_none_or(|t| t <= now) {
                    env.connect(interactive);
                    interactive = false;
                    asked = true;
                    next_try = Some(now + backoff.next());
                    let _ = d.wait(Some(now + Duration::from_millis(50)));
                    continue;
                }
                d.set_phase(Phase::Disconnected {
                    reason: ssh_reason(state.as_ref()),
                    retry_at: next_try,
                    needs_input: false,
                });
                if let Some(i) = d.wait_auto(next_try) {
                    interactive = i;
                    next_try = Some(Instant::now());
                }
                continue;
            }
        }
        // 2a. The question: only when a durable session is possible; it starts nothing on the target.
        if ask {
            match env.sessions_ready(Duration::from_secs(1)) {
                Ok(()) => {
                    // A session that runs on is taken up without the question (it is durable already).
                    if !looked {
                        looked = true;
                        match look_for_free(d, env) {
                            Found::Take(id) => {
                                d.update(|s| s.id = Some(id));
                                created = true;
                                ask = false;
                                continue;
                            }
                            Found::New => {}
                            Found::Cancel => return not_connected(d),
                            Found::Handover => return handed_over(d, env, &mut offset),
                            Found::Stop => return stop(d, env, &mut offset),
                        }
                    }
                    d.set_phase(Phase::Asking);
                    match d.wait_answer() {
                        None => return stop(d, env, &mut offset),
                        Some(false) => {
                            return run_plain(d, env, cfg, out, Why::Chosen);
                        }
                        Some(true) => {
                            ask = false;
                            d.set_phase(Phase::Starting);
                            continue;
                        }
                    }
                }
                Err(SessionLinkError::Helper(
                    HelperState::NotConnected
                    | HelperState::Checking
                    | HelperState::Starting
                    | HelperState::Installing,
                )) if Instant::now()
                    < *decide_until.get_or_insert_with(|| Instant::now() + cfg.decide_wait) =>
                {
                    // The program has not seen the connection yet, or the helper is being checked.
                    let _ = d.wait(Some(Instant::now() + Duration::from_millis(100)));
                    continue;
                }
                // No helper (not installed, refused, failed, no sessions): nothing to ask, a normal shell.
                Err(e) => return run_plain(d, env, cfg, out, Why::Link(e)),
            }
        }
        // 2. The session link (helper).
        let wait = if created {
            LINK_WAIT
        } else {
            Duration::from_secs(1)
        };
        let conn = match env.session_link(wait) {
            Ok(c) => {
                let w = c.welcome().session_warning.clone();
                if w.is_some() {
                    d.update(|s| s.warning = w);
                }
                c
            }
            Err(SessionLinkError::Helper(
                HelperState::NotConnected
                | HelperState::Checking
                | HelperState::Starting
                | HelperState::Installing,
            )) if created => {
                // The program has not seen the connection yet, or the helper is being checked.
                let _ = d.wait(Some(Instant::now() + Duration::from_millis(100)));
                continue;
            }
            // Not installed and nobody is asked to install it (removed with "Hilfsprogramm entfernen", or "Nicht
            // jetzt"): waiting would never end. A normal shell, and the block says why.
            Err(SessionLinkError::Helper(HelperState::NeedsInstall { .. }))
                if !created && env.install_declined() =>
            {
                out.line(&t::term_end::durable_not_installed_line().resolve());
                return run_plain(d, env, cfg, out, Why::NotInstalled);
            }
            // Durable was chosen: no normal shell instead. Wait for the helper as long as it takes,
            // visibly; end with the reason if it cannot come.
            Err(SessionLinkError::Helper(s)) if !created && helper_may_come(&s) => {
                d.set_phase(Phase::Waiting(Why::WaitsFor(s)));
                let _ = d.wait_auto(Some(Instant::now() + Duration::from_millis(500)));
                continue;
            }
            Err(e) if !created => {
                let why = Why::Link(e);
                let notice = t::term_end::durable_not_possible(why.text()).resolve();
                d.set_phase(Phase::Failed(why));
                return ExitStatus::exited(None).with_notice(notice);
            }
            Err(e) => {
                let at = Instant::now() + backoff.next();
                d.set_phase(Phase::Disconnected {
                    reason: Why::Link(e),
                    retry_at: Some(at),
                    needs_input: false,
                });
                if let Some(i) = d.wait_auto(Some(at)) {
                    interactive = i;
                }
                continue;
            }
        };
        // 3a. A session that runs on and nobody shows is taken up instead of a new one.
        if !created && !looked {
            looked = true;
            match look_for_free(d, env) {
                Found::Take(id) => {
                    d.update(|s| s.id = Some(id));
                    created = true;
                }
                Found::New => {}
                Found::Cancel => return not_connected(d),
                Found::Handover => return handed_over(d, env, &mut offset),
                Found::Stop => return stop(d, env, &mut offset),
            }
        }
        // 3. Create the session (a new block).
        if !created {
            let id = new_session_id();
            d.update(|s| s.id = Some(id.clone()));
            let size = lock(&d.st).size;
            let r = conn.request_timeout(
                &Request::SessionCreate(CreateSession {
                    id: id.clone(),
                    command: cfg.command.clone(),
                    cwd: None,
                    env: cfg.env.clone(),
                    cols: size.cols,
                    rows: size.rows,
                    ring_limit: DEFAULT_RING,
                    orphan_timeout_s: cfg.orphan_s,
                }),
                cfg.create_wait,
            );
            match r {
                Ok(_) => created = true,
                Err(RemoteError::Cancelled) => {
                    // The daemon does not answer: say so (never a silent normal shell). A late CREATE is closed
                    // again, best effort.
                    let _ = conn.request_async(&Request::SessionClose { id }, |_| {});
                    d.update(|s| s.id = None);
                    d.set_phase(Phase::Failed(Why::DaemonSilent));
                    return ExitStatus::exited(None).with_notice(
                        t::term_end::durable_daemon_silent(Why::DaemonSilent.text()).resolve(),
                    );
                }
                Err(e) if session_kind(&e) == Some(SessionErrorKind::AlreadyExists) => {
                    created = true;
                }
                Err(RemoteError::Disconnected(_)) => continue,
                Err(e) => {
                    let why = create_failure(&e);
                    d.update(|s| s.id = None);
                    let notice = t::term_end::durable_not_started(why.text()).resolve();
                    d.set_phase(Phase::Failed(why));
                    return ExitStatus::exited(None).with_notice(notice);
                }
            }
            offset = Some(0);
            fresh = true;
        }
        // 4. Attach and stream.
        match attach(
            d,
            env,
            &conn,
            cfg,
            out,
            &mut offset,
            std::mem::take(&mut fresh),
            &mut marks,
            &mut backoff,
        ) {
            Attach::Exited(status) => {
                if let Some(id) = d.id() {
                    let _ = conn.request_async(&Request::SessionClose { id }, |_| {});
                }
                d.update(|s| s.id = None);
                d.set_phase(Phase::Ended);
                return status;
            }
            Attach::Closed => {
                d.update(|s| s.id = None);
                d.set_phase(Phase::Ended);
                return ExitStatus::exited(None)
                    .with_notice(t::term_end::session_ended().resolve());
            }
            Attach::Lost => {
                d.update(|s| s.id = None);
                d.set_phase(Phase::Lost);
                return ExitStatus::exited(None).with_notice(t::term_end::durable_lost().resolve());
            }
            Attach::Stopped => return stop(d, env, &mut offset),
            Attach::Detached => {
                d.update(|s| s.conn = None);
                d.set_phase(Phase::Disconnected {
                    reason: Why::DetachedByUser,
                    retry_at: None,
                    needs_input: true,
                });
                if let Some(i) = d.wait(None) {
                    interactive = i;
                }
            }
            Attach::TakenOver => {
                d.set_phase(Phase::Disconnected {
                    reason: Why::TakenOver,
                    retry_at: None,
                    needs_input: true,
                });
                if let Some(i) = d.wait(None) {
                    interactive = i;
                }
            }
            Attach::Broken(reason) => {
                let at = Instant::now() + backoff.next();
                next_try = Some(at);
                d.set_phase(Phase::Disconnected {
                    reason,
                    retry_at: Some(at),
                    needs_input: false,
                });
                if let Some(i) = d.wait_auto(Some(at)) {
                    interactive = i;
                    next_try = Some(Instant::now());
                }
            }
        }
    }
}

/// The block let go: close the session if asked to (needs the link; offline the caller remembers the ID).
fn stop(d: &Durable, env: &dyn DurableEnv, _offset: &mut Option<u64>) -> ExitStatus {
    let (close, id) = {
        let st = lock(&d.st);
        (st.close, st.id.clone())
    };
    if close
        && let Some(id) = id
        && env.ssh_state() == Some(ConnState::Connected)
        && let Ok(conn) = env.session_link(Duration::from_secs(5))
    {
        let _ = conn.request_timeout(&Request::SessionClose { id }, Duration::from_secs(5));
        d.update(|s| s.id = None);
    }
    if close {
        // "Diese Sitzung beenden" in a block that stays: it says so, Enter starts a new one. Offline, the program
        // remembered the ID to close it at the next connect.
        d.update(|s| s.id = None);
        d.set_phase(Phase::Ended);
        return ExitStatus::exited(None).with_notice(t::term_end::session_ended().resolve());
    }
    ExitStatus::disconnected("")
}

/// How long asking the target for its sessions may take before a new block makes a new session anyway.
const LIST_WAIT: Duration = Duration::from_secs(3);

/// What looking for a free session gave.
enum Found {
    /// Take up this session (now in the block's state).
    Take(String),
    /// Make a new one, as before.
    New,
    /// Esc in the list: not connected.
    Cancel,
    /// The block starts again from its spec with the session (the program restarts it); the worker waits for that.
    Handover,
    /// The block let go.
    Stop,
}

/// Asks the target for the sessions that run and nobody is attached to, and lets the program decide
/// (`durable_pick.rs`): take one up, make a new one, or show the list and wait for the user. Without sessions (or when
/// they cannot be asked) a new one is made without delay.
fn look_for_free(d: &Durable, env: &dyn DurableEnv) -> Found {
    let hint = lock(&d.st).hint.clone();
    // After "End session" the list stays open, whatever it holds then.
    let mut keep = false;
    let found = loop {
        if d.stopping() {
            break Found::Stop;
        }
        let Some(list) = env.list_sessions(LIST_WAIT) else {
            break Found::New;
        };
        let list: Vec<SessionInfo> = list
            .into_iter()
            .filter(|s| {
                matches!(s.state, tangram_proto::session::SessionState::Running) && !s.attached
            })
            .collect();
        if list.is_empty() && !keep {
            break Found::New;
        }
        d.update(|s| {
            s.offer = Some(Offer {
                list,
                hint: hint.clone(),
                since: Instant::now(),
                keep,
            });
            s.pick = None;
        });
        match d.wait_pick() {
            None => break Found::Stop,
            Some(Pick::Take(id)) => break Found::Take(id),
            Some(Pick::Handover(id)) => {
                d.update(|s| s.id = Some(id));
                break Found::Handover;
            }
            Some(Pick::New) => break Found::New,
            Some(Pick::Cancel) => break Found::Cancel,
            Some(Pick::Relist) => {}
            Some(Pick::Close(id)) => {
                env.end_session(&id);
                keep = true;
            }
        }
    };
    d.update(|s| {
        s.hint = None;
        s.offer = None;
        s.pick = None;
        if matches!(s.phase, Some(Phase::Choosing)) {
            s.phase = Some(Phase::Starting);
        }
    });
    found
}

/// Esc in the list of sessions: nothing was started; Enter in the block looks again.
fn not_connected(d: &Durable) -> ExitStatus {
    d.set_phase(Phase::Ended);
    ExitStatus::exited(None).with_notice(t::durable::pick_not_connected().resolve())
}

/// The block starts again with the chosen session (as its user): wait until the program lets go of this one.
fn handed_over(d: &Durable, env: &dyn DurableEnv, offset: &mut Option<u64>) -> ExitStatus {
    while !d.stopping() {
        let _ = d.wait(None);
    }
    stop(d, env, offset)
}

/// Whether an explicitly durable block waits for the helper in state `s` (it may still become usable: being
/// checked, started or installed, not seen yet, or waiting for the install question).
fn helper_may_come(s: &HelperState) -> bool {
    matches!(
        s,
        HelperState::NotConnected
            | HelperState::Checking
            | HelperState::Starting
            | HelperState::Installing
            | HelperState::NeedsInstall { .. }
    )
}

/// Whether the block menu offers "Dauerhafte Sitzung ausschalten" (`true`) or "… einschalten" (`false`) for a
/// block in `phase` (`None`: a normal SSH shell without the durable backend). Durable is on when it was chosen
/// and has not given way to a normal shell: attached, reconnecting, waiting for the helper, failed (switching
/// off is the way to a normal shell then), ended or lost. A normal shell (also one chosen in the question) and a
/// block that still asks are off.
pub(crate) fn durable_on(phase: Option<&Phase>) -> bool {
    match phase {
        None | Some(Phase::Plain(_) | Phase::Asking) => false,
        Some(
            Phase::Starting
            | Phase::Attached
            | Phase::Disconnected { .. }
            | Phase::Waiting(_)
            | Phase::Failed(_)
            | Phase::Ended
            | Phase::Lost
            | Phase::Choosing,
        ) => true,
    }
}

/// A new block whose connection failed: the same end as a normal SSH block.
fn plain_end(state: &Option<ConnState>, name: &str) -> ExitStatus {
    let reason = match state {
        Some(ConnState::Disconnected(r)) => tangram_ssh::ShellExit::Disconnected(r.clone()),
        Some(ConnState::NeedsInput(n)) => {
            tangram_ssh::ShellExit::Disconnected(DisconnectReason::NeedsInput(n.clone()))
        }
        _ => tangram_ssh::ShellExit::Disconnected(DisconnectReason::ByUser),
    };
    crate::remote::exit_status(&reason, name, false)
}

/// No durable sessions here: a normal shell through this backend.
fn run_plain(
    d: &Durable,
    env: &dyn DurableEnv,
    cfg: &DurableConfig,
    out: &Out,
    why: Why,
) -> ExitStatus {
    let size = lock(&d.st).size;
    let backend = match env.open_plain(size, cfg.plain_command.clone()) {
        Ok(b) => b,
        Err(e) => {
            return ExitStatus::exited(None).with_notice(
                t::term_end::shell_start_failed_plain(Text::data(e.to_string())).resolve(),
            );
        }
    };
    let mut reader = match backend.take_reader() {
        Ok(r) => r,
        Err(e) => {
            return ExitStatus::exited(None).with_notice(
                t::term_end::shell_start_failed_plain(Text::data(e.to_string())).resolve(),
            );
        }
    };
    d.update(|s| {
        s.id = None;
        s.plain = Some(Arc::clone(&backend));
        s.phase = Some(Phase::Plain(why));
    });
    let mut buf = vec![0u8; 32 * 1024];
    loop {
        match reader.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if !out.send(buf[..n].to_vec()) {
                    backend.kill();
                    break;
                }
            }
        }
    }
    backend
        .wait_end(Duration::from_secs(2))
        .unwrap_or_else(|| ExitStatus::exited(None))
}

/// One attach: replay from `offset` (or all after a restart), then follow. Credits every item. `fresh`: the first
/// attach right after the session was made, nothing of it is a replay.
#[allow(clippy::too_many_arguments)]
fn attach(
    d: &Durable,
    env: &dyn DurableEnv,
    conn: &Connection,
    cfg: &DurableConfig,
    out: &Out,
    offset: &mut Option<u64>,
    fresh: bool,
    marks: &mut MarkFilter,
    backoff: &mut Backoff,
) -> Attach {
    let (id, size) = {
        let st = lock(&d.st);
        (st.id.clone().unwrap_or_default(), st.size)
    };
    let from = *offset;
    let req = Request::SessionAttach(AttachSession {
        id: id.clone(),
        from,
        cols: size.cols,
        rows: size.rows,
        window: DEFAULT_WINDOW,
        orphan_timeout_s: cfg.orphan_s,
    });
    let (handle, rx) = match conn.stream_channel(&req) {
        Ok(x) => x,
        Err(e) => return Attach::Broken(Why::Remote(e)),
    };
    let mut exit: Option<ExitStatus> = None;
    // Output before this offset is a replay.
    let mut live_from = 0;
    loop {
        if d.stopping() {
            // Dropping the handle cancels the stream: detached, the shell runs on.
            drop(handle);
            return Attach::Stopped;
        }
        if std::mem::take(&mut lock(&d.st).detach) {
            drop(handle);
            return Attach::Detached;
        }
        let msg = match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(m) => m,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => {
                return Attach::Broken(Why::Disconnected);
            }
        };
        match msg {
            StreamMsg::Item(Item::SessionStarted(s)) => {
                if from.is_none() || s.gap {
                    // Modes in effect at the replay's start (alternate screen, mouse, …).
                    out.send(s.modes);
                }
                if s.gap && from.is_some() {
                    out.line(&t::term_end::durable_output_gap().resolve());
                }
                *offset = Some(s.start);
                marks.attached(s.start, s.written);
                live_from = if fresh { 0 } else { s.written };
                backoff.reset();
                d.update(|st| {
                    st.conn = Some(conn.clone());
                    st.phase = Some(Phase::Attached);
                    st.wake = false;
                    // A resize while the attach was on its way was only stored (not attached
                    // yet): send it now, or the shell keeps the old width while the block shows
                    // another one (readline then wraps in the wrong column and
                    // overwrites the line). Sent under the lock, so a later resize goes after it.
                    if (st.size.cols, st.size.rows) != (size.cols, size.rows) {
                        let _ = conn.request_async(
                            &Request::SessionResize {
                                id: st.id.clone().unwrap_or_default(),
                                cols: st.size.cols,
                                rows: st.size.rows,
                            },
                            |_| {},
                        );
                    }
                });
            }
            StreamMsg::Item(Item::SessionOutput { offset: o, bytes }) => {
                let have = offset.unwrap_or(o);
                let end = o + bytes.len() as u64;
                if end > have {
                    let skip = usize::try_from(have.saturating_sub(o)).unwrap_or(0);
                    let new = &bytes[skip.min(bytes.len())..];
                    let at = o.max(have);
                    // One item can hold the end of the replay and the first live output.
                    let old = usize::try_from(live_from.saturating_sub(at)).unwrap_or(usize::MAX);
                    let (old, live) = new.split_at(old.min(new.len()));
                    let live_at = at + old.len() as u64;
                    for (at, piece, replayed) in [(at, old, true), (live_at, live, false)] {
                        if piece.is_empty() {
                            continue;
                        }
                        let new = marks.feed(at, piece.to_vec());
                        // Before the output: that may wait for the terminal, the markers are good for seconds only.
                        for ready in new.ready {
                            env.shell_switched(&id, ready);
                        }
                        for prompt in new.prompts {
                            env.password_asked(&id, prompt);
                        }
                        if !out.send_as(new.bytes, replayed) {
                            return Attach::Stopped;
                        }
                    }
                    *offset = Some(end);
                }
                handle.credit(1);
            }
            StreamMsg::Item(Item::SessionExited { code, signal }) => {
                exit = Some(exit_of(code, signal));
            }
            StreamMsg::Item(_) => {}
            StreamMsg::End(Ok(Reply::SessionEnd(r))) => {
                return match r {
                    EndReason::Exited => {
                        out.send(marks.finish());
                        Attach::Exited(exit.unwrap_or_else(|| ExitStatus::exited(None)))
                    }
                    EndReason::Closed => Attach::Closed,
                    EndReason::TakenOver => Attach::TakenOver,
                    EndReason::Detached => Attach::Broken(Why::DetachedRemote),
                };
            }
            StreamMsg::End(Ok(other)) => {
                return Attach::Broken(Why::Unexpected(other.name().to_owned()));
            }
            StreamMsg::End(Err(e)) => {
                return match session_kind(&e) {
                    Some(SessionErrorKind::NotFound) => Attach::Lost,
                    _ => {
                        d.update(|st| st.conn = None);
                        Attach::Broken(match e {
                            RemoteError::Disconnected(_) => Why::LinkBroken,
                            e => Why::Remote(e),
                        })
                    }
                };
            }
        }
    }
}

/// Seconds until `t`, rounded up (for "next attempt in n s").
pub(crate) fn seconds_until(t: Instant, now: Instant) -> u64 {
    let d = t.saturating_duration_since(now);
    d.as_secs() + u64::from(d.subsec_nanos() > 0)
}

/// "Disconnected – <reason>. Enter: connect". A reason that already says "disconnected" (the user ended the
/// connection) stands alone: "Disconnected – Disconnected by you" would say it twice.
fn bar_disconnected(reason: &Why) -> Text {
    let text = reason.text().without_final_stop();
    match reason {
        Why::Disconnected | Why::DetachedByUser | Why::SshLost(DisconnectReason::ByUser) => {
            t::durable::bar_disconnected_alone(text)
        }
        _ => t::durable::bar_disconnected(text),
    }
}

/// The line shown over a durable block that is not attached (`None`: nothing to show).
pub(crate) fn bar_text(phase: &Phase, now: Instant) -> Option<Text> {
    match phase {
        Phase::Disconnected {
            reason,
            retry_at: Some(at),
            ..
        } => Some(if *at <= now {
            // The time of the next attempt has come: it is running (a connection attempt to an
            // unreachable host lasts until its timeout), so no counter that stands at 1.
            t::durable::bar_connecting(reason.text().without_final_stop())
        } else {
            t::durable::bar_reconnecting(
                reason.text().without_final_stop(),
                seconds_until(*at, now).max(1),
            )
        }),
        Phase::Disconnected {
            reason,
            retry_at: None,
            ..
        } => Some(bar_disconnected(reason)),
        Phase::Lost => Some(t::durable::bar_lost()),
        Phase::Waiting(why) => Some(why.text()),
        _ => None,
    }
}

#[cfg(test)]
#[path = "durable_tests.rs"]
mod tests;
