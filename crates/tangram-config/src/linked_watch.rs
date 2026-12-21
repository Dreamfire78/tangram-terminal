//! Reading and watching the linked connection files without ever making anything else wait.
//!
//! Every linked file has a thread of its own that looks at it (size and time of change) every few seconds and reads
//! it again when it changed. A file on a network drive that does not answer blocks only its own thread: the UI, the
//! watcher of the own files and the other linked files go on, and there is never more than one access per file
//! (a path that is unlinked and linked again while its thread hangs gets that thread back). Without linked files
//! there is no thread at all.
//!
//! What was read last stays in memory when the file goes away, cannot be reached or is being written (then its
//! state says so); nothing is copied to the disk.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use tangram_i18n::Text;
use tangram_i18n::t::linked as m;

use crate::linked_team::{MAX_TEAM_FILE_SIZE, TeamFile, TeamSyntax, parse_team_file};

/// How often a linked file is looked at.
pub const LINKED_POLL_INTERVAL: Duration = Duration::from_secs(2);
/// A look that takes longer counts as "does not answer".
pub const LINKED_HANG_AFTER: Duration = Duration::from_secs(3);
/// Pause between two looks while a change settles, and how often to look at most.
const SETTLE_STEP: Duration = Duration::from_millis(250);
const SETTLE_ROUNDS: u32 = 8;

/// Size and time of change of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileStamp {
    /// Time of the last modification.
    pub modified: SystemTime,
    /// Size in bytes.
    pub len: u64,
    /// Whether it is a regular file (not a folder).
    pub is_file: bool,
}

/// The file accesses of the watcher (tests put a blocking one in).
pub trait LinkedAccess: Send + Sync + 'static {
    /// `Ok(None)`: there is nothing at `path`.
    fn stat(&self, path: &Path) -> io::Result<Option<FileStamp>>;
    /// The content (at most `max` bytes are asked for; the caller checked the size before).
    fn read(&self, path: &Path, max: u64) -> io::Result<Vec<u8>>;
    /// Whether the file can be changed by this user (attribute and access rights, without writing anything).
    /// Anything unclear counts as writable: the write itself reports what is wrong then.
    fn writable(&self, _path: &Path) -> bool {
        true
    }
}

/// The file system.
pub struct FsAccess;

impl LinkedAccess for FsAccess {
    fn stat(&self, path: &Path) -> io::Result<Option<FileStamp>> {
        match std::fs::metadata(path) {
            Ok(m) => Ok(Some(FileStamp {
                modified: m.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                len: m.len(),
                is_file: m.is_file(),
            })),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn read(&self, path: &Path, max: u64) -> io::Result<Vec<u8>> {
        use std::io::Read;
        let mut out = Vec::new();
        std::fs::File::open(path)?
            .take(max + 1)
            .read_to_end(&mut out)?;
        Ok(out)
    }

    fn writable(&self, path: &Path) -> bool {
        match std::fs::metadata(path) {
            Ok(m) if m.permissions().readonly() => return false,
            Ok(_) => {}
            Err(_) => return true,
        }
        // Opening for writing changes nothing (no truncation, no write); the access rights decide.
        match std::fs::OpenOptions::new().write(true).open(path) {
            Err(e) => e.kind() != io::ErrorKind::PermissionDenied,
            Ok(_) => true,
        }
    }
}

/// How long an answer of [`LinkedAccess::writable`] counts before the file is asked again (the rights can change
/// without the file changing).
const WRITABLE_RECHECK: Duration = Duration::from_secs(30);

/// State of a linked file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkedState {
    /// Not read yet.
    Reading,
    /// Read; the connections are current.
    Loaded,
    /// Cannot be reached (also: does not answer); the connections of the last read stay.
    Unreachable,
    /// Not there; the connections of the last read stay.
    Missing,
    /// Cannot be read as a whole (syntax, too large); the connections of the last read stay.
    Broken,
}

/// Why a linked file is not [`LinkedState::Loaded`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkedProblem {
    /// The file system reported an error; the text is the OS message.
    Unreachable(String),
    /// The file system did not answer within [`LINKED_HANG_AFTER`].
    Hanging,
    /// There is no file at the path.
    Missing,
    /// The path names something other than a file.
    NotAFile,
    /// The file is larger than allowed; the number is its size in bytes.
    TooLarge(u64),
    /// The file is not valid TOML.
    Syntax(TeamSyntax),
}

