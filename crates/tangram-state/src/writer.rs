//! `StateWriter`: background thread that writes state off the UI thread and coalesces orders.

use crate::error::{IoAction, StateError};
use crate::store::StateStore;
use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tangram_base::worker::{guarded, join_with_timeout};
use tangram_layout::{BlockId, Session};

/// Most errors kept for [`StateWriter::take_errors`]; when full, the oldest are discarded.
pub const MAX_ERRORS: usize = 100;

/// Longest wait for the writer thread when the [`StateWriter`] is dropped.
const DROP_TIMEOUT: Duration = Duration::from_secs(5);

/// Default minimum time between two write rounds.
pub const DEFAULT_MIN_INTERVAL: Duration = Duration::from_secs(1);

enum Msg {
    Session(Box<Session>),
    Scrollback(BlockId, String),
    Prune(Vec<BlockId>),
    Flush(Sender<()>),
    Shutdown,
}

/// Writes session and scrollback files on its own thread.
///
/// Orders are cheap to send; only the newest session and the newest text per block are kept
/// until the next write round, and rounds are at least `min_interval` apart (the first round
/// after idle starts immediately). Errors never panic; collect them with
/// [`take_errors`](Self::take_errors). Dropping the writer writes what is still pending.
pub struct StateWriter {
    tx: Sender<Msg>,
    store: Arc<StateStore>,
    errors: Arc<Mutex<Vec<StateError>>>,
    handle: Option<JoinHandle<()>>,
}

impl StateWriter {
    /// Starts the writer with [`DEFAULT_MIN_INTERVAL`].
    pub fn spawn(store: StateStore) -> Self {
        Self::with_interval(store, DEFAULT_MIN_INTERVAL)
    }

    /// Starts the writer with a custom minimum interval between write rounds.
    pub fn with_interval(store: StateStore, min_interval: Duration) -> Self {
        let store = Arc::new(store);
        let errors = Arc::new(Mutex::new(Vec::new()));
        let (tx, rx) = mpsc::channel();
        let worker = Worker {
            store: Arc::clone(&store),
            errors: Arc::clone(&errors),
            min_interval,
            pending_session: None,
            pending_scrollback: HashMap::new(),
            last_round: None,
        };
        Self::start(store, errors, tx, worker, rx, |worker, rx| {
            std::thread::Builder::new()
                .name("tangram-state-writer".into())
                .spawn(move || worker.run(rx))
        })
    }

    /// Starts the thread with `spawn`; if that fails, the error is queued for [`take_errors`](Self::take_errors)
    /// and [`is_running`](Self::is_running) is false.
    fn start(
        store: Arc<StateStore>,
        errors: Arc<Mutex<Vec<StateError>>>,
        tx: Sender<Msg>,
        worker: Worker,
        rx: Receiver<Msg>,
        spawn: impl FnOnce(Worker, Receiver<Msg>) -> std::io::Result<JoinHandle<()>>,
    ) -> Self {
        let handle = match spawn(worker, rx) {
            Ok(h) => Some(h),
            Err(e) => {
                push_error(&errors, StateError::io(IoAction::Create, store.dir(), e));
                None
            }
        };
        Self {
            tx,
            store,
            errors,
            handle,
        }
    }

    /// False if the writer thread could not be started (orders are then lost; the reason is in the errors).
    pub fn is_running(&self) -> bool {
        self.handle.is_some()
    }

    /// The underlying store (read access, e.g. `load_scrollback`).
    pub fn store(&self) -> &StateStore {
        &self.store
    }

    /// Queues the session for saving (a snapshot; newer calls replace older pending ones).
    pub fn save_session(&self, session: &Session) {
        let _ = self.tx.send(Msg::Session(Box::new(session.clone())));
    }

    /// Queues one block's scrollback text (newer calls for the same block replace older ones).
    pub fn save_scrollback(&self, id: BlockId, text: String) {
        let _ = self.tx.send(Msg::Scrollback(id, text));
    }

    /// Queues removal of scrollback files of blocks not in `keep`; pending texts of other
    /// blocks are dropped.
    pub fn prune(&self, keep: Vec<BlockId>) {
        let _ = self.tx.send(Msg::Prune(keep));
    }

    /// Writes everything pending now and waits for it (for program exit). Returns false on
    /// timeout (or if the writer thread is gone).
    pub fn flush_blocking(&self, timeout: Duration) -> bool {
        let (ack_tx, ack_rx) = mpsc::channel();
        if self.tx.send(Msg::Flush(ack_tx)).is_err() {
            return false;
        }
        ack_rx.recv_timeout(timeout).is_ok()
    }

