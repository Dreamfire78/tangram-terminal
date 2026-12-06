//! Texts and icons of the directory list: size, change time, type, icon per file type and the
//! messages for file errors. The texts are made in the worker thread that lists the directory
//! and resolved in the language of the moment when they are drawn (a switch of the language
//! changes them), so the UI thread only draws.

use std::time::SystemTime;

use tangram_fs::{Entry, EntryKind, ErrorKind, FsError};
use tangram_i18n::{Text, t};

/// "1,2 KB", "12 KB", "3,4 MB" (binary units, one decimal below 10; the decimal separator follows the
/// language).
pub(crate) fn size_text(bytes: u64) -> Text {
    const UNITS: [&str; 5] = ["KB", "MB", "GB", "TB", "PB"];
    if bytes < 1024 {
        return t::dir::size_bytes(bytes);
    }
    let mut v = bytes as f64 / 1024.0;
    let mut unit = 0;
    while v >= 1024.0 && unit + 1 < UNITS.len() {
        v /= 1024.0;
        unit += 1;
    }
    let value = if v < 10.0 {
        Text::decimal((v * 10.0).floor() / 10.0, 1)
    } else {
        Text::decimal(v.floor(), 0)
    };
    t::dir::size_unit(UNITS[unit], value)
}

/// Text of the size column (empty for folders).
pub(crate) fn size_cell(e: &Entry) -> Text {
    if e.is_dir_like() || e.kind == EntryKind::Other {
        Text::data("")
    } else {
        size_text(e.size)
    }
}

/// Date and time of day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DateTime {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
}

/// "29.11.2026 14:03" (German) or "2026-11-29 14:03" (English).
pub(crate) fn date_text(d: DateTime) -> Text {
    t::dir::date(
        format!("{:02}", d.day),
        format!("{:02}", d.hour),
        format!("{:02}", d.minute),
        format!("{:02}", d.month),
        format!("{:04}", d.year),
    )
}

/// The change time as local time (Windows: the system conversion; Unix: the time zone of `tangram_fs::localtime`).
pub(crate) fn modified_cell(time: Option<SystemTime>) -> Text {
    time.and_then(local_time)
        .map(date_text)
        .unwrap_or_else(|| Text::data(""))
}

#[cfg(windows)]
fn local_time(t: SystemTime) -> Option<DateTime> {
    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    // FILETIME: 100 ns steps since 1601-01-01.
    const EPOCH_DIFF_SECS: u64 = 11_644_473_600;
    let d = t.duration_since(SystemTime::UNIX_EPOCH).ok()?;
    let ticks = (d.as_secs() + EPOCH_DIFF_SECS) * 10_000_000 + u64::from(d.subsec_nanos() / 100);
    let ft = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    // SAFETY: both calls only read the given input and write the given output structs.
    unsafe {
        let mut utc: SYSTEMTIME = std::mem::zeroed();
        if FileTimeToSystemTime(&ft, &mut utc) == 0 {
            return None;
        }
        let mut local: SYSTEMTIME = std::mem::zeroed();
        if SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) == 0 {
            return None;
        }
        Some(DateTime {
            year: i64::from(local.wYear),
            month: u32::from(local.wMonth),
            day: u32::from(local.wDay),
            hour: u32::from(local.wHour),
            minute: u32::from(local.wMinute),
        })
    }
}

#[cfg(not(windows))]
fn local_time(t: SystemTime) -> Option<DateTime> {
    let secs = t.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_secs();
    let local = tangram_fs::localtime::to_local_secs(i64::try_from(secs).ok()?);
    Some(utc_time(u64::try_from(local).ok()?))
}

/// Civil date and time of a Unix time as is (H. Hinnant's algorithm); callers shift it to local time first.
#[cfg_attr(windows, allow(dead_code))]
pub(crate) fn utc_time(secs: u64) -> DateTime {
    let days = i64::try_from(secs / 86_400).unwrap_or(0);
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    DateTime {
        year,
        month: month as u32,
        day: day as u32,
        hour: (rem / 3600) as u32,
        minute: (rem % 3600 / 60) as u32,
    }
}

