//! Platform-neutral core of the session daemon: the table of sessions, their output rings and mode
//! tracks, attaching with credits and takeover, input/resize/close, orphan timeouts and the idle end.
//!
//! The process side (a shell on a PTY, its reader thread) is behind [`Spawner`] / [`Pty`]: Unix in
//! `durable::unix`, a fake in the tests, so all of this is tested on every host.
//!
//! Flow control: while a client is attached, the reader of the PTY takes only as many bytes as fit into the ring
//! without overwriting output the client has not acknowledged ([`Output::room`]); a slow link slows the shell down
//! like a normal SSH session. Detached, it reads all the time and the ring drops the oldest bytes.

use super::modes::ModeTrack;
use super::ring::OutputRing;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};
use tangram_proto::Item;
use tangram_proto::session::{
    AttachSession, AttachStart, CreateSession, EndReason, MAX_ENV, MAX_RING, MAX_SESSIONS,
    MIN_RING, OUTPUT_CHUNK, SessionError, SessionErrorKind, SessionInfo, SessionState,
    valid_session_id,
};
use tangram_proto::switch::SwitchVia;

/// A client that returns no credit for this long counts as gone (half-open connection after sleep).
pub const STALL_TIMEOUT: Duration = Duration::from_secs(30);
/// How often a waiting attach looks at its cancel flag and the stall timer.
const ATTACH_POLL: Duration = Duration::from_secs(1);

pub(crate) use tangram_base::lock;

fn err(kind: SessionErrorKind, text: impl Into<String>) -> SessionError {
    SessionError::new(kind, text)
}

/// What to start for a new session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnSpec {
    /// Program and arguments; `None`: the login shell of the user.
    pub command: Option<Vec<String>>,
    /// Start folder; `None`: the default of the shell (the home folder).
    pub cwd: Option<String>,
    /// The complete environment.
    pub env: Vec<(String, String)>,
    /// Terminal width in character columns.
    pub cols: u16,
    /// Terminal height in character rows.
    pub rows: u16,
}

/// A process on a pseudo-terminal. Its reader pushes output into the session's [`Output`].
pub trait Pty: Send + Sync {
    /// Process ID of the program.
    fn pid(&self) -> u32;
    /// Short description (`-bash`, the command line).
    fn describe(&self) -> String;
    /// Input for the program, written in the order of the calls.
    fn input(&self, bytes: Vec<u8>);
    /// Sets the terminal size to `cols` columns by `rows` rows.
    fn resize(&self, cols: u16, rows: u16);
    /// Ask the foreground program to repaint (SIGWINCH) without changing the size.
    fn redraw(&self);
    /// End the session: hangup to the process group (only if not reaped yet) and close the terminal.
    fn hangup(&self);
    /// [`Output::room`] grew: read again.
    fn wake(&self);
    /// `SESSION_SECRET` and `SESSION_SWITCH_SECRET`: writes `secret` only once `reader` waits for it at a
    /// password prompt (a line read without echo), waiting up to `wait`. An error: nothing was written, and why.
    /// Blocks the caller. The default writes nothing (a terminal that cannot tell).
    fn secret(
        &self,
        secret: tangram_proto::SecretBytes,
        reader: Reader,
        wait: Duration,
    ) -> Result<(), SessionError> {
        let _ = (secret, reader, wait);
        Err(err(
            SessionErrorKind::Unverified,
            "this terminal cannot tell",
        ))
    }
}

/// Who may read a password from the terminal of a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reader {
    /// The session's own process (a terminal as another user).
    OwnProcess,
    /// sudo or su, started for this target by our own `tt sudo` / `tt su`.
    Switch {
        /// sudo or su.
        via: SwitchVia,
        /// The target user as in the command.
        target: String,
        /// For sudo: the user it asks, whose password this is; empty for the login user.
        asker: String,
    },
}

/// Whether `secret` is one line and nothing else: a further line would be typed into whatever reads next, and
/// control characters are keys (Ctrl+C) for the terminal.
fn is_one_line(secret: &[u8]) -> bool {
    matches!(secret, [line @ .., b'\n'] if !line.is_empty() && !line.iter().any(u8::is_ascii_control))
}

/// Starts processes on pseudo-terminals.
pub trait Spawner: Send + Sync {
    /// Starts the process of `spec`; its output goes into `output`.
    fn spawn(&self, spec: &SpawnSpec, output: Arc<Output>) -> Result<Arc<dyn Pty>, SessionError>;
}

/// The attached client of a session.
#[derive(Debug)]
struct Client {
    token: u64,
    /// Next offset to send.
    sent: u64,
    /// Everything before this offset was acknowledged (credited).
    acked: u64,
    /// End offsets of the items sent and not yet credited, oldest first.
    unacked: VecDeque<u64>,
    /// Items that may still be sent.
    window: u64,
    last_ack: Instant,
}

#[derive(Debug)]
struct State {
    ring: OutputRing,
    modes: ModeTrack,
    exit: Option<(Option<i32>, Option<String>)>,
    client: Option<Client>,
    /// Since when no client is attached (wall clock for the list, monotonic for the timeout).
    detached_since: Option<(SystemTime, Instant)>,
    orphan: Option<Duration>,
    cols: u16,
    rows: u16,
    /// Removed from the table (closed, timed out).
    closed: bool,
}

/// Output side of a session: where the PTY reader puts the bytes. Shared with the attach streams.
#[derive(Debug)]
pub struct Output {
    st: Mutex<State>,
    cv: Condvar,
}

