//! Copying files and folders between two file systems: download, upload, and dragging between directory
//! blocks. Runs on its own thread; the UI polls a [`Snapshot`], answers conflict [`Question`]s and may cancel.
//!
//! - First the sources are scanned (counts and sizes for the progress), then copied in pieces through
//!   [`FileWriter`](crate::FileWriter): never a whole file in memory, never half a file under the target name.
//! - An existing target asks "Ersetzen / Überspringen / Beide behalten" (optionally for all further conflicts).
//!   For a folder, "Ersetzen" merges: the folder stays, files of the same name in it are replaced, nothing is
//!   deleted ([`FOLDER_REPLACE_MERGES`]). "Beide behalten" puts " (1)", " (2)", ... before the extension.
//! - Symbolic links: a link to a file is copied as the file it points to; a link to a folder is followed only when
//!   it was chosen itself (top level), inside a copied folder it is skipped (no loops) ([`SKIP_NESTED_DIR_LINKS`]).

use crate::error::{ErrorKind, FsError, Result};
use crate::stream::{CommitOptions, WriteOptions};
use crate::types::{Entry, EntryKind};
use crate::{FileSystem, PathStyle};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Policy (cautious default): "Ersetzen" on an existing folder copies into it and replaces files of the
/// same name; it never deletes the folder or anything else in it.
pub const FOLDER_REPLACE_MERGES: bool = true;
/// Policy: links to folders below a copied folder are skipped (a link may point to a parent: endless).
pub const SKIP_NESTED_DIR_LINKS: bool = true;

/// Called when the snapshot changed (to repaint the UI).
pub use tangram_base::Waker;

/// What to copy where.
pub struct TransferSpec {
    /// File system the items are read from.
    pub src: Arc<dyn FileSystem>,
    /// Paths on `src` (files and folders).
    pub items: Vec<String>,
    /// File system the items are written to.
    pub dst: Arc<dyn FileSystem>,
    /// Folder on `dst` the items are copied into.
    pub dst_dir: String,
    /// Name at the target for a single item (download with "Speichern unter").
    pub rename: Option<String>,
    /// Replace existing targets without asking (Windows' save dialog has asked already).
    pub replace_without_asking: bool,
    /// `src` and `dst` are the same file system: a folder must not be copied into itself.
    pub same_fs: bool,
}

/// Answer to a conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// Overwrite the existing target.
    Replace,
    /// Leave the existing target alone and go on with the next item.
    Skip,
    /// Write the item under a different, free name.
    KeepBoth,
}

/// An existing target; waits for [`Transfer::answer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    /// Name at the target.
    pub name: String,
    /// The folder it is in (target path rules).
    pub dir: String,
    /// The item being copied.
    pub source: Entry,
    /// The target that is in the way.
    pub existing: Entry,
}

/// Stage of a transfer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Counting files and sizes.
    Scanning,
    /// Copying the data.
    Copying,
    /// Finished (also after cancelling or a fatal error; see [`Summary`]).
    Done,
}

/// Progress for the UI.
#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    /// Current stage.
    pub phase: Phase,
    /// Name of the file being copied (or the folder being scanned).
    pub current: String,
    /// Files handled (copied, skipped or failed) and in total.
    pub files_done: u64,
    /// Number of files to handle in total (grows while scanning).
    pub files_total: u64,
    /// Bytes copied so far.
    pub bytes_done: u64,
    /// Bytes to copy in total (grows while scanning).
    pub bytes_total: u64,
    /// Bytes per second (smoothed).
    pub rate: f64,
    /// Conflict waiting for an answer; `None` while the copy runs.
    pub question: Option<Question>,
}

/// How the transfer ended.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Summary {
    /// Files copied.
    pub copied: u64,
    /// Files and folders skipped (answer "Überspringen", links, special files).
    pub skipped: u64,
    /// Errors of single items (the transfer went on).
    pub errors: Vec<FsError>,
    /// An error that stopped the transfer (connection lost, disk full, target unusable).
    pub fatal: Option<FsError>,
    /// The user cancelled; the transfer stopped early.
    pub cancelled: bool,
    /// Names created at the top level of the target folder (the view may select them).
    pub created: Vec<String>,
}

/// Whether `name` is the temporary file of a file being written in pieces (`.<name>.<random>.tangram-part`, from
/// older versions `.<name>.tangram-part-<pid>-<n>`): lists leave it out, it gets its real name when complete.
pub fn is_part_name(name: &str) -> bool {
    name.starts_with('.') && (name.ends_with(".tangram-part") || name.contains(".tangram-part-"))
}

