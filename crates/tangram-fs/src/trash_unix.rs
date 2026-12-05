//! Freedesktop.org trash (home trash only). Compiled on Unix only.
//!
//! Files on another filesystem than `$XDG_DATA_HOME` are not copied (error); the caller may then offer permanent
//! deletion explicitly. The deletion date is written in UTC (the spec asks for local time; the offset is not
//! available without extra dependencies).

use std::fs;
use std::path::{Path, PathBuf};

use crate::sys::TrashError;

fn trash_root() -> Option<PathBuf> {
    let base = match std::env::var_os("XDG_DATA_HOME") {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        _ => PathBuf::from(std::env::var_os("HOME")?).join(".local/share"),
    };
    Some(base.join("Trash"))
}

/// Percent-encode a path for the `Path=` key (keeps `/` and unreserved characters).
pub(crate) fn percent_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `YYYY-MM-DDThh:mm:ss` from Unix seconds (UTC).
pub(crate) fn iso_datetime(secs: u64) -> String {
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    // Civil-from-days (Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// Move `path` (absolute) into the home trash. `Unsupported` means the trash cannot take the item (no home,
/// trash not writable, other filesystem) and nothing was changed; `Failed` means the move itself failed for
/// another reason (e.g. no permission on the parent directory), also without changes.
pub fn move_to_trash(path: &Path) -> Result<(), TrashError> {
    let unsupported = |m: String| TrashError::Unsupported(m);
    let root = trash_root().ok_or_else(|| unsupported("no home directory".into()))?;
    let files = root.join("files");
    let info = root.join("info");
    fs::create_dir_all(&files).map_err(|e| unsupported(format!("trash not usable: {e}")))?;
    fs::create_dir_all(&info).map_err(|e| unsupported(format!("trash not usable: {e}")))?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or_else(|| unsupported("no file name".into()))?;
    // Find a free name.
    let mut candidate = name.clone();
    let mut n = 1;
    while files.join(&candidate).symlink_metadata().is_ok()
        || info.join(format!("{candidate}.trashinfo")).exists()
    {
        n += 1;
        candidate = format!("{name}.{n}");
    }
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let info_path = info.join(format!("{candidate}.trashinfo"));
    let content = format!(
        "[Trash Info]\nPath={}\nDeletionDate={}\n",
        percent_encode(&path.to_string_lossy()),
        iso_datetime(secs)
    );
    fs::write(&info_path, content).map_err(|e| unsupported(format!("trash not usable: {e}")))?;
    if let Err(e) = fs::rename(path, files.join(&candidate)) {
        let _ = fs::remove_file(&info_path);
        return Err(if e.kind() == std::io::ErrorKind::CrossesDevices {
            unsupported(format!("cannot move to trash (other filesystem): {e}"))
        } else {
            TrashError::Failed(format!("cannot move to trash: {e}"))
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoding_and_date() {
        assert_eq!(percent_encode("/a b/ä"), "/a%20b/%C3%A4");
        assert_eq!(iso_datetime(0), "1970-01-01T00:00:00");
        assert_eq!(iso_datetime(1_700_000_000), "2023-11-14T22:13:20");
    }
}
