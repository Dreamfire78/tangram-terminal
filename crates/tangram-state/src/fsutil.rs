//! Small file helpers: atomic write, UTF-8-safe truncation.

use crate::error::{IoAction, StateError};
use std::io::Write;
use std::path::Path;
use tangram_base::ReplaceOptions;

/// Writes `data` to `target` atomically ([`tangram_base::replace_file_with`], private: on Unix the file is 0600
/// and new folders 0700; on Windows an existing file keeps its access rights). The data is on disk before the
/// swap; on failure the old target is untouched and the temporary file is removed.
///
/// Errors name the step: writing (and flushing) the data is [`IoAction::Write`], everything after it (the swap)
/// [`IoAction::RenameTo`], both with `target` as the path.
pub(crate) fn write_atomic(target: &Path, data: &[u8]) -> Result<(), StateError> {
    let mut written = false;
    tangram_base::replace_file_with(target, ReplaceOptions::private(), |f| {
        f.write_all(data)?;
        // Flushed here so that a failing flush is reported as writing, as before; the second flush in
        // `replace_file_with` finds nothing left to do.
        f.sync_all()?;
        written = true;
        Ok(())
    })
    .map(|_| ())
    .map_err(|e| {
        let action = if written {
            IoAction::RenameTo
        } else {
            IoAction::Write
        };
        StateError::io(action, target, e)
    })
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
    use std::fs;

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
        let dir = tangram_testutil::TestDir::new("state");
        let f = dir.path().join("a.txt");
        write_atomic(&f, b"one").unwrap();
        write_atomic(&f, b"two").unwrap();
        assert_eq!(fs::read(&f).unwrap(), b"two");
        assert_eq!(tangram_testutil::entries(dir.path()), ["a.txt"]);
    }

    /// A file at the old fixed temporary name (`a.txt.tmp`) is neither used nor removed.
    #[test]
    fn atomic_write_ignores_a_planted_temporary_file() {
        let dir = tangram_testutil::TestDir::new("state");
        let f = dir.path().join("a.txt");
        fs::write(dir.path().join("a.txt.tmp"), b"planted").unwrap();
        write_atomic(&f, b"one").unwrap();
        assert_eq!(fs::read(dir.path().join("a.txt.tmp")).unwrap(), b"planted");
        assert_eq!(
            tangram_testutil::entries(dir.path()),
            ["a.txt", "a.txt.tmp"]
        );
    }

    #[test]
    fn atomic_write_failure_cleans_up() {
        let dir = tangram_testutil::TestDir::new("state");
        // The target is a non-empty directory: the rename must fail.
        let target = dir.path().join("t");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("x"), b"x").unwrap();
        let e = write_atomic(&target, b"data").unwrap_err();
        assert!(
            matches!(
                e,
                StateError::Io {
                    action: IoAction::Write,
                    ..
                }
            ),
            "{e}"
        );
        assert_eq!(tangram_testutil::entries(dir.path()), ["t"]);
        assert!(target.join("x").exists());
    }
}
