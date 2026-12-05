//! The "System" (graphs) and "Processes" (list) blocks. Both get their data from
//! `tangram-sys`: the graphs from the shared sampler, the list from a worker thread.

mod disks;
mod format;
mod procs;
mod system;

pub(crate) use procs::ProcView;
pub(crate) use system::SystemView;
