//! Diagnostic trace of the keyboard path of RDP blocks, for finding lost or misrouted keys: set
//! `TANGRAM_RDP_TRACE` to a file path and these are appended there with a millisecond time stamp:
//! - the key capture of `rdpkeys.rs`: armed, ended (and why a focused RDP block is not captured);
//! - every key message the message hook sees: captured (with the number of session events) or passed;
//! - per frame, the key, text and pointer-press events egui got and the block that had the focus then, and which
//!   block a pointer press focused;
//! - keys and text an RDP block sent on the egui path, and the mouse buttons it sent to the session.
//!
//! Never key contents: only kinds (press, release), counts and window handles. Off (one relaxed load per call
//! site) unless the variable is set when the program starts.

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

static ON: AtomicBool = AtomicBool::new(false);
static SINK: OnceLock<(Instant, Mutex<std::fs::File>)> = OnceLock::new();
/// The last text given to [`changed`].
static LAST: Mutex<String> = Mutex::new(String::new());

/// Opens the trace file if `TANGRAM_RDP_TRACE` is set (call once at start).
pub fn init() {
    let Some(path) = std::env::var_os("TANGRAM_RDP_TRACE") else {
        return;
    };
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path);
    if let Ok(f) = file
        && SINK.set((Instant::now(), Mutex::new(f))).is_ok()
    {
        ON.store(true, Ordering::Relaxed);
    }
}

/// Whether the trace is on.
pub fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

/// One trace line: time since start (ms, one decimal) and the text.
fn format_line(ms: f64, text: &str) -> String {
    format!("{ms:10.1} {text}")
}

/// Appends one line (best effort).
pub fn line(args: std::fmt::Arguments<'_>) {
    if let Some((start, file)) = SINK.get() {
        let text = format_line(start.elapsed().as_secs_f64() * 1000.0, &args.to_string());
        let mut f = file.lock().unwrap_or_else(|p| p.into_inner());
        let _ = writeln!(f, "{text}");
    }
}

/// Whether `text` differs from the text of the previous call (and remembers it).
fn differs(last: &mut String, text: &str) -> bool {
    if last == text {
        return false;
    }
    last.clear();
    last.push_str(text);
    true
}

/// Appends `text` only if it differs from the text of the previous call (state that is checked every frame).
pub fn changed(text: String) {
    if !on() {
        return;
    }
    let mut last = LAST.lock().unwrap_or_else(|p| p.into_inner());
    if differs(&mut last, &text) {
        drop(last);
        line(format_args!("{text}"));
    }
}

/// `rdp_trace!("capture armed hwnd={}", h)`: a trace line, formatted only while the trace is on.
macro_rules! rdp_trace {
    ($($arg:tt)*) => {
        if $crate::rdptrace::on() {
            $crate::rdptrace::line(format_args!($($arg)*));
        }
    };
}
pub(crate) use rdp_trace;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_carry_the_time_in_milliseconds() {
        assert_eq!(
            format_line(12.345, "capture armed"),
            "      12.3 capture armed"
        );
    }

    #[test]
    fn only_a_changed_state_is_written_again() {
        let mut last = String::new();
        assert!(differs(&mut last, "a"));
        assert!(!differs(&mut last, "a"));
        assert!(differs(&mut last, "b"));
        assert!(differs(&mut last, "a"));
    }
}
