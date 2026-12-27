//! Plain data types. Owned, no OS handles, so a remote implementation (helper protocol) can transport them.

/// Traffic of one network interface.
#[derive(Debug, Clone, PartialEq)]
pub struct NetInterface {
    /// Interface name as the OS reports it.
    pub name: String,
    /// Bytes per second received / sent since the previous sample (0 for the first sample).
    pub rx_per_sec: f64,
    /// Bytes per second sent since the previous sample (0 for the first sample).
    pub tx_per_sec: f64,
    /// Monotonic counters since boot (as reported by the OS).
    pub rx_total: u64,
    /// Bytes sent since boot (counter as reported by the OS).
    pub tx_total: u64,
}

/// One measurement of the system values for the "System" block.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SystemSample {
    /// Milliseconds since the Unix epoch when the sample was taken.
    pub timestamp_ms: u64,
    /// CPU load in percent, 0..=100. The very first sample of a source is 0 (a load needs two measurements).
    pub cpu_total: f32,
    /// Per logical core, 0..=100.
    pub cpu_cores: Vec<f32>,
    /// Used memory in bytes.
    pub mem_used: u64,
    /// Installed memory in bytes.
    pub mem_total: u64,
    /// Swap / page file; 0 when not available.
    pub swap_used: u64,
    /// Size of swap / page file in bytes; 0 when not available.
    pub swap_total: u64,
    /// Sum over all interfaces, bytes per second (>= 0).
    pub net_rx_per_sec: f64,
    /// Sum over all interfaces, bytes per second sent (>= 0).
    pub net_tx_per_sec: f64,
    /// Traffic of each interface.
    pub interfaces: Vec<NetInterface>,
    /// Sum over all physical disks, bytes per second (>= 0); 0 if unknown (older helper, other Unix systems).
    pub disk_read_per_sec: f64,
    /// Sum over all physical disks, bytes per second written (>= 0); 0 if unknown.
    pub disk_write_per_sec: f64,
    /// Per physical disk, sorted by name; empty if unknown.
    pub disk_io: Vec<DiskIo>,
    /// When the machine was booted, in seconds since the Unix epoch, on the clock that also stamps
    /// `timestamp_ms`; 0 if unknown (not readable, or an older helper).
    pub boot_time: u64,
}

impl SystemSample {
    /// Seconds the machine had been running when the sample was taken; `None` if the boot time is
    /// unknown or lies after the sample.
    pub fn uptime_secs(&self) -> Option<u64> {
        if self.boot_time == 0 {
            return None;
        }
        (self.timestamp_ms / 1000).checked_sub(self.boot_time)
    }
}

/// One process of the snapshot.
#[derive(Debug, Clone, PartialEq)]
pub struct ProcessInfo {
    /// Process ID.
    pub pid: u32,
    /// PID of the parent process; `None` if there is none or it is unknown.
    pub parent_pid: Option<u32>,
    /// Executable name as the OS reports it.
    pub name: String,
    /// Share of the whole machine, 0..=100 (100 = all cores busy). 0 in the first snapshot of a source.
    pub cpu_percent: f32,
    /// Working set (Windows) / resident set size (Unix) in bytes. On Windows 0 means "not readable"
    /// (protected process without administrator rights; the wire format carries no extra flag so that
    /// older helpers and programs keep working). On Linux 0 is a real value (kernel threads), so
    /// only the consumer that knows the platform of the source can interpret it.
    pub memory_bytes: u64,
    /// Owner of the process; `None` if unknown.
    pub user: Option<String>,
    /// Command line, arguments joined by a space; empty if not readable (protected process).
    pub command: String,
    /// Seconds since the Unix epoch; 0 if unknown.
    pub start_time: u64,
    /// Number of threads; `None` if unknown.
    pub threads: Option<u32>,
}

/// Signal for `terminate`. On Windows every signal means `TerminateProcess`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Signal {
    /// Ask the process to end (SIGTERM).
    Term,
    /// End the process at once, it cannot catch this (SIGKILL).
    Kill,
    /// Interrupt, like Ctrl+C (SIGINT).
    Int,
    /// Hang up (SIGHUP).
    Hup,
}

/// Result of `terminate_tree`: processes that were terminated (children first) and those that failed.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TreeReport {
    /// PIDs of the terminated processes, children first.
    pub terminated: Vec<u32>,
    /// Processes that could not be terminated, with the reason.
    pub failed: Vec<(u32, crate::SysError)>,
}

/// Reachability of one file system in a [`DiskUsage`] entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum DiskState {
    /// The values were read.
    #[default]
    Ok,
    /// The query did not answer within the time limit (hanging network mount, dead drive). The values are 0; the
    /// hanging query is not repeated until it returns.
    Unreachable,
    /// The query failed (e.g. stale NFS handle, access denied). The values are 0.
    Error,
}

/// Space of one mounted file system (Linux: mount point, Windows: drive). Usage is queried less often than the
/// other values (see `SamplerConfig::disk_interval`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DiskUsage {
    /// Linux: mount point (`/`, `/home`); Windows: drive root (`C:\`).
    pub mount: String,
    /// Linux: mount source (`/dev/nvme0n1p2`, `server:/export`, `//server/share`); Windows: UNC path of a network
    /// drive (`\server\share`), empty for local drives.
    pub device: String,
    /// File system type (`ext4`, `btrfs`, `nfs4`, `NTFS`); empty if unknown (e.g. unreachable Windows drive).
    pub fs_type: String,
    /// Windows: volume label; empty on Linux and if none is set.
    pub label: String,
    /// Network file system (NFS, SMB/CIFS, sshfs, 9p outside WSL, ...; Windows: network drive). Such entries may
    /// become `Unreachable`.
    pub network: bool,
    /// Linux under WSL: a drive of the Windows host (`/mnt/c`, 9p/drvfs). Not a network file system; the UI marks
    /// it as "Windows". Always `false` elsewhere.
    pub windows_drive: bool,
    /// Whether the values of this entry were read.
    pub state: DiskState,
    /// Size in bytes.
    pub total: u64,
    /// Used bytes (`total` minus all free blocks, as `df`).
    pub used: u64,
    /// Bytes free for the user (without blocks reserved for root; Windows: available to the caller). `used +
    /// free` can be less than `total`; a fill level like `df` is `used / (used + free)`.
    pub free: u64,
    /// Linux: number of inodes and used inodes; `None` (unknown) on Windows, for WSL's Windows drives (9p reports
    /// made-up values) and for file systems without a fixed inode count (btrfs, many network file systems).
    pub inodes_total: Option<u64>,
    /// Used inodes; `None` where `inodes_total` is `None`.
    pub inodes_used: Option<u64>,
}

/// I/O of one physical disk (no partitions, no loop/ram/zram/dm/md devices; Windows: `PhysicalDriveN`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DiskIo {
    /// Linux: kernel name (`sda`, `nvme0n1`); Windows: `PhysicalDrive0`.
    pub name: String,
    /// Model as reported by the device (`Samsung SSD 980 PRO 1TB`); empty if unknown.
    pub model: String,
    /// Bytes per second read / written since the previous sample (0 for the first sample).
    pub read_per_sec: f64,
    /// Bytes per second written since the previous sample (0 for the first sample).
    pub write_per_sec: f64,
    /// Counters since boot (as reported by the OS).
    pub read_total: u64,
    /// Bytes written since boot (counter as reported by the OS).
    pub write_total: u64,
}
