//! Local implementation of `SystemSource` on top of `sysinfo` (metrics, process list) and direct OS calls
//! (termination, Windows thread counts).

use crate::disk::{self, IoState, Prober};
use crate::kill::{check_pid, kill_pid};
use crate::tree::build_tree;
use crate::{
    DiskUsage, ErrorKind, NetInterface, ProcessInfo, Result, Signal, SysError, SystemSample,
    SystemSource, TreeReport,
};
use std::collections::HashMap;
use std::ffi::OsString;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use sysinfo::{
    MemoryRefreshKind, Networks, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind, Users,
};

type NetCounters = HashMap<String, (u64, u64)>;

/// Serialises `Users::refresh` across all `LocalSystem` instances. On Unix sysinfo walks the user database
/// with `setpwent`/`getpwent`/`endpwent`, which share hidden global state; musl has no lock there, so two
/// concurrent refreshes (two instances on different threads) crash with a use-after-free.
static USERS_REFRESH: Mutex<()> = Mutex::new(());

struct MetricsState {
    sys: System,
    networks: Networks,
    /// Previous per-interface counters and the time of the previous sample.
    last_net: Option<(Instant, NetCounters)>,
    /// Previous disk I/O counters and the cached list of physical disks.
    io: IoState,
}

struct ProcState {
    sys: System,
    users: Users,
}

/// Reads the local machine. Holds the previous measurements internally (CPU load and byte rates are deltas), so
/// use one instance per consumer group; calls are serialized by internal locks.
pub struct LocalSystem {
    /// Created on first use: since sysinfo 0.40 the constructors are fallible.
    metrics: Mutex<Option<MetricsState>>,
    procs: Mutex<Option<ProcState>>,
    cores: f32,
    disk_timeout: Duration,
}

impl Default for LocalSystem {
    fn default() -> Self {
        Self::new()
    }
}

