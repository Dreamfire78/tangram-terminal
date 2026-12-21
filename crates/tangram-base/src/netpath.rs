//! Whether a local path leads to another computer, decided from the text (plus the drive table and the link
//! targets of local folders), never by opening the path: opening `\\server\share\x` makes Windows sign in to that
//! server with the account of the user (SMB/NTLM, WebDAV for `\\server@SSL\…`).
//!
//! One place for the app (`tt view`, OSC 7, folders of widgets, the import preview) and for `tangram-ssh` (key
//! files of connections from a team file or an import).

/// Where an allowed path points to (lexically).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathKind {
    /// An absolute path on a drive (`C:\…`, `\\?\C:\…`) or, on Unix, any absolute path.
    Local,
    /// A UNC path (`\\server\share\…`, `\\?\UNC\server\share\…`, `//server/share`).
    Unc,
}

/// Why [`path_kind`] refuses a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathProblem {
    /// Empty or with a NUL character.
    Invalid,
    /// A device path (`\\.\…`, `\\?\` without a drive or `UNC`, the `pipe`/`mailslot` shares of a server).
    Device,
    /// Not absolute (`relative\x`, `\rooted`, `C:x`).
    NotAbsolute,
    /// A UNC path without server or share (`\\server`).
    IncompleteUnc,
}

/// Checks without touching the disk: absolute, no device path. UNC paths are allowed.
pub fn path_kind(path: &str) -> Result<PathKind, PathProblem> {
    if path.is_empty() || path.contains('\0') {
        return Err(PathProblem::Invalid);
    }
    #[cfg(windows)]
    {
        // Windows takes `/` as a separator too (also in `//./x` and `//?/x`).
        let s = path.replace('/', "\\");
        if let Some(rest) = s.strip_prefix(r"\\") {
            if let Some(v) = rest.strip_prefix(r"?\") {
                if v.len() >= 4 && v.is_char_boundary(4) && v[..4].eq_ignore_ascii_case(r"UNC\") {
                    return unc_kind(&v[4..]);
                }
                let b = v.as_bytes();
                if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\' {
                    return Ok(PathKind::Local);
                }
                return Err(PathProblem::Device);
            }
            if rest == "." || rest.starts_with(r".\") || rest.starts_with('?') {
                return Err(PathProblem::Device);
            }
            return unc_kind(rest);
        }
    }
    if !std::path::Path::new(path).is_absolute() {
        return Err(PathProblem::NotAbsolute);
    }
    Ok(PathKind::Local)
}

/// `rest`: what follows `\\` (or `\\?\UNC\`): `server\share[\…]`.
#[cfg(windows)]
fn unc_kind(rest: &str) -> Result<PathKind, PathProblem> {
    let mut parts = rest.split('\\');
    let server = parts.next().unwrap_or_default();
    let share = parts.next().unwrap_or_default();
    if server.is_empty() || share.is_empty() {
        return Err(PathProblem::IncompleteUnc);
    }
    // `\\?\UNC\.\x` and the named pipes and mailslots of a server are no folders.
    if server == "."
        || server == "?"
        || share.eq_ignore_ascii_case("pipe")
        || share.eq_ignore_ascii_case("mailslot")
    {
        return Err(PathProblem::Device);
    }
    Ok(PathKind::Unc)
}

/// The server of a UNC path (`\\srv\share` -> `srv`); `None` for other paths.
pub fn server_of(path: &str) -> Option<String> {
    if path_kind(path).ok()? != PathKind::Unc {
        return None;
    }
    let s = path.replace('/', "\\");
    let rest = s.strip_prefix(r"\\")?;
    let rest = match rest.strip_prefix(r"?\") {
        Some(v) => v.get(4..)?,
        None => rest,
    };
    rest.split('\\').next().map(str::to_owned)
}

