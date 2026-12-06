//! Disk usage per mounted file system and I/O per physical disk.
//!
//! Usage queries (`statvfs`, `GetDiskFreeSpaceExW`) can hang forever on a dead network mount. They therefore run
//! on probe threads with a time limit ([`Prober`]): a query that does not answer in time is reported as
//! `DiskState::Unreachable`, and no new thread is started for that mount until the hanging one returns. Mount
//! lists and I/O counters come from sources that never touch a mount (`/proc`, `/sys`, drive letters, device
//! IOCTLs) and are read directly.

#[cfg(any(target_os = "linux", test))]
pub(crate) mod parse;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

use crate::{DiskIo, DiskUsage, Result};
use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Default time limit for one usage query (all mounts are probed in parallel against one deadline).
pub const DEFAULT_DISK_TIMEOUT: Duration = Duration::from_secs(2);

/// Hanging probes left over from earlier calls above which a call starts no new probes at all (everything is
/// reported unreachable). Together with "no second thread per mount" this bounds the threads even if the names of
/// dead mounts keep changing.
const MAX_HUNG: usize = 64;

/// How often the list of physical disks for the I/O counters is read again (hot-plugged disks).
const DEVICE_RESCAN: Duration = Duration::from_secs(10);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// One probe for [`Prober::run`]: a key (mount point, drive) and the blocking query.
pub(crate) type Job<R> = Box<dyn FnOnce() -> R + Send + 'static>;

/// Runs blocking queries on their own threads with a time limit; at most one thread per key at any time.
pub(crate) struct Prober {
    /// Calls run one after the other, so at the start of a call every busy key is a probe that hung in an earlier
    /// call (a concurrent caller waits instead of seeing the other call's probes as hanging).
    gate: Mutex<()>,
    /// Keys whose probe thread has not returned yet.
    busy: Mutex<Vec<String>>,
    max_hung: usize,
}

struct Collect<R> {
    results: Vec<Option<R>>,
    pending: usize,
}

impl Prober {
    pub(crate) const fn new(max_hung: usize) -> Self {
        Self {
            gate: Mutex::new(()),
            busy: Mutex::new(Vec::new()),
            max_hung,
        }
    }

    /// The process-wide prober: hanging probes of all `LocalSystem` instances count together.
    pub(crate) fn global() -> &'static Prober {
        static GLOBAL: Prober = Prober::new(MAX_HUNG);
        &GLOBAL
    }

    /// Number of probe threads that have not returned yet.
    #[cfg(test)]
    pub(crate) fn busy_count(&self) -> usize {
        lock(&self.busy).len()
    }

    /// Runs all jobs in parallel and waits until they are done or `timeout` has passed. The result has one entry
    /// per job, in order: `None` if the job did not answer in time, if the probe of the same key from an earlier call
    /// still hangs (no second thread is started), if `max_hung` probes hang, or if it panicked. Concurrent calls
    /// run one after the other.
    pub(crate) fn run<R: Send + 'static>(
        &'static self,
        jobs: Vec<(String, Job<R>)>,
        timeout: Duration,
    ) -> Vec<Option<R>> {
        let _gate = lock(&self.gate);
        let deadline = Instant::now() + timeout;
        let hung = lock(&self.busy).len();
        let shared = Arc::new((
            Mutex::new(Collect {
                results: (0..jobs.len()).map(|_| None).collect(),
                pending: 0,
            }),
            Condvar::new(),
        ));
        for (i, (key, job)) in jobs.into_iter().enumerate() {
            {
                let mut busy = lock(&self.busy);
                if busy.contains(&key) || hung >= self.max_hung {
                    continue;
                }
                busy.push(key.clone());
            }
            lock(&shared.0).pending += 1;
            let sh = shared.clone();
            let k = key.clone();
            let spawned = std::thread::Builder::new()
                .name("tangram-sys-disk-probe".into())
                .spawn(move || {
                    let r = catch_unwind(AssertUnwindSafe(job)).ok();
                    lock(&self.busy).retain(|b| *b != k);
                    let (m, cv) = &*sh;
                    let mut c = lock(m);
                    // The caller may have given up and taken the results already.
                    if let Some(slot) = c.results.get_mut(i) {
                        *slot = r;
                    }
                    c.pending = c.pending.saturating_sub(1);
                    cv.notify_all();
                });
            if spawned.is_err() {
                lock(&self.busy).retain(|b| *b != key);
                let mut c = lock(&shared.0);
                c.pending = c.pending.saturating_sub(1);
            }
        }
        let (m, cv) = &*shared;
        let mut c = lock(m);
        while c.pending > 0 {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            c = cv
                .wait_timeout(c, deadline - now)
                .map(|(g, _)| g)
                .unwrap_or_else(|p| p.into_inner().0);
        }
        std::mem::take(&mut c.results)
    }
}

