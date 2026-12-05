//! `StateWriter`: background thread that writes state off the UI thread and coalesces orders.

use crate::error::StateError;
use crate::store::StateStore;
use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tangram_layout::{BlockId, Session};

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
        let handle = std::thread::Builder::new()
            .name("tangram-state-writer".into())
            .spawn(move || worker.run(rx))
            .ok();
        Self {
            tx,
            store,
            errors,
            handle,
        }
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
        match self.errors.lock() {
            Ok(mut v) => std::mem::take(&mut *v),
            Err(poisoned) => std::mem::take(&mut *poisoned.into_inner()),
        }
    }
}

impl Drop for StateWriter {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::Shutdown);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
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
        match self.errors.lock() {
            Ok(mut v) => v.push(e),
            Err(p) => p.into_inner().push(e),
        }
    }

    fn write_round(&mut self) {
        if let Some(s) = self.pending_session.take()
            && let Err(e) = self.store.save_session(&s)
        {
            self.report(e);
        }
        for (id, text) in std::mem::take(&mut self.pending_scrollback) {
            if let Err(e) = self.store.save_scrollback(id, &text) {
                self.report(e);
            }
        }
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
                    if let Err(e) = self.store.prune(&keep) {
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
    use crate::testutil::TempDir;
    use tangram_layout::BlockSpec;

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
        let dir = TempDir::new();
        let store = StateStore::open(dir.path()).unwrap();
        let w = StateWriter::with_interval(store, Duration::from_millis(300));
        for i in 1..=50 {
            w.save_session(&session_with(i));
        }
        assert!(w.flush_blocking(Duration::from_secs(5)));
        // first order may be written at once, the rest is merged
        assert!(
            w.store().session_writes() <= 3,
            "{}",
            w.store().session_writes()
        );
        assert!(w.take_errors().is_empty());
        let loaded = w.store().load_session().unwrap();
        assert_eq!(loaded.session.windows[0].tabs.len(), 50);
    }

    #[test]
    fn newest_scrollback_wins_and_drop_flushes() {
        let dir = TempDir::new();
        {
            let store = StateStore::open(dir.path()).unwrap();
            let w = StateWriter::with_interval(store, Duration::from_millis(50));
            w.save_scrollback(BlockId(1), "old".into());
            w.save_scrollback(BlockId(1), "new".into());
            w.save_scrollback(BlockId(2), "two".into());
        } // dropped: pending work is written
        let store = StateStore::open(dir.path()).unwrap();
        assert_eq!(store.load_scrollback(BlockId(1)).as_deref(), Some("new"));
        assert_eq!(store.load_scrollback(BlockId(2)).as_deref(), Some("two"));
    }

    #[test]
    fn prune_drops_pending_and_old_files() {
        let dir = TempDir::new();
        let store = StateStore::open(dir.path()).unwrap();
        let w = StateWriter::with_interval(store, Duration::from_millis(10));
        w.save_scrollback(BlockId(1), "a".into());
        w.save_scrollback(BlockId(2), "b".into());
        assert!(w.flush_blocking(Duration::from_secs(5)));
        w.prune(vec![BlockId(2)]);
        assert!(w.flush_blocking(Duration::from_secs(5)));
        assert_eq!(w.store().load_scrollback(BlockId(1)), None);
        assert_eq!(w.store().load_scrollback(BlockId(2)).as_deref(), Some("b"));
    }

    #[test]
    fn errors_are_collected_not_panicking() {
        let dir = TempDir::new();
        let first = StateStore::open(dir.path()).unwrap();
        let second = StateStore::open(dir.path()).unwrap(); // read-only, folder in use
        assert!(first.is_writable() && !second.is_writable());
        let w = StateWriter::with_interval(second, Duration::from_millis(10));
        w.save_session(&Session::new());
        assert!(w.flush_blocking(Duration::from_secs(5)));
        let errs = w.take_errors();
        assert_eq!(errs.len(), 1);
        assert!(matches!(errs[0], StateError::InUse));
        assert!(w.take_errors().is_empty());
    }
}