/// Text of the type column.
pub(crate) fn kind_cell(e: &Entry) -> Text {
    match e.kind {
        EntryKind::Dir => t::dir::kind_folder(),
        EntryKind::Symlink if e.target_is_dir => t::dir::kind_link_folder(),
        EntryKind::Symlink => t::dir::kind_link(),
        EntryKind::Other => t::dir::kind_other(),
        EntryKind::File => match e.extension() {
            x if x.is_empty() => t::dir::kind_file(),
            x => t::dir::kind_file_ext(x.to_uppercase()),
        },
    }
}

/// Font Awesome icon of an entry.
pub(crate) fn icon_of(e: &Entry) -> &'static str {
    match e.kind {
        EntryKind::Dir => return "folder",
        EntryKind::Symlink if e.target_is_dir => return "folder-closed",
        EntryKind::Symlink => return "link",
        EntryKind::Other => return "file-circle-question",
        EntryKind::File => {}
    }
    match e.extension().as_str() {
        "txt" | "md" | "log" | "ini" | "cfg" | "conf" | "rtf" => "file-lines",
        "rs" | "py" | "js" | "ts" | "tsx" | "jsx" | "json" | "toml" | "yaml" | "yml" | "sh"
        | "ps1" | "psm1" | "c" | "h" | "cpp" | "hpp" | "cs" | "go" | "java" | "kt" | "html"
        | "htm" | "css" | "xml" | "sql" | "lua" | "rb" | "php" => "file-code",
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "svg" | "webp" | "ico" | "tif" | "tiff" => {
            "file-image"
        }
        "zip" | "7z" | "rar" | "tar" | "gz" | "tgz" | "xz" | "bz2" | "zst" | "cab" => "file-zipper",
        "pdf" => "file-pdf",
        "mp3" | "wav" | "flac" | "ogg" | "m4a" | "aac" | "wma" => "file-audio",
        "mp4" | "mkv" | "avi" | "mov" | "webm" | "wmv" => "file-video",
        "xls" | "xlsx" | "ods" => "file-excel",
        "csv" | "tsv" => "file-csv",
        "doc" | "docx" | "odt" => "file-word",
        "exe" | "dll" | "msi" | "bat" | "cmd" | "com" | "sys" => "gear",
        _ => "file",
    }
}

/// The reason of a failed file operation as a sentence.
pub(crate) fn why_text(e: &FsError) -> Text {
    match e.kind() {
        ErrorKind::NotFound => t::dir::why_not_found(),
        ErrorKind::PermissionDenied => t::dir::why_denied(),
        ErrorKind::AlreadyExists => t::dir::why_exists(),
        ErrorKind::NotADirectory => t::dir::why_not_dir(),
        ErrorKind::IsADirectory => t::dir::why_is_dir(),
        ErrorKind::ReadOnly => t::dir::why_read_only(),
        ErrorKind::InvalidPath => t::dir::why_invalid_path(),
        ErrorKind::Unsupported => t::dir::why_unsupported(),
        ErrorKind::NotEmpty => t::dir::why_not_empty(),
        ErrorKind::Disconnected => t::dir::why_disconnected(),
        ErrorKind::TooLarge | ErrorKind::NotText | ErrorKind::Conflict | ErrorKind::Other => {
            if e.detail().is_empty() {
                t::dir::why_unknown()
            } else {
                // The detail text of the system is shown as it is (not translated, English in the log).
                t::dir::why_detail(e.detail())
            }
        }
    }
}

/// A message for a failed file operation: `what` names it ("The folder cannot be shown").
pub(crate) fn error_text(what: Text, e: &FsError) -> Text {
    t::dir::err(what, why_text(e))
}

