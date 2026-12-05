//! Windows: drive letters (`GetLogicalDrives`), usage via `GetDiskFreeSpaceExW` / `GetVolumeInformationW` on probe
//! threads (a dead network drive can block for a long time), I/O per `\\.\PhysicalDriveN` with
//! `IOCTL_DISK_PERFORMANCE` (works without elevation: the handle is opened without access rights).
//!
//! Left out: drives without a medium (empty card reader or DVD drive, `ERROR_NOT_READY`) and `subst` drives (a
//! folder of another drive, would count the same space twice). Volumes mounted into a folder without a drive
//! letter are not listed.

use super::{IoCounter, IoState, Job, Prober};
use crate::{DiskState, DiskUsage, Result};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_NOT_READY, GetLastError, HANDLE, INVALID_HANDLE_VALUE, NO_ERROR,
};
use windows_sys::Win32::NetworkManagement::WNet::WNetGetConnectionW;
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, GetDiskFreeSpaceExW, GetDriveTypeW,
    GetLogicalDrives, GetVolumeInformationW, OPEN_EXISTING, QueryDosDeviceW,
};
use windows_sys::Win32::System::Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SetThreadErrorMode};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::{
    DISK_PERFORMANCE, IOCTL_DISK_PERFORMANCE, IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery,
    STORAGE_DEVICE_DESCRIPTOR, STORAGE_PROPERTY_QUERY, StorageDeviceProperty,
};
use windows_sys::Win32::System::WindowsProgramming::{
    DRIVE_NO_ROOT_DIR, DRIVE_REMOTE, DRIVE_UNKNOWN,
};

/// Highest `PhysicalDriveN` index that is probed.
const MAX_DISKS: u32 = 32;

/// A physical disk of the I/O list.
pub(crate) struct Device {
    index: u32,
    model: String,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// A `subst` drive points to a folder (`\??\C:\some\dir`); its space is the space of another drive.
fn is_subst(letter: char) -> bool {
    let name = wide(&format!("{letter}:"));
    let mut buf = [0u16; 1024];
    // SAFETY: both buffers are valid for the given lengths.
    let n = unsafe { QueryDosDeviceW(name.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
    n > 0 && from_wide(&buf).starts_with("\\??\\")
}

struct Probe {
    total: u64,
    used: u64,
    free: u64,
    fs_type: String,
    label: String,
    device: String,
}

/// Queries one drive; may block for a long time on a network drive (only called on probe threads).
fn probe(root: &str, network: bool) -> std::result::Result<Probe, u32> {
    // No "insert a disk" dialog for removable drives; the probe thread ends after this call.
    // SAFETY: a null old-mode pointer is allowed.
    unsafe { SetThreadErrorMode(SEM_FAILCRITICALERRORS, std::ptr::null_mut()) };
    let w = wide(root);
    let (mut avail, mut total, mut total_free) = (0u64, 0u64, 0u64);
    // SAFETY: `w` is NUL-terminated, the out pointers are valid.
    let ok = unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut avail, &mut total, &mut total_free) };
    if ok == 0 {
        // SAFETY: no preconditions.
        return Err(unsafe { GetLastError() });
    }
    let mut label = [0u16; 261];
    let mut fs = [0u16; 261];
    // SAFETY: buffers are valid for the given lengths; unused out pointers may be null.
    let ok = unsafe {
        GetVolumeInformationW(
            w.as_ptr(),
            label.as_mut_ptr(),
            label.len() as u32,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            fs.as_mut_ptr(),
            fs.len() as u32,
        )
    };
    let (label, fs_type) = if ok != 0 {
        (from_wide(&label), from_wide(&fs))
    } else {
        (String::new(), String::new())
    };
    let device = if network {
        let local = wide(root.trim_end_matches('\\'));
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        // SAFETY: `local` is NUL-terminated; `buf` holds `len` characters.
        let rc = unsafe { WNetGetConnectionW(local.as_ptr(), buf.as_mut_ptr(), &mut len) };
        if rc == NO_ERROR {
            from_wide(&buf)
        } else {
            String::new()
        }
    } else {
        String::new()
    };
    Ok(Probe {
        total,
        used: total.saturating_sub(total_free),
        free: avail,
        fs_type,
        label,
        device,
    })
}

pub(crate) fn usage(prober: &'static Prober, timeout: Duration) -> Result<Vec<DiskUsage>> {
    // SAFETY: no preconditions.
    let mask = unsafe { GetLogicalDrives() };
    let mut drives = Vec::new();
    for i in 0..26u8 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let letter = char::from(b'A' + i);
        let root = format!("{letter}:\\");
        let w = wide(&root);
        // SAFETY: `w` is NUL-terminated. Does not touch the medium or the network.
        let kind = unsafe { GetDriveTypeW(w.as_ptr()) };
        if kind == DRIVE_UNKNOWN || kind == DRIVE_NO_ROOT_DIR || is_subst(letter) {
            continue;
        }
        drives.push((root, kind == DRIVE_REMOTE));
    }
    let jobs: Vec<(String, Job<std::result::Result<Probe, u32>>)> = drives
        .iter()
        .map(|(root, network)| {
            let (r, n) = (root.clone(), *network);
            let job: Job<_> = Box::new(move || probe(&r, n));
            (root.clone(), job)
        })
        .collect();
    let results = prober.run(jobs, timeout);
    let mut out = Vec::with_capacity(drives.len());
    for ((root, network), r) in drives.into_iter().zip(results) {
        let mut d = DiskUsage {
            mount: root,
            network,
            ..DiskUsage::default()
        };
        match r {
            Some(Ok(p)) => {
                d.total = p.total;
                d.used = p.used;
                d.free = p.free;
                d.fs_type = p.fs_type;
                d.label = p.label;
                d.device = p.device;
            }
            // No medium in a removable or optical drive.
            Some(Err(ERROR_NOT_READY)) if !network => continue,
            Some(Err(_)) => d.state = DiskState::Error,
            None => d.state = DiskState::Unreachable,
        }
        out.push(d);
    }
    Ok(out)
}

