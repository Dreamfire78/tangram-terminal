//! [`Helpers`]: the helper of every SSH connection (the "HelperManager"). Looks at the target after
//! login, installs or updates (after consent, or automatically per setting), starts the helper on first use,
//! holds its `tangram-proto` connection, notices when it ends and starts it again on the next use.
//!
//! All work runs on short-lived worker threads; every method here returns at once except
//! [`Helpers::connection`] (and the file system / system objects built on it), which wait for a start.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tangram_fs::FileSystem;
use tangram_proto::session::{DaemonStatus, SessionInfo};
use tangram_proto::shell::ShellEvent;
use tangram_proto::wire::Wire;
use tangram_proto::{ClientOptions, ConnectError, Connection, EventSink};
use tangram_ssh::{ConnectionKey, SshManager};
use tangram_sys::SystemSource;

use crate::decide::{Decision, decide};
use crate::delegate::{HelperFs, HelperSys};
use crate::embedded::Catalog;
use crate::exec::{self, Channel, ChannelCtl, Exec, Exit, SshExec};
use crate::issue::{HelperFailure, NoticeKind, ProbeFault, RemoveError, RemoveKind, Unsupported};
use crate::script::{self, HelperDir, Probe, Removed};
use crate::state::{HelperEvent, HelperPolicy, HelperState, InstallPolicy, Offer};
use crate::switch_shells::SwitchShells;

mod as_user;
mod target;
pub(crate) use as_user::Blocked;
pub use as_user::{HelperKey, PasswordOutcome, RunAs, RunAsState, SubmitError, Via};
pub use target::{TargetShell, TargetShellChange, TargetShellId};

/// Commands from shells that wait for the program at most (more are dropped).
const MAX_SHELL_EVENTS: usize = 32;
/// How long an answer of the session daemon's status counts as current.
pub const DAEMON_STATUS_TTL: Duration = Duration::from_secs(5);

/// How often the watch of a running helper looks whether its connection was given up.
const MONITOR_LOOK: Duration = Duration::from_secs(5);

/// Wakes the program's window (a state changed, an event is waiting).
pub use tangram_base::Waker;

/// Time limits.
#[derive(Debug, Clone)]
pub struct Options {
    /// Looking at the target.
    pub probe_timeout: Duration,
    /// Installing (upload of ~0.8 MB plus checks).
    pub install_timeout: Duration,
    /// Handshake of a started helper.
    pub handshake_timeout: Duration,
    /// How long a file or system call waits for a helper that is being checked or started.
    pub start_wait: Duration,
    /// Starts within [`Options::crash_window`] after which a helper that keeps ending counts as failed.
    pub crash_starts: usize,
    /// Time span in which [`Options::crash_starts`] starts count as a crash loop.
    pub crash_window: Duration,
    /// Keepalive of every helper connection: notices a silently dropped connection on both ends.
    pub keepalive: Option<tangram_proto::KeepaliveOptions>,
}

impl Options {
    /// Client settings of a helper connection: handshake time limit and keepalive.
    pub(crate) fn client_options(&self) -> ClientOptions {
        ClientOptions {
            handshake_timeout: self.handshake_timeout,
            keepalive: self.keepalive,
            ..ClientOptions::default()
        }
    }
}

impl Default for Options {
    fn default() -> Self {
        Self {
            probe_timeout: Duration::from_secs(20),
            install_timeout: Duration::from_secs(300),
            handshake_timeout: tangram_proto::HANDSHAKE_TIMEOUT,
            start_wait: Duration::from_secs(30),
            crash_starts: 3,
            crash_window: Duration::from_secs(60),
            keepalive: Some(tangram_proto::KeepaliveOptions::default()),
        }
    }
}

/// The running helper of a connection.
struct Link {
    conn: Connection,
    channel: Arc<dyn Channel>,
    generation: u64,
}

struct Slot {
    state: HelperState,
    policy: HelperPolicy,
    /// Grows with every `connected`/`disconnected`/policy change: results of older workers are dropped.
    epoch: u64,
    /// "Nicht jetzt" for this connection until it connects again.
    offer_hidden: bool,
    /// Size of the binary that would be installed.
    offer_size: u64,
    link: Option<Link>,
    generation: u64,
    home: Option<String>,
    starts: VecDeque<Instant>,
    /// `uname -m` of the target (from the last check).
    arch: String,
    /// The user agreed in this session; `Consented` follows the first successful installation.
    consent_pending: bool,
    /// The hint "update waits for running sessions" was shown (once per program run).
    defer_noticed: bool,
    /// The helpers of this connection as other users.
    as_users: HashMap<RunAs, as_user::AsSlot>,
    /// The shells of `tt sudo` / `tt su` on this connection, oldest first.
    shells: Vec<target::Shell>,
}

impl Slot {
    fn new(policy: HelperPolicy) -> Self {
        Self {
            state: HelperState::NotConnected,
            policy,
            epoch: 0,
            offer_hidden: false,
            offer_size: 0,
            link: None,
            generation: 0,
            home: None,
            starts: VecDeque::new(),
            arch: String::new(),
            consent_pending: false,
            defer_noticed: false,
            as_users: HashMap::new(),
            shells: Vec::new(),
        }
    }

    fn drop_link(&mut self) {
        if let Some(l) = self.link.take() {
            l.channel.close();
        }
    }

