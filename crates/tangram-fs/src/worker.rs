//! Worker threads so that the UI thread never blocks on file operations.
//!
//! `FsWorker::run` queues a closure that gets the file system; the result is picked up later with
//! `Pending::try_take` (non-blocking, call it each frame) or `Pending::wait`. An optional waker is called after
//! every finished job, e.g. to request a repaint. The threads are a [`tangram_base::worker::JobWorker`]: a panicking
//! job yields nothing, the thread lives on.

use crate::FileSystem;
use std::sync::Arc;
use tangram_base::worker::JobWorker;

pub use tangram_base::worker::Pending;

/// A small pool of threads executing file-system jobs.
///
/// Dropping it closes the queue; threads finish their current job and exit. They are not joined: a thread stuck on
/// a dead network drive must not block the shutdown of the UI.
pub struct FsWorker {
    inner: JobWorker<dyn FileSystem>,
}

impl FsWorker {
    /// `threads` is clamped to 1..=16. Slow jobs (network drives) do not block others when `threads > 1`.
    pub fn new(fs: Arc<dyn FileSystem>, threads: usize) -> Self {
        Self {
            inner: JobWorker::new(fs, threads.clamp(1, 16), |i| {
                format!("tangram-fs-worker-{i}")
            }),
        }
    }

    /// Function called after every finished job (from the worker thread).
    pub fn set_waker(&self, waker: impl Fn() + Send + Sync + 'static) {
        self.inner.set_waker(Some(Arc::new(waker)));
    }

    /// The underlying file system (for non-blocking, short calls such as `normalize`).
    pub fn fs(&self) -> &Arc<dyn FileSystem> {
        self.inner.context()
    }

    /// How many worker threads were started (0 if none could be; jobs then yield nothing).
    pub fn threads(&self) -> usize {
        self.inner.threads()
    }

    /// Queue `job`; returns immediately.
    pub fn run<T: Send + 'static>(
        &self,
        job: impl FnOnce(&dyn FileSystem) -> T + Send + 'static,
    ) -> Pending<T> {
        // `&dyn FileSystem` in the signature is `&'a (dyn FileSystem + 'a)`; the context is `+ 'static`.
        self.inner
            .run(move |fs: &(dyn FileSystem + 'static)| job(fs))
    }
}