impl LinkedProblem {
    /// Explanation for the user.
    pub fn text(&self) -> Text {
        match self {
            Self::Unreachable(e) => m::problem_unreachable(Text::data(e.clone())),
            Self::Hanging => m::problem_hanging(),
            Self::Missing => m::problem_missing(),
            Self::NotAFile => m::problem_not_a_file(),
            Self::TooLarge(n) => m::problem_too_large(n.div_ceil(1024 * 1024)),
            Self::Syntax(s) => s.text(),
        }
    }
}

/// What the program knows about a linked file right now.
#[derive(Debug, Clone)]
pub struct LinkedStatus {
    /// How far the file is usable.
    pub state: LinkedState,
    /// Why it is not [`LinkedState::Loaded`]; `None` while it is loaded.
    pub problem: Option<LinkedProblem>,
    /// When the connections in memory were read (`None`: never).
    pub loaded_at: Option<SystemTime>,
    /// When the file was last looked at successfully or not.
    pub checked_at: Option<SystemTime>,
    /// Number of connections in memory.
    pub count: usize,
    /// Whether the file itself can be changed by this user (write protection, access rights); `None`: not
    /// looked at yet or not there.
    pub writable: Option<bool>,
}

struct Inner {
    stop: bool,
    exited: bool,
    check_now: bool,
    state: LinkedState,
    problem: Option<LinkedProblem>,
    data: Option<Arc<TeamFile>>,
    loaded_at: Option<SystemTime>,
    checked_at: Option<SystemTime>,
    /// A file access is running since then.
    busy_since: Option<Instant>,
    /// Whether the file can be changed, and when that was asked.
    writable: Option<bool>,
    writable_at: Option<Instant>,
    /// Whether asking for the write state is allowed at all (only for files the user lets the program change:
    /// opening a file for writing can leave traces, e.g. in access logs of file servers or locks on network drives).
    probe_writes: bool,
    /// Counts the changes of state, problem and data.
    generation: u64,
}

struct Shared {
    inner: Mutex<Inner>,
    cv: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        // A panic while holding the lock leaves plain data: go on with it.
        tangram_base::lock(&self.inner)
    }

    /// Waits up to `d` (or until asked to stop or to look now). `false`: stop.
    fn wait(&self, d: Duration) -> bool {
        let mut g = self.lock();
        let deadline = Instant::now() + d;
        while !g.stop && !g.check_now {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            g = match self.cv.wait_timeout(g, deadline - now) {
                Ok((g, _)) => g,
                Err(p) => p.into_inner().0,
            };
        }
        g.check_now = false;
        if g.stop {
            g.exited = true;
            return false;
        }
        true
    }

    fn set_writable(&self, writable: Option<bool>) {
        let mut g = self.lock();
        g.writable_at = writable.map(|_| Instant::now());
        if g.writable != writable {
            g.writable = writable;
            g.generation += 1;
        }
    }

    fn set(&self, state: LinkedState, problem: Option<LinkedProblem>, data: Option<TeamFile>) {
        let mut g = self.lock();
        g.checked_at = Some(SystemTime::now());
        let changed = g.state != state || g.problem != problem || data.is_some();
        g.state = state;
        g.problem = problem;
        if let Some(d) = data {
            g.data = Some(Arc::new(d));
            g.loaded_at = g.checked_at;
        }
        if changed {
            g.generation += 1;
        }
    }
}

/// The thread of one file.
fn run(
    path: PathBuf,
    shared: Arc<Shared>,
    access: Arc<dyn LinkedAccess>,
    interval: Duration,
    wake: Wake,
) {
    /// Marks the thread as ended however it ends (also by a panic), so its path can get a new one.
    struct Ended(Arc<Shared>);
    impl Drop for Ended {
        fn drop(&mut self) {
            self.0.lock().exited = true;
        }
    }
    let _ended = Ended(Arc::clone(&shared));
    let mut seen: Option<FileStamp> = None;
    loop {
        let before = shared.lock().generation;
        if let Some(next) = look(&path, &shared, access.as_ref(), seen)
            && !shared.lock().stop
        {
            seen = next;
        }
        if shared.lock().generation != before {
            wake();
        }
        if !shared.wait(interval) {
            return;
        }
    }
}

/// A timed file access: while it runs, the state can tell that the file does not answer.
fn timed<T>(shared: &Shared, f: impl FnOnce() -> T) -> T {
    shared.lock().busy_since = Some(Instant::now());
    let out = f();
    shared.lock().busy_since = None;
    out
}