    /// The helpers as other users and the bridges are gone (connection ended or again, helpers off or removed).
    fn reset_as_users(&mut self) {
        for a in self.as_users.values_mut() {
            a.reset();
        }
        for s in &mut self.shells {
            s.drop_link();
        }
    }
}

pub(crate) struct Inner {
    exec: Arc<dyn Exec>,
    catalog: &'static Catalog,
    dir: HelperDir,
    opts: Options,
    slots: Mutex<HashMap<ConnectionKey, Slot>>,
    changed: Condvar,
    events: Mutex<VecDeque<HelperEvent>>,
    waker: Waker,
    nonce: AtomicU64,
    /// What is known of the session daemon of each connection.
    daemons: Mutex<HashMap<ConnectionKey, DaemonEntry>>,
    /// Starting helpers as other users, remembered passwords and their latches.
    as_user: as_user::Shared,
    /// Markers of `tt sudo` / `tt su` that wait for their bridge.
    waiting: target::Waiting,
}

/// The session daemon of one connection as last asked (`SESSION_STATUS`), and the PIDs of the program's session
/// links there.
#[derive(Default)]
struct DaemonEntry {
    asked: Option<Instant>,
    busy: bool,
    /// The status query running or last run for this entry (its answer is dropped by any other entry).
    query: u64,
    /// `Some(None)`: asked, no daemon runs.
    status: Option<Option<DaemonStatus>>,
    /// The sessions as of the last status query that found some (`Some(vec![])`: none); `None` while unknown.
    list: Option<Vec<SessionInfo>>,
    /// When the query of `list` was started (the list holds every session made before).
    list_asked: Option<Instant>,
    link_pids: Vec<u32>,
}

pub(crate) use tangram_base::lock;

/// Records an automatic start at `now` in `starts` (the starts within `window` before), unless `max` starts are
/// already there: then `false`, the helper keeps ending and counts as failed.
pub(crate) fn note_start(
    starts: &mut VecDeque<Instant>,
    now: Instant,
    window: Duration,
    max: usize,
) -> bool {
    while starts
        .front()
        .is_some_and(|t| now.duration_since(*t) > window)
    {
        starts.pop_front();
    }
    if starts.len() >= max {
        return false;
    }
    starts.push_back(now);
    true
}

/// What a worker thread does.
enum Task {
    Check,
    Install {
        update: bool,
        auto: bool,
        arch: String,
    },
    Start,
}

/// The helpers of all SSH connections. Cheap to clone (shared state).
#[derive(Clone)]
pub struct Helpers {
    inner: Arc<Inner>,
}

impl Helpers {
    /// For the SSH connections of `mgr`, with the embedded helpers in `~/.tangram`.
    pub fn new(mgr: Arc<SshManager>, waker: Waker) -> Self {
        Self::with(
            Arc::new(SshExec(mgr)),
            waker,
            Catalog::embedded(),
            HelperDir::default(),
            Options::default(),
        )
    }

    /// With any way of running commands, binaries, folder and time limits (tests).
    pub fn with(
        exec: Arc<dyn Exec>,
        waker: Waker,
        catalog: &'static Catalog,
        dir: HelperDir,
        opts: Options,
    ) -> Self {
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        Self {
            inner: Arc::new(Inner {
                catalog,
                dir,
                opts,
                slots: Mutex::new(HashMap::new()),
                changed: Condvar::new(),
                events: Mutex::new(VecDeque::new()),
                waker,
                nonce: AtomicU64::new(seed ^ u64::from(std::process::id())),
                daemons: Mutex::new(HashMap::new()),
                as_user: as_user::Shared::new(Arc::clone(&exec)),
                waiting: target::Waiting::default(),
                exec,
            }),
        }
    }

    // ----- for the views -------------------------------------------------------------------------

    /// Current state of the connection's helper (`NotConnected` for unknown connections). Never blocks.
    pub fn state(&self, key: &ConnectionKey) -> HelperState {
        lock(&self.inner.slots)
            .get(key)
            .map_or(HelperState::NotConnected, |s| s.state.clone())
    }

    /// Start the helper now if it is installed and not running (else nothing). Never blocks.
    pub fn ensure(&self, key: &ConnectionKey) {
        let mut slots = lock(&self.inner.slots);
        if let Some(slot) = slots.get_mut(key) {
            self.inner.kick_start(key, slot);
        }
        drop(slots);
        self.inner.wake();
    }

    /// The user agreed to install or update (the question's "Installieren", a view's "Installieren …"). Installs
    /// if needed (also retries after a failure); once an installation worked, [`HelperEvent::Consented`] asks the
    /// program to store the consent.
    pub fn install(&self, key: &ConnectionKey) {
        let mut slots = lock(&self.inner.slots);
        let Some(slot) = slots.get_mut(key) else {
            return;
        };
        if matches!(slot.state, HelperState::NotConnected | HelperState::Off) {
            return;
        }
        if slot.policy.install != InstallPolicy::Allowed {
            // Allowed for this connection now; stored (`Consented`) once an installation worked, so a
            // failing target (noexec, no space) does not retry on every connect.
            slot.policy.install = InstallPolicy::Allowed;
            slot.consent_pending = true;
        }
        match slot.state {
            HelperState::NeedsInstall { update } => {
                self.inner.spawn(
                    key,
                    slot,
                    Task::Install {
                        update,
                        auto: false,
                        arch: slot.arch.clone(),
                    },
                );
            }
            // After a failure: look again (installs automatically now that consent is given).
            HelperState::Failed(_) => self.inner.spawn(key, slot, Task::Check),
            _ => {}
        }
        drop(slots);
        self.inner.wake();
    }

