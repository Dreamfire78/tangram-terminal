//! Background worker threads, so that the UI thread never blocks.
//!
//! - [`JobWorker`]: a small pool of threads that run queued jobs against a shared context (a file system, a source of
//!   system data). [`JobWorker::run`] returns at once with a [`Pending`]; the result is picked up later with
//!   [`Pending::try_take`] (non-blocking, call it each frame) or [`Pending::wait`]. An optional [`Waker`] is called
//!   after every finished job, e.g. to request a repaint.
//! - [`guarded`]: runs one piece of work so that a panic in it does not end the thread.
//! - [`join_with_timeout`]: waits for a thread, but not forever.
//!
//! A panicking job never kills a worker thread: its [`Pending`] yields nothing and later jobs still run.

use crate::sync::{Waker, lock};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Result of a queued job.
pub struct Pending<T> {
    rx: Receiver<T>,
}

impl<T> Pending<T> {
    /// Non-blocking: `Some` once the job is done (only once; later calls return `None`).
    pub fn try_take(&self) -> Option<T> {
        self.rx.try_recv().ok()
    }

    /// Blocking wait (tests, shutdown); `None` if the job panicked or the worker was dropped (or never started)
    /// before running it.
    pub fn wait(self) -> Option<T> {
        self.rx.recv().ok()
    }
}

type Job<S> = Box<dyn FnOnce(&S) + Send>;

/// A small pool of threads running jobs against a shared context `S`.
///
/// Dropping the worker closes the queue: the threads finish their current job and exit. They are not joined (a
/// thread stuck on a dead network drive must not block the UI).
pub struct JobWorker<S: ?Sized + Send + Sync + 'static> {
    ctx: Arc<S>,
    tx: Option<Sender<Job<S>>>,
    waker: Arc<Mutex<Option<Waker>>>,
    threads: Vec<JoinHandle<()>>,
}

impl<S: ?Sized + Send + Sync + 'static> JobWorker<S> {
    /// Starts `threads` threads (at least one) for `ctx`; thread `i` is named `name(i)`. Threads that cannot be
    /// started are left out (see [`threads`](Self::threads)).
    pub fn new(ctx: Arc<S>, threads: usize, name: impl Fn(usize) -> String) -> Self {
        Self::start(ctx, threads, |i, body| {
            std::thread::Builder::new().name(name(i)).spawn(body)
        })
    }

    /// Like [`new`](Self::new), starting each thread with `spawn` (tests inject failures here).
    fn start(
        ctx: Arc<S>,
        threads: usize,
        mut spawn: impl FnMut(usize, Box<dyn FnOnce() + Send>) -> std::io::Result<JoinHandle<()>>,
    ) -> Self {
        let (tx, rx) = mpsc::channel::<Job<S>>();
        let rx = Arc::new(Mutex::new(rx));
        let waker: Arc<Mutex<Option<Waker>>> = Arc::new(Mutex::new(None));
        let mut handles = Vec::new();
        for i in 0..threads.max(1) {
            let body = worker_loop(Arc::clone(&rx), Arc::clone(&ctx), Arc::clone(&waker));
            if let Ok(h) = spawn(i, body) {
                handles.push(h);
            }
        }
        // Without a thread nothing would ever run a job: close the queue so that `Pending::wait` returns `None`.
        let tx = (!handles.is_empty()).then_some(tx);
        Self {
            ctx,
            tx,
            waker,
            threads: handles,
        }
    }

    /// How many threads were started (0 if none could be; jobs then yield nothing).
    pub fn threads(&self) -> usize {
        self.threads.len()
    }

    /// The shared context (for short calls that do not need a thread).
    pub fn context(&self) -> &Arc<S> {
        &self.ctx
    }

    /// Sets (or with `None` removes) the function called after every finished job (from the worker thread).
    pub fn set_waker(&self, waker: Option<Waker>) {
        *lock(&self.waker) = waker;
    }

    /// Queues `job`; returns immediately.
    pub fn run<T: Send + 'static>(&self, job: impl FnOnce(&S) -> T + Send + 'static) -> Pending<T> {
        let (rtx, rrx) = mpsc::channel();
        if let Some(tx) = &self.tx {
            let _ = tx.send(Box::new(move |ctx: &S| {
                let _ = rtx.send(job(ctx));
            }));
        }
        Pending { rx: rrx }
    }
}

/// The body of one worker thread: takes jobs until the queue is closed.
fn worker_loop<S: ?Sized + Send + Sync + 'static>(
    rx: Arc<Mutex<Receiver<Job<S>>>>,
    ctx: Arc<S>,
    waker: Arc<Mutex<Option<Waker>>>,
) -> Box<dyn FnOnce() + Send> {
    Box::new(move || {
        loop {
            let job = {
                // Only `recv` runs under the lock, never a job: a poisoned lock cannot happen, but would end the
                // thread like a closed queue.
                let Ok(guard) = rx.lock() else { return };
                match guard.recv() {
                    Ok(j) => j,
                    Err(_) => return,
                }
            };
            // A panicking job must not kill the worker: its `Pending` yields nothing, later jobs still run.
            let _ = guarded(|| job(&*ctx));
            let w = lock(&waker).clone();
            if let Some(w) = w {
                w();
            }
        }
    })
}

