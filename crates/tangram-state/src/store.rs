//! `StateStore`: session file, scrollback files and the instance lock.

use crate::error::{IoAction, StateError, StateNotice};
use crate::fsutil::{truncate_oldest, write_atomic};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use tangram_layout::{BlockId, Problem, Session};

const SESSION_FILE: &str = "session.json";
const BACKUP_FILE: &str = "session.json.bak";
const LOCK_FILE: &str = "session.lock";
const SCROLLBACK_DIR: &str = "scrollback";

/// Default upper bound of one block's saved scrollback in bytes (2 MiB).
pub const DEFAULT_SCROLLBACK_LIMIT: usize = 2 * 1024 * 1024;

/// Where a loaded session came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadSource {
    /// No saved session existed; the session is new and empty.
    Fresh,
    /// `session.json` was read.
    Main,
    /// `session.json` was unusable, `session.json.bak` was read.
    Backup,
    /// Both files were unusable; the session is new and empty.
    Empty,
}

/// Result of [`StateStore::load_session`].
#[derive(Debug)]
pub struct LoadOutcome {
    /// The loaded (and repaired) session; a new empty one if nothing could be read.
    pub session: Session,
    /// Where it came from.
    pub source: LoadSource,
    /// Repairs `Session::repair` had to make.
    pub repairs: Vec<Problem>,
    /// Where an unusable file was moved to (`session.json.broken-<time>`), if any.
    pub broken_file: Option<PathBuf>,
    /// Hints for the user (the app words them). Empty when everything was normal.
    pub notices: Vec<StateNotice>,
}

/// Owner of the state folder. Create with [`StateStore::open`].
#[derive(Debug)]
pub struct StateStore {
    dir: PathBuf,
    lock: Option<LockGuard>,
    in_use_by: Option<u32>,
    scrollback_limit: usize,
    session_writes: AtomicUsize,
}

impl StateStore {
    /// Opens (and creates) the state folder `dir` and tries to take the instance lock.
    ///
    /// If another live process holds the lock, the store is still returned but read-only:
    /// [`is_writable`](Self::is_writable) is false, [`in_use_by`](Self::in_use_by) names the other
    /// process and all `save_*`/`prune` calls fail with [`StateError::InUse`]. A lock left by a
    /// dead process is taken over.
    pub fn open(dir: impl Into<PathBuf>) -> Result<Self, StateError> {
        let dir = dir.into();
        tangram_base::create_private_dirs(&dir)
            .map_err(|e| StateError::io(IoAction::Create, &dir, e))?;
        let (lock, in_use_by) = match LockGuard::acquire(&dir.join(LOCK_FILE)) {
            Ok(Some(g)) => (Some(g), None),
            Ok(None) => (None, None),
            Err(pid) => (None, Some(pid)),
        };
        Ok(Self {
            dir,
            lock,
            in_use_by,
            scrollback_limit: DEFAULT_SCROLLBACK_LIMIT,
            session_writes: AtomicUsize::new(0),
        })
    }

    /// The state folder.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// True if this instance owns the lock and may save.
    pub fn is_writable(&self) -> bool {
        self.lock.is_some()
    }

    /// Process id of the other instance if the folder is in use, else `None`.
    pub fn in_use_by(&self) -> Option<u32> {
        self.in_use_by
    }

    /// The hint for the user if the folder is in use by another instance.
    pub fn in_use_notice(&self) -> Option<StateNotice> {
        self.in_use_by.map(|pid| StateNotice::InUse { pid })
    }

    /// Sets the per-block scrollback limit in bytes (default [`DEFAULT_SCROLLBACK_LIMIT`]).
    pub fn set_scrollback_limit(&mut self, bytes: usize) {
        self.scrollback_limit = bytes;
    }

    /// The per-block scrollback limit in bytes.
    pub fn scrollback_limit(&self) -> usize {
        self.scrollback_limit
    }

    /// Number of successful `save_session` calls (diagnostics, tests).
    pub fn session_writes(&self) -> usize {
        self.session_writes.load(Ordering::Relaxed)
    }

    fn check_writable(&self) -> Result<(), StateError> {
        if self.is_writable() {
            Ok(())
        } else {
            Err(StateError::InUse)
        }
    }

    fn session_path(&self) -> PathBuf {
        self.dir.join(SESSION_FILE)
    }

    fn backup_path(&self) -> PathBuf {
        self.dir.join(BACKUP_FILE)
    }