    /// File system of the connection's target over its helper. The object stays valid across helper restarts
    /// and reconnects; while the helper is not ready its calls wait up to [`Options::start_wait`] for a start, or
    /// fail with `Disconnected` / `Unsupported` and the state's German text. Path style POSIX; `home_dir` is
    /// known once the helper ran.
    pub fn file_system(&self, key: &ConnectionKey) -> Arc<dyn FileSystem> {
        Arc::new(HelperFs::new(self.clone(), HelperKey::login(key.clone())))
    }

    /// System data of the target over its helper (same rules as [`Helpers::file_system`]).
    pub fn system(&self, key: &ConnectionKey) -> Arc<dyn SystemSource> {
        Arc::new(HelperSys::new(self.clone(), HelperKey::login(key.clone())))
    }

    /// Home folder of the target, once a helper ran on it.
    pub fn home(&self, key: &ConnectionKey) -> Option<String> {
        lock(&self.inner.slots)
            .get(key)
            .and_then(|s| s.home.clone())
    }

    /// PID of the running helper on the target (from its `WELCOME`), `None` while none runs. Does not wait
    /// and does not start anything: safe on the UI thread (the process list must not offer to
    /// terminate it).
    pub fn helper_pid(&self, key: &ConnectionKey) -> Option<u32> {
        let slots = lock(&self.inner.slots);
        let s = slots.get(key)?;
        match (&s.state, &s.link) {
            (HelperState::Ready { .. }, Some(l)) => Some(l.conn.welcome().pid),
            _ => None,
        }
    }

    // ----- the session daemon -------------------------------------------------------------------------

    /// Number of durable sessions the daemon on the target holds, as last asked: `Some(0)` when none runs,
    /// `None` while unknown (helper not running, older helper, not asked yet). Never blocks; asks again in the
    /// background when the answer is older than [`DAEMON_STATUS_TTL`] (a status query never starts a daemon).
    pub fn session_count(&self, key: &ConnectionKey) -> Option<u32> {
        self.daemon_status_cached(key)
            .map(|s| s.as_ref().map_or(0, |d| d.sessions))
    }

    /// The durable sessions on the target as last asked (the tree in the connections block): `None`
    /// while unknown, empty when none runs. Refreshed together with [`Helpers::session_count`]; the list is
    /// only asked for while the daemon holds sessions (it never starts a daemon). Never blocks.
    pub fn session_list(&self, key: &ConnectionKey) -> Option<Vec<SessionInfo>> {
        self.daemon_status_cached(key)?;
        lock(&self.inner.daemons)
            .get(key)
            .and_then(|e| e.list.clone())
    }

    /// The list of sessions as last asked, with the time its query started (every session made before that time
    /// and still there is in it), without asking again. `None` while unknown. Never blocks.
    pub fn session_list_as_of(&self, key: &ConnectionKey) -> Option<(Instant, Vec<SessionInfo>)> {
        let d = lock(&self.inner.daemons);
        let e = d.get(key)?;
        Some((e.list_asked?, e.list.clone()?))
    }

    /// PID of the session daemon on the target as last asked (`None`: none runs, or unknown). Never blocks.
    pub fn daemon_pid(&self, key: &ConnectionKey) -> Option<u32> {
        self.daemon_status_cached(key).flatten().map(|d| d.pid)
    }

    /// Ask the daemon again now (after "Beenden" in the list, a new session). Never blocks.
    pub fn refresh_daemon_status(&self, key: &ConnectionKey) {
        if let Some(e) = lock(&self.inner.daemons).get_mut(key) {
            e.asked = None;
        }
        self.daemon_status_cached(key);
    }

    /// Processes on the target that belong to this program and are never offered for terminating: the helper,
    /// the session links' helpers, the session daemon and the helpers as other users (
    /// a process list as root could end them all). Never blocks.
    pub fn own_pids(&self, key: &ConnectionKey) -> Vec<u32> {
        let mut v: Vec<u32> = self.helper_pid(key).into_iter().collect();
        if let Some(s) = lock(&self.inner.slots).get(key) {
            v.extend(s.as_users.values().filter_map(|a| a.pid()));
        }
        v.extend(self.daemon_pid(key));
        if let Some(e) = lock(&self.inner.daemons).get(key) {
            v.extend(e.link_pids.iter().copied());
        }
        v.sort_unstable();
        v.dedup();
        v
    }

    /// A session link (second helper, `SessionLinks`) of the connection runs with `pid`; `None`: it ended.
    pub fn note_session_link(&self, key: &ConnectionKey, pid: Option<u32>, old: Option<u32>) {
        let mut d = lock(&self.inner.daemons);
        let e = d.entry(key.clone()).or_default();
        if let Some(o) = old {
            e.link_pids.retain(|p| *p != o);
        }
        if let Some(p) = pid
            && !e.link_pids.contains(&p)
        {
            e.link_pids.push(p);
        }
    }

