//! Tests against the real system. Only processes started by the tests are ever terminated.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};
use tangram_sys::*;

#[cfg(windows)]
fn long_sleep() -> Command {
    let mut c = Command::new("ping");
    c.args(["-n", "300", "127.0.0.1"]);
    c
}

#[cfg(unix)]
fn long_sleep() -> Command {
    let mut c = Command::new("sleep");
    c.arg("300");
    c
}

/// Shell that starts a long-running grandchild and waits for it. Far longer than the tests need: a process list took
/// over a minute on a fully loaded machine, and the processes must still be there then (the tests end them).
#[cfg(windows)]
fn shell_with_grandchild() -> Command {
    let mut c = Command::new("cmd");
    c.args(["/c", "ping -n 300 127.0.0.1 >nul"]);
    c
}

#[cfg(unix)]
fn shell_with_grandchild() -> Command {
    let mut c = Command::new("sh");
    c.args(["-c", "sleep 300; true"]);
    c
}

fn spawn(mut c: Command) -> Child {
    c.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn test process")
}

fn wait_until(what: &str, mut f: impl FnMut() -> bool) {
    // Only a hang may trip this: one process list took half a minute on a fully loaded machine (debug build).
    let end = Instant::now() + Duration::from_secs(120);
    while Instant::now() < end {
        if f() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("timeout waiting for {what}");
}

fn exited(child: &mut Child) -> bool {
    matches!(child.try_wait(), Ok(Some(_)))
}

#[test]
fn boot_time_lies_in_the_past_and_stays_put() {
    let sys = LocalSystem::new();
    let a = sys.sample().expect("sample");
    let b = sys.sample().expect("sample");
    let up = a.uptime_secs().expect("uptime");
    // The test itself has been running for a moment, and no machine has been up for twenty years.
    assert!(up > 0 && up < 20 * 365 * 86_400, "{up}");
    // Windows derives it from "now minus tick count", so it may move by a second.
    assert!(
        a.boot_time.abs_diff(b.boot_time) <= 1,
        "{} {}",
        a.boot_time,
        b.boot_time
    );
}

#[test]
fn uptime_needs_a_plausible_boot_time() {
    let s = |timestamp_ms, boot_time| SystemSample {
        timestamp_ms,
        boot_time,
        ..SystemSample::default()
    };
    assert_eq!(s(10_000, 0).uptime_secs(), None, "unknown");
    assert_eq!(s(10_000, 11).uptime_secs(), None, "after the sample");
    assert_eq!(s(10_999, 10).uptime_secs(), Some(0));
    assert_eq!(s(100_000, 10).uptime_secs(), Some(90));
}

#[test]
fn sample_is_plausible_and_counters_monotonic() {
    let sys = LocalSystem::new();
    let a = sys.sample().expect("sample");
    std::thread::sleep(Duration::from_millis(300));
    let b = sys.sample().expect("sample");
    for s in [&a, &b] {
        assert!((0.0..=100.0).contains(&s.cpu_total));
        assert!(!s.cpu_cores.is_empty());
        assert!(s.cpu_cores.iter().all(|c| (0.0..=100.0).contains(c)));
        assert!(s.mem_total > 0 && s.mem_used <= s.mem_total);
        assert!(s.swap_used <= s.swap_total);
        assert!(s.net_rx_per_sec >= 0.0 && s.net_tx_per_sec >= 0.0);
        assert!(s.timestamp_ms > 0);
    }
    assert_eq!(a.net_rx_per_sec, 0.0, "first sample has no rate");
    for ib in &b.interfaces {
        if let Some(ia) = a.interfaces.iter().find(|i| i.name == ib.name) {
            assert!(ib.rx_total >= ia.rx_total && ib.tx_total >= ia.tx_total);
        }
    }
}

#[test]
fn process_list_contains_self() {
    let sys = LocalSystem::new();
    let list = sys.processes().expect("processes");
    let me = list
        .iter()
        .find(|p| p.pid == std::process::id())
        .expect("own process in list");
    assert!(!me.name.is_empty());
    assert!(me.memory_bytes > 0);
    assert!(me.start_time > 0);
    assert!((0.0..=100.0).contains(&me.cpu_percent));
    #[cfg(windows)]
    assert!(me.threads.is_some_and(|t| t >= 1));
    // Parent PID matches what the test harness spawned us from: compare with an own child instead of assuming.
    let mut child = spawn(long_sleep());
    let list = sys.processes().expect("processes");
    let c = list.iter().find(|p| p.pid == child.id()).expect("child");
    assert_eq!(c.parent_pid, Some(std::process::id()));
    let _ = child.kill();
    let _ = child.wait();
    // Tree: the child hangs below this process.
    let tree = build_tree(&list);
    let mi = list
        .iter()
        .position(|p| p.pid == std::process::id())
        .expect("self");
    let ci = list.iter().position(|p| p.pid == c.pid).expect("child idx");
    assert!(tree.children[mi].contains(&ci));
}

#[test]
fn terminate_single_process() {
    let sys = LocalSystem::new();
    let mut child = spawn(long_sleep());
    sys.terminate(child.id(), Signal::Term).expect("terminate");
    wait_until("child exit", || exited(&mut child));
}

#[test]
fn terminate_tree_with_grandchild() {
    let sys = LocalSystem::new();
    let mut child = spawn(shell_with_grandchild());
    let cpid = child.id();
    let mut grand = 0;
    wait_until("grandchild", || {
        let list = sys.processes().unwrap_or_default();
        match list.iter().find(|p| p.parent_pid == Some(cpid)) {
            Some(p) => {
                grand = p.pid;
                true
            }
            None => false,
        }
    });
    let report = sys.terminate_tree(cpid, Signal::Kill).expect("tree");
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert_eq!(report.terminated, vec![grand, cpid], "children first");
    wait_until("child exit", || exited(&mut child));
    wait_until("grandchild gone", || {
        !sys.processes()
            .unwrap_or_default()
            .iter()
            .any(|p| p.pid == grand)
    });
}

#[test]
fn terminate_errors() {
    let sys = LocalSystem::new();
    assert_eq!(
        sys.terminate(0, Signal::Kill).unwrap_err().kind,
        ErrorKind::InvalidArgument
    );
    assert_eq!(
        sys.terminate(std::process::id(), Signal::Kill)
            .unwrap_err()
            .kind,
        ErrorKind::InvalidArgument
    );
    // A PID that just ended: start and reap a child, then try its PID (reuse within milliseconds is unlikely).
    let mut child = spawn(long_sleep());
    let pid = child.id();
    let _ = child.kill();
    let _ = child.wait();
    let err = sys.terminate(pid, Signal::Kill).unwrap_err();
    assert_eq!(err.kind, ErrorKind::NotFound, "{err}");
    assert!(err.os_code.is_some());
    assert_eq!(
        sys.terminate_tree(pid, Signal::Kill).unwrap_err().kind,
        ErrorKind::NotFound
    );
}

/// Source with a counter, no system access.
struct Fake(AtomicU32);

impl SystemSource for Fake {
    fn sample(&self) -> Result<SystemSample> {
        let n = self.0.fetch_add(1, Ordering::SeqCst);
        Ok(SystemSample {
            timestamp_ms: u64::from(n),
            cpu_total: 0.0,
            cpu_cores: vec![],
            mem_used: 0,
            mem_total: 0,
            swap_used: 0,
            swap_total: 0,
            net_rx_per_sec: 0.0,
            net_tx_per_sec: 0.0,
            interfaces: vec![],
            ..SystemSample::default()
        })
    }
    fn processes(&self) -> Result<Vec<ProcessInfo>> {
        Ok(vec![])
    }
    fn terminate(&self, _: u32, _: Signal) -> Result<()> {
        Ok(())
    }
    fn terminate_tree(&self, _: u32, _: Signal) -> Result<TreeReport> {
        Ok(TreeReport::default())
    }
}

#[test]
fn sampler_keeps_history_length_and_stops_without_subscribers() {
    let fake = Arc::new(Fake(AtomicU32::new(0)));
    let sampler = Sampler::new(
        fake.clone(),
        SamplerConfig {
            interval: Duration::from_millis(50),
            history: 5,
            ..SamplerConfig::default()
        },
    );
    assert!(!sampler.is_running(), "idle without subscribers");
    let sub = sampler.subscribe().expect("subscribe");
    let sub2 = sampler.subscribe().expect("second subscriber");
    assert!(sampler.is_running());
    wait_until("history full", || sub.history().len() == 5);
    std::thread::sleep(Duration::from_millis(200));
    let h = sub.history();
    assert_eq!(h.len(), 5, "history is capped");
    assert!(h.windows(2).all(|w| w[0].timestamp_ms < w[1].timestamp_ms));
    // `latest` is the newest history entry. A sample may land between two reads (the sleep above is a multiple
    // of the interval, so on Linux both threads tend to wake on the same tick): retry until both history
    // reads around `latest` agree.
    let consistent = (0..50).any(|_| {
        let before = sub.history().last().map(|s| s.timestamp_ms);
        let latest = sub.latest().map(|s| s.timestamp_ms);
        let after = sub.history().last().map(|s| s.timestamp_ms);
        before == after && latest == before
    });
    assert!(consistent, "latest matches the newest history entry");

    let newest_before = sub.history().last().map(|s| s.timestamp_ms);
    drop(sub);
    assert!(sampler.is_running(), "one subscriber left");
    drop(sub2);
    wait_until("sampler stop", || !sampler.is_running());
    let count = fake.0.load(Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(
        fake.0.load(Ordering::SeqCst),
        count,
        "no sampling after stop"
    );

    // Restart works and starts with an empty history.
    let sub = sampler.subscribe().expect("resubscribe");
    // Nothing of the old run is left (judged by the entries, not by how few have come in the meantime).
    assert!(
        sub.history()
            .iter()
            .all(|s| Some(s.timestamp_ms) > newest_before)
    );
    wait_until("samples again", || !sub.history().is_empty());
}

#[test]
fn worker_runs_jobs() {
    let worker = SysWorker::new(Arc::new(LocalSystem::new()));
    let pending = worker.run(|s| s.processes().map(|l| l.len()));
    let n = pending.wait().expect("job result").expect("processes");
    assert!(n > 0);
}

/// Several independent instances on different threads: the user lookup inside sysinfo uses global libc
/// state (`getpwent`), which crashed under musl without the crate-wide lock.
#[test]
fn concurrent_instances_list_processes() {
    let threads: Vec<_> = (0..8)
        .map(|_| {
            std::thread::spawn(|| {
                for _ in 0..3 {
                    let sys = LocalSystem::new();
                    assert!(!sys.processes().expect("processes").is_empty());
                }
            })
        })
        .collect();
    for t in threads {
        t.join().expect("thread");
    }
}

/// Linux: the tasks (threads) of a process are not listed as processes of their own.
#[cfg(target_os = "linux")]
#[test]
fn threads_are_not_listed_as_processes() {
    let (stop, rx) = std::sync::mpsc::channel::<()>();
    let t = std::thread::spawn(move || {
        let _ = rx.recv();
    });
    let own = std::process::id();
    let tids: Vec<u32> = std::fs::read_dir("/proc/self/task")
        .unwrap()
        .filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok())
        .filter(|tid| *tid != own)
        .collect();
    assert!(!tids.is_empty());
    let list = LocalSystem::new().processes().unwrap();
    assert!(list.iter().any(|p| p.pid == own));
    for tid in tids {
        assert!(!list.iter().any(|p| p.pid == tid), "thread {tid} listed");
    }
    drop(stop);
    let _ = t.join();
}

/// Disk usage and I/O of the real machine.
#[test]
fn local_disks_and_io() {
    let sys = LocalSystem::new();
    let t = Instant::now();
    let disks = sys.disks().expect("disks");
    assert!(
        t.elapsed() < DEFAULT_DISK_TIMEOUT + Duration::from_secs(20),
        "bounded by the time limit"
    );
    for d in &disks {
        eprintln!("{d:?}");
    }
    assert!(!disks.is_empty(), "at least the system drive");
    assert!(disks.windows(2).all(|w| w[0].mount < w[1].mount), "sorted");
    let ok: Vec<&DiskUsage> = disks.iter().filter(|d| d.state == DiskState::Ok).collect();
    assert!(!ok.is_empty());
    for d in ok {
        assert!(
            d.total > 0 && d.used <= d.total && d.free <= d.total,
            "{d:?}"
        );
        if let (Some(t), Some(u)) = (d.inodes_total, d.inodes_used) {
            assert!(u <= t);
        }
    }
    #[cfg(windows)]
    {
        let sys_drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
        let c = disks
            .iter()
            .find(|d| d.mount.eq_ignore_ascii_case(&format!("{sys_drive}\\")))
            .expect("system drive listed");
        assert!(!c.network && !c.fs_type.is_empty(), "{c:?}");
    }
    #[cfg(target_os = "linux")]
    assert!(disks.iter().any(|d| d.mount == "/"), "root listed");

    let first = sys.sample().expect("sample");
    std::thread::sleep(Duration::from_millis(300));
    let second = sys.sample().expect("sample");
    for io in &second.disk_io {
        eprintln!("{io:?}");
    }
    #[cfg(any(windows, target_os = "linux"))]
    assert!(!second.disk_io.is_empty(), "physical disks found");
    assert_eq!(
        first.disk_io.iter().map(|d| &d.name).collect::<Vec<_>>(),
        second.disk_io.iter().map(|d| &d.name).collect::<Vec<_>>()
    );
    let sum: f64 = second.disk_io.iter().map(|d| d.read_per_sec).sum();
    assert!((sum - second.disk_read_per_sec).abs() < 1e-6);
    assert!(
        second
            .disk_io
            .iter()
            .all(|d| d.read_per_sec >= 0.0 && d.write_per_sec >= 0.0)
    );
}

/// Source whose disk query counts its calls and can hang until released.
struct DiskFake {
    calls: AtomicU32,
    samples: AtomicU32,
    gate: std::sync::Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    fail: std::sync::atomic::AtomicBool,
}

impl SystemSource for DiskFake {
    fn sample(&self) -> Result<SystemSample> {
        let n = self.samples.fetch_add(1, Ordering::SeqCst);
        Ok(SystemSample {
            timestamp_ms: u64::from(n),
            ..SystemSample::default()
        })
    }
    fn processes(&self) -> Result<Vec<ProcessInfo>> {
        Ok(vec![])
    }
    fn terminate(&self, _: u32, _: Signal) -> Result<()> {
        Ok(())
    }
    fn terminate_tree(&self, _: u32, _: Signal) -> Result<TreeReport> {
        Ok(TreeReport::default())
    }
    fn disks(&self) -> Result<Vec<DiskUsage>> {
        let n = self.calls.fetch_add(1, Ordering::SeqCst);
        if let Some(rx) = self.gate.lock().unwrap().as_ref() {
            let _ = rx.recv();
        }
        if self.fail.load(Ordering::SeqCst) {
            return Err(SysError::new(ErrorKind::Disconnected, "gone"));
        }
        Ok(vec![DiskUsage {
            mount: format!("/m{n}"),
            total: 10,
            ..DiskUsage::default()
        }])
    }
}

fn disk_sampler(fake: &Arc<DiskFake>, disk_ms: u64) -> Sampler {
    Sampler::new(
        fake.clone(),
        SamplerConfig {
            interval: Duration::from_millis(50),
            history: 100,
            disk_interval: Duration::from_millis(disk_ms),
        },
    )
}

#[test]
fn sampler_queries_disks_at_start_and_then_less_often() {
    let fake = Arc::new(DiskFake {
        calls: AtomicU32::new(0),
        samples: AtomicU32::new(0),
        gate: std::sync::Mutex::new(None),
        fail: std::sync::atomic::AtomicBool::new(false),
    });
    let sampler = disk_sampler(&fake, 400);
    let sub = sampler.subscribe().unwrap();
    wait_until("first disk usage", || sub.disks().list().is_some());
    let DiskData::Ready(first) = sub.disks() else {
        panic!("ready")
    };
    assert_eq!(first[0].mount, "/m0", "queried right at the start");
    wait_until("second disk usage", || {
        sub.disks().list().is_some_and(|d| d[0].mount != "/m0")
    });
    // A failed query keeps the latest good list.
    fake.fail.store(true, Ordering::SeqCst);
    wait_until("failure reported", || {
        matches!(sub.disks(), DiskData::Failed { .. })
    });
    let DiskData::Failed { error, last } = sub.disks() else {
        panic!("failed")
    };
    assert_eq!(error.kind, ErrorKind::Disconnected);
    assert!(last.is_some_and(|l| l[0].mount.starts_with("/m")));
    fake.fail.store(false, Ordering::SeqCst);
    wait_until("ready again", || matches!(sub.disks(), DiskData::Ready(_)));
    // Ten samples per disk query at 50 ms / 400 ms: the samples must come to outnumber the queries by more than two
    // to one (waited for, not read at one instant: a loaded machine can starve the sampling thread for a while).
    wait_until("far more samples than disk queries", || {
        fake.samples.load(Ordering::SeqCst) > fake.calls.load(Ordering::SeqCst) * 2
    });
    drop(sub);
    wait_until("both threads stop", || !sampler.is_running());
    let calls = fake.calls.load(Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        fake.calls.load(Ordering::SeqCst),
        calls,
        "no queries after stop"
    );

    // A source without disk data: no usage, samples still arrive.
    let plain = Sampler::new(Arc::new(Fake(AtomicU32::new(0))), SamplerConfig::default());
    let sub = plain.subscribe().unwrap();
    wait_until("samples", || !sub.history().is_empty());
    wait_until("unsupported", || sub.disks() == DiskData::Unsupported);
}

#[test]
fn hanging_disk_query_blocks_nothing_and_is_not_multiplied() {
    let (release, gate) = std::sync::mpsc::channel();
    let fake = Arc::new(DiskFake {
        calls: AtomicU32::new(0),
        samples: AtomicU32::new(0),
        gate: std::sync::Mutex::new(Some(gate)),
        fail: std::sync::atomic::AtomicBool::new(false),
    });
    let sampler = disk_sampler(&fake, 50);
    let sub = sampler.subscribe().unwrap();
    wait_until("disk query started", || {
        fake.calls.load(Ordering::SeqCst) == 1
    });
    wait_until("samples keep coming", || sub.history().len() >= 5);
    assert_eq!(sub.disks(), DiskData::Pending);

    // Unsubscribe and subscribe again while the query hangs: no second disk thread.
    drop(sub);
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        sampler.is_running(),
        "the hanging disk thread is still alive"
    );
    let sub = sampler.subscribe().unwrap();
    let sub2 = sampler.subscribe().unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(fake.calls.load(Ordering::SeqCst), 1, "still one query");
    wait_until("samples run again", || sub.history().len() >= 2);

    // The query returns: the same thread goes on (the gate stays closed for the next query).
    release.send(()).unwrap();
    wait_until("usage arrives", || sub.disks().list().is_some());
    wait_until("next query", || fake.calls.load(Ordering::SeqCst) == 2);
    drop((sub, sub2));
    drop(release);
    wait_until("stop", || !sampler.is_running());
}

/// A panicking job yields no result, but the worker thread lives on and runs the next job.
#[test]
fn sys_worker_survives_a_panicking_job() {
    let worker = SysWorker::new(Arc::new(LocalSystem::new()));
    let failed = worker.run(|_| -> u32 { panic!("job panics on purpose") });
    assert_eq!(failed.wait(), None);
    let next = worker.run(|_| 7_u32);
    assert_eq!(next.wait(), Some(7));
}
