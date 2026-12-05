//! Worker threads so that the UI thread never blocks on file operations.
//!
//! `FsWorker::run` queues a closure that gets the file system; the result is picked up later with
//! `Pending::try_take` (non-blocking, call it each frame) or `Pending::wait`. An optional waker is called after
//! every finished job, e.g. to request a repaint.

use crate::FileSystem;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

type Job = Box<dyn FnOnce(&dyn FileSystem) + Send>;
type Waker = Arc<dyn Fn() + Send + Sync>;

/// Result of a queued job.
pub struct Pending<T> {
    rx: Receiver<T>,
}

impl<T> Pending<T> {
    /// Non-blocking: `Some` once the job is done (only once; later calls return `None`).
    pub fn try_take(&self) -> Option<T> {
        self.rx.try_recv().ok()
    }

    /// Blocking wait (tests, shutdown); `None` if the worker was dropped before running the job.
    pub fn wait(self) -> Option<T> {
        self.rx.recv().ok()
    }
}

/// A small pool of threads executing file-system jobs.
pub struct FsWorker {
    fs: Arc<dyn FileSystem>,
    tx: Option<Sender<Job>>,
    waker: Arc<Mutex<Option<Waker>>>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

impl FsWorker {
    /// `threads` is clamped to 1..=16. Slow jobs (network drives) do not block others when `threads > 1`.
    pub fn new(fs: Arc<dyn FileSystem>, threads: usize) -> Self {
        let (tx, rx) = mpsc::channel::<Job>();
        let rx = Arc::new(Mutex::new(rx));
        let waker: Arc<Mutex<Option<Waker>>> = Arc::new(Mutex::new(None));
        let mut handles = Vec::new();
        for i in 0..threads.clamp(1, 16) {
            let rx = rx.clone();
            let fs = fs.clone();
            let waker = waker.clone();
            let spawned = std::thread::Builder::new()
                .name(format!("tangram-fs-worker-{i}"))
                .spawn(move || {
                    loop {
                        let job = {
                            let Ok(guard) = rx.lock() else { return };
                            match guard.recv() {
                                Ok(j) => j,
                                Err(_) => return,
                            }
                        };
                        // A panicking job must not kill the worker.
                        let _ =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job(&*fs)));
                        let w = waker.lock().ok().and_then(|g| g.clone());
                        if let Some(w) = w {
                            w();
                        }
                    }
                });
            if let Ok(h) = spawned {
                handles.push(h);
            }
        }
        Self {
            fs,
            tx: Some(tx),
            waker,
            threads: handles,
        }
    }

    /// Function called after every finished job (from the worker thread).
    pub fn set_waker(&self, waker: impl Fn() + Send + Sync + 'static) {
        if let Ok(mut g) = self.waker.lock() {
            *g = Some(Arc::new(waker));
        }
    }

    /// The underlying file system (for non-blocking, short calls such as `normalize`).
    pub fn fs(&self) -> &Arc<dyn FileSystem> {
        &self.fs
    }

    /// Queue `job`; returns immediately.
    pub fn run<T: Send + 'static>(
        &self,
        job: impl FnOnce(&dyn FileSystem) -> T + Send + 'static,
    ) -> Pending<T> {
        let (rtx, rrx) = mpsc::channel();
        if let Some(tx) = &self.tx {
            let _ = tx.send(Box::new(move |fs: &dyn FileSystem| {
                let _ = rtx.send(job(fs));
            }));
        }
        Pending { rx: rrx }
    }
}

impl Drop for FsWorker {
    fn drop(&mut self) {
        // Closes the queue; threads finish their current job and exit. Not joined: a thread stuck on a dead
        // network drive must not block the shutdown of the UI.
        self.tx = None;
        self.threads.clear();
    }
}