    /// The cached status; starts a query on a short-lived thread when stale and the helper is ready.
    fn daemon_status_cached(&self, key: &ConnectionKey) -> Option<Option<DaemonStatus>> {
        let conn = {
            let slots = lock(&self.inner.slots);
            match slots.get(key) {
                Some(Slot {
                    state: HelperState::Ready { .. },
                    link: Some(l),
                    ..
                }) if !l.conn.is_closed() && l.conn.has(tangram_proto::caps::SESSION) => {
                    Some(l.conn.clone())
                }
                _ => None,
            }
        };
        let mut daemons = lock(&self.inner.daemons);
        let e = daemons.entry(key.clone()).or_default();
        let stale = e.asked.is_none_or(|t| t.elapsed() >= DAEMON_STATUS_TTL);
        if let Some(conn) = conn
            && stale
            && !e.busy
        {
            e.busy = true;
            let asked = Instant::now();
            e.asked = Some(asked);
            // Unique over all entries: an answer is only taken by the entry that asked.
            static QUERIES: AtomicU64 = AtomicU64::new(1);
            let query = QUERIES.fetch_add(1, Ordering::Relaxed);
            e.query = query;
            let (inner, key) = (Arc::clone(&self.inner), key.clone());
            let spawned = std::thread::Builder::new()
                .name("tangram-daemon-status".into())
                .spawn(move || {
                    let r = conn.request_timeout(
                        &tangram_proto::Request::SessionStatus,
                        Duration::from_secs(10),
                    );
                    let mut d = lock(&inner.daemons);
                    // The connection ended or the helper was removed meanwhile (the entry is gone or new): the
                    // answer is stale and must not come back as "sessions run there".
                    let Some(e) = d.get_mut(&key).filter(|e| e.query == query) else {
                        return;
                    };
                    e.busy = false;
                    let holds = match r {
                        Ok(tangram_proto::Reply::SessionStatus(s)) => {
                            let n = s.as_ref().map_or(0, |d| d.sessions);
                            e.status = Some(s);
                            n > 0
                        }
                        // An older helper without the request: unknown.
                        _ => {
                            e.status = None;
                            e.list = None;
                            false
                        }
                    };
                    if e.status.is_some() && !holds {
                        e.list = Some(Vec::new());
                        e.list_asked = Some(asked);
                    }
                    drop(d);
                    // The list only while sessions exist (a list request would start a daemon).
                    if holds {
                        let l = conn.request_timeout(
                            &tangram_proto::Request::SessionList,
                            Duration::from_secs(10),
                        );
                        let mut d = lock(&inner.daemons);
                        if let Some(e) = d.get_mut(&key).filter(|e| e.query == query) {
                            e.list = match l {
                                Ok(tangram_proto::Reply::Sessions(l)) => Some(l),
                                _ => None,
                            };
                            e.list_asked = Some(asked);
                        }
                    }
                    inner.wake();
                });
            if spawned.is_err() {
                e.busy = false;
            }
        }
        e.status.clone()
    }