/// Owned device handle, closed on drop.
struct Disk(HANDLE);

impl Disk {
    /// Opens `\\.\PhysicalDriveN` without access rights (enough for the queries below, no elevation needed).
    fn open(index: u32) -> Option<Disk> {
        let path = wide(&format!("\\\\.\\PhysicalDrive{index}"));
        // SAFETY: `path` is NUL-terminated; no security attributes, no template.
        let h = unsafe {
            CreateFileW(
                path.as_ptr(),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            )
        };
        (h != INVALID_HANDLE_VALUE && !h.is_null()).then_some(Disk(h))
    }

    /// Bytes read and written since boot.
    fn counters(&self) -> Option<(u64, u64)> {
        let mut perf = DISK_PERFORMANCE::default();
        let mut got = 0u32;
        // SAFETY: the handle is open; the output buffer is a `DISK_PERFORMANCE` of the given size.
        let ok = unsafe {
            DeviceIoControl(
                self.0,
                IOCTL_DISK_PERFORMANCE,
                std::ptr::null(),
                0,
                (&raw mut perf).cast(),
                std::mem::size_of::<DISK_PERFORMANCE>() as u32,
                &mut got,
                std::ptr::null_mut(),
            )
        };
        (ok != 0).then(|| {
            (
                u64::try_from(perf.BytesRead).unwrap_or(0),
                u64::try_from(perf.BytesWritten).unwrap_or(0),
            )
        })
    }

    /// Vendor and product as reported by the device (`Samsung SSD 980 PRO 1TB`).
    fn model(&self) -> String {
        let query = STORAGE_PROPERTY_QUERY {
            PropertyId: StorageDeviceProperty,
            QueryType: PropertyStandardQuery,
            AdditionalParameters: [0],
        };
        let mut buf = [0u64; 128];
        let len = std::mem::size_of_val(&buf);
        let mut got = 0u32;
        // SAFETY: input and output buffers are valid for the given sizes.
        let ok = unsafe {
            DeviceIoControl(
                self.0,
                IOCTL_STORAGE_QUERY_PROPERTY,
                (&raw const query).cast(),
                std::mem::size_of::<STORAGE_PROPERTY_QUERY>() as u32,
                buf.as_mut_ptr().cast(),
                len as u32,
                &mut got,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 || (got as usize) < std::mem::size_of::<STORAGE_DEVICE_DESCRIPTOR>() {
            return String::new();
        }
        // SAFETY: plain bytes of the buffer, `got` of them were written.
        let bytes = unsafe {
            std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), (got as usize).min(len))
        };
        let field = |at: usize| -> u32 {
            bytes
                .get(at..at + 4)
                .and_then(|b| b.try_into().ok())
                .map(u32::from_le_bytes)
                .unwrap_or(0)
        };
        let vendor = field(std::mem::offset_of!(
            STORAGE_DEVICE_DESCRIPTOR,
            VendorIdOffset
        ));
        let product = field(std::mem::offset_of!(
            STORAGE_DEVICE_DESCRIPTOR,
            ProductIdOffset
        ));
        let text = |off: u32| -> String {
            let off = off as usize;
            if off == 0 || off >= bytes.len() {
                return String::new();
            }
            let s = &bytes[off..];
            let end = s.iter().position(|&b| b == 0).unwrap_or(s.len());
            String::from_utf8_lossy(&s[..end]).trim().to_owned()
        };
        let (v, p) = (text(vendor), text(product));
        match (v.as_str(), p.is_empty()) {
            ("" | "ATA", _) => p,
            (_, true) => v,
            _ => format!("{v} {p}"),
        }
    }
}

impl Drop for Disk {
    fn drop(&mut self) {
        // SAFETY: the handle was opened by `open` and is closed once.
        unsafe { CloseHandle(self.0) };
    }
}

fn scan() -> Vec<Device> {
    (0..MAX_DISKS)
        .filter_map(|index| {
            let disk = Disk::open(index)?;
            disk.counters()?;
            Some(Device {
                index,
                model: disk.model(),
            })
        })
        .collect()
}

pub(crate) fn io_counters(state: &mut IoState, now: Instant) -> Vec<IoCounter> {
    state
        .devices(now, scan)
        .iter()
        .filter_map(|d| {
            let (read, written) = Disk::open(d.index)?.counters()?;
            Some(IoCounter {
                name: format!("PhysicalDrive{}", d.index),
                model: d.model.clone(),
                read,
                written,
            })
        })
        .collect()
}