/// Detail text of the error for a folder dropped into itself or one of its subfolders.
pub const INTO_ITSELF: &str = "a folder cannot be copied into itself";

/// Detail text of the error for a file whose name is taken by a folder at the target.
pub const NAME_IS_FOLDER: &str = "a folder of that name exists";

/// Detail text of the error for a folder whose name is taken by a file at the target.
pub const NAME_IS_FILE: &str = "a file of that name exists";

/// Detail text of the error for a name from the source that is not a single valid name at the target (`a\b`,
/// `..`, `C:x`, `CON` on Windows; `/x`, `..` on POSIX): the entry is skipped, nothing is written outside the
/// target folder. The path of the error is the name itself (control characters escaped), not a path.
pub const INVALID_NAME: &str = "the name is not valid at the target";

/// Detail text of the error for a folder nested deeper than [`MAX_DEPTH`] below the chosen item.
pub const TOO_DEEP: &str = "folders nested too deeply";

/// How deep folders below a chosen item are copied: a source that invents a subfolder for every folder must
/// end with an error, not with a stack overflow.
pub const MAX_DEPTH: usize = 256;

/// The kinds of transfer errors the UI tells apart (it has its own wording per language; the `Display` of
/// `FsError` stays English for the log).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    /// A folder was copied into itself or one of its subfolders.
    IntoItself,
    /// A name from the source is not valid at the target; the entry was skipped.
    InvalidName,
    /// Folders nested deeper than [`MAX_DEPTH`]; the folder was not copied.
    TooDeep,
    /// The target has no space left.
    DiskFull,
    /// A file cannot be written: a folder of that name is at the target.
    FolderInTheWay,
    /// A folder cannot be created: a file of that name is at the target.
    FileInTheWay,
}

/// The [`Problem`] an error stands for, if it is one of them.
pub fn problem(e: &FsError) -> Option<Problem> {
    if e.detail() == INTO_ITSELF {
        Some(Problem::IntoItself)
    } else if e.kind() == ErrorKind::InvalidPath && e.detail() == INVALID_NAME {
        Some(Problem::InvalidName)
    } else if e.kind() == ErrorKind::Other && e.detail() == TOO_DEEP {
        Some(Problem::TooDeep)
    } else if is_disk_full(e) {
        Some(Problem::DiskFull)
    } else if e.kind() == ErrorKind::IsADirectory && e.detail() == NAME_IS_FOLDER {
        Some(Problem::FolderInTheWay)
    } else if e.kind() == ErrorKind::NotADirectory && e.detail() == NAME_IS_FILE {
        Some(Problem::FileInTheWay)
    } else {
        None
    }
}

/// Whether `e` says the target has no space left (Linux/macOS `ENOSPC`, `EDQUOT`; Windows disk full).
pub fn is_disk_full(e: &FsError) -> bool {
    let d = e.detail();
    [
        "os error 28)",
        "os error 122)",
        "os error 112)",
        "os error 39)",
    ]
    .iter()
    .any(|c| d.contains(c))
        || d.contains("No space left")
}

/// Errors that make every further file fail too: stop instead of trying each one.
fn is_fatal(e: &FsError) -> bool {
    matches!(e.kind(), ErrorKind::Disconnected | ErrorKind::Unsupported) || is_disk_full(e)
}

/// A name as it may be shown and logged: control characters escaped (`\n`), everything else unchanged.
fn shown_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_control() {
                c.escape_default().to_string()
            } else {
                c.to_string()
            }
        })
        .collect()
}

/// `name (n).ext` for files, `name (n)` for folders and names without extension (`.bashrc` → `.bashrc (n)`).
pub fn keep_both_name(name: &str, n: u32, is_dir: bool) -> String {
    match name.rfind('.') {
        Some(i) if i > 0 && !is_dir => format!("{} ({n}){}", &name[..i], &name[i..]),
        _ => format!("{name} ({n})"),
    }
}

struct State {
    snap: Snapshot,
    /// Answer to the open question and whether it holds for all further conflicts.
    answer: Option<(Answer, bool)>,
    summary: Option<Summary>,
    /// Last rate sample: time and bytes.
    sample: (Instant, u64),
}

