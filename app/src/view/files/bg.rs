//! Computing work of the file views (parsing, sorting, preparing text) on a thread of its own,
//! so the UI thread never waits. File access itself goes through `tangram_fs::FsWorker`.

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};

/// The result of a background job, picked up while painting.
pub(crate) struct Job<T> {
    rx: Receiver<T>,
}

impl<T: Send + 'static> Job<T> {
    /// Starts `f` on a new thread; `wake` is called when it is done (repaint).
    pub fn spawn(
        name: &str,
        wake: Arc<dyn Fn() + Send + Sync>,
        f: impl FnOnce() -> T + Send + 'static,
    ) -> Option<Self> {
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name(format!("tangram-view-{name}"))
            .spawn(move || {
                let _ = tx.send(f());
                wake();
            })
            .ok()?;
        Some(Self { rx })
    }
}

impl<T> Job<T> {
    /// `Some` once done; `Err(())` if the thread ended without a result (it panicked).
    pub fn poll(&self) -> Option<Result<T, ()>> {
        match self.rx.try_recv() {
            Ok(v) => Some(Ok(v)),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn result_arrives_and_wakes() {
        let woke = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let w = woke.clone();
        let job = Job::spawn(
            "test",
            Arc::new(move || w.store(true, std::sync::atomic::Ordering::SeqCst)),
            || 41 + 1,
        )
        .unwrap();
        let v = loop {
            if let Some(r) = job.poll() {
                break r;
            }
            std::thread::yield_now();
        };
        assert_eq!(v, Ok(42));
        // The waker runs right after the send; give it a moment.
        for _ in 0..1000 {
            if woke.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        panic!("waker not called");
    }

    #[test]
    fn panicking_job_reports_failure() {
        let job = Job::spawn("test", Arc::new(|| {}), || -> u8 { panic!("boom") }).unwrap();
        let v = loop {
            if let Some(r) = job.poll() {
                break r;
            }
            std::thread::yield_now();
        };
        assert_eq!(v, Err(()));
    }
}
