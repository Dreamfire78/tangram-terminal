//! Sampler: measures in a fixed interval on its own thread and keeps a history. The thread only runs while at
//! least one `Subscription` exists, so a closed block costs nothing. Disk usage is queried less often on a second
//! thread (it can take up to the source's time limit), so a slow query never delays the other values.

use crate::{DiskUsage, ErrorKind, Result, SysError, SystemSample, SystemSource, lock};
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use tangram_base::Waker;

/// Disk usage as the sampler knows it (see [`Subscription::disks`]).
#[derive(Debug, Clone, PartialEq, Default)]
pub enum DiskData {
    /// No answer yet (just subscribed, or the first query still runs).
    #[default]
    Pending,
    /// The source has no disk data (e.g. an older helper): hide the disk panel.
    Unsupported,
    /// The latest query answered.
    Ready(Arc<Vec<DiskUsage>>),
    /// The latest query failed (e.g. connection lost); `last` is the latest good list, if any.
    Failed {
        /// Why the latest query failed.
        error: SysError,
        /// The latest good list from before the failure; `None` if there was none.
        last: Option<Arc<Vec<DiskUsage>>>,
    },
}

impl DiskData {
    /// The list to show: the latest answer, or after a failure the latest good one.
    pub fn list(&self) -> Option<&Arc<Vec<DiskUsage>>> {
        match self {
            DiskData::Ready(l) => Some(l),
            DiskData::Failed { last, .. } => last.as_ref(),
            DiskData::Pending | DiskData::Unsupported => None,
        }
    }
}

/// Smallest accepted interval.
pub const MIN_INTERVAL: Duration = Duration::from_millis(50);

/// Timing and size settings of a [`Sampler`]; `Sampler::new` raises too small values to the minimum.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SamplerConfig {
    /// Time between two measurements (default 1 s).
    pub interval: Duration,
    /// Number of samples kept (default 60 = one minute at 1 s).
    pub history: usize,
    /// Time between two disk usage queries (default 15 s; the I/O rates come with every sample).
    pub disk_interval: Duration,
}

impl Default for SamplerConfig {
    fn default() -> Self {
        Self {
            interval: Duration::from_secs(1),
            history: 60,
            disk_interval: Duration::from_secs(15),
        }
    }
}

struct State {
    cfg: SamplerConfig,
    subscribers: usize,
    running: bool,
    history: VecDeque<SystemSample>,
    /// The disk thread is alive (it may still hang in a query after the last subscriber left; then no second one
    /// is started).
    disk_running: bool,
    /// Latest disk usage.
    disks: DiskData,
}

struct Inner {
    source: Arc<dyn SystemSource>,
    state: Mutex<State>,
    cv: Condvar,
    waker: Mutex<Option<Waker>>,
}

/// Shared handle; cloning is cheap.
#[derive(Clone)]
pub struct Sampler {
    inner: Arc<Inner>,
}

impl Sampler {
    /// Creates a sampler on `source`. No thread runs until the first subscriber arrives.
    pub fn new(source: Arc<dyn SystemSource>, cfg: SamplerConfig) -> Self {
        let cfg = SamplerConfig {
            interval: cfg.interval.max(MIN_INTERVAL),
            history: cfg.history.max(1),
            disk_interval: cfg.disk_interval.max(MIN_INTERVAL),
        };
        Self {
            inner: Arc::new(Inner {
                source,
                state: Mutex::new(State {
                    cfg,
                    subscribers: 0,
                    running: false,
                    history: VecDeque::new(),
                    disk_running: false,
                    disks: DiskData::Pending,
                }),
                cv: Condvar::new(),
                waker: Mutex::new(None),
            }),
        }
    }

    /// Called (on the sampler thread) after each new sample, e.g. to request a repaint.
    pub fn set_waker(&self, waker: Option<Waker>) {
        *lock(&self.inner.waker) = waker;
    }

    /// Changes the interval; takes effect immediately.
    pub fn set_interval(&self, interval: Duration) {
        lock(&self.inner.state).cfg.interval = interval.max(MIN_INTERVAL);
        self.inner.cv.notify_all();
    }

    /// Changes the time between two disk usage queries; takes effect immediately.
    pub fn set_disk_interval(&self, interval: Duration) {
        lock(&self.inner.state).cfg.disk_interval = interval.max(MIN_INTERVAL);
        self.inner.cv.notify_all();
    }

    /// Changes the number of samples kept; shrinks the current history if needed.
    pub fn set_history(&self, history: usize) {
        let mut st = lock(&self.inner.state);
        st.cfg.history = history.max(1);
        let keep = st.cfg.history;
        while st.history.len() > keep {
            st.history.pop_front();
        }
    }

    /// The settings in effect (after `new` raised too small values).
    pub fn config(&self) -> SamplerConfig {
        lock(&self.inner.state).cfg
    }

    /// True while a sampler thread is alive (i.e. while subscribers exist).
    pub fn is_running(&self) -> bool {
        let st = lock(&self.inner.state);
        st.running || st.disk_running
    }