struct Shared {
    state: Mutex<State>,
    cv: Condvar,
    cancel: AtomicBool,
    waker: Option<Waker>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        tangram_base::lock(&self.state)
    }

    fn wake(&self) {
        if let Some(w) = &self.waker {
            w();
        }
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    fn update(&self, f: impl FnOnce(&mut Snapshot)) {
        f(&mut self.lock().snap);
        self.wake();
    }

    fn add_bytes(&self, n: u64) {
        let mut s = self.lock();
        s.snap.bytes_done += n;
        let now = Instant::now();
        let dt = now.duration_since(s.sample.0);
        if dt >= Duration::from_millis(500) {
            let r = s.snap.bytes_done.saturating_sub(s.sample.1) as f64 / dt.as_secs_f64();
            s.snap.rate = if s.snap.rate == 0.0 {
                r
            } else {
                0.6 * r + 0.4 * s.snap.rate
            };
            s.sample = (now, s.snap.bytes_done);
        }
        drop(s);
        self.wake();
    }

    /// Ask the UI and wait for the answer; `None` if cancelled meanwhile.
    fn ask(&self, q: Question) -> Option<(Answer, bool)> {
        let mut s = self.lock();
        s.answer = None;
        s.snap.question = Some(q);
        drop(s);
        self.wake();
        let mut s = self.lock();
        loop {
            if self.cancelled() {
                s.snap.question = None;
                return None;
            }
            if let Some(a) = s.answer.take() {
                s.snap.question = None;
                // Time spent waiting is no transfer time.
                s.sample = (Instant::now(), s.snap.bytes_done);
                return Some(a);
            }
            s = self
                .cv
                .wait_timeout(s, Duration::from_millis(200))
                .map(|(g, _)| g)
                .unwrap_or_else(|p| p.into_inner().0);
        }
    }
}

/// A running copy. Dropping it does not stop it; call [`Transfer::cancel`].
pub struct Transfer {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for Transfer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Transfer").finish_non_exhaustive()
    }
}

impl Transfer {
    /// Start copying on a new thread.
    pub fn start(spec: TransferSpec, waker: Option<Waker>) -> std::io::Result<Self> {
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                snap: Snapshot {
                    phase: Phase::Scanning,
                    current: String::new(),
                    files_done: 0,
                    files_total: 0,
                    bytes_done: 0,
                    bytes_total: 0,
                    rate: 0.0,
                    question: None,
                },
                answer: None,
                summary: None,
                sample: (Instant::now(), 0),
            }),
            cv: Condvar::new(),
            cancel: AtomicBool::new(false),
            waker,
        });
        let s = shared.clone();
        let thread = std::thread::Builder::new()
            .name("tangram-transfer".into())
            .spawn(move || {
                let summary = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    Job::new(&s, spec).run()
                }))
                .unwrap_or_else(|_| Summary {
                    fatal: Some(FsError::new(ErrorKind::Other, "", "transfer panicked")),
                    ..Summary::default()
                });
                let mut st = s.lock();
                st.snap.phase = Phase::Done;
                st.snap.question = None;
                st.summary = Some(summary);
                drop(st);
                s.wake();
            })?;
        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }

    /// The current progress.
    pub fn snapshot(&self) -> Snapshot {
        self.shared.lock().snap.clone()
    }

    /// The result once the copy has ended.
    pub fn summary(&self) -> Option<Summary> {
        self.shared.lock().summary.clone()
    }

    /// Answer the open question; `all`: the same answer for every further conflict.
    pub fn answer(&self, answer: Answer, all: bool) {
        let mut s = self.shared.lock();
        if s.snap.question.is_some() {
            s.answer = Some((answer, all));
        }
        drop(s);
        self.shared.cv.notify_all();
    }

    /// Stop: the file being written is removed, files already copied stay.
    pub fn cancel(&self) {
        self.shared.cancel.store(true, Ordering::Relaxed);
        self.shared.cv.notify_all();
    }

    /// Whether [`Transfer::cancel`] was called.
    pub fn is_cancelled(&self) -> bool {
        self.shared.cancelled()
    }

    /// Wait for the end (tests, shutdown).
    pub fn join(mut self) -> Option<Summary> {
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        self.summary()
    }

    /// Wait at most `limit` for the end (shutdown: temporary files are removed by then).
    pub fn wait(&self, limit: Duration) -> bool {
        let end = Instant::now() + limit;
        while Instant::now() < end {
            if self.shared.lock().summary.is_some() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }
}