    /// Saves the session atomically; the previous valid version is kept as `session.json.bak`.
    pub fn save_session(&self, session: &Session) -> Result<(), StateError> {
        self.check_writable()?;
        let data = serde_json::to_vec_pretty(session).map_err(StateError::Serialize)?;
        let path = self.session_path();
        // Keep the previous version as backup, but never overwrite a good backup with a broken file.
        if let Ok(old) = fs::read(&path)
            && serde_json::from_slice::<Session>(&old).is_ok()
        {
            write_atomic(&self.backup_path(), &old)?;
        }
        write_atomic(&path, &data)?;
        self.session_writes.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    /// Loads the session: `session.json`, else the backup, else a new empty session. Unusable
    /// files are kept as `session.json.broken-<time>` and reported in `notices`. The result is
    /// passed through `Session::repair`.
    pub fn load_session(&self) -> Result<LoadOutcome, StateError> {
        let main = self.session_path();
        let mut notices = Vec::new();
        let mut broken_file = None;

        let main_state = read_session(&main)?;
        let (mut session, source) = match main_state {
            ReadState::Missing => {
                // A lost main file with an existing backup is still worth restoring.
                match read_session(&self.backup_path())? {
                    ReadState::Ok(s) => {
                        notices.push(StateNotice::BackupRestored);
                        (s, LoadSource::Backup)
                    }
                    ReadState::Broken(why) => {
                        broken_file = self.quarantine(&self.backup_path(), &mut notices, &why)?;
                        (Session::new(), LoadSource::Fresh)
                    }
                    ReadState::Missing => (Session::new(), LoadSource::Fresh),
                }
            }
            ReadState::Ok(s) => (s, LoadSource::Main),
            ReadState::Broken(why) => {
                broken_file = self.quarantine(&main, &mut notices, &why)?;
                match read_session(&self.backup_path())? {
                    ReadState::Ok(s) => {
                        notices.push(StateNotice::BackupLoadedInstead);
                        (s, LoadSource::Backup)
                    }
                    other => {
                        if let ReadState::Broken(why2) = other {
                            self.quarantine(&self.backup_path(), &mut notices, &why2)?;
                        }
                        notices.push(StateNotice::NothingRestorable);
                        (Session::new(), LoadSource::Empty)
                    }
                }
            }
        };

        let repairs = session.repair();
        if repairs
            .iter()
            .any(|p| matches!(p, Problem::NewerVersion(_)))
        {
            notices.push(StateNotice::NewerVersion);
        }
        let other_repairs = repairs
            .iter()
            .filter(|p| !matches!(p, Problem::NewerVersion(_)))
            .count();
        if other_repairs > 0 {
            notices.push(StateNotice::Repaired(other_repairs));
        }
        Ok(LoadOutcome {
            session,
            source,
            repairs,
            broken_file,
            notices,
        })
    }

    /// Moves an unusable file to `<name>.broken-<unix seconds>` and records a notice.
    fn quarantine(
        &self,
        path: &Path,
        notices: &mut Vec<StateNotice>,
        why: &str,
    ) -> Result<Option<PathBuf>, StateError> {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let base = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut target = self.dir.join(format!("{base}.broken-{secs}"));
        let mut n = 1;
        while target.exists() {
            target = self.dir.join(format!("{base}.broken-{secs}-{n}"));
            n += 1;
        }
        match fs::rename(path, &target) {
            Ok(()) => {
                notices.push(StateNotice::Quarantined {
                    file: base,
                    why: why.to_owned(),
                    kept_as: target.clone(),
                });
                Ok(Some(target))
            }
            Err(e) => {
                notices.push(StateNotice::QuarantineFailed {
                    file: base,
                    why: why.to_owned(),
                    error: e.to_string(),
                });
                Ok(None)
            }
        }
    }

    fn scrollback_dir(&self) -> PathBuf {
        self.dir.join(SCROLLBACK_DIR)
    }

    fn scrollback_path(&self, id: BlockId) -> PathBuf {
        self.scrollback_dir().join(format!("{}.txt", id.0))
    }

    /// Saves one block's scrollback text atomically; if it exceeds the limit, the oldest lines
    /// are cut off (UTF-8 safe).
    pub fn save_scrollback(&self, id: BlockId, text: &str) -> Result<(), StateError> {
        self.check_writable()?;
        let dir = self.scrollback_dir();
        tangram_base::create_private_dirs(&dir)
            .map_err(|e| StateError::io(IoAction::Create, &dir, e))?;
        let kept = truncate_oldest(text, self.scrollback_limit);
        write_atomic(&self.scrollback_path(id), kept.as_bytes())
    }

    /// Loads one block's scrollback text, `None` if there is none (or it cannot be read).
    pub fn load_scrollback(&self, id: BlockId) -> Option<String> {
        let bytes = fs::read(self.scrollback_path(id)).ok()?;
        Some(match String::from_utf8(bytes) {
            Ok(s) => s,
            Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
        })
    }

    /// Deletes scrollback files of blocks not in `keep` (and leftover temp files). Returns the
    /// number of files removed.
    pub fn prune(&self, keep: &[BlockId]) -> Result<usize, StateError> {
        self.check_writable()?;
        let dir = self.scrollback_dir();
        let entries = match fs::read_dir(&dir) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(StateError::io(IoAction::Read, &dir, e)),
        };
        let mut removed = 0;
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            // Temporary files a crash left behind: `.<n>.txt.<random>.tangram-tmp`, or `<n>.txt.tmp` of
            // older versions.
            let stale = if name.ends_with(".txt.tmp")
                || (name.starts_with('.') && name.ends_with(".tangram-tmp"))
            {
                true
            } else if let Some(stem) = name.strip_suffix(".txt") {
                match stem.parse::<u64>() {
                    Ok(n) => !keep.contains(&BlockId(n)),
                    Err(_) => false, // not ours, leave it alone
                }
            } else {
                false
            };
            if stale && fs::remove_file(entry.path()).is_ok() {
                removed += 1;
            }
        }
        Ok(removed)
    }
}