/// Asks whether the file can be changed: at the first look, when the file changed, and now and then (the rights
/// change without the file changing).
fn check_writable(path: &Path, shared: &Shared, access: &dyn LinkedAccess, changed: bool) {
    let due = {
        let g = shared.lock();
        if !g.probe_writes {
            drop(g);
            shared.set_writable(None);
            return;
        }
        changed
            || g.writable.is_none()
            || g.writable_at
                .is_none_or(|t| t.elapsed() >= WRITABLE_RECHECK)
    };
    if !due {
        return;
    }
    let writable = timed(shared, || access.writable(path));
    shared.set_writable(Some(writable));
}

/// One look at the file. Returns the stamp that counts as seen now (`Some(None)`: nothing seen, look again
/// fully next time); `None` when asked to stop meanwhile.
fn look(
    path: &Path,
    shared: &Shared,
    access: &dyn LinkedAccess,
    seen: Option<FileStamp>,
) -> Option<Option<FileStamp>> {
    let mut stamp = match timed(shared, || access.stat(path)) {
        Err(e) => {
            shared.set(
                LinkedState::Unreachable,
                Some(LinkedProblem::Unreachable(e.to_string())),
                None,
            );
            return Some(None);
        }
        Ok(None) => {
            shared.set_writable(None);
            shared.set(LinkedState::Missing, Some(LinkedProblem::Missing), None);
            return Some(None);
        }
        Ok(Some(s)) if !s.is_file => {
            shared.set(LinkedState::Missing, Some(LinkedProblem::NotAFile), None);
            return Some(None);
        }
        Ok(Some(s)) => s,
    };
    check_writable(path, shared, access, seen != Some(stamp));
    if seen == Some(stamp) {
        shared.lock().checked_at = Some(SystemTime::now());
        return Some(seen);
    }
    // A change (not the first look): let a write in progress finish before reading.
    if seen.is_some() || shared.lock().data.is_some() {
        for _ in 0..SETTLE_ROUNDS {
            if !shared.wait(SETTLE_STEP) {
                return None;
            }
            match timed(shared, || access.stat(path)) {
                Ok(Some(again)) if again == stamp => break,
                Ok(Some(again)) => stamp = again,
                // Gone or unreachable meanwhile: the next look reports it.
                _ => return Some(None),
            }
        }
    }
    if stamp.len > MAX_TEAM_FILE_SIZE {
        shared.set(
            LinkedState::Broken,
            Some(LinkedProblem::TooLarge(stamp.len)),
            None,
        );
        return Some(Some(stamp));
    }
    let bytes = match timed(shared, || access.read(path, MAX_TEAM_FILE_SIZE)) {
        Ok(b) => b,
        Err(e) => {
            let (state, problem) = if e.kind() == io::ErrorKind::NotFound {
                (LinkedState::Missing, LinkedProblem::Missing)
            } else {
                (
                    LinkedState::Unreachable,
                    LinkedProblem::Unreachable(e.to_string()),
                )
            };
            shared.set(state, Some(problem), None);
            return Some(None);
        }
    };
    if bytes.len() as u64 > MAX_TEAM_FILE_SIZE {
        shared.set(
            LinkedState::Broken,
            Some(LinkedProblem::TooLarge(bytes.len() as u64)),
            None,
        );
        return Some(None);
    }
    // Changed while it was read (being written): read again at the next look.
    match timed(shared, || access.stat(path)) {
        Ok(Some(after)) if after == stamp => {}
        _ => return Some(None),
    }
    let parsed = String::from_utf8(bytes)
        .map_err(|_| TeamSyntax {
            line: None,
            column: None,
            detail: "not UTF-8".into(),
        })
        .and_then(|text| parse_team_file(&text));
    match parsed {
        Ok(file) => shared.set(LinkedState::Loaded, None, Some(file)),
        Err(syntax) => shared.set(
            LinkedState::Broken,
            Some(LinkedProblem::Syntax(syntax)),
            None,
        ),
    }
    Some(Some(stamp))
}

use tangram_base::Waker as Wake;