/// A scanned source item.
enum Node {
    File(Entry),
    Dir(Entry, Vec<Node>),
    /// Not copied (special file, nested link to a folder).
    Skip(Entry),
}

impl Node {
    fn entry(&self) -> &Entry {
        match self {
            Node::File(e) | Node::Dir(e, _) | Node::Skip(e) => e,
        }
    }

    /// Files and bytes below (for skipping).
    fn totals(&self) -> (u64, u64) {
        match self {
            Node::File(e) => (1, e.size),
            Node::Dir(_, c) => c.iter().fold((0, 0), |(f, b), n| {
                let (f2, b2) = n.totals();
                (f + f2, b + b2)
            }),
            Node::Skip(_) => (0, 0),
        }
    }
}

/// How existing targets are treated below a folder.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Ask (top level).
    Ask,
    /// Merge into an existing folder: replace files of the same name.
    Replace,
    /// The folder was just created: nothing can exist.
    Fresh,
}

/// Why copying stopped early.
enum Stop {
    Cancelled,
    Fatal(FsError),
}

type Flow = std::result::Result<(), Stop>;

enum CopyError {
    Cancelled,
    /// The error and the bytes already counted for this file.
    Failed(FsError, u64),
}

struct Job<'a> {
    sh: &'a Shared,
    spec: TransferSpec,
    dst_style: PathStyle,
    summary: Summary,
    remembered: Option<Answer>,
}

impl<'a> Job<'a> {
    fn new(sh: &'a Shared, spec: TransferSpec) -> Self {
        let dst_style = spec.dst.path_style();
        Self {
            sh,
            spec,
            dst_style,
            summary: Summary::default(),
            remembered: None,
        }
    }

    fn run(mut self) -> Summary {
        match self.run_inner() {
            Ok(()) => {}
            Err(Stop::Cancelled) => self.summary.cancelled = true,
            Err(Stop::Fatal(e)) => self.summary.fatal = Some(e),
        }
        self.summary
    }

    fn check(&self) -> Flow {
        if self.sh.cancelled() {
            Err(Stop::Cancelled)
        } else {
            Ok(())
        }
    }

    /// Record an error of one item, or stop if it would hit every further item too.
    fn fail(&mut self, e: FsError) -> Flow {
        if is_fatal(&e) {
            return Err(Stop::Fatal(e));
        }
        self.summary.errors.push(e);
        Ok(())
    }

    fn run_inner(&mut self) -> Flow {
        // The target folder must be usable at all (gone, connection down, old helper).
        if let Err(e) = self.spec.dst.stat(&self.spec.dst_dir) {
            return Err(Stop::Fatal(e));
        }
        let items = std::mem::take(&mut self.spec.items);
        let mut roots = Vec::new();
        for p in &items {
            self.check()?;
            match self.spec.src.stat(p) {
                Ok(e) => {
                    if let Some(n) = self.scan(e, 0)? {
                        roots.push(n);
                    }
                }
                Err(e) => self.fail(e)?,
            }
        }
        self.sh.update(|s| s.phase = Phase::Copying);
        let single = roots.len() == 1;
        for node in roots {
            self.check()?;
            let name = match (&self.spec.rename, single) {
                (Some(n), true) => n.clone(),
                _ => node.entry().name.clone(),
            };
            if self.spec.same_fs && matches!(node, Node::Dir(..)) && self.inside(&node.entry().path)
            {
                let (f, b) = node.totals();
                self.done_without_copy(f, b);
                self.fail(FsError::new(
                    ErrorKind::InvalidPath,
                    &node.entry().path,
                    INTO_ITSELF,
                ))?;
                continue;
            }
            let dir = self.spec.dst_dir.clone();
            self.place(&node, &dir, &name, Mode::Ask, true)?;
        }
        Ok(())
    }

    /// Whether the target folder is `src` or lies below it (same file system).
    fn inside(&self, src: &str) -> bool {
        let style = self.spec.src.path_style();
        let (src, dst) = match style {
            PathStyle::Windows => (src.to_lowercase(), self.spec.dst_dir.to_lowercase()),
            PathStyle::Posix => (src.to_owned(), self.spec.dst_dir.clone()),
        };
        let trim = |p: &str| p.trim_end_matches(['/', '\\']).to_owned();
        trim(&src) == trim(&dst) || style.child_of(&src, &dst).is_some()
    }

