//! Helpers shared by the WSL integration tests (each test file includes this with `mod common;`).
#![allow(dead_code)]

use std::time::{Duration, SystemTime};

/// Removes folders `<temp>/<prefix>*` that earlier runs of the same test file left behind (the per-process
/// folder with the test `known_hosts` cannot be removed at the end of a test binary). Only folders of this
/// test's own prefix that were not touched for an hour are removed, so a run in parallel is never affected.
pub fn sweep_stale_dirs(prefix: &str) {
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else {
        return;
    };
    for e in entries.flatten() {
        let name = e.file_name();
        if !name.to_string_lossy().starts_with(prefix) {
            continue;
        }
        let old = e
            .metadata()
            .ok()
            .filter(|m| m.is_dir())
            .and_then(|m| m.modified().ok())
            .and_then(|t| SystemTime::now().duration_since(t).ok())
            .is_some_and(|age| age > Duration::from_secs(3600));
        if old {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}