    /// Number of current subscribers.
    pub fn subscriber_count(&self) -> usize {
        lock(&self.inner.state).subscribers
    }

    /// Starts sampling (if not yet running). Dropping the last `Subscription` stops the thread and clears the
    /// history.
    pub fn subscribe(&self) -> Result<Subscription> {
        let mut st = lock(&self.inner.state);
        if !st.running {
            let inner = self.inner.clone();
            std::thread::Builder::new()
                .name("tangram-sys-sampler".into())
                .spawn(move || run(inner))
                .map_err(|e| {
                    SysError::new(ErrorKind::Other, format!("cannot start sampler: {e}"))
                })?;
            st.running = true;
        }
        if !st.disk_running {
            let inner = self.inner.clone();
            // Without this thread there is just no disk usage; the samples still work.
            if std::thread::Builder::new()
                .name("tangram-sys-disks".into())
                .spawn(move || run_disks(inner))
                .is_ok()
            {
                st.disk_running = true;
            }
        }
        st.subscribers += 1;
        Ok(Subscription {
            inner: self.inner.clone(),
        })
    }
}

/// Keeps the sampler alive; reads the history.
pub struct Subscription {
    inner: Arc<Inner>,
}

impl Subscription {
    /// The history, oldest first.
    pub fn history(&self) -> Vec<SystemSample> {
        lock(&self.inner.state).history.iter().cloned().collect()
    }

    /// The newest sample in the history; `None` before the first measurement.
    pub fn latest(&self) -> Option<SystemSample> {
        lock(&self.inner.state).history.back().cloned()
    }

    /// Latest disk usage (the list is shared, no copy): pending, unsupported (hide the panel), ready, or failed with
    /// the latest good list.
    pub fn disks(&self) -> DiskData {
        lock(&self.inner.state).disks.clone()
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let mut st = lock(&self.inner.state);
        st.subscribers = st.subscribers.saturating_sub(1);
        drop(st);
        self.inner.cv.notify_all();
    }
}

fn run(inner: Arc<Inner>) {
    // Prime the source: the first CPU/network values are 0 (deltas). Wait a short moment before the first real
    // sample so the history does not start with a bogus zero.
    let _ = inner.source.sample();
    let mut first = true;
    loop {
        let wait = {
            let st = lock(&inner.state);
            if first {
                st.cfg.interval.min(Duration::from_millis(300))
            } else {
                st.cfg.interval
            }
        };
        first = false;
        let deadline = std::time::Instant::now() + wait;
        {
            let mut st = lock(&inner.state);
            loop {
                if st.subscribers == 0 {
                    st.running = false;
                    st.history.clear();
                    return;
                }
                let now = std::time::Instant::now();
                if now >= deadline {
                    break;
                }
                st = inner
                    .cv
                    .wait_timeout(st, deadline - now)
                    .map(|(g, _)| g)
                    .unwrap_or_else(|p| p.into_inner().0);
            }
        }
        // Measure outside the lock; a failed measurement just skips this point.
        if let Ok(sample) = inner.source.sample() {
            let mut st = lock(&inner.state);
            if st.subscribers == 0 {
                st.running = false;
                st.history.clear();
                return;
            }
            st.history.push_back(sample);
            let keep = st.cfg.history;
            while st.history.len() > keep {
                st.history.pop_front();
            }
            drop(st);
            let waker = lock(&inner.waker).clone();
            if let Some(w) = waker {
                w();
            }
        }
    }
}

/// Disk thread: queries the usage at start and then every `disk_interval` while subscribers exist.
fn run_disks(inner: Arc<Inner>) {
    loop {
        // Blocks up to the source's time limit (or a remote round trip); the state lock is not held.
        let result = inner.source.disks();
        let since = {
            let mut st = lock(&inner.state);
            if st.subscribers == 0 {
                st.disk_running = false;
                st.disks = DiskData::Pending;
                return;
            }
            st.disks = match result {
                Ok(list) => DiskData::Ready(Arc::new(list)),
                Err(e) if e.kind == ErrorKind::Unsupported => DiskData::Unsupported,
                Err(error) => DiskData::Failed {
                    error,
                    last: st.disks.list().cloned(),
                },
            };
            std::time::Instant::now()
        };
        let waker = lock(&inner.waker).clone();
        if let Some(w) = waker {
            w();
        }
        let mut st = lock(&inner.state);
        loop {
            if st.subscribers == 0 {
                st.disk_running = false;
                st.disks = DiskData::Pending;
                return;
            }
            let now = std::time::Instant::now();
            // The interval is read on every wake-up, so a change takes effect at once.
            let until = since + st.cfg.disk_interval;
            if now >= until {
                break;
            }
            st = inner
                .cv
                .wait_timeout(st, until - now)
                .map(|(g, _)| g)
                .unwrap_or_else(|p| p.into_inner().0);
        }
    }
}
