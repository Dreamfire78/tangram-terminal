//! Measurement aid `TANGRAM_SPIKE_TIMING` (same format as the M0 prototypes, see
//! docs/m0-prototyp.md): once per block, when its first output is visible, a line is appended to
//! `%TEMP%\tangram-spike-timing.log`. Prefix `app`, so M1 can be compared with M0.

use std::io::Write;
use std::sync::OnceLock;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

static START: OnceLock<Instant> = OnceLock::new();
static ENABLED: OnceLock<bool> = OnceLock::new();

/// Call first thing in `main`.
pub fn init() {
    START.get_or_init(Instant::now);
    ENABLED.get_or_init(|| std::env::var_os("TANGRAM_SPIKE_TIMING").is_some());
}

fn enabled() -> bool {
    ENABLED.get().copied().unwrap_or(false)
}

/// Milliseconds since `init`.
fn since_main_ms() -> u128 {
    START.get().map(|s| s.elapsed().as_millis()).unwrap_or(0)
}

/// Formats the log line for a block.
fn line(block: usize, unix_ms: u128, since_main_ms: u128) -> String {
    format!("app block={block} first_output_unix_ms={unix_ms} since_main_ms={since_main_ms}\n")
}

/// Appends the "first output visible" line for block number `block`.
pub fn log_first_output(block: usize) {
    if !enabled() {
        return;
    }
    let unix_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let path = std::env::temp_dir().join("tangram-spike-timing.log");
    let res = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .and_then(|mut f| f.write_all(line(block, unix_ms, since_main_ms()).as_bytes()));
    if let Err(e) = res {
        eprintln!("timing log {}: {e}", path.display());
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn line_format() {
        assert_eq!(
            super::line(2, 1_700_000_000_123, 456),
            "app block=2 first_output_unix_ms=1700000000123 since_main_ms=456\n"
        );
    }
}