impl LocalSystem {
    /// Creates a source for the machine this program runs on.
    pub fn new() -> Self {
        let cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1) as f32;
        Self {
            metrics: Mutex::new(None),
            procs: Mutex::new(None),
            cores,
            disk_timeout: disk::DEFAULT_DISK_TIMEOUT,
        }
    }

    /// Time limit of one `disks` call (default [`disk::DEFAULT_DISK_TIMEOUT`]); all file systems are queried in
    /// parallel against it.
    pub fn with_disk_timeout(mut self, timeout: Duration) -> Self {
        self.disk_timeout = timeout;
        self
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn init_err(e: sysinfo::Error) -> SysError {
    SysError::new(
        ErrorKind::Other,
        format!("system information unavailable: {e}"),
    )
}

fn new_metrics() -> Result<MetricsState> {
    Ok(MetricsState {
        sys: System::new().map_err(init_err)?,
        networks: Networks::new().map_err(init_err)?,
        last_net: None,
        io: IoState::default(),
    })
}

fn new_procs() -> Result<ProcState> {
    Ok(ProcState {
        sys: System::new().map_err(init_err)?,
        users: Users::new().map_err(init_err)?,
    })
}

fn lock_err<T>(_: std::sync::PoisonError<T>) -> SysError {
    SysError::new(ErrorKind::Other, "internal lock poisoned")
}

fn join_cmd(cmd: &[OsString]) -> String {
    let mut s = String::new();
    for (i, a) in cmd.iter().enumerate() {
        if i > 0 {
            s.push(' ');
        }
        s.push_str(&a.to_string_lossy());
    }
    s
}

impl SystemSource for LocalSystem {
    fn sample(&self) -> Result<SystemSample> {
        let mut guard = self.metrics.lock().map_err(lock_err)?;
        if guard.is_none() {
            *guard = Some(new_metrics()?);
        }
        let Some(st) = guard.as_mut() else {
            return Err(SysError::new(ErrorKind::Other, "internal state missing"));
        };
        let now = Instant::now();
        st.sys.refresh_cpu_usage();
        st.sys
            .refresh_memory_specifics(MemoryRefreshKind::everything());
        st.networks.refresh(true);

        let cpu_cores: Vec<f32> = st
            .sys
            .cpus()
            .iter()
            .map(|c| c.usage().clamp(0.0, 100.0))
            .collect();
        let cpu_total = st.sys.global_cpu_usage().clamp(0.0, 100.0);

        let current: HashMap<String, (u64, u64)> = st
            .networks
            .iter()
            .map(|(n, d)| {
                (
                    n.to_string_lossy().into_owned(),
                    (d.total_received(), d.total_transmitted()),
                )
            })
            .collect();
        let elapsed = st
            .last_net
            .as_ref()
            .map(|(t, _)| now.duration_since(*t).as_secs_f64())
            .unwrap_or(0.0);
        let mut interfaces = Vec::with_capacity(current.len());
        let (mut rx_sum, mut tx_sum) = (0.0f64, 0.0f64);
        for (name, &(rx, tx)) in &current {
            let (mut rx_rate, mut tx_rate) = (0.0, 0.0);
            if elapsed > 0.0
                && let Some((_, prev)) = &st.last_net
                && let Some(&(prx, ptx)) = prev.get(name)
            {
                rx_rate = rx.saturating_sub(prx) as f64 / elapsed;
                tx_rate = tx.saturating_sub(ptx) as f64 / elapsed;
            }
            rx_sum += rx_rate;
            tx_sum += tx_rate;
            interfaces.push(NetInterface {
                name: name.clone(),
                rx_per_sec: rx_rate,
                tx_per_sec: tx_rate,
                rx_total: rx,
                tx_total: tx,
            });
        }
        interfaces.sort_by(|a, b| a.name.cmp(&b.name));
        st.last_net = Some((now, current));

        let counters = disk::io_counters(&mut st.io, now);
        let (disk_io, disk_read, disk_write) = st.io.rates(now, counters);

        let mem_total = st.sys.total_memory();
        Ok(SystemSample {
            timestamp_ms: now_ms(),
            cpu_total,
            cpu_cores,
            mem_used: st.sys.used_memory().min(mem_total),
            mem_total,
            swap_used: st.sys.used_swap().min(st.sys.total_swap()),
            swap_total: st.sys.total_swap(),
            net_rx_per_sec: rx_sum,
            net_tx_per_sec: tx_sum,
            interfaces,
            disk_read_per_sec: disk_read,
            disk_write_per_sec: disk_write,
            disk_io,
            // Asked with every sample: it then belongs to the same clock reading as `timestamp_ms`.
            boot_time: System::boot_time().unwrap_or(0),
        })
    }

    fn processes(&self) -> Result<Vec<ProcessInfo>> {
        let mut guard = self.procs.lock().map_err(lock_err)?;
        if guard.is_none() {
            *guard = Some(new_procs()?);
        }
        let Some(st) = guard.as_mut() else {
            return Err(SysError::new(ErrorKind::Other, "internal state missing"));
        };
        let kind = ProcessRefreshKind::nothing()
            .with_cpu()
            .with_memory()
            .with_user(UpdateKind::OnlyIfNotSet)
            .with_cmd(UpdateKind::OnlyIfNotSet);
        st.sys
            .refresh_processes_specifics(ProcessesToUpdate::All, true, kind);
        let mut need_users = false;
        let threads = thread_counts();
        let mut out = Vec::with_capacity(st.sys.processes().len());
        let mut uids = Vec::new();
        for (pid, p) in st.sys.processes() {
            if is_thread(p) {
                continue;
            }
            let pid = pid.as_u32();
            let uid = p.user_id().cloned();
            if let Some(u) = &uid
                && st.users.get_user_by_id(u).is_none()
            {
                need_users = true;
            }
            uids.push(uid);
            out.push(ProcessInfo {
                pid,
                parent_pid: p.parent().map(|pp| pp.as_u32()),
                name: p.name().to_string_lossy().into_owned(),
                cpu_percent: (p.cpu_usage() / self.cores).clamp(0.0, 100.0),
                memory_bytes: p.memory(),
                user: None,
                command: join_cmd(p.cmd()),
                start_time: p.start_time(),
                threads: threads_of(p, pid, &threads),
            });
        }
        if need_users {
            // A poisoned lock only means another refresh panicked; the guard itself protects no data.
            let _guard = tangram_base::lock(&USERS_REFRESH);
            st.users.refresh();
        }
        for (info, uid) in out.iter_mut().zip(uids) {
            info.user = uid.and_then(|u| st.users.get_user_by_id(&u).map(|x| x.name().to_string()));
        }
        out.sort_by_key(|p| p.pid);
        Ok(out)
    }

    fn terminate(&self, pid: u32, signal: Signal) -> Result<()> {
        kill_pid(pid, signal)
    }

    fn disks(&self) -> Result<Vec<DiskUsage>> {
        // No lock: probes run on their own threads, the prober limits them per mount point process-wide.
        disk::usage(Prober::global(), self.disk_timeout)
    }

    fn terminate_tree(&self, pid: u32, signal: Signal) -> Result<TreeReport> {
        check_pid(pid)?;
        let list = self.processes()?;
        terminate_tree_in(&list, pid, signal)
    }
}

/// `terminate_tree` on a process list taken earlier (it may be out of date: the root can have ended since).
fn terminate_tree_in(list: &[ProcessInfo], pid: u32, signal: Signal) -> Result<TreeReport> {
    {
        let Some(root) = list.iter().position(|p| p.pid == pid) else {
            return Err(SysError::new(ErrorKind::NotFound, "no such process"));
        };
        let tree = build_tree(list);
        let own = std::process::id();
        let mut report = TreeReport::default();
        for i in tree.post_order(root) {
            let target = list[i].pid;
            if target == own {
                report.failed.push((
                    target,
                    SysError::new(
                        ErrorKind::InvalidArgument,
                        "refusing to terminate the own process",
                    ),
                ));
                continue;
            }
            match kill_pid(target, signal) {
                Ok(()) => report.terminated.push(target),
                // The root is gone already (it ended between the listing and the signal, or the listing still
                // had it): the same answer as `terminate` gives, whichever side of that race we were on.
                Err(e)
                    if target == pid
                        && e.kind == ErrorKind::NotFound
                        && report.terminated.is_empty() =>
                {
                    return Err(e);
                }
                Err(e) => report.failed.push((target, e)),
            }
        }
        Ok(report)
    }
}

/// Linux: a task of another process (sysinfo lists them beside the processes). Kernel threads stay
/// (`ps` shows them as processes); elsewhere nothing is a thread.
#[cfg(target_os = "linux")]
fn is_thread(p: &sysinfo::Process) -> bool {
    p.thread_kind() == Some(sysinfo::ThreadKind::Userland)
}

#[cfg(not(target_os = "linux"))]
fn is_thread(_p: &sysinfo::Process) -> bool {
    false
}

// --- thread counts -------------------------------------------------------------------------------------------

#[cfg(windows)]
fn thread_counts() -> HashMap<u32, u32> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    let mut map = HashMap::new();
    // SAFETY: the snapshot handle is closed below; PROCESSENTRY32W is plain data with dwSize set as required.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE || snap.is_null() {
            return map;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut entry);
        while ok != 0 {
            map.insert(entry.th32ProcessID, entry.cntThreads);
            ok = Process32NextW(snap, &mut entry);
        }
        CloseHandle(snap);
    }
    map
}