    /// Removes and returns the errors collected so far.
    pub fn take_errors(&self) -> Vec<StateError> {
        std::mem::take(&mut *tangram_base::lock(&self.errors))
    }
}

/// Appends `e`, discarding the oldest entries beyond [`MAX_ERRORS`].
fn push_error(errors: &Mutex<Vec<StateError>>, e: StateError) {
    let mut v = tangram_base::lock(errors);
    v.push(e);
    if v.len() > MAX_ERRORS {
        let excess = v.len() - MAX_ERRORS;
        v.drain(..excess);
    }
}

impl Drop for StateWriter {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::Shutdown);
        if let Some(h) = self.handle.take() {
            // The last round is written, but a hanging drive must not block the exit forever.
            join_with_timeout(h, DROP_TIMEOUT);
        }
    }
}

struct Worker {
    store: Arc<StateStore>,
    errors: Arc<Mutex<Vec<StateError>>>,
    min_interval: Duration,
    pending_session: Option<Box<Session>>,
    pending_scrollback: HashMap<BlockId, String>,
    last_round: Option<Instant>,
}

impl Worker {
    fn has_pending(&self) -> bool {
        self.pending_session.is_some() || !self.pending_scrollback.is_empty()
    }

    fn report(&self, e: StateError) {
        push_error(&self.errors, e);
    }

    /// Writes what is pending. A panic while writing loses only this round's orders, not the thread
    /// ([`guarded`], as in the worker of `tangram-sys`); the next round follows the usual interval.
    fn write_round(&mut self) {
        let session = self.pending_session.take();
        let scrollback = std::mem::take(&mut self.pending_scrollback);
        let _ = guarded(|| {
            if let Some(s) = session
                && let Err(e) = self.store.save_session(&s)
            {
                self.report(e);
            }
            for (id, text) in scrollback {
                if let Err(e) = self.store.save_scrollback(id, &text) {
                    self.report(e);
                }
            }
        });
        self.last_round = Some(Instant::now());
    }