    /// Scan `e` at `depth` below the chosen item (0: the item itself).
    fn scan(&mut self, e: Entry, depth: usize) -> std::result::Result<Option<Node>, Stop> {
        self.check()?;
        let top = depth == 0;
        let dir_like = match e.kind {
            EntryKind::File => false,
            EntryKind::Dir => true,
            EntryKind::Symlink if !e.target_is_dir => false,
            EntryKind::Symlink if top || !SKIP_NESTED_DIR_LINKS => true,
            EntryKind::Symlink | EntryKind::Other => {
                self.summary.skipped += 1;
                return Ok(Some(Node::Skip(e)));
            }
        };
        if !dir_like {
            self.sh.update(|s| {
                s.files_total += 1;
                s.bytes_total += e.size;
            });
            return Ok(Some(Node::File(e)));
        }
        if depth >= MAX_DEPTH {
            self.fail(FsError::new(ErrorKind::Other, &e.path, TOO_DEEP))?;
            return Ok(None);
        }
        let name = e.name.clone();
        self.sh.update(|s| s.current = name);
        let mut list = match self.spec.src.list_dir(&e.path) {
            Ok(l) => l,
            Err(err) => {
                self.fail(err)?;
                return Ok(None);
            }
        };
        list.sort_by(|a, b| a.name.cmp(&b.name));
        let mut children = Vec::with_capacity(list.len());
        for c in list {
            if let Some(n) = self.scan(c, depth + 1)? {
                children.push(n);
            }
        }
        Ok(Some(Node::Dir(e, children)))
    }

    /// Count files as handled without copying them (skipped, failed).
    fn done_without_copy(&self, files: u64, bytes: u64) {
        self.sh.update(|s| {
            s.files_done += files;
            s.bytes_done += bytes;
        });
    }

    /// Put `node` as `name` into `dir` (target), asking or merging if it exists.
    fn place(&mut self, node: &Node, dir: &str, name: &str, mode: Mode, top: bool) -> Flow {
        self.check()?;
        if let Node::Skip(_) = node {
            return Ok(());
        }
        let src = node.entry();
        let Some(target) = self.dst_style.join_name(dir, name) else {
            return self.invalid_name(node, name);
        };
        let existing = if mode == Mode::Fresh {
            None
        } else {
            match self.spec.dst.stat(&target) {
                Ok(e) => Some(e),
                Err(e) if e.kind() == ErrorKind::NotFound => None,
                Err(e) => {
                    let (f, b) = node.totals();
                    self.done_without_copy(f, b);
                    return self.fail(e);
                }
            }
        };
        let Some(existing) = existing else {
            if top {
                self.summary.created.push(name.to_owned());
            }
            return self.create(node, &target, false);
        };
        let answer = match mode {
            Mode::Replace => Answer::Replace,
            _ if self.spec.replace_without_asking => Answer::Replace,
            _ => match self.remembered {
                Some(a) => a,
                None => {
                    let shown = name.to_owned();
                    self.sh.update(|s| s.current = shown);
                    let q = Question {
                        name: name.to_owned(),
                        dir: dir.to_owned(),
                        source: src.clone(),
                        existing: existing.clone(),
                    };
                    let (a, all) = self.sh.ask(q).ok_or(Stop::Cancelled)?;
                    if all {
                        self.remembered = Some(a);
                    }
                    a
                }
            },
        };
        match answer {
            Answer::Skip => {
                let (f, b) = node.totals();
                self.summary.skipped += 1;
                self.done_without_copy(f, b);
                Ok(())
            }
            Answer::KeepBoth => {
                let is_dir = matches!(node, Node::Dir(..));
                let free = match self.free_name(dir, name, is_dir) {
                    Ok(n) => n,
                    Err(e) => {
                        let (f, b) = node.totals();
                        self.done_without_copy(f, b);
                        return self.fail(e);
                    }
                };
                let Some(target) = self.dst_style.join_name(dir, &free) else {
                    return self.invalid_name(node, &free);
                };
                if top {
                    self.summary.created.push(free.clone());
                }
                self.create(node, &target, false)
            }
            Answer::Replace => self.replace(node, &existing, &target, name, top),
        }
    }

    /// Skip `node`, whose name is not valid at the target, with everything in it, and report it.
    fn invalid_name(&mut self, node: &Node, name: &str) -> Flow {
        let (f, b) = node.totals();
        self.done_without_copy(f, b);
        self.fail(FsError::new(
            ErrorKind::InvalidPath,
            shown_name(name),
            INVALID_NAME,
        ))
    }