/// Reads and parses the file at `path` once, as the reading threads do (size limit, whole-text syntax). For a
/// preview before a file is linked; blocks while the file does not answer, so call it on a thread of its own.
pub fn probe_team_file(path: &Path) -> Result<TeamFile, LinkedProblem> {
    let access = FsAccess;
    let stamp = match access.stat(path) {
        Err(e) => return Err(LinkedProblem::Unreachable(e.to_string())),
        Ok(None) => return Err(LinkedProblem::Missing),
        Ok(Some(s)) if !s.is_file => return Err(LinkedProblem::NotAFile),
        Ok(Some(s)) => s,
    };
    if stamp.len > MAX_TEAM_FILE_SIZE {
        return Err(LinkedProblem::TooLarge(stamp.len));
    }
    let bytes = access.read(path, MAX_TEAM_FILE_SIZE).map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            LinkedProblem::Missing
        } else {
            LinkedProblem::Unreachable(e.to_string())
        }
    })?;
    if bytes.len() as u64 > MAX_TEAM_FILE_SIZE {
        return Err(LinkedProblem::TooLarge(bytes.len() as u64));
    }
    String::from_utf8(bytes)
        .map_err(|_| TeamSyntax {
            line: None,
            column: None,
            detail: "not UTF-8".into(),
        })
        .and_then(|text| parse_team_file(&text))
        .map_err(LinkedProblem::Syntax)
}

struct Worker {
    path: PathBuf,
    shared: Arc<Shared>,
    /// Still linked (an unlinked one waits here until its thread ended, so it can be taken again).
    wanted: bool,
    /// The generation the caller saw last.
    seen: u64,
    /// Whether the caller saw the file as not answering last.
    seen_hanging: bool,
}

impl Worker {
    fn alive(&self) -> bool {
        !self.shared.lock().exited
    }
}

/// The threads that read the linked files, and what they read.
pub struct LinkedWatcher {
    access: Arc<dyn LinkedAccess>,
    interval: Duration,
    hang_after: Duration,
    wake: Wake,
    workers: Vec<Worker>,
    /// File id and path in the order of the list.
    files: Vec<(String, PathBuf)>,
}

impl LinkedWatcher {
    /// No files, no threads. `wake` is called (from a reading thread) when something changed.
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Self {
        Self::with_access(Arc::new(FsAccess), LINKED_POLL_INTERVAL, wake)
    }

    /// With other file accesses and interval (tests).
    pub fn with_access(
        access: Arc<dyn LinkedAccess>,
        interval: Duration,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self {
            access,
            interval,
            hang_after: LINKED_HANG_AFTER,
            wake: Arc::new(wake),
            workers: Vec::new(),
            files: Vec::new(),
        }
    }

    /// After how long a running access counts as "does not answer" (tests).
    pub fn with_hang_after(mut self, d: Duration) -> Self {
        self.hang_after = d;
        self
    }

    /// Takes the list of linked files (file id and resolved path, in order): new paths get a thread, paths no
    /// longer linked lose theirs (once a running access returns). Never touches a file itself.
    pub fn sync(&mut self, files: Vec<(String, PathBuf)>) {
        // Threads of unlinked paths that ended are dropped.
        self.workers.retain(|w| w.wanted || w.alive());
        for w in &mut self.workers {
            let want = files.iter().any(|(_, p)| *p == w.path);
            if want == w.wanted {
                continue;
            }
            let mut g = w.shared.lock();
            if want && !g.exited {
                // Taken again while its thread still runs (perhaps hangs): no second access.
                g.stop = false;
                w.wanted = true;
            } else if !want {
                g.stop = true;
                w.wanted = false;
                w.shared.cv.notify_all();
            }
        }
        self.workers.retain(|w| w.wanted || w.alive());
        for (_, path) in &files {
            if self.workers.iter().any(|w| w.wanted && w.path == *path) {
                continue;
            }
            self.workers.retain(|w| w.path != *path);
            self.spawn(path.clone());
        }
        self.files = files;
    }

    /// Tells which linked files may be asked whether they can be written (the paths of the files with "allow
    /// changes" on). All others are never opened for writing; their write state stays unknown. A file that newly
    /// gets the permission is looked at right away.
    pub fn set_write_probe(&mut self, paths: &[PathBuf]) {
        for w in self.workers.iter().filter(|w| w.wanted) {
            let on = paths.contains(&w.path);
            let mut g = w.shared.lock();
            if g.probe_writes == on {
                continue;
            }
            g.probe_writes = on;
            g.writable_at = None;
            if on {
                g.check_now = true;
                w.shared.cv.notify_all();
            } else if g.writable.take().is_some() {
                g.generation += 1;
            }
        }
    }