impl Output {
    fn new(ring: usize, cols: u16, rows: u16, orphan: Option<Duration>) -> Self {
        Self {
            st: Mutex::new(State {
                ring: OutputRing::new(ring),
                modes: ModeTrack::new(),
                exit: None,
                client: None,
                detached_since: Some((SystemTime::now(), Instant::now())),
                orphan,
                cols,
                rows,
                closed: false,
            }),
            cv: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        lock(&self.st)
    }

    /// A detached output with a 1 MiB ring (tests of the PTY side).
    #[cfg(all(test, unix))]
    pub(crate) fn new_for_test() -> Self {
        Self::new(1 << 20, 80, 24, None)
    }

    /// Everything the ring holds (tests).
    #[cfg(all(test, unix))]
    pub(crate) fn snapshot(&self) -> Vec<u8> {
        self.lock().ring.read_from(0, usize::MAX).data
    }

    /// Bytes the reader may take now without overwriting unacknowledged output (unbounded while detached).
    pub fn room(&self) -> usize {
        let st = self.lock();
        match &st.client {
            None => usize::MAX,
            Some(c) => {
                let pending = st.ring.written().saturating_sub(c.acked);
                usize::try_from(pending).map_or(0, |p| st.ring.capacity().saturating_sub(p))
            }
        }
    }

    /// New output of the program.
    pub fn push(&self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        let mut st = self.lock();
        let State { ring, modes, .. } = &mut *st;
        ring.push_evicting(data, |gone| modes.feed(gone));
        drop(st);
        self.cv.notify_all();
    }

    /// The program ended (after its last output was pushed).
    pub fn exited(&self, code: Option<i32>, signal: Option<String>) {
        let mut st = self.lock();
        if st.exit.is_none() {
            st.exit = Some((code, signal));
        }
        drop(st);
        self.cv.notify_all();
    }

    /// Whether the program has ended (its exit code is known).
    pub fn has_exited(&self) -> bool {
        self.lock().exit.is_some()
    }
}

/// Cancel flag and credits of one running attach stream (set by the connection's reader).
#[derive(Debug, Default)]
pub struct AttachCtl {
    cancelled: AtomicBool,
    credits: AtomicU64,
    output: Mutex<Option<Arc<Output>>>,
}

impl AttachCtl {
    fn notify(&self) {
        if let Some(o) = lock(&self.output).clone() {
            // Under the state lock: the attach loop checks the flags with it held, so no wakeup is lost.
            let _st = o.lock();
            o.cv.notify_all();
        }
    }

    /// The client cancelled (detach).
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.notify();
    }

    /// The client acknowledged `n` items.
    pub fn credit(&self, n: u32) {
        self.credits.fetch_add(u64::from(n), Ordering::SeqCst);
        self.notify();
    }
}

struct Session {
    id: String,
    created: SystemTime,
    pty: Arc<dyn Pty>,
    out: Arc<Output>,
}

struct Tab {
    map: HashMap<String, Arc<Session>>,
    connections: usize,
    /// Since when neither sessions nor connections exist.
    idle_since: Option<Instant>,
}

/// All sessions of the daemon.
pub struct Table {
    tab: Mutex<Tab>,
    spawner: Arc<dyn Spawner>,
    tokens: AtomicU64,
}

impl Table {
    /// A table without sessions that starts them with `spawner`.
    pub fn new(spawner: Arc<dyn Spawner>) -> Self {
        Self {
            tab: Mutex::new(Tab {
                map: HashMap::new(),
                connections: 0,
                idle_since: Some(Instant::now()),
            }),
            spawner,
            tokens: AtomicU64::new(1),
        }
    }

    fn find(&self, id: &str) -> Result<Arc<Session>, SessionError> {
        if !valid_session_id(id) {
            return Err(err(SessionErrorKind::NotFound, "invalid session id"));
        }
        lock(&self.tab)
            .map
            .get(id)
            .cloned()
            .ok_or_else(|| err(SessionErrorKind::NotFound, "no such session"))
    }

    /// A helper connected (counted under the table lock, so the idle end cannot race with it). The idle clock
    /// (time since the last session ended) keeps running: a connection only holds the end off while it is open,
    /// so the status queries of a program (`SESSION_STATUS`, every few seconds) do not keep an empty daemon
    /// alive.
    pub fn connection_opened(&self) {
        lock(&self.tab).connections += 1;
    }

    /// Number of connected helpers.
    pub fn open_connections(&self) -> usize {
        lock(&self.tab).connections
    }

    /// A helper disconnected; see [`Table::connection_opened`].
    pub fn connection_closed(&self) {
        let mut t = lock(&self.tab);
        t.connections = t.connections.saturating_sub(1);
        if t.map.is_empty() && t.idle_since.is_none() {
            t.idle_since = Some(Instant::now());
        }
    }

    /// Runs `exit` under the table lock if the last session ended at least `idle` ago and no helper is connected;
    /// a helper that connects meanwhile waits for the lock and then finds no daemon (and starts a new one).
    pub fn exit_if_idle(&self, idle: Duration, exit: impl FnOnce()) {
        let t = lock(&self.tab);
        if t.connections == 0 && t.idle_since.is_some_and(|s| s.elapsed() >= idle) {
            exit();
        }
    }