    /// The helper connection, started if needed, waiting up to `wait` for a check or start in progress. `Err`:
    /// the state that prevents it. Blocks; not on the UI thread.
    pub fn connection(
        &self,
        key: &ConnectionKey,
        wait: Duration,
    ) -> Result<Connection, HelperState> {
        let deadline = Instant::now() + wait;
        let mut slots = lock(&self.inner.slots);
        loop {
            let Some(slot) = slots.get_mut(key) else {
                return Err(HelperState::NotConnected);
            };
            match &slot.state {
                HelperState::Ready { .. } => {
                    if let Some(l) = &slot.link
                        && !l.conn.is_closed()
                    {
                        return Ok(l.conn.clone());
                    }
                    // Ended; the monitor may not have noticed yet.
                    slot.drop_link();
                    slot.state = HelperState::Idle;
                    continue;
                }
                HelperState::Idle => {
                    self.inner.kick_start(key, slot);
                    if matches!(slot.state, HelperState::Idle) {
                        return Err(slot.state.clone());
                    }
                    self.inner.wake();
                    continue;
                }
                s if s.is_busy() => {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return Err(slot.state.clone());
                    }
                    slots = self
                        .inner
                        .changed
                        .wait_timeout(slots, left)
                        .unwrap_or_else(|e| e.into_inner())
                        .0;
                }
                s => return Err(s.clone()),
            }
        }
    }

    pub(crate) fn start_wait(&self) -> Duration {
        self.inner.opts.start_wait
    }

    // ----- for the program -------------------------------------------------------------------------

    /// The SSH connection `key` is connected: look at the target in the background (unless "never").
    pub fn connected(&self, key: &ConnectionKey, policy: HelperPolicy) {
        let mut slots = lock(&self.inner.slots);
        let slot = slots
            .entry(key.clone())
            .or_insert_with(|| Slot::new(policy));
        slot.policy = policy;
        slot.offer_hidden = false;
        slot.consent_pending = false;
        slot.drop_link();
        slot.reset_as_users();
        slot.starts.clear();
        self.inner.begin(key, slot);
        drop(slots);
        self.inner.changed.notify_all();
        self.inner.wake();
    }

    /// The SSH connection ended: the helper is gone with it.
    pub fn disconnected(&self, key: &ConnectionKey) {
        lock(&self.inner.daemons).remove(key);
        self.inner.waiting.forget(key);
        let mut slots = lock(&self.inner.slots);
        if let Some(slot) = slots.get_mut(key) {
            slot.epoch += 1;
            slot.drop_link();
            slot.reset_as_users();
            slot.state = HelperState::NotConnected;
        }
        drop(slots);
        self.inner.changed.notify_all();
        self.inner.wake();
    }

    /// The connection's settings changed (e.g. "Nie für diesen Rechner", or edited in the settings).
    pub fn set_policy(&self, key: &ConnectionKey, policy: HelperPolicy) {
        let mut slots = lock(&self.inner.slots);
        let Some(slot) = slots.get_mut(key) else {
            return;
        };
        if slot.policy == policy {
            return;
        }
        let was_never = slot.policy.install == InstallPolicy::Never;
        slot.policy = policy;
        if policy.install == InstallPolicy::Never {
            slot.epoch += 1;
            slot.drop_link();
            slot.reset_as_users();
            if !matches!(slot.state, HelperState::NotConnected) {
                slot.state = HelperState::Off;
            }
        } else if was_never && matches!(slot.state, HelperState::Off) {
            // Switched on again while connected: look now.
            self.inner.begin(key, slot);
        } else if let HelperState::NeedsInstall { update } = slot.state
            && policy.install == InstallPolicy::Allowed
            && policy.update == crate::state::UpdatePolicy::Auto
        {
            let arch = slot.arch.clone();
            self.inner.spawn(
                key,
                slot,
                Task::Install {
                    update,
                    auto: true,
                    arch,
                },
            );
        }
        drop(slots);
        self.inner.changed.notify_all();
        self.inner.wake();
    }

    /// The question for the connection's SSH blocks, if one is due.
    pub fn offer(&self, key: &ConnectionKey) -> Option<Offer> {
        let slots = lock(&self.inner.slots);
        let slot = slots.get(key)?;
        match slot.state {
            HelperState::NeedsInstall { update }
                if !slot.offer_hidden && slot.policy.install != InstallPolicy::Never =>
            {
                Some(Offer {
                    update,
                    size: slot.offer_size,
                })
            }
            _ => None,
        }
    }

    /// Whether the helper is not installed on `key` and nobody is asked to install it: "Nicht jetzt",
    /// "Hilfsprogramm entfernen" (no question until the next connect) or "Nie". `false` while it is checked,
    /// installed or the question is shown. Never blocks.
    pub fn install_declined(&self, key: &ConnectionKey) -> bool {
        let slots = lock(&self.inner.slots);
        slots.get(key).is_some_and(|s| {
            matches!(s.state, HelperState::NeedsInstall { .. })
                && (s.offer_hidden || s.policy.install == InstallPolicy::Never)
        })
    }

    /// "Nicht jetzt": no question until the connection connects again.
    pub fn dismiss(&self, key: &ConnectionKey) {
        if let Some(slot) = lock(&self.inner.slots).get_mut(key) {
            slot.offer_hidden = true;
        }
        self.inner.wake();
    }

    /// Removes the helper from the target ("Hilfsprogramm entfernen"): lets go of the local link, ends the
    /// processes of this program there (helpers, session links, session daemons with their sessions, helpers as
    /// another user; also those nobody here knows of) and deletes its folders ([`script::remove_command`]). The
    /// caller has asked the user about running sessions. Afterwards the connection is
    /// as after "Nicht jetzt": the helper is offered again when it connects next; the install setting is "ask".
    /// Blocks until the script ended (at most [`Options::install_timeout`]); not on the UI thread. `Err` says why
    /// (the program words it); the state is then checked again.
    pub fn remove_helper(&self, key: &ConnectionKey) -> Result<Removed, RemoveError> {
        self.remove_helper_with(key, &[], &SwitchShells::default())
    }

    /// [`Helpers::remove_helper`], also ending `extra` (processes of this program the caller just learned of,
    /// e.g. the session daemon's PID from a fresh status).
    pub(crate) fn remove_helper_with(
        &self,
        key: &ConnectionKey,
        extra: &[u32],
        switched: &SwitchShells,
    ) -> Result<Removed, RemoveError> {
        let host = key.display_name().to_owned();
        let mut pids = self.own_pids(key);
        pids.extend_from_slice(extra);
        pids.sort_unstable();
        pids.dedup();
        let not_connected = || RemoveError {
            host: host.clone(),
            kind: RemoveKind::NotConnected,
        };
        {
            let mut slots = lock(&self.inner.slots);
            let Some(slot) = slots.get_mut(key) else {
                return Err(not_connected());
            };
            if matches!(slot.state, HelperState::NotConnected) {
                return Err(not_connected());
            }
            // Stale results of workers are dropped; calls that wait for the helper wait for the result.
            slot.epoch += 1;
            slot.drop_link();
            slot.reset_as_users();
            slot.state = HelperState::Checking;
        }
        lock(&self.inner.daemons).remove(key);
        self.inner.changed.notify_all();
        self.inner.wake();
        let ch = self.inner.exec.exec(
            key,
            &script::remove_command_after(&self.inner.dir, &pids, switched),
        );
        let res = match exec::run(&ch, None, self.inner.opts.install_timeout) {
            Ok(out) => script::parse_remove(&out, &host, &self.inner.dir.display()),
            Err(_) => Err(RemoveError {
                host: host.clone(),
                kind: RemoveKind::Timeout,
            }),
        };
        let mut slots = lock(&self.inner.slots);
        if let Some(slot) = slots.get_mut(key)
            && !matches!(slot.state, HelperState::NotConnected)
        {
            let removed = match &res {
                Ok(_) => true,
                Err(e) => matches!(e.kind, RemoveKind::Unchecked { .. }),
            };
            if removed {
                slot.epoch += 1;
                slot.starts.clear();
                slot.consent_pending = false;
                slot.policy.install = InstallPolicy::Ask;
                slot.offer_hidden = true;
                slot.state = HelperState::NeedsInstall { update: false };
            } else {
                // Look at the target again: what is left decides what is offered.
                self.inner.begin(key, slot);
            }
        }
        drop(slots);
        self.inner.changed.notify_all();
        self.inner.wake();
        res
    }

    /// Look at the target again (after a failure).
    pub fn retry(&self, key: &ConnectionKey) {
        let mut slots = lock(&self.inner.slots);
        if let Some(slot) = slots.get_mut(key)
            && matches!(slot.state, HelperState::Failed(_))
        {
            slot.starts.clear();
            self.inner.begin(key, slot);
        }
        drop(slots);
        self.inner.wake();
    }

    /// Messages since the last call.
    pub fn drain_events(&self) -> Vec<HelperEvent> {
        lock(&self.inner.events).drain(..).collect()
    }

    /// Where the helper lives on the target, as shown to the user (`~/.tangram`).
    pub fn dir_display(&self) -> String {
        self.inner.dir.display()
    }

    /// Whether this program carries any helper.
    pub fn included(&self) -> bool {
        !self.inner.catalog.is_empty()
    }

    /// How commands run on the targets, the helper's folder and the client settings (for the session links,
    /// `sessions.rs`).
    pub(crate) fn launch_parts(&self) -> (Arc<dyn Exec>, HelperDir, ClientOptions) {
        (
            Arc::clone(&self.inner.exec),
            self.inner.dir.clone(),
            self.inner.opts.client_options(),
        )
    }
}