    fn spawn(&mut self, path: PathBuf) {
        let shared = Arc::new(Shared {
            inner: Mutex::new(Inner {
                stop: false,
                exited: false,
                check_now: false,
                state: LinkedState::Reading,
                problem: None,
                data: None,
                loaded_at: None,
                checked_at: None,
                busy_since: None,
                writable: None,
                writable_at: None,
                probe_writes: false,
                generation: 0,
            }),
            cv: Condvar::new(),
        });
        let (p, s, a, i, w) = (
            path.clone(),
            Arc::clone(&shared),
            Arc::clone(&self.access),
            self.interval,
            Arc::clone(&self.wake),
        );
        let spawned = std::thread::Builder::new()
            .name("tangram-linked".into())
            .spawn(move || run(p, s, a, i, w));
        if let Err(e) = spawned {
            let mut g = shared.lock();
            g.exited = true;
            g.state = LinkedState::Unreachable;
            g.problem = Some(LinkedProblem::Unreachable(e.to_string()));
            g.generation += 1;
        }
        self.workers.push(Worker {
            path,
            shared,
            wanted: true,
            seen: 0,
            seen_hanging: false,
        });
    }

    fn worker(&self, file_id: &str) -> Option<&Worker> {
        let (_, path) = self
            .files
            .iter()
            .find(|(id, _)| id.eq_ignore_ascii_case(file_id))?;
        self.workers.iter().find(|w| w.wanted && w.path == *path)
    }

    /// Whether something changed since the last call (then hand [`LinkedWatcher::data`] to the connections). A
    /// file that stopped answering meanwhile counts as a change too (no thread tells it: it hangs).
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        let hang_after = self.hang_after;
        for w in self.workers.iter_mut().filter(|w| w.wanted) {
            let (g, hanging) = {
                let g = w.shared.lock();
                (
                    g.generation,
                    g.busy_since.is_some_and(|t| t.elapsed() >= hang_after),
                )
            };
            if g != w.seen || hanging != w.seen_hanging {
                w.seen = g;
                w.seen_hanging = hanging;
                changed = true;
            }
        }
        changed
    }

    /// How long until a file access that runs now counts as "does not answer" (the soonest one; `None`: no
    /// access runs that is not already counted so). The caller looks again then, without drawing in between.
    pub fn next_hang_check(&self) -> Option<Duration> {
        self.workers
            .iter()
            .filter(|w| w.wanted)
            .filter_map(|w| {
                let since = w.shared.lock().busy_since?;
                let elapsed = since.elapsed();
                (elapsed < self.hang_after).then(|| self.hang_after - elapsed)
            })
            .min()
    }

    /// The connections read last, per file id (files never read successfully are left out).
    pub fn data(&self) -> Vec<(String, Arc<TeamFile>)> {
        self.files
            .iter()
            .filter_map(|(id, _)| {
                let d = self.worker(id)?.shared.lock().data.clone()?;
                Some((id.clone(), d))
            })
            .collect()
    }

    /// The ids of the files that are there but cannot be changed by this user.
    pub fn write_protected(&self) -> Vec<String> {
        self.files
            .iter()
            .filter(|(id, _)| {
                self.worker(id)
                    .is_some_and(|w| w.shared.lock().writable == Some(false))
            })
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// The state of linked file `file_id`.
    pub fn status(&self, file_id: &str) -> Option<LinkedStatus> {
        let w = self.worker(file_id)?;
        let g = w.shared.lock();
        let hanging = g.busy_since.is_some_and(|t| t.elapsed() >= self.hang_after);
        let (state, problem) = if hanging {
            (LinkedState::Unreachable, Some(LinkedProblem::Hanging))
        } else {
            (g.state, g.problem.clone())
        };
        Some(LinkedStatus {
            state,
            problem,
            loaded_at: g.loaded_at,
            checked_at: g.checked_at,
            count: g.data.as_ref().map_or(0, |d| d.len()),
            writable: g.writable,
        })
    }

    /// Whether the first look at file `file_id` is still to come (it neither answered nor hangs too long yet).
    pub fn first_read_pending(&self, file_id: &str) -> bool {
        self.status(file_id)
            .is_some_and(|s| s.state == LinkedState::Reading)
    }

    /// Looks at all files right away (after the program wrote one, or when a list opens).
    pub fn check_now(&self) {
        for w in self.workers.iter().filter(|w| w.wanted) {
            w.shared.lock().check_now = true;
            w.shared.cv.notify_all();
        }
    }

    /// Number of reading threads that still run (tests: none without linked files).
    pub fn threads(&self) -> usize {
        self.workers.iter().filter(|w| w.alive()).count()
    }
}

impl Drop for LinkedWatcher {
    fn drop(&mut self) {
        for w in &self.workers {
            w.shared.lock().stop = true;
            w.shared.cv.notify_all();
        }
    }
}

#[cfg(test)]
#[path = "linked_watch_tests.rs"]
mod tests;
