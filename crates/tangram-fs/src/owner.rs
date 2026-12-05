//! Unix helpers for `write_file`: keep owner, group and extended attributes of the file that is replaced.

use std::fs::{File, Metadata};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
#[cfg(target_os = "linux")]
use std::path::Path;

/// Whether the owner of `md` differs from the effective user. Then a plain "temp file + rename" would change the
/// owner (to us).
pub fn owned_by_someone_else(md: &Metadata) -> bool {
    // SAFETY: geteuid has no preconditions and cannot fail.
    md.uid() != unsafe { libc::geteuid() }
}

pub fn is_root() -> bool {
    // SAFETY: geteuid has no preconditions and cannot fail.
    unsafe { libc::geteuid() == 0 }
}

/// Outcome of [`give_owner`].
#[derive(Debug, PartialEq, Eq)]
pub enum Chown {
    /// Owner and group of `file` are now those of `old` (or already were).
    Done,
    /// We may not hand the file over (EPERM, not root): the caller must write into the old file instead.
    NotPermitted,
}

/// Give the new `file` the owner and group of `old`. As root this always works; as a normal user only the group (to
/// one we belong to) can be set, the owner cannot.
pub fn give_owner(file: &File, old: &Metadata) -> io::Result<Chown> {
    let now = file.metadata()?;
    if now.uid() == old.uid() && now.gid() == old.gid() {
        return Ok(Chown::Done);
    }
    // SAFETY: the descriptor is valid for the lifetime of `file`.
    let rc = unsafe { libc::fchown(file.as_raw_fd(), old.uid(), old.gid()) };
    if rc == 0 {
        return Ok(Chown::Done);
    }
    let e = io::Error::last_os_error();
    if e.raw_os_error() == Some(libc::EPERM) && !is_root() {
        return Ok(Chown::NotPermitted);
    }
    Err(e)
}

/// Copy all extended attributes (POSIX ACLs, SELinux label, capabilities, user.*) from `from` to `to`.
/// Best effort: attributes that cannot be read or set (unsupported file system, missing privilege) are skipped.
#[cfg(target_os = "linux")]
pub fn copy_xattrs(from: &Path, to: &File) {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    // The destination is addressed by its open descriptor: after `fchown` its new owner could swap the path.
    let dst = to.as_raw_fd();
    let Ok(src) = CString::new(from.as_os_str().as_bytes()) else {
        return;
    };
    // SAFETY: valid NUL-terminated path; a null buffer with size 0 only asks for the needed size.
    let need = unsafe { libc::llistxattr(src.as_ptr(), std::ptr::null_mut(), 0) };
    let Ok(need) = usize::try_from(need) else {
        return;
    };
    if need == 0 {
        return;
    }
    let mut names = vec![0u8; need];
    // SAFETY: the buffer is `need` bytes long.
    let got = unsafe { libc::llistxattr(src.as_ptr(), names.as_mut_ptr().cast(), names.len()) };
    let Ok(got) = usize::try_from(got) else {
        return;
    };
    for name in names[..got].split(|b| *b == 0).filter(|n| !n.is_empty()) {
        let Ok(name) = CString::new(name) else {
            continue;
        };
        // SAFETY: as above.
        let size = unsafe { libc::lgetxattr(src.as_ptr(), name.as_ptr(), std::ptr::null_mut(), 0) };
        let Ok(size) = usize::try_from(size) else {
            continue;
        };
        let mut value = vec![0u8; size];
        // SAFETY: the buffer is `size` bytes long.
        let n = unsafe {
            libc::lgetxattr(
                src.as_ptr(),
                name.as_ptr(),
                value.as_mut_ptr().cast(),
                value.len(),
            )
        };
        let Ok(n) = usize::try_from(n) else {
            continue;
        };
        // SAFETY: `value[..n]` is initialised; the name is NUL-terminated, the descriptor is valid. Failure is
        // ignored (best effort).
        unsafe {
            libc::fsetxattr(dst, name.as_ptr(), value.as_ptr().cast(), n, 0);
        }
    }
}

#[cfg(all(unix, not(target_os = "linux")))]
pub fn copy_xattrs(_from: &std::path::Path, _to: &File) {}
