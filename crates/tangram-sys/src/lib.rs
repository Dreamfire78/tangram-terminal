//! System values, process list and process termination behind a trait. `LocalSystem` is the local
//! implementation; the remote helper client (`tangram-proto`) implements the same `SystemSource` trait.
//!
//! All trait methods block. For the graphs use `Sampler` (own thread, only while subscribed, keeps a history);
//! for one-off requests (process list every 1-2 s, terminate) use `SysWorker` so the UI thread never waits.

#![warn(missing_docs)]

mod disk;
mod dllsearch;
mod error;
mod kill;
mod local;
mod sampler;
mod tree;
mod types;
mod worker;

pub use disk::DEFAULT_DISK_TIMEOUT;
pub use dllsearch::harden_dll_search;
pub use error::{ErrorKind, Result, SysError};
pub use local::LocalSystem;
pub use sampler::{DiskData, MIN_INTERVAL, Sampler, SamplerConfig, Subscription};
pub use tree::{ProcessTree, build_tree};
pub use types::{
    DiskIo, DiskState, DiskUsage, NetInterface, ProcessInfo, Signal, SystemSample, TreeReport,
};
pub use worker::{Pending, SysWorker};

pub(crate) use tangram_base::lock;

/// Data and actions of the "System" and "Processes" blocks.
pub trait SystemSource: Send + Sync {
    /// One measurement. CPU load and byte rates are deltas against the previous call of the same source, so the
    /// first sample reports 0 for them; call it at a steady interval (see `Sampler`).
    fn sample(&self) -> Result<SystemSample>;

    /// Snapshot of all processes, sorted by PID. `cpu_percent` needs two snapshots: the first call returns 0,
    /// later calls the load since the previous call (poll every 1-2 s). Fields that cannot be read for protected
    /// processes are empty/`None`.
    fn processes(&self) -> Result<Vec<ProcessInfo>>;

    /// Terminates one process. Windows: `TerminateProcess` (the signal is ignored). Unix: sends the signal.
    /// Errors: `NotFound`, `PermissionDenied`, `InvalidArgument` (PID 0, own process).
    fn terminate(&self, pid: u32, signal: Signal) -> Result<()>;

    /// Terminates a process and all its descendants, children first. Individual failures are reported in the
    /// result; `Err` only if the root process does not exist or the request is invalid.
    fn terminate_tree(&self, pid: u32, signal: Signal) -> Result<TreeReport>;

    /// Usage of the mounted file systems (Linux: filtered and merged mount points, Windows: drives), sorted by
    /// mount point. Blocks at most about the source's time limit (`LocalSystem::with_disk_timeout`, plus the round
    /// trip for a remote source): a file system that does not answer in time is listed as
    /// `DiskState::Unreachable`. Query it less often than `sample` (see `SamplerConfig::disk_interval`).
    /// Default: `Unsupported` (sources without disk data, e.g. an older helper).
    fn disks(&self) -> Result<Vec<DiskUsage>> {
        Err(SysError::new(
            ErrorKind::Unsupported,
            "this source offers no disk usage",
        ))
    }
}
