//! Small platform helpers: shared file opening, file identity, recycle bin.

use std::fs::File;
use std::io;
use std::path::Path;

/// Identity of a file on its volume (Windows: volume serial + file index; Unix: device + inode).
/// Changes when a file is replaced (log rotation), stays when it is only appended to or truncated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileId(pub u64, pub u64);

/// Open for reading without blocking other writers, renamers or deleters.
/// Windows: `FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE`.
pub fn open_shared(path: &Path) -> io::Result<File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.share_mode(0x1 | 0x2 | 0x4);
    }
    opts.open(path)
}

#[cfg(windows)]
pub fn file_id(file: &File) -> Option<FileId> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    // SAFETY: the handle is valid for the lifetime of `file`; `info` is a plain out-struct.
    unsafe {
        let mut info: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
        if GetFileInformationByHandle(file.as_raw_handle() as _, &mut info) == 0 {
            return None;
        }
        Some(FileId(
            u64::from(info.dwVolumeSerialNumber),
            (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
        ))
    }
}

#[cfg(unix)]
pub fn file_id(file: &File) -> Option<FileId> {
    use std::os::unix::fs::MetadataExt;
    let m = file.metadata().ok()?;
    Some(FileId(m.dev(), m.ino()))
}

#[cfg(not(any(windows, unix)))]
pub fn file_id(_file: &File) -> Option<FileId> {
    None
}

/// Why `move_to_trash` did nothing or failed.
#[derive(Debug)]
pub enum TrashError {
    /// No trash can take the item; nothing was changed.
    Unsupported(String),
    /// The trash exists but the operation failed.
    Failed(String),
}

/// Move `path` (absolute) into the recycle bin with undo support. Never deletes permanently:
/// where the bin cannot take the item, `TrashError::Unsupported` is returned before anything happens.
#[cfg(windows)]
pub fn move_to_trash(path: &Path) -> Result<(), TrashError> {
    use std::os::windows::ffi::OsStrExt;
    crate::trash_win::check(path).map_err(TrashError::Unsupported)?;
    use windows_sys::Win32::UI::Shell::{
        FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, SHFILEOPSTRUCTW,
        SHFileOperationW,
    };
    // The shell API needs a double-NUL terminated list and no `\\?\` prefix.
    let s = path.as_os_str().to_string_lossy();
    let s = s.strip_prefix(r"\\?\").unwrap_or(&s);
    let mut wide: Vec<u16> = std::ffi::OsStr::new(s).encode_wide().collect();
    wide.push(0);
    wide.push(0);
    // SAFETY: `op` only points to `wide`, which outlives the call; unused pointers are null.
    let rc = unsafe {
        let mut op: SHFILEOPSTRUCTW = std::mem::zeroed();
        op.wFunc = FO_DELETE;
        op.pFrom = wide.as_ptr();
        op.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT) as _;
        let rc = SHFileOperationW(&mut op);
        if rc == 0 && op.fAnyOperationsAborted != 0 {
            -1
        } else {
            rc
        }
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(TrashError::Failed(format!(
            "SHFileOperationW failed with code {rc:#x}"
        )))
    }
}

/// Freedesktop trash of the entry's volume (home trash or `.Trash-<uid>`; otherwise `Unsupported`).
#[cfg(unix)]
pub fn move_to_trash(path: &Path) -> Result<(), TrashError> {
    crate::trash_unix::move_to_trash(path)
}

#[cfg(not(any(windows, unix)))]
pub fn move_to_trash(_path: &Path) -> Result<(), TrashError> {
    Err(TrashError::Unsupported("no trash on this platform".into()))
}