enum ReadState {
    Missing,
    Ok(Session),
    Broken(String),
}

fn read_session(path: &Path) -> Result<ReadState, StateError> {
    match fs::read(path) {
        Ok(bytes) => Ok(match serde_json::from_slice::<Session>(&bytes) {
            Ok(s) => ReadState::Ok(s),
            Err(e) => ReadState::Broken(e.to_string()),
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(ReadState::Missing),
        Err(e) => Err(StateError::io(IoAction::Read, path, e)),
    }
}

/// The instance lock: the file `session.lock` holds our process id for display, and the
/// operating system keeps the actual lock on the open handle (Windows: share mode without write
/// sharing; Unix: `flock`). It falls with the process, so a crashed instance never leaves a lock
/// behind, even if its process id is reused. Files of the older format (just a process id, no OS
/// lock) are simply overwritten once no process holds them.
#[derive(Debug)]
struct LockGuard {
    path: PathBuf,
    file: Option<fs::File>,
}

impl LockGuard {
    /// `Ok(Some)`: lock taken. `Ok(None)`: lock could not be created for I/O reasons (treated as
    /// not writable, no other instance known). `Err(pid)`: held by a live process (`0` if its
    /// process id could not be read).
    fn acquire(path: &Path) -> Result<Option<Self>, u32> {
        use std::io::Write;
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create(true).truncate(false);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // FILE_SHARE_READ only: nobody else may open the file for writing while we hold it.
            opts.share_mode(1);
        }
        let mut f = match opts.open(path) {
            Ok(f) => f,
            Err(e) if is_locked_error(&e) => return Err(read_pid(path).unwrap_or(0)),
            Err(_) => return Ok(None),
        };
        #[cfg(unix)]
        match f.try_lock() {
            Ok(()) => {}
            Err(fs::TryLockError::WouldBlock) => return Err(read_pid(path).unwrap_or(0)),
            Err(_) => return Ok(None),
        }
        let ok = f.set_len(0).is_ok()
            && write!(f, "{}", std::process::id()).is_ok()
            && f.sync_all().is_ok();
        if !ok {
            return Ok(None);
        }
        Ok(Some(Self {
            path: path.to_path_buf(),
            file: Some(f),
        }))
    }
}

/// Whether opening the lock file failed because another process holds it.
fn is_locked_error(e: &std::io::Error) -> bool {
    // ERROR_SHARING_VIOLATION (32) / ERROR_LOCK_VIOLATION (33)
    cfg!(windows) && matches!(e.raw_os_error(), Some(32 | 33))
}

fn read_pid(path: &Path) -> Option<u32> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

impl Drop for LockGuard {
    fn drop(&mut self) {
        // Release the OS lock first, then remove the file if it still carries our process id.
        drop(self.file.take());
        if read_pid(&self.path) == Some(std::process::id()) {
            let _ = fs::remove_file(&self.path);
        }
    }
}