impl Inner {
    fn wake(&self) {
        (self.waker)();
    }

    fn push_event(&self, ev: HelperEvent) {
        lock(&self.events).push_back(ev);
    }

    /// An `EVENT` of the helper of `key`: a command from a shell (`tt view|edit`). Unknown or malformed events are
    /// dropped; at most [`MAX_SHELL_EVENTS`] wait for the program at a time.
    fn shell_event(&self, key: &ConnectionKey, payload: &[u8]) {
        let Ok(event) = ShellEvent::from_bytes(payload) else {
            return;
        };
        if self.queue_shell_event(key, event, None) {
            self.wake();
        }
    }

    /// Queues a command from a shell for the program; `false`: too many wait already.
    fn queue_shell_event(
        &self,
        key: &ConnectionKey,
        event: ShellEvent,
        target: Option<TargetShell>,
    ) -> bool {
        let mut q = lock(&self.events);
        let waiting = q
            .iter()
            .filter(|e| matches!(e, HelperEvent::Shell { .. }))
            .count();
        if waiting >= MAX_SHELL_EVENTS {
            return false;
        }
        q.push_back(HelperEvent::Shell {
            key: key.clone(),
            event,
            target,
        });
        true
    }

    /// Starts looking (or `Off`), as after a new connection.
    fn begin(self: &Arc<Self>, key: &ConnectionKey, slot: &mut Slot) {
        slot.epoch += 1;
        if slot.policy.install == InstallPolicy::Never {
            slot.state = HelperState::Off;
        } else {
            self.spawn(key, slot, Task::Check);
        }
    }

    /// Starts the helper if it is `Idle`, unless it keeps ending (then `Failed`).
    fn kick_start(self: &Arc<Self>, key: &ConnectionKey, slot: &mut Slot) {
        let ended = matches!(&slot.state, HelperState::Ready { .. })
            && slot.link.as_ref().is_none_or(|l| l.conn.is_closed());
        if ended {
            slot.drop_link();
            slot.state = HelperState::Idle;
        }
        if !matches!(slot.state, HelperState::Idle) {
            return;
        }
        let window = self.opts.crash_window;
        if !note_start(
            &mut slot.starts,
            Instant::now(),
            window,
            self.opts.crash_starts,
        ) {
            slot.state = HelperState::Failed(HelperFailure::CrashLoop {
                host: key.display_name().to_owned(),
            });
            self.changed.notify_all();
            return;
        }
        self.spawn(key, slot, Task::Start);
    }

    /// Runs `task` on a worker thread for the slot's current epoch.
    fn spawn(self: &Arc<Self>, key: &ConnectionKey, slot: &mut Slot, task: Task) {
        slot.state = match task {
            Task::Check => HelperState::Checking,
            Task::Install { .. } => HelperState::Installing,
            Task::Start => HelperState::Starting,
        };
        let epoch = slot.epoch;
        let me = Arc::clone(self);
        let k = key.clone();
        let res = std::thread::Builder::new()
            .name("tangram-remote-worker".into())
            .spawn(move || me.work(&k, epoch, task));
        if let Err(e) = res {
            slot.state = HelperState::Failed(HelperFailure::NoThread {
                detail: e.to_string(),
            });
        }
        self.changed.notify_all();
    }

