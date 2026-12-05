//! Linux: mounts from `/proc/self/mountinfo`, usage via `statvfs` on probe threads, I/O from `/proc/diskstats`
//! for the whole disks in `/sys/block` (rules in `parse`).

use super::parse;
use super::{IoCounter, IoState, Job, Prober};
use crate::{DiskState, DiskUsage, ErrorKind, Result, SysError};
use std::time::{Duration, Instant};

/// A whole disk of the I/O list.
pub(crate) struct Device {
    name: String,
    model: String,
}

fn io_err(e: &std::io::Error, what: &str) -> SysError {
    match e.raw_os_error() {
        Some(c) => SysError::with_code(ErrorKind::Other, c, format!("{what}: {e}")),
        None => SysError::new(ErrorKind::Other, format!("{what}: {e}")),
    }
}

fn read_mountinfo() -> Result<String> {
    std::fs::read_to_string("/proc/self/mountinfo")
        .or_else(|_| std::fs::read_to_string(format!("/proc/{}/mountinfo", std::process::id())))
        .map_err(|e| io_err(&e, "cannot read mountinfo"))
}

/// Integer of any width (the `statvfs` field types differ between libc targets) as `u64`.
fn n<T: TryInto<u64>>(v: T) -> u64 {
    v.try_into().unwrap_or(0)
}

struct Vfs {
    total: u64,
    used: u64,
    free: u64,
    inodes: Option<(u64, u64)>,
}

/// `statvfs` of one mount point; `Err(errno)` on failure. May block forever on a dead network mount (only called
/// on probe threads).
fn statvfs(path: &str) -> std::result::Result<Vfs, i32> {
    let c = std::ffi::CString::new(path).map_err(|_| libc::EINVAL)?;
    // SAFETY: `statvfs` is plain data; the path is a valid NUL-terminated string and `st` outlives the call.
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(c.as_ptr(), &mut st) };
    if rc != 0 {
        return Err(std::io::Error::last_os_error()
            .raw_os_error()
            .unwrap_or(libc::EIO));
    }
    let frsize = match n(st.f_frsize) {
        0 => n(st.f_bsize),
        f => f,
    };
    let (blocks, bfree, bavail) = (n(st.f_blocks), n(st.f_bfree), n(st.f_bavail));
    let (files, ffree) = (n(st.f_files), n(st.f_ffree));
    Ok(Vfs {
        total: blocks.saturating_mul(frsize),
        used: blocks.saturating_sub(bfree).saturating_mul(frsize),
        free: bavail.saturating_mul(frsize),
        inodes: (files > 0).then(|| (files, files.saturating_sub(ffree))),
    })
}

/// The system runs under WSL (Windows Subsystem for Linux).
fn is_wsl() -> bool {
    static WSL: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *WSL.get_or_init(|| {
        std::path::Path::new("/proc/sys/fs/binfmt_misc/WSLInterop").exists()
            || std::fs::read_to_string("/proc/sys/kernel/osrelease")
                .or_else(|_| std::fs::read_to_string("/proc/version"))
                .is_ok_and(|v| v.to_ascii_lowercase().contains("microsoft"))
    })
}

pub(crate) fn usage(prober: &'static Prober, timeout: Duration) -> Result<Vec<DiskUsage>> {
    let text = read_mountinfo()?;
    let selected = parse::select(parse::parse_mountinfo(&text), is_wsl());
    let jobs: Vec<(String, Job<std::result::Result<Vfs, i32>>)> = selected
        .iter()
        .map(|s| {
            let path = s.mount.clone();
            let job: Job<_> = Box::new(move || statvfs(&path));
            (s.mount.clone(), job)
        })
        .collect();
    let results = prober.run(jobs, timeout);
    let mut out = Vec::with_capacity(selected.len());
    for (s, r) in selected.into_iter().zip(results) {
        let mut d = DiskUsage {
            mount: s.mount,
            device: s.device,
            fs_type: s.fs_type,
            network: s.network,
            windows_drive: s.windows_drive,
            ..DiskUsage::default()
        };
        // `/` is always listed, even with size 0 or without access.
        let root = d.mount == "/";
        match r {
            Some(Ok(v)) => {
                // Size 0: a pseudo file system that is not in the list.
                if v.total == 0 && !root {
                    continue;
                }
                d.total = v.total;
                d.used = v.used;
                d.free = v.free;
                // 9p of WSL reports made-up inode numbers: unknown.
                let inodes = v.inodes.filter(|_| !d.windows_drive);
                d.inodes_total = inodes.map(|i| i.0);
                d.inodes_used = inodes.map(|i| i.1);
            }
            // Below a directory this user cannot enter: not his to see.
            Some(Err(libc::EACCES | libc::EPERM)) if !d.network && !root => continue,
            Some(Err(_)) => d.state = DiskState::Error,
            None => d.state = DiskState::Unreachable,
        }
        out.push(d);
    }
    Ok(out)
}

fn read_trimmed(path: &str) -> Option<String> {
    let s = std::fs::read_to_string(path).ok()?;
    let s = s.trim();
    (!s.is_empty()).then(|| s.to_owned())
}

/// Whole, non-virtual disks with a size; `None` without a readable `/sys/block`.
fn scan_sys_block() -> Option<Vec<Device>> {
    let mut out = Vec::new();
    for e in std::fs::read_dir("/sys/block").ok()?.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if parse::is_virtual_name(&name) {
            continue;
        }
        let base = format!("/sys/block/{name}");
        if std::fs::read_link(&base)
            .map(|t| t.to_string_lossy().contains("/virtual/"))
            .unwrap_or(false)
        {
            continue;
        }
        if read_trimmed(&format!("{base}/size")).is_some_and(|s| s == "0") {
            continue;
        }
        let model = read_trimmed(&format!("{base}/device/model"))
            .or_else(|| read_trimmed(&format!("{base}/device/name")))
            .unwrap_or_default();
        out.push(Device { name, model });
    }
    Some(out)
}

pub(crate) fn io_counters(state: &mut IoState, now: Instant) -> Vec<IoCounter> {
    let Ok(text) = std::fs::read_to_string("/proc/diskstats") else {
        return Vec::new();
    };
    let stats = parse::parse_diskstats(&text);
    let devices = state.devices(now, || {
        scan_sys_block().unwrap_or_else(|| {
            stats
                .iter()
                .filter(|s| parse::is_whole_disk_name(&s.0))
                .map(|s| Device {
                    name: s.0.clone(),
                    model: String::new(),
                })
                .collect()
        })
    });
    devices
        .iter()
        .filter_map(|d| {
            let s = stats.iter().find(|s| s.0 == d.name)?;
            Some(IoCounter {
                name: d.name.clone(),
                model: d.model.clone(),
                read: s.1,
                written: s.2,
            })
        })
        .collect()
}