/// Raw I/O counters of one physical disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct IoCounter {
    pub name: String,
    pub model: String,
    pub read: u64,
    pub written: u64,
}

/// Bytes read and written per disk name.
type IoTotals = HashMap<String, (u64, u64)>;

/// Previous counters for the byte rates and the cached device list of the platform code.
#[derive(Default)]
pub(crate) struct IoState {
    last: Option<(Instant, IoTotals)>,
    #[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
    devices: Option<(Instant, DeviceList)>,
}

/// Physical disks found by the last scan (platform specific contents).
#[cfg(target_os = "linux")]
type DeviceList = Vec<linux::Device>;
#[cfg(windows)]
type DeviceList = Vec<windows::Device>;
#[cfg(not(any(windows, target_os = "linux")))]
type DeviceList = ();

impl IoState {
    /// The cached device list, rescanned with `scan` when it is older than [`DEVICE_RESCAN`].
    #[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
    fn devices(&mut self, now: Instant, scan: impl FnOnce() -> DeviceList) -> &DeviceList {
        if self
            .devices
            .as_ref()
            .is_some_and(|(t, _)| now.duration_since(*t) >= DEVICE_RESCAN)
        {
            self.devices = None;
        }
        &self.devices.get_or_insert_with(|| (now, scan())).1
    }

