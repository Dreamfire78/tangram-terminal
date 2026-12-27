//! Error logs in the state folder (release builds have no console):
//! - `crash.log`: every panic (time, thread, location, message, backtrace);
//! - `gpu-errors.log`: wgpu errors that would otherwise panic (see [`install_gpu_error_handler`]).
//! - `tt-switch.log`: why no password was inserted for `tt sudo` / `tt su` (`tt_password.rs`; never the password).
//!
//! The files are appended to and start over once they grow past [`LOG_CAP`].

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use crate::persist::{LocalTime, local_now};

/// A log file larger than this is started anew before the next entry.
const LOG_CAP: u64 = 1024 * 1024;

/// GPU errors written per run; a broken frame could otherwise repeat one every frame.
const GPU_ERRORS_PER_RUN: u32 = 20;

/// The header line of a log entry: `=== 27.11. 17:03 (unix 1795...) ===`.
fn header(t: LocalTime, unix: u64, what: &str) -> String {
    format!(
        "=== {:02}.{:02}. {:02}:{:02} (unix {unix}) {what} ===\n",
        t.day, t.month, t.hour, t.minute
    )
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Whether a log of `len` bytes is started anew before the next entry.
fn starts_over(len: Option<u64>) -> bool {
    len.is_some_and(|l| l > LOG_CAP)
}

/// Appends `text` to the log at `path` (best effort: errors are ignored, there is nowhere to
/// report them).
fn append(path: &Path, text: &str) {
    let len = std::fs::metadata(path).ok().map(|m| m.len());
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true);
    if starts_over(len) {
        opts.write(true).truncate(true);
    } else {
        opts.append(true);
    }
    // A log of the program's own: only for the user on Unix (a new file gets 0600; Windows: the profile protects it).
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    if let Ok(mut f) = opts.open(path) {
        let _ = f.write_all(text.as_bytes());
    }
}

/// Appends one line about `what` to the log at `path`.
pub fn note(path: &Path, what: &str) {
    append(path, &header(local_now(), unix_now(), what));
}

/// Every panic is written to `path` (`<state>\crash.log`), then the default hook runs.
/// The session itself is saved at the end of every frame that changed it (persist.rs), so a
/// restart after a crash restores the windows, tabs and blocks of the last frame.
pub fn install_panic_log(path: PathBuf) {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current().name().unwrap_or("?").to_owned();
        let bt = std::backtrace::Backtrace::force_capture();
        let what = format!("panic in thread {thread}");
        append(
            &path,
            &format!("{}{info}\n{bt}\n", header(local_now(), unix_now(), &what)),
        );
        default(info);
    }));
}

/// Text for the `n`-th GPU error of this run (counting from 1), `None` once enough were written.
fn gpu_entry(n: u32, t: LocalTime, unix: u64, error: &str) -> Option<String> {
    match n {
        0 => None,
        n if n <= GPU_ERRORS_PER_RUN => Some(format!("{}{error}\n", header(t, unix, "wgpu"))),
        n if n == GPU_ERRORS_PER_RUN + 1 => Some(format!(
            "{}further wgpu errors of this run are not written\n",
            header(t, unix, "wgpu")
        )),
        _ => None,
    }
}

/// wgpu's default reaction to an error it has no one to report to is a panic, which ends the
/// program with all its shells. That panic used to crash the program (`Surface::configure` with a
/// window larger than the GPU allows). Window sizes are kept in range (winguard.rs); should
/// anything else still fail, the error is logged and the program keeps running – a frame may
/// be missing, but the sessions survive. Debug builds still panic, so bugs stay visible.
pub fn install_gpu_error_handler(cc: &eframe::CreationContext<'_>, path: PathBuf) {
    let Some(rs) = cc.wgpu_render_state.as_ref() else {
        return;
    };
    let count = AtomicU32::new(0);
    rs.device.on_uncaptured_error(Arc::new(move |error| {
        let n = count.fetch_add(1, Ordering::Relaxed).saturating_add(1);
        if let Some(text) = gpu_entry(n, local_now(), unix_now(), &error.to_string()) {
            append(&path, &text);
        }
        if cfg!(debug_assertions) {
            panic!("wgpu error: {error}");
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: LocalTime = LocalTime {
        day: 7,
        month: 3,
        hour: 9,
        minute: 5,
    };

    #[test]
    fn header_has_date_time_and_unix_seconds() {
        assert_eq!(
            header(T, 42, "panic in thread main"),
            "=== 07.03. 09:05 (unix 42) panic in thread main ===\n"
        );
    }

    #[test]
    fn gpu_entries_are_limited_per_run() {
        assert!(gpu_entry(0, T, 0, "x").is_none());
        assert!(gpu_entry(1, T, 0, "boom").is_some_and(|e| e.ends_with("boom\n")));
        assert!(gpu_entry(GPU_ERRORS_PER_RUN, T, 0, "x").is_some());
        assert!(
            gpu_entry(GPU_ERRORS_PER_RUN + 1, T, 0, "x").is_some_and(|e| e.contains("not written"))
        );
        assert!(gpu_entry(GPU_ERRORS_PER_RUN + 2, T, 0, "x").is_none());
    }

    #[test]
    fn logs_are_appended_and_start_over_when_too_large() {
        assert!(!starts_over(None));
        assert!(!starts_over(Some(LOG_CAP)));
        assert!(starts_over(Some(LOG_CAP + 1)));

        let dir = tangram_testutil::TestDir::new("rs-errlog-test");

        let path = dir.join("append.log");
        let _ = std::fs::remove_file(&path);
        append(&path, "one\n");
        append(&path, "two\n");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "one\ntwo\n");
        // A log is only for the user on Unix (SA-02).
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        // Too large: started anew.
        std::fs::write(&path, vec![b'x'; usize::try_from(LOG_CAP).unwrap() + 1]).unwrap();
        append(&path, "three\n");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "three\n");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