    /// Whether the link `generation` of `key` is still stored but its connection ended (keepalive).
    fn link_given_up(&self, key: &ConnectionKey, generation: u64) -> bool {
        lock(&self.slots)
            .get(key)
            .and_then(|s| s.link.as_ref())
            .is_some_and(|l| l.generation == generation && l.conn.is_closed())
    }

    /// Sets the state if the slot is still at `epoch`; `false` if the result is stale.
    fn finish(&self, key: &ConnectionKey, epoch: u64, f: impl FnOnce(&mut Slot)) -> bool {
        let mut slots = lock(&self.slots);
        let ok = match slots.get_mut(key) {
            Some(slot) if slot.epoch == epoch => {
                f(slot);
                true
            }
            _ => false,
        };
        drop(slots);
        self.changed.notify_all();
        self.wake();
        ok
    }

    fn work(self: Arc<Self>, key: &ConnectionKey, epoch: u64, task: Task) {
        match task {
            Task::Check => self.check(key, epoch),
            Task::Install { update, auto, arch } => self.install(key, epoch, update, auto, &arch),
            Task::Start => self.start(key, epoch),
        }
    }

    fn check(self: &Arc<Self>, key: &ConnectionKey, epoch: u64) {
        let probe = match self.probe(key) {
            Ok(p) => p,
            Err(failure) => {
                self.finish(key, epoch, |s| s.state = HelperState::Failed(failure));
                return;
            }
        };
        let mut next = None;
        let mut deferred = false;
        let done = self.finish(key, epoch, |slot| {
            slot.arch = probe.arch.clone();
            slot.offer_size = self.catalog.for_arch(&probe.arch).map_or(0, |b| b.len());
            slot.state = match decide(slot.policy, &probe, self.catalog) {
                Decision::Off => HelperState::Off,
                Decision::Unsupported(t) => HelperState::Unsupported(t),
                Decision::Use => HelperState::Idle,
                Decision::Defer => {
                    deferred = !std::mem::replace(&mut slot.defer_noticed, true);
                    HelperState::Idle
                }
                Decision::Ask { update } => HelperState::NeedsInstall { update },
                Decision::Auto { update } => {
                    next = Some(update);
                    HelperState::Installing
                }
            };
        });
        if done && deferred {
            self.notice_deferred(key);
        }
        if let Some(update) = next {
            self.install(key, epoch, update, true, &probe.arch);
        }
    }

    /// The update waits for the sessions of a daemon of another generation: a short message.
    fn notice_deferred(&self, key: &ConnectionKey) {
        self.push_event(HelperEvent::Notice {
            key: key.clone(),
            kind: NoticeKind::Deferred {
                host: key.display_name().to_owned(),
            },
            error: false,
        });
        self.wake();
    }

    fn probe(&self, key: &ConnectionKey) -> Result<Probe, HelperFailure> {
        let host = key.display_name().to_owned();
        let ch = self.exec.exec(key, &script::probe_command(&self.dir));
        let failure = |fault| HelperFailure::Probe {
            host: host.clone(),
            fault,
        };
        let out = exec::run(&ch, None, self.opts.probe_timeout)
            .map_err(|_| failure(ProbeFault::NoAnswer))?;
        script::parse_probe(&out.stdout).map_err(|e| {
            failure(match (&out.exit, e.0.is_empty()) {
                (Some(Exit::Other(end)), _) => ProbeFault::Ended(end.clone()),
                (_, false) => ProbeFault::Output(e.0),
                _ => ProbeFault::Stderr(tangram_proto::handshake::sanitize_output(
                    out.stderr.as_bytes(),
                )),
            })
        })
    }

    fn install(
        self: &Arc<Self>,
        key: &ConnectionKey,
        epoch: u64,
        update: bool,
        auto: bool,
        arch: &str,
    ) {
        let host = key.display_name().to_owned();
        let Some(bin) = self.catalog.for_arch(arch) else {
            self.finish(key, epoch, |s| {
                s.state = HelperState::Unsupported(Unsupported::NotBuilt {
                    arch: arch.to_owned(),
                })
            });
            return;
        };
        let nonce = self.nonce.fetch_add(0x9E37_79B9, Ordering::Relaxed);
        let cmd = script::install_command_for(
            &self.dir,
            bin.sha256(),
            bin.len(),
            nonce,
            bin.session_generation,
        );
        let ch = self.exec.exec(key, &cmd);
        let res = match exec::run(&ch, Some(bin.bytes.to_vec()), self.opts.install_timeout) {
            Ok(out) => script::parse_install(&out),
            Err(_) => Err(script::InstallError::Timeout),
        };
        match res {
            Ok(_verified) => {
                let kind = NoticeKind::Installed {
                    host: host.clone(),
                    dir: self.dir.display(),
                    update,
                    auto,
                };
                let mut consented = false;
                if self.finish(key, epoch, |s| {
                    s.state = HelperState::Idle;
                    s.starts.clear();
                    consented = std::mem::take(&mut s.consent_pending);
                }) {
                    if consented {
                        self.push_event(HelperEvent::Consented { key: key.clone() });
                    }
                    self.push_event(HelperEvent::Notice {
                        key: key.clone(),
                        kind,
                        error: false,
                    });
                    self.wake();
                }
            }
            Err(script::InstallError::Deferred { .. }) => {
                // Nothing changed on the target: the installed helper stays in use.
                let mut first = false;
                if self.finish(key, epoch, |s| {
                    s.state = HelperState::Idle;
                    s.consent_pending = false;
                    first = !std::mem::replace(&mut s.defer_noticed, true);
                }) && first
                {
                    self.notice_deferred(key);
                }
            }
            Err(e) => {
                let failure = HelperFailure::Install {
                    host: host.clone(),
                    dir: self.dir.display(),
                    error: e,
                };
                if self.finish(key, epoch, |s| {
                    s.state = HelperState::Failed(failure.clone())
                }) {
                    self.push_event(HelperEvent::Notice {
                        key: key.clone(),
                        kind: NoticeKind::Failed(failure),
                        error: true,
                    });
                    self.wake();
                }
            }
        }
    }