/// Several messages below each other (one per line).
pub(crate) fn join_lines(lines: Vec<Text>) -> Text {
    let mut it = lines.into_iter();
    let Some(first) = it.next() else {
        return Text::data("");
    };
    it.fold(first, t::dir::join_lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, kind: EntryKind, size: u64) -> Entry {
        Entry {
            name: name.into(),
            path: format!("C:\\t\\{name}"),
            kind,
            size,
            modified: None,
            hidden: false,
            read_only: false,
            link_target: None,
            target_is_dir: kind == EntryKind::Dir,
            permissions: None,
        }
    }

    use tangram_i18n::Lang::{De, En};

    fn de(t: Text) -> String {
        t.resolve_in(De)
    }

    fn en(t: Text) -> String {
        t.resolve_in(En)
    }

    #[test]
    fn sizes() {
        assert_eq!(de(size_text(0)), "0 B");
        assert_eq!(de(size_text(1023)), "1023 B");
        assert_eq!(de(size_text(1024)), "1,0 KB");
        assert_eq!(en(size_text(1300)), "1.2 KB");
        assert_eq!(de(size_text(1300)), "1,2 KB");
        assert_eq!(de(size_text(12 * 1024 + 900)), "12 KB");
        assert_eq!(de(size_text(3 * 1024 * 1024 + 500_000)), "3,4 MB");
        assert_eq!(en(size_text(5 * 1024u64.pow(4))), "5.0 TB");
        assert_eq!(de(size_cell(&entry("d", EntryKind::Dir, 4096))), "");
    }

    #[test]
    fn dates() {
        // 2026-11-29 14:03 UTC
        let t = utc_time(1_795_960_980);
        assert_eq!(de(date_text(t)), "29.11.2026 14:03");
        assert_eq!(en(date_text(t)), "2026-11-29 14:03");
        assert_eq!(de(date_text(utc_time(0))), "01.01.1970 00:00");
        assert_eq!(de(date_text(utc_time(951_782_400))), "29.02.2000 00:00");
        assert_eq!(de(modified_cell(None)), "");
    }

    #[test]
    fn kinds_and_icons() {
        let k = |name: &str, kind| kind_cell(&entry(name, kind, 1));
        assert_eq!(de(k("a.TXT", EntryKind::File)), "TXT-Datei");
        assert_eq!(en(k("a.TXT", EntryKind::File)), "TXT file");
        assert_eq!(de(k("Makefile", EntryKind::File)), "Datei");
        assert_eq!(en(k(".bashrc", EntryKind::File)), "File");
        assert_eq!(de(k("src", EntryKind::Dir)), "Dateiordner");
        assert_eq!(en(k("src", EntryKind::Dir)), "File folder");
        assert_eq!(icon_of(&entry("src", EntryKind::Dir, 0)), "folder");
        assert_eq!(icon_of(&entry("main.rs", EntryKind::File, 0)), "file-code");
        assert_eq!(icon_of(&entry("x.PNG", EntryKind::File, 0)), "file-image");
        assert_eq!(icon_of(&entry("x.bin", EntryKind::File, 0)), "file");
    }

    #[test]
    fn errors_in_both_languages() {
        let e = FsError::new(ErrorKind::PermissionDenied, "/srv/x", "");
        let t = error_text(t::dir::what_list(), &e);
        assert_eq!(
            t.resolve_in(De),
            "Der Ordner kann nicht angezeigt werden: Kein Zugriff (fehlende Berechtigung)."
        );
        assert_eq!(
            t.resolve_in(En),
            "The folder cannot be shown: No access (missing permission)."
        );
        let e = FsError::new(ErrorKind::Other, "/srv/x", "os error 1231");
        assert!(de(error_text(t::dir::what_path(), &e)).ends_with("Fehler: os error 1231"));
        assert!(en(error_text(t::dir::what_path(), &e)).ends_with("Error: os error 1231"));
        let e = FsError::new(ErrorKind::Other, "/srv/x", "");
        assert_eq!(en(why_text(&e)), "Unknown error.");
    }
}
