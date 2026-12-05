//! What the directory block asks the system to do: show an entry in the file manager, open a
//! file with its default program, and whether the recycle bin can take an entry.

use std::path::Path;

use tangram_i18n::{Text, t};

/// Opens the file manager with `path` selected. Windows: `explorer /select`; Unix: the
/// containing folder with `xdg-open` (not tested before the Linux port, M9).
pub(crate) fn show_in_file_manager(path: &str) -> Result<(), Text> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // explorer parses its own command line: the path is quoted as a whole after the comma.
        std::process::Command::new("explorer.exe")
            .raw_arg(format!("/select,\"{path}\""))
            .spawn()
            .map(|_| ())
            .map_err(t::dir::explorer_failed)
    }
    #[cfg(unix)]
    {
        // Launches a local program: the host's path rules apply.
        let dir = tangram_fs::parent(path).unwrap_or_else(|| path.to_owned());
        std::process::Command::new("xdg-open")
            .arg(&dir)
            .spawn()
            .map(|_| ())
            .map_err(t::dir::filemanager_failed)
    }
}

/// Opens `path` with the program the system has for it (only on the user's request).
pub(crate) fn open_with_default(path: &str) -> Result<(), Text> {
    crate::menu::open_path(Path::new(path))
}

/// Whether moving `path` to the recycle bin keeps it recoverable. Windows: only on local fixed
/// drives; on network drives, UNC paths and removable drives the shell would delete the entry
/// for good without asking, so the block asks separately before deleting there. Elsewhere the
/// trash itself reports when it cannot take an entry. May touch the drive: call it from a
/// worker thread.
pub(crate) fn trash_available(path: &str) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
        /// `DRIVE_FIXED` (WindowsProgramming; not worth another feature of windows-sys).
        const DRIVE_FIXED: u32 = 3;
        let Some(root) = drive_root(path) else {
            return false;
        };
        let wide: Vec<u16> = std::ffi::OsStr::new(&root)
            .encode_wide()
            .chain([0])
            .collect();
        // SAFETY: `wide` is a NUL-terminated string that outlives the call.
        let kind = unsafe { GetDriveTypeW(wide.as_ptr()) };
        kind == DRIVE_FIXED
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        true
    }
}

/// `C:\` of a path on a drive letter; `None` for UNC and other forms.
#[cfg_attr(not(windows), allow(dead_code))]
fn drive_root(path: &str) -> Option<String> {
    let p = path.strip_prefix(r"\\?\").unwrap_or(path);
    let mut chars = p.chars();
    let letter = chars.next().filter(char::is_ascii_alphabetic)?;
    (chars.next() == Some(':')).then(|| format!("{letter}:\\"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drive_roots() {
        assert_eq!(drive_root("C:\\Users\\x").as_deref(), Some("C:\\"));
        assert_eq!(drive_root("d:").as_deref(), Some("d:\\"));
        assert_eq!(drive_root(r"\\?\C:\x").as_deref(), Some("C:\\"));
        assert_eq!(drive_root(r"\\server\share\x"), None);
        assert_eq!(drive_root(r"\\?\UNC\server\share"), None);
        assert_eq!(drive_root("/home/x"), None);
    }

    #[cfg(windows)]
    #[test]
    fn network_paths_have_no_recycle_bin() {
        assert!(!trash_available(r"\\server\share\file.txt"));
        // The temp folder is on a local fixed drive on the test machines.
        let tmp = std::env::temp_dir();
        assert!(trash_available(&tmp.to_string_lossy()));
    }
}