    fn run(mut self, rx: Receiver<Msg>) {
        loop {
            let msg = if self.has_pending() {
                let due = self.last_round.map_or(Duration::ZERO, |t| {
                    self.min_interval.saturating_sub(t.elapsed())
                });
                if due.is_zero() {
                    self.write_round();
                    continue;
                }
                match rx.recv_timeout(due) {
                    Ok(m) => m,
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => Msg::Shutdown,
                }
            } else {
                match rx.recv() {
                    Ok(m) => m,
                    Err(_) => Msg::Shutdown,
                }
            };
            match msg {
                Msg::Session(s) => self.pending_session = Some(s),
                Msg::Scrollback(id, text) => {
                    self.pending_scrollback.insert(id, text);
                }
                Msg::Prune(keep) => {
                    self.pending_scrollback.retain(|id, _| keep.contains(id));
                    if let Some(Err(e)) = guarded(|| self.store.prune(&keep)) {
                        self.report(e);
                    }
                }
                Msg::Flush(ack) => {
                    self.write_round();
                    let _ = ack.send(());
                }
                Msg::Shutdown => {
                    self.write_round();
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use tangram_layout::BlockSpec;
    use tangram_testutil::TestDir;

    fn session_with(n: usize) -> Session {
        let mut s = Session::new();
        let w = s.new_window(None, BlockSpec::terminal("pwsh"));
        for _ in 1..n {
            let _ = s.add_tab(w.window, None, BlockSpec::terminal("pwsh"), false);
        }
        s
    }

    #[test]
    fn coalesces_rapid_orders() {
        let dir = TestDir::new("state");
        let store = StateStore::open(dir.path()).unwrap();
        // Interval far longer than the test: after the first round (the first order after idle is written at
        // once) only the flush writes. So the number of writes does not depend on how fast the machine is
        // (a stalled test thread or slow `fsync` cannot add rounds), and 50 orders can only become few writes
        // if the writer really merges them.
        let w = StateWriter::with_interval(store, Duration::from_secs(3600));
        for i in 1..=50 {
            w.save_session(&session_with(i));
        }
        assert!(w.flush_blocking(WAIT));
        // first order may be written at once, the rest is merged into the flush's write
        assert!(
            w.store().session_writes() <= 2,
            "{}",
            w.store().session_writes()
        );
        assert!(w.take_errors().is_empty());
        let loaded = w.store().load_session().unwrap();
        assert_eq!(loaded.session.windows[0].tabs.len(), 50);
    }

    /// Upper bound for events the tests wait for; only reached when something is really stuck. Writing takes
    /// `fsync`s, which can take seconds on a machine under heavy disk load, so the fixed spans of the product
    /// (`DROP_TIMEOUT`, 5 s) are no yardstick for a test.
    const WAIT: Duration = Duration::from_secs(120);

    /// Waits until `cond` holds (the event), polling every few milliseconds; panics after [`WAIT`].
    fn wait_for(what: &str, cond: impl Fn() -> bool) {
        let end = Instant::now() + WAIT;
        while !cond() {
            assert!(
                Instant::now() < end,
                "`{what}` did not happen within {WAIT:?}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn newest_scrollback_wins_and_drop_flushes() {
        let dir = TestDir::new("state");
        let store = StateStore::open(dir.path()).unwrap();
        {
            // An interval that never elapses: after the first round, only the shutdown on drop can write.
            let w = StateWriter::with_interval(store, Duration::from_secs(3600));
            w.save_scrollback(BlockId(1), "old".into());
            w.save_scrollback(BlockId(1), "new".into());
            w.save_scrollback(BlockId(2), "two".into());
        } // dropped: pending work is written (the drop waits at most DROP_TIMEOUT, the thread finishes anyway)
        let store = StateStore::open(dir.path()).unwrap();
        wait_for("both files written on drop", || {
            store.load_scrollback(BlockId(1)).as_deref() == Some("new")
                && store.load_scrollback(BlockId(2)).as_deref() == Some("two")
        });
    }

    #[test]
    fn prune_drops_pending_and_old_files() {
        let dir = TestDir::new("state");
        let store = StateStore::open(dir.path()).unwrap();
        // The interval never elapses: only flushes write, so what is pending stays pending until the prune.
        let w = StateWriter::with_interval(store, Duration::from_secs(3600));
        w.save_scrollback(BlockId(1), "a".into());
        w.save_scrollback(BlockId(2), "b".into());
        assert!(w.flush_blocking(WAIT));
        w.save_scrollback(BlockId(3), "c".into()); // pending, never written
        w.prune(vec![BlockId(2)]);
        assert!(w.flush_blocking(WAIT));
        assert_eq!(w.store().load_scrollback(BlockId(1)), None);
        assert_eq!(w.store().load_scrollback(BlockId(2)).as_deref(), Some("b"));
        assert_eq!(w.store().load_scrollback(BlockId(3)), None);
    }

    #[test]
    fn error_list_is_capped_and_keeps_newest() {
        let errors = Mutex::new(Vec::new());
        for i in 0..MAX_ERRORS + 20 {
            push_error(
                &errors,
                StateError::io(
                    IoAction::Write,
                    Path::new(&format!("f{i}")),
                    std::io::Error::other("x"),
                ),
            );
        }
        let v = errors.lock().unwrap();
        assert_eq!(v.len(), MAX_ERRORS);
        assert!(matches!(&v[0], StateError::Io { path, .. } if path == Path::new("f20")));
    }

    #[test]
    fn failed_thread_start_is_reported() {
        let dir = TestDir::new("state");
        let store = Arc::new(StateStore::open(dir.path()).unwrap());
        let errors = Arc::new(Mutex::new(Vec::new()));
        let (tx, rx) = mpsc::channel();
        let worker = Worker {
            store: Arc::clone(&store),
            errors: Arc::clone(&errors),
            min_interval: Duration::from_millis(10),
            pending_session: None,
            pending_scrollback: HashMap::new(),
            last_round: None,
        };
        let w = StateWriter::start(store, errors, tx, worker, rx, |_, _| {
            Err(std::io::Error::other("no threads"))
        });
        assert!(!w.is_running());
        assert!(!w.flush_blocking(Duration::from_millis(50)));
        let errs = w.take_errors();
        assert_eq!(errs.len(), 1);
        assert!(matches!(errs[0], StateError::Io { .. }));
    }

    #[test]
    fn errors_are_collected_not_panicking() {
        let dir = TestDir::new("state");
        let first = StateStore::open(dir.path()).unwrap();
        let second = StateStore::open(dir.path()).unwrap(); // read-only, folder in use
        assert!(first.is_writable() && !second.is_writable());
        let w = StateWriter::with_interval(second, Duration::from_millis(10));
        w.save_session(&Session::new());
        // The flush is the event; WAIT only bounds a stuck writer (a fixed 5 s could be exceeded by slow disks).
        assert!(w.flush_blocking(WAIT));
        let errs = w.take_errors();
        assert_eq!(errs.len(), 1);
        assert!(matches!(errs[0], StateError::InUse));
        assert!(w.take_errors().is_empty());
    }
}