impl<S: ?Sized + Send + Sync + 'static> Drop for JobWorker<S> {
    fn drop(&mut self) {
        // Closes the queue; threads finish their current job and exit. Not joined (see the type's doc).
        self.tx = None;
        self.threads.clear();
    }
}

/// Runs `f`; `None` if it panicked (the panic does not go further, the thread lives on).
///
/// For work whose state stays consistent when it stops half-way (it only reads shared data or replaces whole values).
pub fn guarded<R>(f: impl FnOnce() -> R) -> Option<R> {
    catch_unwind(AssertUnwindSafe(f)).ok()
}

/// Waits until the thread of `h` has ended (then joins it) and returns true; gives up after `timeout`, leaves the
/// thread running and returns false.
pub fn join_with_timeout(h: JoinHandle<()>, timeout: Duration) -> bool {
    let end = Instant::now() + timeout;
    while !h.is_finished() {
        if Instant::now() >= end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = h.join();
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn names(i: usize) -> String {
        format!("tangram-test-worker-{i}")
    }

    #[test]
    fn jobs_run_against_the_context_and_wake() {
        let w = JobWorker::new(Arc::new(40_u32), 2, names);
        assert_eq!(w.threads(), 2);
        assert_eq!(**w.context(), 40);
        let hits = Arc::new(AtomicUsize::new(0));
        let h = Arc::clone(&hits);
        w.set_waker(Some(Arc::new(move || {
            h.fetch_add(1, Ordering::SeqCst);
        })));
        assert_eq!(w.run(|c| c + 2).wait(), Some(42));
        assert_eq!(w.run(|c| c * 2).wait(), Some(80));
        // The waker runs after the result is sent: wait a little for the second call.
        let end = Instant::now() + Duration::from_secs(60);
        while hits.load(Ordering::SeqCst) < 2 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(hits.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn try_take_yields_once() {
        let w = JobWorker::new(Arc::new(()), 1, names);
        let p = w.run(|_| 5_u8);
        let end = Instant::now() + Duration::from_secs(60);
        let mut got = None;
        while got.is_none() && Instant::now() < end {
            got = p.try_take();
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(got, Some(5));
        assert_eq!(p.try_take(), None);
    }

    #[test]
    fn a_panicking_job_does_not_kill_the_only_thread() {
        let w = JobWorker::new(Arc::new(()), 1, names);
        let failed = w.run(|_| -> u32 { panic!("job panics on purpose") });
        assert_eq!(failed.wait(), None);
        assert_eq!(w.run(|_| 7_u32).wait(), Some(7));
    }

    #[test]
    fn at_least_one_thread_is_started_and_named() {
        let w = JobWorker::new(Arc::new(()), 0, names);
        assert_eq!(w.threads(), 1);
        let name = w
            .run(|_| std::thread::current().name().map(str::to_owned))
            .wait();
        assert_eq!(name, Some(Some("tangram-test-worker-0".into())));
    }

    #[test]
    fn threads_that_cannot_start_are_counted_and_jobs_yield_nothing() {
        let none = JobWorker::start(Arc::new(()), 2, |_, _| {
            Err(std::io::Error::other("no threads"))
        });
        assert_eq!(none.threads(), 0);
        assert_eq!(none.run(|_| 1_u8).wait(), None);

        // One of two fails: the other one does the work.
        let one = JobWorker::start(Arc::new(()), 2, |i, body| {
            if i == 0 {
                Err(std::io::Error::other("no threads"))
            } else {
                std::thread::Builder::new().spawn(body)
            }
        });
        assert_eq!(one.threads(), 1);
        assert_eq!(one.run(|_| 1_u8).wait(), Some(1));
    }

    #[test]
    fn dropping_the_worker_does_not_wait_for_a_running_job() {
        let w = JobWorker::new(Arc::new(()), 1, names);
        let (release, wait) = mpsc::channel::<()>();
        let p = w.run(move |_| {
            let _ = wait.recv();
            3_u8
        });
        let t = Instant::now();
        drop(w);
        assert!(t.elapsed() < Duration::from_secs(30));
        drop(release);
        // The running job still finishes.
        assert_eq!(p.wait(), Some(3));
    }

    #[test]
    fn guarded_catches_a_panic() {
        assert_eq!(guarded(|| 1), Some(1));
        assert_eq!(guarded(|| -> u8 { panic!("on purpose") }), None);
    }

    #[test]
    fn join_gives_up_on_a_hanging_thread() {
        let (release, wait) = mpsc::channel::<()>();
        let h = std::thread::spawn(move || {
            let _ = wait.recv();
        });
        let t = Instant::now();
        assert!(!join_with_timeout(h, Duration::from_millis(50)));
        assert!(t.elapsed() < Duration::from_secs(30));
        drop(release); // lets the thread end
        let quick = std::thread::spawn(|| {});
        assert!(join_with_timeout(quick, Duration::from_secs(60)));
    }
}
