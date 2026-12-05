//! A single worker thread for one-off requests (process list, terminate) so the UI never blocks (same pattern as
//! `tangram-fs`). One thread is enough: the requests are short and come one at a time.

use crate::SystemSource;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

type Job = Box<dyn FnOnce(&dyn SystemSource) + Send>;
type Waker = Arc<dyn Fn() + Send + Sync>;

/// Result of a queued job.
pub struct Pending<T> {
    rx: Receiver<T>,
}

impl<T> Pending<T> {
    /// Non-blocking: `Some` once the job is done (only once).
    pub fn try_take(&self) -> Option<T> {
        self.rx.try_recv().ok()
    }

    /// Blocking wait (tests); `None` if the worker was dropped before running the job.
    pub fn wait(self) -> Option<T> {
        self.rx.recv().ok()
    }
}

pub struct SysWorker {
    tx: Option<Sender<Job>>,
    waker: Arc<Mutex<Option<Waker>>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl SysWorker {
    pub fn new(source: Arc<dyn SystemSource>) -> Self {
        let (tx, rx) = mpsc::channel::<Job>();
        let waker: Arc<Mutex<Option<Waker>>> = Arc::new(Mutex::new(None));
        let w = waker.clone();
        let thread = std::thread::Builder::new()
            .name("tangram-sys-worker".into())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    job(source.as_ref());
                    let waker = w.lock().ok().and_then(|g| g.clone());
                    if let Some(f) = waker {
                        f();
                    }
                }
            })
            .ok();
        Self {
            tx: Some(tx),
            waker,
            thread,
        }
    }

    /// Called after every finished job (e.g. request a repaint).
    pub fn set_waker(&self, waker: Option<Waker>) {
        if let Ok(mut g) = self.waker.lock() {
            *g = waker;
        }
    }

    /// Queues `f`; if the worker thread could not be started, the `Pending` yields nothing.
    pub fn run<T: Send + 'static>(
        &self,
        f: impl FnOnce(&dyn SystemSource) -> T + Send + 'static,
    ) -> Pending<T> {
        let (rtx, rrx) = mpsc::channel();
        if let Some(tx) = &self.tx {
            let _ = tx.send(Box::new(move |s| {
                let _ = rtx.send(f(s));
            }));
        }
        Pending { rx: rrx }
    }
}

impl Drop for SysWorker {
    fn drop(&mut self) {
        // Closing the channel ends the thread after the current job; do not wait for it.
        self.tx.take();
        self.thread.take();
    }
}
