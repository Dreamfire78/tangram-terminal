//! Change notifications for a directory or a single file (via the `notify` crate).

use crate::error::{ErrorKind, FsError, Result};
use crate::types::{ChangeKind, FsEvent};
use notify::{EventKind, RecursiveMode, Watcher};
use std::path::Path;
use std::sync::mpsc::Sender;

/// Keeps a watch alive; dropping it stops the notifications.
pub struct WatchHandle {
    _inner: Box<dyn std::any::Any + Send>,
}

impl std::fmt::Debug for WatchHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WatchHandle")
    }
}

impl WatchHandle {
    /// For other implementations (e.g. remote) that keep their own state alive.
    pub fn from_guard(guard: Box<dyn std::any::Any + Send>) -> Self {
        Self { _inner: guard }
    }
}

fn map_kind(kind: &EventKind) -> Option<ChangeKind> {
    use notify::event::ModifyKind;
    match kind {
        EventKind::Create(_) => Some(ChangeKind::Created),
        EventKind::Remove(_) => Some(ChangeKind::Removed),
        EventKind::Modify(ModifyKind::Name(_)) => Some(ChangeKind::Renamed),
        EventKind::Modify(_) => Some(ChangeKind::Modified),
        EventKind::Any | EventKind::Other => Some(ChangeKind::Other),
        EventKind::Access(_) => None,
    }
}

/// Watch `path` (a directory: its direct children; a file: that file). Events are sent to `tx` from a notify
/// thread; no debouncing is done (editors and builds can produce bursts, so consumers should coalesce).
pub fn watch_path(path: &Path, tx: Sender<FsEvent>) -> Result<WatchHandle> {
    if let Err(e) = std::fs::symlink_metadata(path) {
        return Err(FsError::from_io(&e, &path.to_string_lossy()));
    }
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        if let Ok(ev) = res
            && let Some(kind) = map_kind(&ev.kind)
        {
            let paths = ev
                .paths
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect();
            let _ = tx.send(FsEvent { kind, paths });
        }
    })
    .map_err(|e| to_fs_error(e, path))?;
    watcher
        .watch(path, RecursiveMode::NonRecursive)
        .map_err(|e| to_fs_error(e, path))?;
    Ok(WatchHandle {
        _inner: Box::new(watcher),
    })
}

fn to_fs_error(e: notify::Error, path: &Path) -> FsError {
    let p = path.to_string_lossy();
    match e.kind {
        notify::ErrorKind::PathNotFound => FsError::new(ErrorKind::NotFound, p, e.to_string()),
        notify::ErrorKind::Io(ref io) => FsError::from_io(io, &p),
        _ => FsError::new(ErrorKind::Other, p, e.to_string()),
    }
}