    fn start(self: &Arc<Self>, key: &ConnectionKey, epoch: u64) {
        let ch = self.exec.exec(key, &script::start_command(&self.dir));
        let Some((reader, writer)) = ch.take_io() else {
            self.finish(key, epoch, |s| {
                s.state = HelperState::Failed(HelperFailure::NotStarted)
            });
            return;
        };
        // Commands from the shells of this connection (`tt`): the event names the connection by the
        // helper it came through, never by anything in the payload.
        let weak = Arc::downgrade(self);
        let event_key = key.clone();
        let opts = ClientOptions {
            on_event: Some(EventSink::new(move |payload| {
                if let Some(me) = weak.upgrade() {
                    me.shell_event(&event_key, payload);
                }
            })),
            // The program takes the output streams of `tt view`; an older helper ignores this.
            accepts: vec![
                tangram_proto::caps::SHELL_STREAM.to_owned(),
                tangram_proto::caps::SHELL_PANELS.to_owned(),
                // Markers in the output of durable sessions become bridges (`target`).
                tangram_proto::caps::SHELL_SWITCH.to_owned(),
            ],
            ..self.opts.client_options()
        };
        let res = Connection::connect_with(reader, writer, opts, &ChannelCtl(Arc::clone(&ch)));
        let host = key.display_name().to_owned();
        let conn = match res {
            Ok(c) => c,
            Err(e) => {
                ch.close();
                let state = match &e {
                    ConnectError::NotInstalled { .. } => {
                        HelperState::NeedsInstall { update: false }
                    }
                    ConnectError::Rejected(_) => HelperState::NeedsInstall { update: true },
                    e => HelperState::Failed(HelperFailure::Handshake {
                        host: host.clone(),
                        fault: e.fault(),
                    }),
                };
                self.finish(key, epoch, |s| {
                    // The question may come back (the helper vanished or is too old).
                    s.offer_hidden = false;
                    s.state = state;
                });
                return;
            }
        };
        let welcome = conn.welcome().clone();
        let mut generation = 0;
        let stored = self.finish(key, epoch, |s| {
            s.generation += 1;
            generation = s.generation;
            s.home = welcome.home.clone();
            s.link = Some(Link {
                conn,
                channel: Arc::clone(&ch),
                generation,
            });
            s.state = HelperState::Ready { generation };
        });
        if !stored {
            ch.close();
            return;
        }
        // Notice the end of the helper (crash, killed, channel closed), and a connection its keepalive gave up
        // (silent network): then the channel is closed, and the helper starts again when needed.
        let me = Arc::clone(self);
        let k = key.clone();
        let _ = std::thread::Builder::new()
            .name("tangram-remote-monitor".into())
            .spawn(move || {
                while ch.wait_exit(MONITOR_LOOK).is_none() {
                    if me.link_given_up(&k, generation) {
                        ch.close();
                    }
                }
                me.finish(&k, epoch, |s| {
                    if s.link.as_ref().is_some_and(|l| l.generation == generation) {
                        s.link = None;
                        s.state = HelperState::Idle;
                    }
                });
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn note_start_counts_only_starts_within_the_window() {
        let window = Duration::from_secs(60);
        let t0 = Instant::now();
        let mut starts = VecDeque::new();
        assert!(note_start(&mut starts, t0, window, 3));
        assert!(note_start(
            &mut starts,
            t0 + Duration::from_secs(10),
            window,
            3
        ));
        assert!(note_start(
            &mut starts,
            t0 + Duration::from_secs(20),
            window,
            3
        ));
        // A fourth start within the window: the helper keeps ending, nothing is recorded.
        assert!(!note_start(
            &mut starts,
            t0 + Duration::from_secs(30),
            window,
            3
        ));
        assert_eq!(starts.len(), 3);
        // Once the first start left the window there is room again.
        assert!(note_start(
            &mut starts,
            t0 + Duration::from_secs(61),
            window,
            3
        ));
        assert_eq!(starts.len(), 3);
        assert_eq!(starts.front(), Some(&(t0 + Duration::from_secs(10))));
    }

    #[test]
    fn note_start_with_zero_starts_allowed_never_starts() {
        let mut starts = VecDeque::new();
        assert!(!note_start(
            &mut starts,
            Instant::now(),
            Duration::from_secs(1),
            0
        ));
        assert!(starts.is_empty());
    }
}