#[cfg(not(windows))]
fn thread_counts() -> HashMap<u32, u32> {
    HashMap::new()
}

#[cfg(windows)]
fn threads_of(_p: &sysinfo::Process, pid: u32, counts: &HashMap<u32, u32>) -> Option<u32> {
    counts.get(&pid).copied()
}

/// Linux: `Threads:` line of `/proc/<pid>/status`. Other Unix systems: unknown.
#[cfg(not(windows))]
fn threads_of(_p: &sysinfo::Process, pid: u32, _counts: &HashMap<u32, u32>) -> Option<u32> {
    #[cfg(target_os = "linux")]
    {
        let text = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
        let line = text.lines().find_map(|l| l.strip_prefix("Threads:"))?;
        line.trim().parse().ok()
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pid;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    /// A process that ended, but is still in the list taken before: the answer is the one of `terminate`.
    #[test]
    fn ended_root_in_an_old_list_is_not_found() {
        #[cfg(windows)]
        let mut c = {
            let mut c = Command::new("cmd");
            c.args(["/c", "exit"]);
            c
        };
        #[cfg(unix)]
        let mut c = Command::new("true");
        let mut child = c
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn");
        let pid = child.id();
        child.wait().expect("wait");
        let stale = [ProcessInfo {
            pid,
            parent_pid: None,
            name: String::new(),
            cpu_percent: 0.0,
            memory_bytes: 0,
            user: None,
            command: String::new(),
            start_time: 0,
            threads: None,
        }];
        for _ in 0..20 {
            let err = terminate_tree_in(&stale, pid, Signal::Kill).unwrap_err();
            assert_eq!(err.kind, ErrorKind::NotFound, "{err}");
        }
    }
}