    fn replace(
        &mut self,
        node: &Node,
        existing: &Entry,
        target: &str,
        name: &str,
        top: bool,
    ) -> Flow {
        match node {
            Node::File(e) if existing.is_dir_like() => {
                self.done_without_copy(1, e.size);
                self.fail(FsError::new(
                    ErrorKind::IsADirectory,
                    target,
                    NAME_IS_FOLDER,
                ))
            }
            Node::File(_) => self.create(node, target, true),
            Node::Dir(_, children) if existing.is_dir_like() && FOLDER_REPLACE_MERGES => {
                if top {
                    self.summary.created.push(name.to_owned());
                }
                for c in children {
                    let n = c.entry().name.clone();
                    self.place(c, target, &n, Mode::Replace, false)?;
                }
                Ok(())
            }
            Node::Dir(..) => {
                let (f, b) = node.totals();
                self.done_without_copy(f, b);
                self.fail(FsError::new(ErrorKind::NotADirectory, target, NAME_IS_FILE))
            }
            Node::Skip(_) => Ok(()),
        }
    }

    /// Copy `node` to `target`, which does not exist (or is replaced: files only).
    fn create(&mut self, node: &Node, target: &str, replace: bool) -> Flow {
        match node {
            Node::Skip(_) => Ok(()),
            Node::File(e) => match self.copy_file(e, target, replace) {
                Ok(()) => {
                    self.summary.copied += 1;
                    self.sh.update(|s| s.files_done += 1);
                    Ok(())
                }
                Err(CopyError::Cancelled) => Err(Stop::Cancelled),
                Err(CopyError::Failed(err, written)) => {
                    self.done_without_copy(1, e.size.saturating_sub(written));
                    self.fail(err)
                }
            },
            Node::Dir(_, children) => {
                if let Err(e) = self.spec.dst.create_dir(target) {
                    let (f, b) = node.totals();
                    self.done_without_copy(f, b);
                    return self.fail(e);
                }
                for c in children {
                    let n = c.entry().name.clone();
                    self.place(c, target, &n, Mode::Fresh, false)?;
                }
                Ok(())
            }
        }
    }

    /// The first `name (n)` that does not exist in `dir`.
    fn free_name(&self, dir: &str, name: &str, is_dir: bool) -> Result<String> {
        for n in 1..10_000 {
            let cand = keep_both_name(name, n, is_dir);
            match self.spec.dst.stat(&self.dst_style.join(dir, &cand)) {
                Err(e) if e.kind() == ErrorKind::NotFound => return Ok(cand),
                Err(e) => return Err(e),
                Ok(_) => {}
            }
        }
        Err(FsError::new(
            ErrorKind::AlreadyExists,
            self.dst_style.join(dir, name),
            "no free name",
        ))
    }

    fn copy_file(
        &self,
        e: &Entry,
        target: &str,
        replace: bool,
    ) -> std::result::Result<(), CopyError> {
        let name = e.name.clone();
        self.sh.update(|s| s.current = name);
        let mut reader = self
            .spec
            .src
            .open_read(&e.path)
            .map_err(|e| CopyError::Failed(e, 0))?;
        let opts = WriteOptions {
            mode: e.permissions.as_ref().map(|p| p.mode & 0o777),
        };
        let writer = self
            .spec
            .dst
            .open_write(target, &opts)
            .map_err(|e| CopyError::Failed(e, 0))?;
        let mut offset = 0u64;
        loop {
            if self.sh.cancelled() {
                writer.abort();
                return Err(CopyError::Cancelled);
            }
            let chunk = reader
                .read_chunk()
                .map_err(|e| CopyError::Failed(e, offset))?;
            if chunk.is_empty() {
                break;
            }
            writer
                .write_at(offset, &chunk)
                .map_err(|e| CopyError::Failed(e, offset))?;
            let n = chunk.len() as u64;
            offset += n;
            self.sh.add_bytes(n);
        }
        if self.sh.cancelled() {
            writer.abort();
            return Err(CopyError::Cancelled);
        }
        writer
            .commit(&CommitOptions {
                size: offset,
                replace,
                modified: e.modified,
            })
            .map_err(|e| CopyError::Failed(e, offset))?;
        // The size of a link is that of the link: keep the bar consistent with the scanned total.
        if offset < e.size {
            self.sh.update(|s| s.bytes_done += e.size - offset);
        } else if offset > e.size {
            self.sh.update(|s| s.bytes_total += offset - e.size);
        }
        Ok(())
    }
}
