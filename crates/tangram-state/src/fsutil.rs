//! Small file helpers: atomic write, UTF-8-safe truncation, process liveness.

use crate::error::{IoAction, StateError};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Path of the temporary file used while writing `target`.
fn tmp_path(target: &Path) -> PathBuf {
    let mut name = target
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(".tmp");
    target.with_file_name(name)
}

/// Writes `data` to `target` atomically: temp file next to it, flush to disk, rename over the
/// target (`std::fs::rename` replaces an existing file on Windows and Unix). On failure the old
/// target is untouched and the temp file is removed.
pub(crate) fn write_atomic(target: &Path, data: &[u8]) -> Result<(), StateError> {
    let tmp = tmp_path(target);
    let result = (|| {
        let mut f = fs::File::create(&tmp).map_err(|e| StateError::io(IoAction::Write, &tmp, e))?;
        f.write_all(data)
            .map_err(|e| StateError::io(IoAction::Write, &tmp, e))?;
        f.sync_all()
            .map_err(|e| StateError::io(IoAction::Write, &tmp, e))?;
        drop(f);
        fs::rename(&tmp, target).map_err(|e| StateError::io(IoAction::RenameTo, target, e))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Keeps the newest part of `text` within `max_bytes`: drops the oldest lines, never splits a
/// UTF-8 character, and starts at a line start whenever the kept part contains a line break.
pub(crate) fn truncate_oldest(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut start = text.len() - max_bytes;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    // Already at a line start (previous byte is a line break)?
    if start == 0 || text.as_bytes()[start - 1] == b'\n' {
        return &text[start..];
    }
    match text[start..].find('\n') {
        Some(nl) if start + nl + 1 < text.len() => &text[start + nl + 1..],
        // No further line break in the kept part: keep the partial line.
        _ => &text[start..],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_keeps_short_text() {
        assert_eq!(truncate_oldest("abc\ndef", 100), "abc\ndef");
    }

    #[test]
    fn truncate_drops_oldest_lines() {
        let t = "line1\nline2\nline3\nline4\n";
        // 10 bytes would start in the middle of line3
        assert_eq!(truncate_oldest(t, 10), "line4\n");
        // exactly at a line start
        assert_eq!(truncate_oldest(t, 18), "line2\nline3\nline4\n");
    }

    #[test]
    fn truncate_is_utf8_safe() {
        let t = "äöü\näöü\näöü\n"; // each line 6 + 1 bytes
        for max in 0..t.len() {
            let r = truncate_oldest(t, max);
            assert!(r.len() <= max);
            assert!(t.ends_with(r));
        }
        assert_eq!(truncate_oldest(t, 9), "äöü\n");
    }

    #[test]
    fn truncate_without_line_break_keeps_tail() {
        let t = "ééééééé"; // 14 bytes
        assert_eq!(truncate_oldest(t, 5), "éé");
    }

    #[test]
    fn atomic_write_replaces_and_leaves_no_tmp() {
        let dir = crate::testutil::TempDir::new();
        let f = dir.path().join("a.txt");
        write_atomic(&f, b"one").unwrap();
        write_atomic(&f, b"two").unwrap();
        assert_eq!(fs::read(&f).unwrap(), b"two");
        assert!(!tmp_path(&f).exists());
    }

    #[test]
    fn atomic_write_failure_cleans_up() {
        let dir = crate::testutil::TempDir::new();
        // The target is a non-empty directory: the rename must fail.
        let target = dir.path().join("t");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("x"), b"x").unwrap();
        assert!(write_atomic(&target, b"data").is_err());
        assert!(!tmp_path(&target).exists());
        assert!(target.join("x").exists());
    }
}
