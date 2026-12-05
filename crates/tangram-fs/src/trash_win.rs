//! Windows recycle bin pre-check. Compiled on Windows only.
//!
//! `SHFileOperationW` with `FOF_ALLOWUNDO | FOF_NOCONFIRMATION` deletes for good where the bin
//! cannot take an item (network, removable media, bin disabled, item too large). The contract of
//! `FileSystem::trash` is to never do that, so `check` decides **before** anything is touched and
//! answers "no" whenever it is not sure.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows_sys::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetDriveTypeW, GetVolumeNameForVolumeMountPointW, GetVolumePathNameW,
};
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};

/// `DRIVE_FIXED` (WindowsProgramming; not worth another feature of windows-sys).
const DRIVE_FIXED: u32 = 3;
const BITBUCKET: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\BitBucket";

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain([0]).collect()
}

fn from_wide(buf: &[u16]) -> String {
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..n])
}

fn reg_dword(subkey: &str, name: &str) -> Option<u32> {
    let sub = wide(subkey);
    let name = wide(name);
    let mut data: u32 = 0;
    let mut size = 4u32;
    // SAFETY: all pointers refer to live locals; `size` matches the DWORD buffer.
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            sub.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&mut data as *mut u32).cast(),
            &mut size,
        )
    };
    (rc == 0).then_some(data)
}

/// Pure decision from the recycle bin settings of a volume (all sizes in bytes).
/// `nuke`: "delete immediately" is set; `max_capacity`: configured limit (default 10 % of the volume).
pub(crate) fn fits_in_bin(
    item_size: u64,
    nuke: bool,
    max_capacity: Option<u64>,
    volume_total: u64,
) -> bool {
    if nuke {
        return false;
    }
    let limit = max_capacity.unwrap_or(volume_total / 10);
    limit > 0 && item_size <= limit
}

/// Size of a file or tree, stopping early once `cap` is exceeded. Unreadable parts count as
/// "too large" (`u64::MAX`), because we cannot prove they fit.
pub(crate) fn tree_size(path: &Path, cap: u64) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![path.to_path_buf()];
    while let Some(p) = stack.pop() {
        let Ok(md) = std::fs::symlink_metadata(&p) else {
            return u64::MAX;
        };
        if md.is_dir() && !md.file_type().is_symlink() {
            let Ok(rd) = std::fs::read_dir(&p) else {
                return u64::MAX;
            };
            for e in rd {
                match e {
                    Ok(e) => stack.push(e.path()),
                    Err(_) => return u64::MAX,
                }
            }
        } else {
            total = total.saturating_add(md.len());
            if total > cap {
                return total;
            }
        }
    }
    total
}

/// `Ok` only if the bin will certainly take `path` (absolute, existing); otherwise the reason.
pub fn check(path: &Path) -> Result<(), String> {
    let s = path.as_os_str().to_string_lossy().into_owned();
    if s.starts_with(r"\\?\UNC\") || (s.starts_with(r"\\") && !s.starts_with(r"\\?\")) {
        return Err("network path has no recycle bin".into());
    }
    let local = s.strip_prefix(r"\\?\").unwrap_or(&s);
    let mut chars = local.chars();
    let drive_form =
        chars.next().is_some_and(|c| c.is_ascii_alphabetic()) && chars.next() == Some(':');
    if !drive_form {
        return Err("path form not recognised".into());
    }
    let w = wide(local);
    let mut root = [0u16; 261];
    // SAFETY: buffers are live and their lengths are passed.
    if unsafe { GetVolumePathNameW(w.as_ptr(), root.as_mut_ptr(), root.len() as u32) } == 0 {
        return Err("volume of the path unknown".into());
    }
    let rootw = wide(&from_wide(&root));
    // SAFETY: NUL-terminated string.
    if unsafe { GetDriveTypeW(rootw.as_ptr()) } != DRIVE_FIXED {
        return Err("drive is not a fixed local drive (no recycle bin)".into());
    }
    let mut vol = [0u16; 64];
    // SAFETY: as above.
    if unsafe { GetVolumeNameForVolumeMountPointW(rootw.as_ptr(), vol.as_mut_ptr(), 64) } == 0 {
        return Err("volume name unknown".into());
    }
    let vol_s = from_wide(&vol);
    let guid = vol_s
        .find('{')
        .zip(vol_s.find('}'))
        .map(|(a, b)| vol_s[a..=b].to_owned())
        .ok_or("volume id unknown")?;
    let vkey = format!(r"{BITBUCKET}\Volume\{guid}");
    let nuke = reg_dword(&vkey, "NukeOnDelete")
        .or_else(|| reg_dword(BITBUCKET, "NukeOnDelete"))
        .unwrap_or(0)
        != 0;
    let max_capacity = reg_dword(&vkey, "MaxCapacity")
        .or_else(|| reg_dword(BITBUCKET, "MaxCapacity"))
        .map(|mb| u64::from(mb) * 1024 * 1024);
    let mut total: u64 = 0;
    // SAFETY: only the total-bytes out pointer is given; the others may be null.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            rootw.as_ptr(),
            std::ptr::null_mut(),
            &mut total,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err("volume size unknown".into());
    }
    let cap = max_capacity.unwrap_or(total / 10);
    let size = tree_size(Path::new(local), cap);
    if fits_in_bin(size, nuke, max_capacity, total) {
        Ok(())
    } else if nuke {
        Err("recycle bin is set to delete immediately".into())
    } else {
        Err("item is too large for the recycle bin (or its size is unknown)".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decision() {
        let gb = 1u64 << 30;
        assert!(fits_in_bin(1, false, None, 100 * gb));
        assert!(!fits_in_bin(1, true, Some(gb), 100 * gb));
        assert!(!fits_in_bin(11 * gb, false, None, 100 * gb));
        assert!(fits_in_bin(5 * gb, false, Some(6 * gb), 100 * gb));
        assert!(!fits_in_bin(7 * gb, false, Some(6 * gb), 100 * gb));
        assert!(!fits_in_bin(u64::MAX, false, None, 100 * gb));
        assert!(!fits_in_bin(0, false, Some(0), 0));
    }

    #[test]
    fn unc_is_refused() {
        assert!(check(Path::new(r"\\server\share\f.txt")).is_err());
        assert!(check(Path::new(r"\\?\UNC\server\share\f.txt")).is_err());
    }

    #[test]
    fn tree_size_counts_and_caps() {
        let d = tangram_testutil::TestDir::new("fs-trashsize");
        std::fs::create_dir_all(d.join("sub")).unwrap();
        std::fs::write(d.join("a"), [0u8; 10]).unwrap();
        std::fs::write(d.join("sub").join("b"), [0u8; 5]).unwrap();
        assert_eq!(tree_size(&d, u64::MAX), 15);
        assert!(tree_size(&d, 8) > 8);
    }
}