    /// The daemon's socket is gone or belongs to another daemon now (its folder was deleted): nobody can
    /// reach this daemon any more. Without sessions it ends at once (`exit` runs under the table lock, so no
    /// session is created in between); with sessions it keeps them until they end or their orphan timeout.
    pub fn exit_if_unreachable(&self, reachable: bool, exit: impl FnOnce()) {
        let t = lock(&self.tab);
        if !reachable && t.map.is_empty() {
            exit();
        }
    }

    /// Number of sessions.
    pub fn len(&self) -> usize {
        lock(&self.tab).map.len()
    }

    /// Whether there is no session.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Information about every session, in the order of their creation.
    pub fn list(&self) -> Vec<SessionInfo> {
        let sessions: Vec<Arc<Session>> = lock(&self.tab).map.values().cloned().collect();
        let mut out: Vec<SessionInfo> = sessions
            .iter()
            .map(|s| {
                let st = s.out.lock();
                SessionInfo {
                    id: s.id.clone(),
                    state: match &st.exit {
                        None => SessionState::Running,
                        Some((code, signal)) => SessionState::Exited {
                            code: *code,
                            signal: signal.clone(),
                        },
                    },
                    attached: st.client.is_some(),
                    pid: s.pty.pid(),
                    command: s.pty.describe(),
                    created: s.created,
                    detached_since: st.detached_since.map(|(t, _)| t),
                    cols: st.cols,
                    rows: st.rows,
                    written: st.ring.written(),
                    oldest: st.ring.oldest(),
                }
            })
            .collect();
        out.sort_by(|a, b| a.created.cmp(&b.created).then(a.id.cmp(&b.id)));
        out
    }

    /// Starts a session; the process id.
    pub fn create(&self, c: &CreateSession) -> Result<u32, SessionError> {
        if !valid_session_id(&c.id) {
            return Err(err(
                SessionErrorKind::Limit,
                "session id must be 32 hex characters",
            ));
        }
        if let Some(cmd) = &c.command
            && (cmd.is_empty() || cmd.iter().any(|a| a.contains('\0')))
        {
            return Err(err(SessionErrorKind::Spawn, "empty or invalid command"));
        }
        if c.env.len() > MAX_ENV {
            return Err(err(SessionErrorKind::Limit, "environment too large"));
        }
        let env: Vec<(String, String)> = c
            .env
            .iter()
            .filter(|(k, v)| !k.is_empty() && !k.contains(['=', '\0']) && !v.contains('\0'))
            .cloned()
            .collect();
        let spec = SpawnSpec {
            command: c.command.clone(),
            cwd: c.cwd.clone().filter(|d| !d.is_empty() && !d.contains('\0')),
            env,
            cols: c.cols.max(1),
            rows: c.rows.max(1),
        };
        let ring = usize::try_from(c.ring_limit.clamp(MIN_RING, MAX_RING)).unwrap_or(1 << 21);
        let mut t = lock(&self.tab);
        if t.map.contains_key(&c.id) {
            return Err(err(SessionErrorKind::AlreadyExists, "session exists"));
        }
        if t.map.len() >= MAX_SESSIONS {
            return Err(err(
                SessionErrorKind::Limit,
                format!("at most {MAX_SESSIONS} sessions"),
            ));
        }
        let out = Arc::new(Output::new(
            ring,
            spec.cols,
            spec.rows,
            c.orphan_timeout_s.map(Duration::from_secs),
        ));
        // Under the table lock: two creates of one ID never start two shells.
        let pty = self.spawner.spawn(&spec, Arc::clone(&out))?;
        let pid = pty.pid();
        t.map.insert(
            c.id.clone(),
            Arc::new(Session {
                id: c.id.clone(),
                created: SystemTime::now(),
                pty,
                out,
            }),
        );
        t.idle_since = None;
        Ok(pid)
    }

    /// Sends `bytes` to the program of session `id`; ignored once it has ended.
    pub fn input(&self, id: &str, bytes: Vec<u8>) -> Result<(), SessionError> {
        let s = self.find(id)?;
        if !s.out.has_exited() {
            s.pty.input(bytes);
        }
        Ok(())
    }

    /// See [`Pty::secret`]. Blocks up to `wait`; an error means that nothing was written.
    pub fn secret(
        &self,
        id: &str,
        secret: tangram_proto::SecretBytes,
        reader: Reader,
        wait: Duration,
    ) -> Result<(), SessionError> {
        if matches!(reader, Reader::Switch { .. }) && !is_one_line(secret.expose()) {
            return Err(err(SessionErrorKind::Limit, "not one line"));
        }
        if secret.is_empty() || secret.len() > tangram_proto::session::MAX_SECRET {
            return Err(err(SessionErrorKind::Limit, "secret length"));
        }
        let max = Duration::from_millis(u64::from(tangram_proto::session::MAX_SECRET_WAIT_MS));
        let s = self.find(id)?;
        if s.out.has_exited() {
            return Err(err(SessionErrorKind::NoPrompt, "the session has ended"));
        }
        s.pty.secret(secret, reader, wait.min(max))
    }

    /// Sets the terminal size of session `id` (at least 1 by 1).
    pub fn resize(&self, id: &str, cols: u16, rows: u16) -> Result<(), SessionError> {
        let s = self.find(id)?;
        let (cols, rows) = (cols.max(1), rows.max(1));
        let mut st = s.out.lock();
        let changed = (st.cols, st.rows) != (cols, rows);
        st.cols = cols;
        st.rows = rows;
        let running = st.exit.is_none();
        drop(st);
        if changed && running {
            s.pty.resize(cols, rows);
        }
        Ok(())
    }