    /// Byte rates since the previous call; returns the disks sorted by name and the sums.
    pub(crate) fn rates(
        &mut self,
        now: Instant,
        current: Vec<IoCounter>,
    ) -> (Vec<DiskIo>, f64, f64) {
        let elapsed = self
            .last
            .as_ref()
            .map(|(t, _)| now.duration_since(*t).as_secs_f64())
            .unwrap_or(0.0);
        let mut out = Vec::with_capacity(current.len());
        let (mut r_sum, mut w_sum) = (0.0f64, 0.0f64);
        let mut next = HashMap::with_capacity(current.len());
        for c in current {
            let (mut r, mut w) = (0.0, 0.0);
            if elapsed > 0.0
                && let Some((_, prev)) = &self.last
                && let Some(&(pr, pw)) = prev.get(&c.name)
            {
                r = c.read.saturating_sub(pr) as f64 / elapsed;
                w = c.written.saturating_sub(pw) as f64 / elapsed;
            }
            r_sum += r;
            w_sum += w;
            next.insert(c.name.clone(), (c.read, c.written));
            out.push(DiskIo {
                name: c.name,
                model: c.model,
                read_per_sec: r,
                write_per_sec: w,
                read_total: c.read,
                write_total: c.written,
            });
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        self.last = Some((now, next));
        (out, r_sum, w_sum)
    }
}

/// I/O counters of the physical disks of this machine (empty where unknown).
pub(crate) fn io_counters(state: &mut IoState, now: Instant) -> Vec<IoCounter> {
    #[cfg(target_os = "linux")]
    {
        linux::io_counters(state, now)
    }
    #[cfg(windows)]
    {
        windows::io_counters(state, now)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (state, now);
        Vec::new()
    }
}

/// Usage of the mounted file systems, sorted by mount point.
pub(crate) fn usage(prober: &'static Prober, timeout: Duration) -> Result<Vec<DiskUsage>> {
    #[cfg(target_os = "linux")]
    {
        linux::usage(prober, timeout)
    }
    #[cfg(windows)]
    {
        windows::usage(prober, timeout)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (prober, timeout);
        Err(crate::SysError::new(
            crate::ErrorKind::Unsupported,
            "disk usage is not implemented on this system",
        ))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    fn leak(p: Prober) -> &'static Prober {
        Box::leak(Box::new(p))
    }

    #[test]
    fn hanging_probe_does_not_block_and_is_not_repeated() {
        let prober = leak(Prober::new(8));
        let started = Arc::new(AtomicUsize::new(0));
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let release_rx = Arc::new(Mutex::new(release_rx));

        let jobs = |started: &Arc<AtomicUsize>, rx: &Arc<Mutex<mpsc::Receiver<()>>>| {
            let s = started.clone();
            let rx = rx.clone();
            let hang: Job<u32> = Box::new(move || {
                s.fetch_add(1, Ordering::SeqCst);
                // A dead NFS mount: blocks until the test releases it.
                let _ = lock(&rx).recv();
                1
            });
            let ok: Job<u32> = Box::new(|| 2);
            vec![("/mnt/dead".to_owned(), hang), ("/".to_owned(), ok)]
        };

        // The limits are generous: on a loaded machine starting the thread of the healthy probe can take
        // a while, and a probe that misses its limit stays "busy" and would spoil the following queries.
        let t = Instant::now();
        let r = prober.run(jobs(&started, &release_rx), Duration::from_secs(1));
        assert!(
            t.elapsed() < Duration::from_secs(10),
            "bounded by the time limit"
        );
        assert_eq!(r, vec![None, Some(2)], "other mounts still answer");
        assert_eq!(prober.busy_count(), 1);

        // Further queries: no second thread for the hanging mount, and they return without waiting for it.
        for _ in 0..3 {
            let t = Instant::now();
            let r = prober.run(jobs(&started, &release_rx), Duration::from_secs(10));
            assert_eq!(r, vec![None, Some(2)]);
            // The hanging probe would keep the call until the limit of 10 s; it returns as soon as the
            // healthy probe answered.
            assert!(t.elapsed() < Duration::from_secs(5), "nothing to wait for");
        }
        assert_eq!(started.load(Ordering::SeqCst), 1, "one probe thread only");

        // The mount comes back: the hanging probe returns, the next query probes again.
        release_tx.send(()).unwrap();
        let t = Instant::now();
        while prober.busy_count() > 0 {
            assert!(t.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(5));
        }
        release_tx.send(()).unwrap();
        let r = prober.run(jobs(&started, &release_rx), Duration::from_secs(5));
        assert_eq!(r, vec![Some(1), Some(2)]);
        assert_eq!(started.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn many_mounts_and_concurrent_calls_all_answer() {
        let prober = leak(Prober::new(2));
        let jobs = || -> Vec<(String, Job<usize>)> {
            (0..100)
                .map(|i| {
                    let job: Job<usize> = Box::new(move || {
                        std::thread::sleep(Duration::from_millis(20));
                        i
                    });
                    (format!("/mnt/{i}"), job)
                })
                .collect()
        };
        let all = |r: Vec<Option<usize>>| r.iter().enumerate().all(|(i, x)| *x == Some(i));
        assert!(
            all(prober.run(jobs(), Duration::from_secs(20))),
            "more mounts than the limit"
        );
        let threads: Vec<_> = (0..2)
            .map(|_| std::thread::spawn(move || prober.run(jobs(), Duration::from_secs(20))))
            .collect();
        for t in threads {
            assert!(
                all(t.join().unwrap()),
                "a concurrent call sees no hanging mounts"
            );
        }
    }

    #[test]
    fn busy_limit_caps_threads_and_panics_are_no_answer() {
        let prober = leak(Prober::new(1));
        let (tx, rx) = mpsc::channel::<()>();
        let rx = Mutex::new(rx);
        let hang: Job<u8> = Box::new(move || {
            let _ = lock(&rx).recv();
            0
        });
        let r = prober.run(vec![("a".into(), hang)], Duration::from_millis(50));
        assert_eq!(r, vec![None]);
        let ok: Job<u8> = Box::new(|| 7);
        let r = prober.run(vec![("b".into(), ok)], Duration::from_millis(50));
        assert_eq!(r, vec![None], "limit reached: not probed");
        drop(tx);
        let t = Instant::now();
        while prober.busy_count() > 0 {
            assert!(t.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(5));
        }
        let boom: Job<u8> = Box::new(|| panic!("probe panicked"));
        let ok: Job<u8> = Box::new(|| 7);
        let r = prober.run(vec![("c".into(), boom)], Duration::from_secs(5));
        assert_eq!(r, vec![None]);
        let r = prober.run(vec![("b".into(), ok)], Duration::from_secs(5));
        assert_eq!(r, vec![Some(7)]);
    }

    #[test]
    fn io_rates_are_deltas_per_second() {
        let mut st = IoState::default();
        let t0 = Instant::now();
        let c = |r, w| IoCounter {
            name: "sda".into(),
            model: "M".into(),
            read: r,
            written: w,
        };
        let (v, r, w) = st.rates(t0, vec![c(1000, 2000)]);
        assert_eq!(
            (v[0].read_per_sec, r, w),
            (0.0, 0.0, 0.0),
            "first sample is 0"
        );
        let other = IoCounter {
            name: "nvme0n1".into(),
            model: String::new(),
            read: 5,
            written: 5,
        };
        let (v, r, w) = st.rates(t0 + Duration::from_secs(2), vec![c(3000, 2000), other]);
        assert_eq!(v[0].name, "nvme0n1", "sorted by name");
        assert_eq!(v[0].read_per_sec, 0.0, "new disk starts at 0");
        assert_eq!((v[1].read_per_sec, v[1].write_per_sec), (1000.0, 0.0));
        assert_eq!((r, w), (1000.0, 0.0));
        assert_eq!((v[1].read_total, v[1].model.as_str()), (3000, "M"));
        // A counter that goes backwards (device replaced) gives 0, not a huge number.
        let (v, _, _) = st.rates(t0 + Duration::from_secs(3), vec![c(10, 10)]);
        assert_eq!(v[0].read_per_sec, 0.0);
    }
}