/// Whether the drive of a local path is a network drive (`X:\…` with `DRIVE_REMOTE`; `GetDriveTypeW`, no access
/// to the path). Always `false` on Unix (network mounts cannot be told apart there without touching them).
#[cfg(windows)]
pub fn is_remote_drive(path: &str) -> bool {
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    /// `GetDriveTypeW`: a network drive (`DRIVE_REMOTE`, WindowsProgramming).
    const DRIVE_REMOTE: u32 = 4;
    let p = path.strip_prefix(r"\\?\").unwrap_or(path);
    let b = p.as_bytes();
    if b.len() < 2 || !b[0].is_ascii_alphabetic() || b[1] != b':' {
        return false;
    }
    let root = crate::wide::wide(format!("{}:\\", char::from(b[0])));
    // SAFETY: NUL-terminated root path.
    unsafe { GetDriveTypeW(root.as_ptr()) == DRIVE_REMOTE }
}

/// No network drives are detected on Unix.
#[cfg(not(windows))]
pub fn is_remote_drive(_path: &str) -> bool {
    false
}

/// Whether an allowed path leads to another computer: a UNC path, or a drive letter that is a network drive
/// (`remote_drive`, injectable for tests), or a local folder on the way that is a link to such a place. Refused
/// paths ([`path_kind`]) are `false`: callers that must not open them check that first.
pub fn is_network_with(path: &str, remote_drive: &dyn Fn(&str) -> bool) -> bool {
    match path_kind(path) {
        Ok(PathKind::Unc) => true,
        Ok(PathKind::Local) => remote_drive(path) || reaches_network(path, remote_drive),
        Err(_) => false,
    }
}

/// [`is_network_with`] with the real drive table.
pub fn is_network(path: &str) -> bool {
    is_network_with(path, &is_remote_drive)
}

/// Whether a path is certainly on this computer: an absolute local path ([`PathKind::Local`]) that does not lead
/// to another computer ([`is_network_with`]). Everything else (UNC, device paths, relative paths, whose folder is
/// not known) is not.
pub fn is_plain_local_with(path: &str, remote_drive: &dyn Fn(&str) -> bool) -> bool {
    path_kind(path) == Ok(PathKind::Local) && !is_network_with(path, remote_drive)
}

/// [`is_plain_local_with`] with the real drive table.
pub fn is_plain_local(path: &str) -> bool {
    is_plain_local_with(path, &is_remote_drive)
}

/// The spelling of a path used to remember a decision about it: on Windows `/` as `\`, `\\?\UNC\srv\x` as
/// `\\srv\x`, `\\?\C:\x` as `C:\x`, all in lower case (Windows compares paths without case). Unchanged on Unix.
pub fn compare_key(path: &str) -> String {
    #[cfg(windows)]
    {
        let s = path.trim().replace('/', "\\");
        let s = match s.strip_prefix(r"\\?\") {
            Some(v)
                if v.len() >= 4
                    && v.is_char_boundary(4)
                    && v[..4].eq_ignore_ascii_case(r"UNC\") =>
            {
                format!(r"\\{}", &v[4..])
            }
            Some(v) if v.as_bytes().get(1) == Some(&b':') => v.to_owned(),
            _ => s,
        };
        s.to_lowercase()
    }
    #[cfg(not(windows))]
    {
        path.to_owned()
    }
}

// ----- links ---------------------------------------------------------------------------------------------------
//
// A local folder that is a link to `\\server\share` counts like the UNC path itself. Only the link is read
// (`symlink_metadata`, `read_link`: the stored target text), never the target, so a server that does not answer
// cannot block anything. Windows only.

/// How many links in a row are followed (a link whose target is a link ...).
#[cfg(windows)]
const MAX_HOPS: usize = 8;

/// Whether `path` or one of its parent folders is a link that leads to a network location (a UNC path, or a drive
/// for which `remote_drive` says "network").
#[cfg(windows)]
pub fn reaches_network(path: &str, remote_drive: &dyn Fn(&str) -> bool) -> bool {
    reaches(std::path::Path::new(path), remote_drive, 0)
}

/// No links to network locations are detected on Unix.
#[cfg(not(windows))]
pub fn reaches_network(_path: &str, _remote_drive: &dyn Fn(&str) -> bool) -> bool {
    false
}

#[cfg(windows)]
fn reaches(path: &std::path::Path, remote_drive: &dyn Fn(&str) -> bool, hops: usize) -> bool {
    use std::os::windows::fs::MetadataExt;
    if hops > MAX_HOPS {
        // A chain this long (or a loop) is not trusted.
        return true;
    }
    for dir in path.ancestors() {
        // `symlink_metadata` does not follow the link, so it never reaches the target.
        let Ok(meta) = std::fs::symlink_metadata(dir) else {
            continue;
        };
        const REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & REPARSE_POINT == 0 {
            continue;
        }
        let Ok(target) = std::fs::read_link(dir) else {
            continue;
        };
        let target = normalize_target(&target.to_string_lossy());
        if target.starts_with(r"\\") || remote_drive(&target) {
            return true;
        }
        let t = std::path::Path::new(&target);
        if t.is_absolute() && reaches(t, remote_drive, hops + 1) {
            return true;
        }
    }
    false
}

/// The target text of a link in the usual form: NT prefixes of junction targets (`\??\C:\x`,
/// `\??\UNC\srv\share`, `\\?\UNC\srv\share`) removed, UNC targets as `\\srv\share`.
#[cfg(any(windows, test))]
fn normalize_target(raw: &str) -> String {
    let s = raw.replace('/', "\\");
    let s = match s.strip_prefix(r"\??\").or_else(|| s.strip_prefix(r"\\?\")) {
        Some(rest) => rest.to_owned(),
        None => s,
    };
    match s.get(..4) {
        Some(p) if p.eq_ignore_ascii_case(r"UNC\") => format!(r"\\{}", &s[4..]),
        _ => s,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nt_prefixes_are_removed() {
        assert_eq!(normalize_target(r"\??\UNC\srv\share"), r"\\srv\share");
        assert_eq!(normalize_target(r"\\?\UNC\srv\share\x"), r"\\srv\share\x");
        assert_eq!(normalize_target(r"\??\C:\data"), r"C:\data");
        assert_eq!(normalize_target(r"\\?\C:\data"), r"C:\data");
        assert_eq!(normalize_target(r"\\srv\share"), r"\\srv\share");
        assert_eq!(normalize_target(r"D:\x"), r"D:\x");
    }

    #[cfg(windows)]
    #[test]
    fn key_file_spellings_of_other_computers_are_not_plain_local() {
        // Like the real check: the drive letter after an optional `\\?\`.
        let drives = |p: &str| p.trim_start_matches(r"\\?\").starts_with("Z:");
        for p in [
            r"\\srv\share\k",
            "//srv/share/k",
            r"\\?\UNC\srv\share\k",
            r"\\srv@SSL\x\k",
            r"\\srv@SSL@443\x\k",
            r"Z:\keys\k",
            r"\\?\Z:\keys\k",
            // Device paths and the pipes of a server are refused by `path_kind`, but they are no local files.
            r"\\srv\pipe\k",
            r"\\.\UNC\srv\share\k",
            r"\\?\GLOBALROOT\x",
            // The folder a relative path is taken from is not known.
            r"keys\k",
            "",
        ] {
            assert!(!is_plain_local_with(p, &drives), "{p}");
        }
        for p in [r"C:\Keys\k", r"\\?\C:\Keys\k", r"c:/keys/k"] {
            assert!(is_plain_local_with(p, &drives), "{p}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn absolute_paths_are_plain_local_on_unix() {
        assert!(is_plain_local_with("/home/u/.ssh/k", &|_| false));
        assert!(!is_plain_local_with("keys/k", &|_| false));
    }

    #[cfg(windows)]
    #[test]
    fn compare_keys_ignore_spelling() {
        let k = compare_key(r"\\Srv\Share\K");
        assert_eq!(compare_key("//srv/share/k"), k);
        assert_eq!(compare_key(r"\\?\UNC\SRV\share\k"), k);
        assert_ne!(compare_key(r"\\srv\share\k2"), k);
        assert_eq!(compare_key(r"\\?\C:\Keys\k"), compare_key(r"c:\keys\K"));
    }

    #[test]
    fn servers_of_unc_paths() {
        #[cfg(windows)]
        {
            assert_eq!(server_of(r"\\srv\share\x").as_deref(), Some("srv"));
            assert_eq!(server_of(r"\\?\UNC\srv\share").as_deref(), Some("srv"));
            assert_eq!(server_of(r"\\srv@SSL\x\k").as_deref(), Some("srv@SSL"));
            assert_eq!(server_of(r"C:\x"), None);
        }
        assert_eq!(server_of("relative"), None);
    }
}