    /// Ends a session ("Diese Sitzung beenden"): removed at once, an attached stream ends with `Closed`.
    pub fn close(&self, id: &str) -> Result<(), SessionError> {
        let s = {
            let mut t = lock(&self.tab);
            let s = t
                .map
                .remove(id)
                .ok_or_else(|| err(SessionErrorKind::NotFound, "no such session"))?;
            if t.map.is_empty() {
                t.idle_since = Some(Instant::now());
            }
            s
        };
        end(&s);
        Ok(())
    }

    /// Ends sessions that were detached longer than their orphan timeout. Returns how many ended.
    pub fn reap_orphans(&self, now: Instant) -> usize {
        let gone: Vec<Arc<Session>> = {
            let mut t = lock(&self.tab);
            let ids: Vec<String> = t
                .map
                .values()
                .filter(|s| {
                    let st = s.out.lock();
                    st.client.is_none()
                        && matches!((st.detached_since, st.orphan), (Some((_, since)), Some(limit))
                            if now.saturating_duration_since(since) >= limit)
                })
                .map(|s| s.id.clone())
                .collect();
            let gone = ids.iter().filter_map(|id| t.map.remove(id)).collect();
            if t.map.is_empty() && t.idle_since.is_none() {
                t.idle_since = Some(now);
            }
            gone
        };
        for s in &gone {
            end(s);
        }
        gone.len()
    }

    /// Attaches and streams until the client detaches, is taken over, the shell ended or the session closed.
    /// `send` delivers an item to the client (`false`: the client is gone). Blocks; one thread per attach.
    pub fn attach(
        &self,
        a: &AttachSession,
        ctl: &AttachCtl,
        send: &mut dyn FnMut(Item) -> bool,
    ) -> Result<EndReason, SessionError> {
        let s = self.find(&a.id)?;
        *lock(&ctl.output) = Some(Arc::clone(&s.out));
        let token = self.tokens.fetch_add(1, Ordering::Relaxed);
        let out = &s.out;
        let mut st = out.lock();
        if st.closed {
            return Err(err(SessionErrorKind::NotFound, "session closed"));
        }
        let oldest = st.ring.oldest();
        let written = st.ring.written();
        let (start, gap) = match a.from {
            None => (oldest, false),
            Some(f) => (f.clamp(oldest, written), f < oldest),
        };
        // Modes are needed only when the replay starts at the ring's beginning in the middle of the session.
        let modes = if start == oldest && oldest > 0 {
            st.modes.sequence()
        } else {
            Vec::new()
        };
        // One client at a time; the old stream notices the new token and ends with `TakenOver`.
        st.client = Some(Client {
            token,
            sent: start,
            acked: start,
            unacked: VecDeque::new(),
            window: u64::from(a.window.max(1)),
            last_ack: Instant::now(),
        });
        st.detached_since = None;
        st.orphan = a.orphan_timeout_s.map(Duration::from_secs);
        let size = (a.cols.max(1), a.rows.max(1));
        let resized = (st.cols, st.rows) != size;
        (st.cols, st.rows) = size;
        let running = st.exit.is_none();
        out.cv.notify_all();
        let started = send(Item::SessionStarted(AttachStart {
            written,
            oldest,
            start,
            gap,
            modes,
        }));
        drop(st);
        if !started {
            self.release(&s, token);
            return Ok(EndReason::Detached);
        }
        // Repaint full-screen programs after the replay (their output follows it in the ring).
        if running {
            if resized {
                s.pty.resize(size.0, size.1);
            } else {
                s.pty.redraw();
            }
        }
        let end = self.stream(&s, token, ctl, send);
        if !matches!(end, EndReason::TakenOver | EndReason::Closed) {
            self.release(&s, token);
        }
        Ok(end)
    }

