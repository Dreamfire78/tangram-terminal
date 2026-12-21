//! A single worker thread for one-off requests (process list, terminate) so the UI never blocks (the same
//! [`tangram_base::worker::JobWorker`] as `tangram-fs`). One thread is enough: the requests are short and come one at
//! a time.

use crate::SystemSource;
use std::sync::Arc;
use tangram_base::Waker;
use tangram_base::worker::JobWorker;

pub use tangram_base::worker::Pending;

/// Runs [`SystemSource`] requests on its own thread; results are picked up with [`Pending`].
///
/// A panicking request yields nothing, later requests still run. Dropping the worker ends the thread after the
/// current request; it does not wait for it.
pub struct SysWorker {
    inner: JobWorker<dyn SystemSource>,
}

impl SysWorker {
    /// Starts the worker thread for `source`.
    pub fn new(source: Arc<dyn SystemSource>) -> Self {
        Self {
            inner: JobWorker::new(source, 1, |_| "tangram-sys-worker".into()),
        }
    }

    /// Called after every finished job (e.g. request a repaint).
    pub fn set_waker(&self, waker: Option<Waker>) {
        self.inner.set_waker(waker);
    }

    /// False if the worker thread could not be started (requests then yield nothing).
    pub fn is_running(&self) -> bool {
        self.inner.threads() > 0
    }

    /// Queues `f`; if the worker thread could not be started, the `Pending` yields nothing.
    pub fn run<T: Send + 'static>(
        &self,
        f: impl FnOnce(&dyn SystemSource) -> T + Send + 'static,
    ) -> Pending<T> {
        // `&dyn SystemSource` in the signature is `&'a (dyn SystemSource + 'a)`; the context is `+ 'static`.
        self.inner.run(move |s: &(dyn SystemSource + 'static)| f(s))
    }
}