    fn stream(
        &self,
        s: &Session,
        token: u64,
        ctl: &AttachCtl,
        send: &mut dyn FnMut(Item) -> bool,
    ) -> EndReason {
        let out = &s.out;
        let mut st = out.lock();
        loop {
            if st.closed {
                return EndReason::Closed;
            }
            if ctl.cancelled.load(Ordering::SeqCst) {
                return EndReason::Detached;
            }
            let written = st.ring.written();
            let oldest = st.ring.oldest();
            let credits = ctl.credits.swap(0, Ordering::SeqCst);
            let Some(c) = st.client.as_mut().filter(|c| c.token == token) else {
                return EndReason::TakenOver;
            };
            if credits > 0 {
                let before = c.acked;
                for _ in 0..credits {
                    match c.unacked.pop_front() {
                        Some(end) => c.acked = end,
                        None => break,
                    }
                }
                c.window = c.window.saturating_add(credits);
                c.last_ack = Instant::now();
                if c.acked != before {
                    s.pty.wake();
                }
            }
            // Cannot fall behind the ring while attached (the reader respects the room); be safe anyway.
            c.sent = c.sent.max(oldest);
            let (sent, window, last_ack) = (c.sent, c.window, c.last_ack);
            if window > 0 && sent < written {
                let chunk = st.ring.read_from(sent, OUTPUT_CHUNK);
                if let Some(c) = st.client.as_mut() {
                    c.sent = chunk.offset + chunk.data.len() as u64;
                    c.unacked.push_back(c.sent);
                    c.window -= 1;
                }
                if !send(Item::SessionOutput {
                    offset: chunk.offset,
                    bytes: chunk.data,
                }) {
                    return EndReason::Detached;
                }
                continue;
            }
            if let Some((code, signal)) = st.exit.clone()
                && sent >= written
            {
                send(Item::SessionExited { code, signal });
                return EndReason::Exited;
            }
            if window == 0 && last_ack.elapsed() >= STALL_TIMEOUT {
                // Half-open connection: the client is gone without saying so.
                return EndReason::Detached;
            }
            st = out
                .cv
                .wait_timeout(st, ATTACH_POLL)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
    }

    /// The stream of `token` ended: the session is detached (unless another client took over).
    fn release(&self, s: &Session, token: u64) {
        let mut st = s.out.lock();
        if st.client.as_ref().is_some_and(|c| c.token == token) {
            st.client = None;
            st.detached_since = Some((SystemTime::now(), Instant::now()));
        }
        drop(st);
        s.out.cv.notify_all();
        s.pty.wake();
    }
}

/// Marks a session closed, ends its stream and hangs up its process.
fn end(s: &Session) {
    let mut st = s.out.lock();
    st.closed = true;
    st.client = None;
    drop(st);
    s.out.cv.notify_all();
    s.pty.hangup();
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use std::sync::mpsc;

    /// A PTY that echoes input as output (like a terminal in cooked mode would) and records what it was asked.
    #[derive(Default)]
    struct FakePty {
        out: Mutex<Option<Arc<Output>>>,
        log: Mutex<Vec<String>>,
        pid: u32,
    }

    impl FakePty {
        fn note(&self, s: impl Into<String>) {
            lock(&self.log).push(s.into());
        }
        fn output(&self) -> Arc<Output> {
            lock(&self.out).clone().unwrap()
        }
    }

    impl Pty for FakePty {
        fn pid(&self) -> u32 {
            self.pid
        }
        fn describe(&self) -> String {
            "-fake".into()
        }
        fn input(&self, bytes: Vec<u8>) {
            if bytes == b"exit\n" {
                self.output().exited(Some(7), None);
                return;
            }
            self.output().push(&bytes);
        }
        fn resize(&self, cols: u16, rows: u16) {
            self.note(format!("resize {cols}x{rows}"));
        }
        fn redraw(&self) {
            self.note("redraw");
        }
        fn hangup(&self) {
            self.note("hangup");
        }
        fn wake(&self) {}
        fn secret(
            &self,
            secret: tangram_proto::SecretBytes,
            reader: Reader,
            _wait: Duration,
        ) -> Result<(), SessionError> {
            // A fake prompt: only "ok" is "at a prompt"; never echoed into the output.
            let at_prompt = secret.expose()
                == b"ok
";
            self.note(format!("secret {} bytes for {reader:?}", secret.len()));
            if at_prompt {
                Ok(())
            } else {
                Err(err(SessionErrorKind::NoPrompt, "no prompt"))
            }
        }
    }

    #[derive(Default)]
    struct FakeSpawner {
        made: Mutex<Vec<(SpawnSpec, Arc<FakePty>)>>,
    }

    impl Spawner for FakeSpawner {
        fn spawn(&self, spec: &SpawnSpec, out: Arc<Output>) -> Result<Arc<dyn Pty>, SessionError> {
            if spec.command.as_deref() == Some(&["fail".to_owned()][..]) {
                return Err(err(SessionErrorKind::Spawn, "no such program"));
            }
            let mut made = lock(&self.made);
            let pty = Arc::new(FakePty {
                out: Mutex::new(Some(out)),
                pid: 100 + made.len() as u32,
                ..FakePty::default()
            });
            made.push((spec.clone(), Arc::clone(&pty)));
            Ok(pty)
        }
    }

    fn id(n: u8) -> String {
        format!("{n:x}").repeat(32)
    }

    fn create(t: &Table, n: u8, ring: u64, orphan: Option<u64>) -> Result<u32, SessionError> {
        t.create(&CreateSession {
            id: id(n),
            command: None,
            cwd: None,
            env: vec![
                ("TERM".into(), "xterm-256color".into()),
                ("BAD=KEY".into(), "x".into()),
            ],
            cols: 80,
            rows: 24,
            ring_limit: ring,
            orphan_timeout_s: orphan,
        })
    }

    fn table() -> (Arc<Table>, Arc<FakeSpawner>) {
        let sp = Arc::new(FakeSpawner::default());
        (Arc::new(Table::new(sp.clone())), sp)
    }

    fn attach_req(n: u8, from: Option<u64>, window: u32) -> AttachSession {
        AttachSession {
            id: id(n),
            from,
            cols: 80,
            rows: 24,
            window,
            orphan_timeout_s: Some(60),
        }
    }

    /// Runs an attach on a thread; items arrive on the channel, the end reason on the join handle.
    fn spawn_attach(
        t: &Arc<Table>,
        a: AttachSession,
    ) -> (
        Arc<AttachCtl>,
        mpsc::Receiver<Item>,
        std::thread::JoinHandle<Result<EndReason, SessionError>>,
    ) {
        let ctl = Arc::new(AttachCtl::default());
        let (tx, rx) = mpsc::channel();
        let (t2, c2) = (Arc::clone(t), Arc::clone(&ctl));
        let h = std::thread::spawn(move || t2.attach(&a, &c2, &mut |i| tx.send(i).is_ok()));
        (ctl, rx, h)
    }

    fn next(rx: &mpsc::Receiver<Item>) -> Item {
        rx.recv_timeout(Duration::from_secs(5)).unwrap()
    }

    fn output_until(rx: &mpsc::Receiver<Item>, want: &[u8]) -> (u64, Vec<u8>) {
        let mut got = Vec::new();
        let mut first = None;
        while !got.ends_with(want) {
            match next(rx) {
                Item::SessionOutput { offset, bytes } => {
                    first.get_or_insert(offset);
                    got.extend_from_slice(&bytes);
                }
                other => panic!("unexpected {other:?}"),
            }
        }
        (first.unwrap_or(0), got)
    }

    #[test]
    fn create_validates_and_filters() {
        let (t, sp) = table();
        assert_eq!(create(&t, 1, 0, None).unwrap(), 100);
        assert_eq!(
            create(&t, 1, 0, None).unwrap_err().kind,
            SessionErrorKind::AlreadyExists
        );
        let bad = t.create(&CreateSession {
            id: "short".into(),
            command: None,
            cwd: None,
            env: Vec::new(),
            cols: 0,
            rows: 0,
            ring_limit: 0,
            orphan_timeout_s: None,
        });
        assert_eq!(bad.unwrap_err().kind, SessionErrorKind::Limit);
        let fail = t.create(&CreateSession {
            id: id(2),
            command: Some(vec!["fail".into()]),
            cwd: None,
            env: Vec::new(),
            cols: 0,
            rows: 0,
            ring_limit: 0,
            orphan_timeout_s: None,
        });
        assert_eq!(fail.unwrap_err().kind, SessionErrorKind::Spawn);
        let (spec, _) = lock(&sp.made)[0].clone();
        assert_eq!(spec.env, vec![("TERM".into(), "xterm-256color".into())]);
        assert_eq!(t.len(), 1);
        let l = t.list();
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].command, "-fake");
        assert!(!l[0].attached);
        assert!(l[0].detached_since.is_some());
    }

    #[test]
    fn session_limit() {
        let (t, _) = table();
        for n in 0..MAX_SESSIONS {
            t.create(&CreateSession {
                id: format!("{n:032x}"),
                command: None,
                cwd: None,
                env: Vec::new(),
                cols: 1,
                rows: 1,
                ring_limit: 0,
                orphan_timeout_s: None,
            })
            .unwrap();
        }
        assert_eq!(
            create(&t, 15, 0, None).unwrap_err().kind,
            SessionErrorKind::Limit
        );
    }

    #[test]
    fn attach_from_offset_has_nothing_twice() {
        let (t, _) = table();
        create(&t, 1, 0, Some(60)).unwrap();
        t.input(&id(1), b"one ".to_vec()).unwrap();
        let (ctl, rx, h) = spawn_attach(&t, attach_req(1, None, 8));
        let Item::SessionStarted(s) = next(&rx) else {
            panic!()
        };
        assert_eq!((s.written, s.oldest, s.start, s.gap), (4, 0, 0, false));
        assert!(s.modes.is_empty());
        let (off, got) = output_until(&rx, b"one ");
        assert_eq!((off, got.as_slice()), (0, &b"one "[..]));
        t.input(&id(1), b"two ".to_vec()).unwrap();
        let (off, got) = output_until(&rx, b"two ");
        assert_eq!((off, got.as_slice()), (4, &b"two "[..]));
        ctl.cancel();
        assert_eq!(h.join().unwrap().unwrap(), EndReason::Detached);
        assert!(!t.list()[0].attached);
        // Output while detached, then reattach from our offset: exactly the new part.
        t.input(&id(1), b"three ".to_vec()).unwrap();
        let (ctl, rx, h) = spawn_attach(&t, attach_req(1, Some(8), 8));
        let Item::SessionStarted(s) = next(&rx) else {
            panic!()
        };
        assert_eq!((s.start, s.gap), (8, false));
        let (off, got) = output_until(&rx, b"three ");
        assert_eq!((off, got.as_slice()), (8, &b"three "[..]));
        ctl.cancel();
        h.join().unwrap().unwrap();
    }

    #[test]
    fn second_attach_takes_over() {
        let (t, _) = table();
        create(&t, 1, 0, None).unwrap();
        let (_c1, rx1, h1) = spawn_attach(&t, attach_req(1, None, 8));
        assert!(matches!(next(&rx1), Item::SessionStarted(_)));
        let (c2, rx2, h2) = spawn_attach(&t, attach_req(1, None, 8));
        assert!(matches!(next(&rx2), Item::SessionStarted(_)));
        assert_eq!(h1.join().unwrap().unwrap(), EndReason::TakenOver);
        assert!(t.list()[0].attached, "the new client stays attached");
        c2.cancel();
        assert_eq!(h2.join().unwrap().unwrap(), EndReason::Detached);
    }

    #[test]
    fn credits_hold_back_output_and_the_reader() {
        let (t, sp) = table();
        create(&t, 1, 4096, None).unwrap();
        let pty = lock(&sp.made)[0].1.clone();
        let (ctl, rx, h) = spawn_attach(&t, attach_req(1, None, 1));
        assert!(matches!(next(&rx), Item::SessionStarted(_)));
        // Room: the whole ring, nothing acknowledged.
        assert_eq!(pty.output().room(), 4096);
        pty.output().push(&[b'a'; 1000]);
        let Item::SessionOutput { bytes, .. } = next(&rx) else {
            panic!()
        };
        assert_eq!(bytes.len(), 1000);
        pty.output().push(&[b'b'; 1000]);
        // Window used up: nothing more arrives until a credit, and the reader sees less room.
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
        assert_eq!(pty.output().room(), 4096 - 2000);
        ctl.credit(1);
        let Item::SessionOutput { offset, bytes } = next(&rx) else {
            panic!()
        };
        assert_eq!((offset, bytes.len()), (1000, 1000));
        assert_eq!(pty.output().room(), 4096 - 1000);
        ctl.cancel();
        h.join().unwrap().unwrap();
        assert_eq!(pty.output().room(), usize::MAX, "detached: no limit");
    }

    #[test]
    fn exit_while_detached_keeps_output_and_code() {
        let (t, _) = table();
        create(&t, 1, 0, None).unwrap();
        t.input(&id(1), b"bye ".to_vec()).unwrap();
        t.input(&id(1), b"exit\n".to_vec()).unwrap();
        assert_eq!(
            t.list()[0].state,
            SessionState::Exited {
                code: Some(7),
                signal: None
            }
        );
        let (_c, rx, h) = spawn_attach(&t, attach_req(1, None, 8));
        assert!(matches!(next(&rx), Item::SessionStarted(_)));
        output_until(&rx, b"bye ");
        assert_eq!(
            next(&rx),
            Item::SessionExited {
                code: Some(7),
                signal: None
            }
        );
        assert_eq!(h.join().unwrap().unwrap(), EndReason::Exited);
        t.close(&id(1)).unwrap();
        assert!(t.is_empty());
    }

    #[test]
    fn a_secret_goes_only_to_a_prompt_and_never_into_the_output() {
        use tangram_proto::SecretBytes;
        const OWN: Reader = Reader::OwnProcess;
        let (t, sp) = table();
        create(&t, 1, 0, None).unwrap();
        let w = Duration::from_millis(10);
        assert!(
            t.secret(&id(1), SecretBytes::new(b"ok\n".to_vec()), OWN, w)
                .is_ok()
        );
        let e = t
            .secret(&id(1), SecretBytes::new(b"nope\n".to_vec()), OWN, w)
            .unwrap_err();
        assert_eq!(e.kind, SessionErrorKind::NoPrompt);
        // Limits: empty, too long; unknown session.
        let e = t
            .secret(&id(1), SecretBytes::new(Vec::new()), OWN, w)
            .unwrap_err();
        assert_eq!(e.kind, SessionErrorKind::Limit);
        let long = SecretBytes::new(vec![b'x'; tangram_proto::session::MAX_SECRET + 1]);
        assert_eq!(
            t.secret(&id(1), long, OWN, w).unwrap_err().kind,
            SessionErrorKind::Limit
        );
        let e = t
            .secret(&id(2), SecretBytes::new(b"ok\n".to_vec()), OWN, w)
            .unwrap_err();
        assert_eq!(e.kind, SessionErrorKind::NotFound);
        // Nothing of it in the ring.
        let pty = lock(&sp.made)[0].1.clone();
        assert!(
            lock(&pty.log)
                .iter()
                .any(|l| l == "secret 3 bytes for OwnProcess")
        );
        t.input(&id(1), b"marker".to_vec()).unwrap();
        let (_c, rx, _h) = spawn_attach(&t, attach_req(1, None, 8));
        assert!(matches!(next(&rx), Item::SessionStarted(_)));
        let (_, got) = output_until(&rx, b"marker");
        assert_eq!(got, b"marker");
        // For a switch: one line only, and the kind and target reach the terminal.
        let switch = || Reader::Switch {
            via: SwitchVia::Su,
            target: "oracle".into(),
            asker: String::new(),
        };
        for bad in ["ok", "\n", "ok\nid\n", "ok\r\n", "o\x03k\n", "o\x04\n"] {
            let e = t
                .secret(
                    &id(1),
                    SecretBytes::new(bad.as_bytes().to_vec()),
                    switch(),
                    w,
                )
                .unwrap_err();
            assert_eq!(e.kind, SessionErrorKind::Limit, "{bad:?}");
        }
        t.secret(&id(1), SecretBytes::new(b"ok\n".to_vec()), switch(), w)
            .unwrap();
        assert_eq!(
            lock(&pty.log).last().cloned(),
            Some(format!("secret 3 bytes for {:?}", switch()))
        );
        // An ended session takes none.
        t.input(&id(1), b"exit\n".to_vec()).unwrap();
        let e = t
            .secret(&id(1), SecretBytes::new(b"ok\n".to_vec()), OWN, w)
            .unwrap_err();
        assert_eq!(e.kind, SessionErrorKind::NoPrompt);
    }

    #[test]
    fn close_ends_the_stream_and_hangs_up() {
        let (t, sp) = table();
        create(&t, 1, 0, None).unwrap();
        let pty = lock(&sp.made)[0].1.clone();
        let (_c, rx, h) = spawn_attach(&t, attach_req(1, None, 8));
        assert!(matches!(next(&rx), Item::SessionStarted(_)));
        t.close(&id(1)).unwrap();
        assert_eq!(h.join().unwrap().unwrap(), EndReason::Closed);
        assert!(lock(&pty.log).contains(&"hangup".to_owned()));
        assert_eq!(
            t.close(&id(1)).unwrap_err().kind,
            SessionErrorKind::NotFound
        );
        assert_eq!(
            t.input(&id(1), vec![1]).unwrap_err().kind,
            SessionErrorKind::NotFound
        );
    }

    #[test]
    fn attach_resizes_or_redraws() {
        let (t, sp) = table();
        create(&t, 1, 0, None).unwrap();
        let pty = lock(&sp.made)[0].1.clone();
        let (c, rx, h) = spawn_attach(&t, attach_req(1, None, 8));
        assert!(matches!(next(&rx), Item::SessionStarted(_)));
        c.cancel();
        h.join().unwrap().unwrap();
        let mut a = attach_req(1, None, 8);
        a.cols = 100;
        let (c, rx, h) = spawn_attach(&t, a);
        assert!(matches!(next(&rx), Item::SessionStarted(_)));
        c.cancel();
        h.join().unwrap().unwrap();
        t.resize(&id(1), 100, 24).unwrap();
        t.resize(&id(1), 90, 20).unwrap();
        assert_eq!(
            *lock(&pty.log),
            vec!["redraw", "resize 100x24", "resize 90x20"]
        );
    }

    #[test]
    fn gap_and_modes_after_the_ring_dropped_output() {
        let (t, sp) = table();
        create(&t, 1, 4096, None).unwrap();
        let pty = lock(&sp.made)[0].1.clone();
        pty.output().push(b"\x1b[?1049h\x1b[?25l");
        pty.output().push(&[b'x'; 5000]);
        let (c, rx, h) = spawn_attach(&t, attach_req(1, Some(0), 8));
        let Item::SessionStarted(s) = next(&rx) else {
            panic!()
        };
        assert!(s.gap);
        assert_eq!(s.start, s.oldest);
        assert_eq!(s.written, 5000 + 14);
        assert_eq!(s.modes, b"\x1b[?1049h\x1b[?25l");
        c.cancel();
        h.join().unwrap().unwrap();
    }

    #[test]
    fn orphans_end_after_their_timeout_and_never_without() {
        let (t, sp) = table();
        create(&t, 1, 0, Some(10)).unwrap();
        create(&t, 2, 0, None).unwrap();
        let now = Instant::now();
        assert_eq!(t.reap_orphans(now + Duration::from_secs(5)), 0);
        assert_eq!(t.reap_orphans(now + Duration::from_secs(11)), 1);
        assert_eq!(t.list().len(), 1);
        assert_eq!(t.list()[0].id, id(2));
        assert!(lock(&lock(&sp.made)[0].1.log).contains(&"hangup".to_owned()));
        assert_eq!(t.reap_orphans(now + Duration::from_secs(1_000_000)), 0);
    }

    #[test]
    fn attached_sessions_are_no_orphans_and_attach_renews_the_timeout() {
        let (t, _) = table();
        create(&t, 1, 0, Some(1)).unwrap();
        let (c, rx, h) = spawn_attach(&t, attach_req(1, None, 8));
        assert!(matches!(next(&rx), Item::SessionStarted(_)));
        assert_eq!(t.reap_orphans(Instant::now() + Duration::from_secs(5)), 0);
        c.cancel();
        h.join().unwrap().unwrap();
        // The attach set the timeout to 60 s.
        assert_eq!(t.reap_orphans(Instant::now() + Duration::from_secs(5)), 0);
        assert_eq!(t.reap_orphans(Instant::now() + Duration::from_secs(61)), 1);
    }

    #[test]
    fn idle_end_only_without_sessions_and_connections() {
        let (t, _) = table();
        let ran = std::cell::Cell::new(0);
        t.exit_if_idle(Duration::ZERO, || ran.set(ran.get() + 1));
        assert_eq!(ran.get(), 1);
        t.connection_opened();
        t.exit_if_idle(Duration::ZERO, || ran.set(ran.get() + 1));
        create(&t, 1, 0, None).unwrap();
        t.connection_closed();
        t.exit_if_idle(Duration::ZERO, || ran.set(ran.get() + 1));
        assert_eq!(ran.get(), 1);
        t.close(&id(1)).unwrap();
        t.exit_if_idle(Duration::from_secs(60), || ran.set(ran.get() + 1));
        assert_eq!(ran.get(), 1, "not idle long enough");
        t.exit_if_idle(Duration::ZERO, || ran.set(ran.get() + 1));
        assert_eq!(ran.get(), 2);
    }

    /// Short connections (status queries every few seconds) do not restart the idle clock; an open
    /// connection only holds the end off.
    #[test]
    fn status_connections_do_not_keep_an_empty_daemon_alive() {
        let (t, _) = table();
        let ran = std::cell::Cell::new(0);
        create(&t, 1, 0, None).unwrap();
        t.close(&id(1)).unwrap();
        std::thread::sleep(Duration::from_millis(60));
        t.connection_opened();
        t.exit_if_idle(Duration::from_millis(50), || ran.set(ran.get() + 1));
        assert_eq!(ran.get(), 0, "held off while connected");
        t.connection_closed();
        t.exit_if_idle(Duration::from_millis(50), || ran.set(ran.get() + 1));
        assert_eq!(ran.get(), 1, "the clock ran on since the last session");
    }

    /// A daemon whose socket is gone ends at once without sessions, even with connections open.
    #[test]
    fn unreachable_daemon_ends_without_sessions() {
        let (t, _) = table();
        let ran = std::cell::Cell::new(0);
        t.connection_opened();
        t.exit_if_unreachable(true, || ran.set(ran.get() + 1));
        assert_eq!(ran.get(), 0, "reachable: stays");
        create(&t, 1, 0, None).unwrap();
        t.exit_if_unreachable(false, || ran.set(ran.get() + 1));
        assert_eq!(ran.get(), 0, "keeps its sessions");
        t.close(&id(1)).unwrap();
        t.exit_if_unreachable(false, || ran.set(ran.get() + 1));
        assert_eq!(ran.get(), 1);
    }
}
