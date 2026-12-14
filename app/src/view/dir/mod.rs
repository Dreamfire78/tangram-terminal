//! The directory block: a file list over `tangram-fs`, local for now (remote in M5 uses
//! the same view with another `FileSystem`).
//!
//! - `model.rs`: entries, sorting, filter, selection, history, type-ahead (no drawing, no I/O).
//! - this file: the view state, loading and watching through the worker threads, the file
//!   operations (new, rename, trash, delete), keyboard and menus.
//! - `paint.rs`: drawing and mouse.
//! - `format.rs`: column texts, icons, error messages; `platform.rs`: Explorer,
//!   default program, recycle bin availability.

pub(crate) mod format;
pub(crate) mod model;
mod paint;
pub(crate) mod platform;
mod transfer_ui;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use eframe::egui;
use tangram_fs::{Entry, ErrorKind, FileSystem, FsError, PathStyle, Pending, WatchHandle};
use tangram_i18n::{Text, t};
use tangram_layout::{BlockId, BlockSpec, DirSort, FileView, OpenFile};

use super::lineedit::{EditOutcome, LineEdit};
use super::source::SourceHandle;
use super::{BlockContent, Host, KeyPress, Painted, ViewAction};
use crate::menu::{MenuCmd, MenuRow};
use crate::tiles::BlockGeom;
use model::{DirModel, Row};

/// Changes from outside are picked up at most this often.
const RELOAD_GAP: Duration = Duration::from_millis(400);
/// A listing slower than this shows the loading hint.
const LOADING_HINT_AFTER: Duration = Duration::from_millis(150);
/// A listing slower than this says the drive does not answer.
const SLOW_AFTER: Duration = Duration::from_secs(4);

/// Entries of the block and context menus.
pub(crate) mod item {
    pub const OPEN: u32 = 1;
    pub const EDIT: u32 = 2;
    pub const OPEN_DEFAULT: u32 = 3;
    pub const RENAME: u32 = 4;
    pub const TRASH: u32 = 5;
    pub const COPY_PATH: u32 = 6;
    pub const COPY_NAME: u32 = 7;
    pub const TERMINAL: u32 = 8;
    pub const SHOW: u32 = 9;
    pub const NEW_DIR: u32 = 10;
    pub const NEW_FILE: u32 = 11;
    /// Open a file in the log view.
    pub const AS_LOG: u32 = 12;
    /// Delete for good, without the recycle bin (Shift+Del).
    pub const DELETE: u32 = 13;
    /// Download the entries (remote blocks).
    pub const DOWNLOAD: u32 = 14;
    /// Upload files / a folder into the folder entry (remote blocks).
    pub const UPLOAD: u32 = 15;
    pub const UPLOAD_DIR: u32 = 16;
    /// The same for the folder itself (menu on the free area / block menu).
    pub const DIR_COPY_PATH: u32 = 20;
    pub const DIR_TERMINAL: u32 = 21;
    pub const DIR_SHOW: u32 = 22;
    pub const RELOAD: u32 = 23;
    pub const HIDDEN: u32 = 24;
    pub const FILTER: u32 = 25;
    pub const PATH: u32 = 26;
    /// Upload files / a folder into the shown folder (remote blocks).
    pub const DIR_UPLOAD: u32 = 27;
    pub const DIR_UPLOAD_DIR: u32 = 28;
    /// Open the selected files in a file block of this connection (as tabs).
    pub const EDIT_IN_BLOCK: u32 = 29;
    /// "Im selben Block öffnen": the file on top of the folder, as "Öffnen" does with
    /// `window.files_in_new_block` off.
    pub const SAME_BLOCK: u32 = 30;
    /// "In neuem Block ansehen": the selected files by type as tabs of a file block.
    pub const VIEW_IN_BLOCK: u32 = 31;
}

/// Whether "Öffnen", "Bearbeiten" and "Als Log öffnen" put files into the file block of the
/// connection (`window.files_in_new_block`) rather than on top of the folder.
fn files_in_block(host: &Host) -> bool {
    host.app.config.settings.window.files_in_new_block
}

/// `e` as "Öffnen" shows it: in the log view if it matches the log patterns, else in the view
/// chosen by its type.
fn by_type(host: &Host, e: &Entry) -> OpenFile {
    let mut f = OpenFile::new(e.path.clone());
    if crate::view::log::is_log_file(&e.name, e.size, &host.app.config.log_view) {
        f.view = FileView::Log;
    }
    f
}

/// The files (not the folders) among `entries` in view `view`.
fn in_view(entries: &[Entry], view: FileView) -> Vec<OpenFile> {
    entries
        .iter()
        .filter(|e| !e.is_dir_like())
        .map(|e| {
            let mut f = OpenFile::new(e.path.clone());
            f.view = view;
            f
        })
        .collect()
}

/// A message above the list about the last operation.
#[derive(Debug, Clone)]
pub(crate) struct Banner {
    pub text: Text,
    pub error: bool,
}

/// What a name prompt creates or changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PromptKind {
    NewDir,
    NewFile,
    Rename { from: Entry },
}

#[derive(Debug, Clone)]
pub(crate) struct NamePrompt {
    pub kind: PromptKind,
    pub edit: LineEdit,
    pub error: Option<Text>,
    pub scroll: f32,
}

/// A question before deleting.
#[derive(Debug, Clone)]
pub(crate) enum ConfirmKind {
    /// Move to the recycle bin.
    Trash(Vec<Entry>),
    /// The recycle bin cannot take these: delete them for good?
    Delete { entries: Vec<Entry>, reason: Text },
}

#[derive(Debug, Clone)]
pub(crate) struct Confirm {
    pub kind: ConfirmKind,
    /// Button with the keyboard: 0 = do it, 1 = cancel.
    pub focus: usize,
}

/// What has the keyboard inside the view.
// On Linux the other variants are smaller (type sizes differ per target), so `Prompt` stands out more than the
// lint allows; there is one mode per view, boxing would buy nothing.
#[cfg_attr(not(windows), allow(clippy::large_enum_variant))]
#[derive(Debug, Clone)]
pub(crate) enum Mode {
    /// The list (or the filter field, see `DirView::filter_focus`).
    List,
    /// The path line is a text field (Ctrl+L, click on the free area).
    PathEdit {
        edit: LineEdit,
        scroll: f32,
    },
    Prompt(NamePrompt),
    Confirm(Confirm),
}

/// Result of a file operation (worker thread).
enum OpDone {
    /// Done; reload and put the cursor on this name.
    Done {
        select: Option<String>,
    },
    /// Moving to the recycle bin did not work for these entries.
    TrashFailed {
        failed: Vec<Entry>,
        reason: Text,
        errors: Vec<Text>,
    },
    Error(Text),
}

/// A running listing of a folder.
type Listing = Pending<Result<Vec<Row>, FsError>>;

pub(crate) struct DirView {
    pub(super) model: DirModel,
    /// Running listing and the path it lists.
    load: Option<(Listing, String)>,
    loading_since: Option<Instant>,
    last_load: Option<Instant>,
    /// The current folder could not be listed.
    error: Option<Text>,
    banner: Option<Banner>,
    watch: Option<WatchHandle>,
    watch_job: Option<Pending<Result<WatchHandle, FsError>>>,
    watched: String,
    /// Set by the watch thread when something changed.
    changed: Arc<AtomicBool>,
    ops: Vec<Pending<OpDone>>,
    /// "Open with the default program" calls still running (the system call can block).
    opening: Vec<std::sync::mpsc::Receiver<Result<(), Text>>>,
    pub(super) mode: Mode,
    /// The filter bar is open (Ctrl+F) with this text.
    pub(super) filter: Option<LineEdit>,
    pub(super) filter_focus: bool,
    pub(super) filter_scroll: f32,
    /// Scroll offset of the list in points.
    pub(super) scroll: f32,
    /// Rows that fit into the list (last frame), for PageUp/PageDown.
    pub(super) page_rows: usize,
    /// The list area of the last frame (context menu by keyboard).
    pub(super) list_rect: egui::Rect,
    /// The body of the block in the last frame (dropping dragged entries).
    pub(super) body_rect: egui::Rect,
    /// A file dialog for a download or upload is open.
    dialog: Option<transfer_ui::OpenDialog>,
    /// The file system is this machine: Explorer, default program and the like only work then.
    local: bool,
    /// Where the files are.
    src: Arc<SourceHandle>,
    /// Column widths set by dragging the column edges; they last as long as the block.
    widths: paint::ColWidths,
    /// `window.files_in_new_block` as of the last frame (for the menus, built without the app).
    files_in_block: bool,
}

impl DirView {
    /// A view of the folder in `spec` on `src` (an empty path: the home folder there). Starts
    /// listing it.
    pub fn new(src: Arc<SourceHandle>, spec: &BlockSpec) -> Self {
        let mut v = Self {
            model: DirModel::from_spec(spec, &src.home_dir(), src.style()),
            load: None,
            loading_since: None,
            last_load: None,
            error: None,
            banner: None,
            watch: None,
            watch_job: None,
            watched: String::new(),
            changed: Arc::new(AtomicBool::new(false)),
            ops: Vec::new(),
            opening: Vec::new(),
            mode: Mode::List,
            filter: None,
            filter_focus: false,
            filter_scroll: 0.0,
            scroll: 0.0,
            page_rows: 10,
            list_rect: egui::Rect::NOTHING,
            body_rect: egui::Rect::NOTHING,
            dialog: None,
            local: src.is_local(),
            src,
            widths: paint::ColWidths::default(),
            files_in_block: true,
        };
        v.start_load();
        v
    }

    // ----- loading and watching --------------------------------------------------------------

    fn start_load(&mut self) {
        let path = self.model.path().to_owned();
        let p = path.clone();
        let job = self.src.fs().run(move |fs: &dyn FileSystem| {
            fs.list_dir(&p)
                .map(|v| v.into_iter().map(Row::new).collect::<Vec<_>>())
        });
        let now = Instant::now();
        self.load = Some((job, path));
        self.loading_since = Some(now);
        self.last_load = Some(now);
        self.changed.store(false, Ordering::Relaxed);
    }

    /// Goes to `path` (new history entry) and lists it.
    fn navigate(&mut self, path: &str) {
        if self.model.navigate(path) {
            self.entered();
        }
    }

    /// The model changed its folder: list the new one.
    fn entered(&mut self) {
        self.error = None;
        self.banner = None;
        self.scroll = 0.0;
        self.filter = None;
        self.filter_focus = false;
        self.start_load();
    }

    fn up(&mut self) {
        if self.model.up().is_some() {
            self.entered();
        }
    }

    fn go_back(&mut self) {
        if self.model.back().is_some() {
            self.entered();
        }
    }

    fn go_forward(&mut self) {
        if self.model.forward().is_some() {
            self.entered();
        }
    }

    /// The side buttons of the mouse (back / forward) over this block step through the folder
    /// history, like the back / forward buttons.
    fn mouse_history(&mut self, ui: &egui::Ui, g: &BlockGeom) {
        let step = ui.input(|i| {
            i.events.iter().find_map(|e| match e {
                egui::Event::PointerButton {
                    pos,
                    button,
                    pressed: true,
                    ..
                } if g.rect.contains(*pos) => history_step(*button),
                _ => None,
            })
        });
        match step {
            Some(HistoryStep::Back) => self.go_back(),
            Some(HistoryStep::Forward) => self.go_forward(),
            None => {}
        }
    }

    fn reload(&mut self) {
        self.start_load();
    }

    /// Watches the current folder (worker thread; a small thread turns events into a flag
    /// and a repaint).
    fn start_watch(&mut self) {
        self.watch = None;
        self.watched = self.model.path().to_owned();
        let (tx, rx) = std::sync::mpsc::channel();
        let flag = self.changed.clone();
        let waker = self.src.waker();
        // Ends when the watcher (and with it the sender) is dropped.
        let spawned = std::thread::Builder::new()
            .name("tangram-dir-watch".into())
            .spawn(move || {
                while rx.recv().is_ok() {
                    flag.store(true, Ordering::Relaxed);
                    waker();
                }
            });
        if spawned.is_err() {
            return;
        }
        let path = self.watched.clone();
        self.watch_job = Some(
            self.src
                .fs()
                .run(move |fs: &dyn FileSystem| fs.watch(&path, tx)),
        );
    }

    /// Picks up finished jobs; returns when to look again.
    fn poll(&mut self, now: Instant) -> Option<Duration> {
        let mut wait = None;
        if let Some((job, path)) = &self.load {
            if let Some(result) = job.try_take() {
                let current = path == self.model.path();
                self.load = None;
                self.loading_since = None;
                if current {
                    match result {
                        Ok(rows) => {
                            self.error = None;
                            for r in rows.iter().take(2000) {
                                crate::fontfallback::note_text(r.entry.name.as_str());
                            }
                            self.model.set_rows(rows);
                            if self.watched != self.model.path() {
                                self.start_watch();
                            }
                        }
                        Err(e) => {
                            self.model.set_rows(Vec::new());
                            self.error = Some(format::error_text(t::dir::what_list(), &e));
                            self.watch = None;
                            self.watched.clear();
                        }
                    }
                }
            } else {
                wait = Some(Duration::from_millis(200));
            }
        }
        if let Some(job) = &self.watch_job
            && let Some(r) = job.try_take()
        {
            self.watch_job = None;
            // Without watching the folder still works (F5 reloads).
            self.watch = r.ok();
        }
        let mut failed = Vec::new();
        self.opening.retain(|rx| match rx.try_recv() {
            Ok(r) => {
                failed.extend(r.err());
                false
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => true,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => false,
        });
        if let Some(text) = failed.pop() {
            self.banner = Some(Banner { text, error: true });
        }
        if !self.opening.is_empty() {
            wait = Some(Duration::from_millis(100));
        }
        let mut finished = Vec::new();
        self.ops.retain(|job| match job.try_take() {
            Some(done) => {
                finished.push(done);
                false
            }
            None => true,
        });
        if !self.ops.is_empty() {
            wait = Some(Duration::from_millis(100));
        }
        for done in finished {
            self.op_done(done);
        }
        // Changes from outside: reload, at most every RELOAD_GAP.
        if self.changed.load(Ordering::Relaxed) && self.load.is_none() {
            let since = self
                .last_load
                .map_or(RELOAD_GAP, |t| now.saturating_duration_since(t));
            if since >= RELOAD_GAP {
                self.reload();
            } else {
                let left = RELOAD_GAP - since;
                wait = Some(wait.map_or(left, |w: Duration| w.min(left)));
            }
        }
        wait
    }

    fn op_done(&mut self, done: OpDone) {
        match done {
            OpDone::Done { select } => {
                if let Some(name) = select {
                    self.model.select_after_load(&name);
                }
            }
            OpDone::TrashFailed {
                failed,
                reason,
                errors,
            } => {
                if !errors.is_empty() {
                    self.banner = Some(Banner {
                        text: format::join_lines(errors),
                        error: true,
                    });
                }
                if !failed.is_empty() {
                    self.mode = Mode::Confirm(Confirm {
                        kind: ConfirmKind::Delete {
                            entries: failed,
                            reason,
                        },
                        focus: 1,
                    });
                }
            }
            OpDone::Error(text) => {
                self.banner = Some(Banner { text, error: true });
            }
        }
        self.reload();
    }

    /// Whether a listing runs and the hint should show (the text depends on how long).
    pub(super) fn loading_text(&self, now: Instant) -> Option<Text> {
        let since = now.saturating_duration_since(self.loading_since?);
        if since >= SLOW_AFTER {
            Some(t::dir::loading_slow())
        } else if since >= LOADING_HINT_AFTER {
            Some(t::dir::loading())
        } else {
            None
        }
    }

    pub(super) fn error(&self) -> Option<&Text> {
        self.error.as_ref()
    }

    pub(super) fn banner(&self) -> Option<&Banner> {
        self.banner.as_ref()
    }

    pub(super) fn close_banner(&mut self) {
        self.banner = None;
    }

    // ----- opening ---------------------------------------------------------------------------

    /// Opens an entry: a folder in this view, a file as a tab of the file block of this
    /// connection (`window.files_in_new_block`) or in the same block (view stack).
    fn open_entry(&mut self, host: &mut Host, e: &Entry) {
        if e.is_dir_like() {
            let path = e.path.clone();
            self.navigate(&path);
        } else if files_in_block(host) {
            let file = by_type(host, e);
            self.to_file_block(host, vec![file]);
        } else {
            self.open_file(host, e);
        }
    }

    /// `files` (on this block's machine) as tabs of the file block of this connection, or a new
    /// file block next to this one (`editblock.rs`).
    fn to_file_block(&self, host: &mut Host, files: Vec<OpenFile>) {
        if !files.is_empty() {
            let source = self.src.source().clone();
            host.act(ViewAction::OpenInFileBlock { files, source });
        }
    }

    /// A file in the same block, in the view chosen by its type (`view/files`);
    /// files that match the log patterns open as a log.
    fn open_file(&mut self, host: &mut Host, e: &Entry) {
        if crate::view::log::is_log_file(&e.name, e.size, &host.app.config.log_view) {
            self.open_as_log(host, e);
            return;
        }
        let src = self.src.clone();
        let v = super::files::open(host, src, &e.path, tangram_layout::FileView::Auto);
        host.act(ViewAction::Open(v));
    }

    /// "Bearbeiten": the file in the text editor.
    fn edit_file(&mut self, host: &mut Host, e: &Entry) {
        let src = self.src.clone();
        let v = super::files::open(host, src, &e.path, tangram_layout::FileView::Editor);
        host.act(ViewAction::Open(v));
    }

    /// "Als Log öffnen": the file in the log view, in the same block.
    fn open_as_log(&mut self, host: &mut Host, e: &Entry) {
        let spec = BlockSpec::log(e.path.clone()).with_source(self.src.source().clone());
        let view = crate::view::log::LogView::new(host, self.src.clone(), &spec);
        host.act(ViewAction::Open(Box::new(view)));
    }

    fn open_cursor(&mut self, host: &mut Host) {
        if let Some(e) = self.model.cursor_entry().cloned() {
            self.open_entry(host, &e);
        }
    }

    /// Path field submitted: `~`, relative paths and UNC are resolved by `tangram-fs`.
    fn submit_path(&mut self, text: &str) {
        let base = self.model.path().to_owned();
        let normalized = self.src.fs().fs().normalize(text, Some(&base));
        match normalized {
            Ok(p) => {
                self.mode = Mode::List;
                self.navigate(&p);
            }
            Err(e) => {
                self.banner = Some(Banner {
                    text: format::error_text(t::dir::what_path(), &e),
                    error: true,
                });
            }
        }
    }

    // ----- operations ------------------------------------------------------------------------

    pub(super) fn start_prompt(&mut self, kind: PromptKind) {
        let edit = match &kind {
            // The proposed name is made in the language of the moment (an input, not shown text).
            PromptKind::NewDir => LineEdit::new(t::dir::new_folder_name().resolve()),
            PromptKind::NewFile => LineEdit::new(t::dir::new_file_name().resolve()),
            PromptKind::Rename { from } => {
                // Like Explorer: the name without its extension is selected.
                let stem_end = if from.is_dir_like() {
                    from.name.len()
                } else {
                    match from.name.rfind('.') {
                        Some(i) if i > 0 => i,
                        _ => from.name.len(),
                    }
                };
                LineEdit::with_selection(from.name.clone(), 0, stem_end)
            }
        };
        self.mode = Mode::Prompt(NamePrompt {
            kind,
            edit,
            error: None,
            scroll: 0.0,
        });
    }

    fn rename_cursor(&mut self) {
        let target = self.model.targets().first().map(|e| (*e).clone());
        if let Some(from) = target {
            self.start_prompt(PromptKind::Rename { from });
        }
    }

    /// Enter in the name prompt.
    pub(super) fn submit_prompt(&mut self) {
        let Mode::Prompt(p) = &mut self.mode else {
            return;
        };
        let name = p.edit.text().trim().to_owned();
        if let Some(problem) =
            name_problem(&name, !self.local && self.model.style() == PathStyle::Posix)
        {
            p.error = Some(problem);
            return;
        }
        let dir = self.model.path().to_owned();
        let target = self.model.style().join(&dir, &name);
        let kind = p.kind.clone();
        if let PromptKind::Rename { from } = &kind
            && from.name == name
        {
            self.mode = Mode::List;
            return;
        }
        self.mode = Mode::List;
        let select = Some(name.clone());
        let job = self.src.fs().run(move |fs: &dyn FileSystem| {
            let (r, what) = match &kind {
                PromptKind::NewDir => (fs.create_dir(&target), t::dir::what_mkdir()),
                PromptKind::NewFile => (fs.create_file(&target), t::dir::what_mkfile()),
                PromptKind::Rename { from } => {
                    (fs.rename(&from.path, &target), t::dir::what_rename())
                }
            };
            match r {
                Ok(()) => OpDone::Done { select },
                Err(e) => OpDone::Error(format::error_text(what, &e)),
            }
        });
        self.ops.push(job);
    }

    fn ask_trash(&mut self) {
        let targets: Vec<Entry> = self.model.targets().into_iter().cloned().collect();
        if !targets.is_empty() {
            self.mode = Mode::Confirm(Confirm {
                kind: ConfirmKind::Trash(targets),
                focus: 0,
            });
        }
    }

    /// Shift+Del / "Endgültig löschen…": ask, then delete for good (no recycle bin).
    fn ask_delete(&mut self) {
        let targets: Vec<Entry> = self.model.targets().into_iter().cloned().collect();
        if targets.is_empty() {
            return;
        }
        let posix = self.model.style() == PathStyle::Posix;
        let reason = match (
            targets.iter().any(|e| e.kind == tangram_fs::EntryKind::Dir),
            posix,
        ) {
            (true, false) => t::dir::reason_no_trash_folders(),
            (true, true) => t::dir::reason_no_trash_folders_posix(),
            (false, false) => t::dir::reason_no_trash(),
            (false, true) => t::dir::reason_no_trash_posix(),
        };
        self.mode = Mode::Confirm(Confirm {
            kind: ConfirmKind::Delete {
                entries: targets,
                reason,
            },
            focus: 1,
        });
    }

    /// The question was answered with "yes".
    pub(super) fn confirm_yes(&mut self) {
        let Mode::Confirm(c) = std::mem::replace(&mut self.mode, Mode::List) else {
            return;
        };
        match c.kind {
            ConfirmKind::Trash(entries) => {
                let job = self
                    .src
                    .fs()
                    .run(move |fs: &dyn FileSystem| trash_all(fs, &entries));
                self.ops.push(job);
            }
            ConfirmKind::Delete { entries, .. } => {
                let job = self.src.fs().run(move |fs: &dyn FileSystem| {
                    let errors: Vec<Text> = entries
                        .iter()
                        .filter_map(|e| fs.remove(&e.path).err())
                        .filter(|e| e.kind() != ErrorKind::NotFound)
                        .map(|err| {
                            format::error_text(
                                t::dir::what_delete(file_label(fs.path_style(), &err)),
                                &err,
                            )
                        })
                        .collect();
                    if errors.is_empty() {
                        OpDone::Done { select: None }
                    } else {
                        OpDone::Error(format::join_lines(errors))
                    }
                });
                self.ops.push(job);
            }
        }
    }

    fn copy_text(host: &mut Host, text: String) {
        if let Some(cb) = host.app.clipboard.as_mut() {
            let _ = cb.set_text(text);
        }
    }

    /// Opens `path` with the program of the system on a worker thread (the shell call can
    /// block, e.g. on a slow network drive); a failure shows up as banner text.
    fn open_default(&mut self, host: &Host, path: String) {
        if !self.local {
            self.system(Err(t::dir::not_local()));
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let waker = host.app.waker.clone();
        let spawned = std::thread::Builder::new()
            .name("tangram-open-default".into())
            .spawn(move || {
                let _ = tx.send(platform::open_with_default(&path));
                waker();
            });
        match spawned {
            Ok(_) => self.opening.push(rx),
            Err(e) => self.system(Err(t::dir::open_failed(e))),
        }
    }

    fn system(&mut self, r: Result<(), Text>) {
        if let Err(text) = r {
            self.banner = Some(Banner { text, error: true });
        }
    }

    /// Runs an entry of the block menu or the context menu.
    fn run_item(&mut self, host: &mut Host, it: u32) {
        let targets: Vec<Entry> = self.model.targets().into_iter().cloned().collect();
        let first = targets.first().cloned();
        let dir = self.model.path().to_owned();
        match it {
            item::OPEN => {
                if let Some(e) = first {
                    self.open_entry(host, &e);
                }
            }
            item::EDIT if files_in_block(host) => {
                let files = in_view(&targets, FileView::Editor);
                self.to_file_block(host, files);
            }
            item::EDIT => {
                if let Some(e) = first.filter(|e| !e.is_dir_like()) {
                    self.edit_file(host, &e);
                }
            }
            item::EDIT_IN_BLOCK => {
                let files = in_view(&targets, FileView::Editor);
                self.to_file_block(host, files);
            }
            item::VIEW_IN_BLOCK => {
                let files = targets
                    .iter()
                    .filter(|e| !e.is_dir_like())
                    .map(|e| by_type(host, e))
                    .collect();
                self.to_file_block(host, files);
            }
            item::SAME_BLOCK => {
                if let Some(e) = first.filter(|e| !e.is_dir_like()) {
                    self.open_file(host, &e);
                }
            }
            item::AS_LOG if files_in_block(host) => {
                let files = in_view(&targets[..targets.len().min(1)], FileView::Log);
                self.to_file_block(host, files);
            }
            item::AS_LOG => {
                if let Some(e) = first.filter(|e| !e.is_dir_like()) {
                    self.open_as_log(host, &e);
                }
            }
            item::OPEN_DEFAULT => {
                if let Some(e) = first {
                    self.open_default(host, e.path.clone());
                }
            }
            item::RENAME => self.rename_cursor(),
            item::TRASH => self.ask_trash(),
            item::DELETE => self.ask_delete(),
            item::COPY_PATH => {
                let text: Vec<&str> = targets.iter().map(|e| e.path.as_str()).collect();
                Self::copy_text(host, text.join("\n"));
            }
            item::COPY_NAME => {
                let text: Vec<&str> = targets.iter().map(|e| e.name.as_str()).collect();
                Self::copy_text(host, text.join("\n"));
            }
            // A local terminal in a remote folder makes no sense.
            item::TERMINAL | item::DIR_TERMINAL if !self.local => {}
            item::TERMINAL => {
                let cwd = match first {
                    Some(e) if e.is_dir_like() => e.path,
                    _ => dir,
                };
                host.act(ViewAction::NewTerminal { cwd });
            }
            item::SHOW => {
                if let Some(e) = first {
                    self.system(if self.local {
                        platform::show_in_file_manager(&e.path)
                    } else {
                        Err(t::dir::not_local())
                    });
                }
            }
            item::NEW_DIR => self.start_prompt(PromptKind::NewDir),
            item::NEW_FILE => self.start_prompt(PromptKind::NewFile),
            item::DIR_COPY_PATH => Self::copy_text(host, dir),
            item::DIR_TERMINAL => host.act(ViewAction::NewTerminal { cwd: dir }),
            item::DIR_SHOW => self.open_default(host, dir),
            item::DOWNLOAD => self.ask_download(host),
            item::UPLOAD | item::UPLOAD_DIR => {
                let into = match first {
                    Some(e) if e.is_dir_like() => e.path,
                    _ => dir,
                };
                self.ask_upload(host, into, it == item::UPLOAD_DIR);
            }
            item::DIR_UPLOAD => self.ask_upload(host, dir, false),
            item::DIR_UPLOAD_DIR => self.ask_upload(host, dir, true),
            item::RELOAD => self.reload(),
            item::HIDDEN => self.model.toggle_hidden(),
            item::FILTER => self.open_filter(),
            item::PATH => self.start_path_edit(),
            _ => {}
        }
    }

    pub(super) fn open_filter(&mut self) {
        if self.filter.is_none() {
            self.filter = Some(LineEdit::default());
        }
        self.filter_focus = true;
    }

    pub(super) fn close_filter(&mut self) {
        self.filter = None;
        self.filter_focus = false;
        self.model.set_filter("");
    }

    pub(super) fn start_path_edit(&mut self) {
        self.mode = Mode::PathEdit {
            edit: LineEdit::new(self.model.path()),
            scroll: 0.0,
        };
    }

    /// Rows of the context menu: on an entry (`on_entry`) or on the free area.
    pub(super) fn context_rows(&self, block: BlockId, on_entry: bool) -> Vec<MenuRow> {
        let row = |label: Text, icon, it, shortcut: &str| MenuRow {
            label: Some(label),
            icon,
            shortcut: shortcut.to_owned(),
            cmd: Some(MenuCmd::View(block, it)),
        };
        let keyed = |label: Text, icon, it, shortcut: Text| MenuRow {
            label: Some(label),
            icon,
            shortcut: shortcut.resolve(),
            cmd: Some(MenuCmd::View(block, it)),
        };
        let sep = || MenuRow {
            label: None,
            icon: "",
            shortcut: String::new(),
            cmd: None,
        };
        let mut v = Vec::new();
        if on_entry {
            let targets = self.model.targets();
            let single = targets.len() == 1;
            let file = targets.first().is_some_and(|e| !e.is_dir_like());
            if single {
                v.push(row(t::dir::menu_open(), "folder-open", item::OPEN, "Enter"));
                // The counterpart of where "Öffnen" and "Bearbeiten" go
                // (`window.files_in_new_block`).
                if file && self.files_in_block {
                    v.push(row(
                        t::dir::menu_open_same_block(),
                        "folder-open",
                        item::SAME_BLOCK,
                        "",
                    ));
                }
                if file {
                    v.push(row(t::dir::menu_edit(), "pen", item::EDIT, ""));
                }
                if file && !self.files_in_block {
                    v.push(row(
                        t::dir::menu_view_in_block(),
                        "eye",
                        item::VIEW_IN_BLOCK,
                        "",
                    ));
                    v.push(row(
                        t::dir::menu_edit_in_block(),
                        "pen",
                        item::EDIT_IN_BLOCK,
                        "",
                    ));
                }
                if file {
                    v.push(row(
                        t::dir::menu_open_as_log(),
                        "file-lines",
                        item::AS_LOG,
                        "",
                    ));
                }
                // Programs, Explorer and local terminals only for this machine.
                if self.local {
                    v.push(row(
                        t::dir::menu_open_default(),
                        "up-right-from-square",
                        item::OPEN_DEFAULT,
                        "",
                    ));
                }
                v.push(sep());
                v.push(row(t::dir::menu_rename(), "i-cursor", item::RENAME, "F2"));
            } else if targets.iter().any(|e| !e.is_dir_like()) {
                // A selection of several: all its files become tabs.
                v.push(row(
                    t::dir::menu_edit_in_block(),
                    "pen",
                    item::EDIT_IN_BLOCK,
                    "",
                ));
                v.push(sep());
            }
            v.push(keyed(
                if self.model.style() == PathStyle::Posix {
                    t::dir::menu_trash_posix()
                } else {
                    t::dir::menu_trash()
                },
                "trash",
                item::TRASH,
                t::dir::key_del(),
            ));
            v.push(keyed(
                t::dir::menu_delete(),
                "trash",
                item::DELETE,
                t::dir::key_shift_del(),
            ));
            // Transfers between this machine and a remote one.
            if !self.local {
                v.push(sep());
                v.push(row(t::dir::menu_download(), "download", item::DOWNLOAD, ""));
                if single && !file {
                    v.push(row(t::dir::menu_upload(), "upload", item::UPLOAD, ""));
                    v.push(row(
                        t::dir::menu_upload_folder(),
                        "upload",
                        item::UPLOAD_DIR,
                        "",
                    ));
                }
            }
            v.push(sep());
            v.push(row(t::dir::menu_copy_path(), "copy", item::COPY_PATH, ""));
            v.push(row(t::dir::menu_copy_name(), "copy", item::COPY_NAME, ""));
            v.push(sep());
            if single && self.local {
                v.push(row(
                    t::dir::menu_terminal_here(),
                    "terminal",
                    item::TERMINAL,
                    "",
                ));
                v.push(row(
                    t::dir::menu_show_in_explorer(),
                    "folder-tree",
                    item::SHOW,
                    "",
                ));
                v.push(sep());
            }
        }
        v.push(row(
            t::dir::menu_new_folder(),
            "folder-plus",
            item::NEW_DIR,
            "",
        ));
        v.push(row(
            t::dir::menu_new_file(),
            "file-circle-plus",
            item::NEW_FILE,
            "",
        ));
        if !on_entry {
            v.push(sep());
            if self.local {
                v.push(row(
                    t::dir::menu_terminal_here(),
                    "terminal",
                    item::DIR_TERMINAL,
                    "",
                ));
                v.push(row(
                    t::dir::menu_show_in_explorer(),
                    "folder-tree",
                    item::DIR_SHOW,
                    "",
                ));
            }
            v.push(row(
                t::dir::menu_copy_path(),
                "copy",
                item::DIR_COPY_PATH,
                "",
            ));
            if !self.local {
                v.push(sep());
                v.push(row(t::dir::menu_upload(), "upload", item::DIR_UPLOAD, ""));
                v.push(row(
                    t::dir::menu_upload_folder(),
                    "upload",
                    item::DIR_UPLOAD_DIR,
                    "",
                ));
            }
            v.push(sep());
            v.push(row(
                t::dir::menu_reload(),
                "rotate-right",
                item::RELOAD,
                "F5",
            ));
            v.push(row(
                if self.model.show_hidden {
                    t::dir::menu_hide_hidden()
                } else {
                    t::dir::menu_show_hidden()
                },
                if self.model.show_hidden {
                    "eye-slash"
                } else {
                    "eye"
                },
                item::HIDDEN,
                "",
            ));
        }
        v
    }

    // ----- keyboard --------------------------------------------------------------------------

    /// Text typed while the view has the keyboard.
    fn insert_text(&mut self, host: &mut Host, text: &str) {
        match &mut self.mode {
            Mode::PathEdit { edit, .. } => {
                edit.insert(text);
            }
            Mode::Prompt(p) => {
                if p.edit.insert(text) {
                    p.error = None;
                }
            }
            Mode::Confirm(_) => {}
            Mode::List => {
                if self.filter_focus
                    && let Some(f) = &mut self.filter
                {
                    f.insert(text);
                    let t = f.text().to_owned();
                    self.model.set_filter(&t);
                } else {
                    self.model.type_ahead(text, Instant::now());
                }
            }
        }
        let _ = host;
    }

    fn paste(&mut self, host: &mut Host) -> bool {
        let editing = !matches!(self.mode, Mode::List | Mode::Confirm(_)) || self.filter_focus;
        if !editing {
            return false;
        }
        let text = host
            .app
            .clipboard
            .as_mut()
            .and_then(|cb| cb.get_text().ok());
        if let Some(t) = text {
            self.insert_text(host, &t);
        }
        true
    }

    /// Clipboard keys of a text field (Ctrl+C/X/V); returns whether the key was one.
    fn edit_clipboard(edit: &mut LineEdit, host: &mut Host, k: &KeyPress) -> Option<bool> {
        let ctrl = k.mods.ctrl && !k.mods.alt;
        match k.key {
            egui::Key::C if ctrl => {
                let s = edit.selected_text().to_owned();
                if !s.is_empty() {
                    Self::copy_text(host, s);
                }
                Some(false)
            }
            egui::Key::X if ctrl => {
                if let Some(s) = edit.cut() {
                    Self::copy_text(host, s);
                    return Some(true);
                }
                Some(false)
            }
            _ => None,
        }
    }

    fn key_list(&mut self, host: &mut Host, k: &KeyPress) -> bool {
        use egui::Key;
        let m = k.mods;
        let plain = !m.ctrl && !m.alt;
        // The keys bound to the block navigation (factory: Ctrl+Shift+Arrow) are never the list's
        // or the filter field's; they win over Alt+Arrow (folder history) when bound there.
        if crate::keys::is_nav_key(k.key, k.physical, m) {
            return false;
        }
        // The filter field takes text keys; list keys still work on the list.
        if self.filter_focus
            && let Some(f) = &mut self.filter
        {
            let list_key = matches!(
                k.key,
                Key::ArrowUp | Key::ArrowDown | Key::PageUp | Key::PageDown | Key::Enter
            );
            if k.key == Key::Escape {
                // Leaves the field, the filter stays; a further Esc closes it.
                self.filter_focus = false;
                return true;
            }
            if k.key == Key::Tab {
                self.filter_focus = false;
                return true;
            }
            if !list_key {
                if let Some(changed) = Self::edit_clipboard(f, host, k) {
                    if changed {
                        let t = f.text().to_owned();
                        self.model.set_filter(&t);
                    }
                    return true;
                }
                match f.key(k.key, m) {
                    EditOutcome::Ignored => {}
                    EditOutcome::Changed => {
                        let t = f.text().to_owned();
                        self.model.set_filter(&t);
                        return true;
                    }
                    _ => return true,
                }
            }
        }
        match k.key {
            Key::ArrowUp if m.alt && !m.ctrl => self.up(),
            Key::ArrowLeft if m.alt && !m.ctrl => self.go_back(),
            Key::ArrowRight if m.alt && !m.ctrl => self.go_forward(),
            Key::ArrowUp if cursor_arrow(m) => {
                self.model.move_cursor(-1, m.shift, m.ctrl);
            }
            Key::ArrowDown if cursor_arrow(m) => {
                self.model.move_cursor(1, m.shift, m.ctrl);
            }
            Key::PageUp if !m.alt => {
                self.model
                    .move_cursor(-(self.page_rows.max(1) as isize), m.shift, m.ctrl);
            }
            Key::PageDown if !m.alt => {
                self.model
                    .move_cursor(self.page_rows.max(1) as isize, m.shift, m.ctrl);
            }
            Key::Home if !m.alt => self.model.move_to(0, m.shift, m.ctrl),
            Key::End if !m.alt => self.model.move_to(usize::MAX, m.shift, m.ctrl),
            Key::Enter if plain => self.open_cursor(host),
            Key::Backspace if plain => self.up(),
            Key::Delete if plain && m.shift => self.ask_delete(),
            Key::Delete if plain => self.ask_trash(),
            Key::F2 if plain => self.rename_cursor(),
            Key::F5 if plain => self.reload(),
            Key::L if m.ctrl && !m.alt && !m.shift => self.start_path_edit(),
            Key::F if m.ctrl && !m.alt && !m.shift => self.open_filter(),
            Key::A if m.ctrl && !m.alt && !m.shift => self.model.select_all(),
            Key::Space if m.ctrl && !m.alt => self.model.toggle_cursor(),
            Key::Escape if plain => {
                if self.filter.is_some() {
                    self.close_filter();
                } else if self.banner.is_some() {
                    self.banner = None;
                } else {
                    self.model.clear_selection();
                }
            }
            Key::F10 if m.shift && !m.ctrl && !m.alt => {
                // Context menu of the entry with the cursor (keyboard).
                let rows = self.context_rows(host.block, self.model.cursor_entry().is_some());
                if let Some(at) = paint::cursor_menu_anchor(self) {
                    host.act(ViewAction::Menu { rows, at });
                }
            }
            _ => return false,
        }
        true
    }

    fn key_edit(&mut self, host: &mut Host, k: &KeyPress) -> bool {
        match &mut self.mode {
            Mode::PathEdit { edit, .. } => {
                if Self::edit_clipboard(edit, host, k).is_some() {
                    return true;
                }
                match edit.key(k.key, k.mods) {
                    EditOutcome::Submit => {
                        let text = edit.text().to_owned();
                        self.submit_path(&text);
                    }
                    EditOutcome::Cancel => self.mode = Mode::List,
                    EditOutcome::Ignored => return k.key == egui::Key::Tab,
                    _ => {}
                }
                true
            }
            Mode::Prompt(p) => {
                if let Some(changed) = Self::edit_clipboard(&mut p.edit, host, k) {
                    if changed {
                        p.error = None;
                    }
                    return true;
                }
                match p.edit.key(k.key, k.mods) {
                    EditOutcome::Submit => self.submit_prompt(),
                    EditOutcome::Cancel => self.mode = Mode::List,
                    EditOutcome::Changed => p.error = None,
                    EditOutcome::Ignored => return k.key == egui::Key::Tab,
                    EditOutcome::Moved => {}
                }
                true
            }
            Mode::Confirm(c) => {
                use egui::Key;
                match k.key {
                    Key::Escape => self.mode = Mode::List,
                    Key::Tab | Key::ArrowLeft | Key::ArrowRight => c.focus = 1 - c.focus.min(1),
                    Key::Enter | Key::Space => {
                        if c.focus == 0 {
                            self.confirm_yes();
                        } else {
                            self.mode = Mode::List;
                        }
                    }
                    _ => return k.mods.is_none(),
                }
                true
            }
            Mode::List => false,
        }
    }
}

/// Moves `entries` to the recycle bin; those it cannot take are reported for deleting.
fn trash_all(fs: &dyn FileSystem, entries: &[Entry]) -> OpDone {
    let mut failed = Vec::new();
    let mut errors = Vec::new();
    let mut reason: Option<Text> = None;
    let posix = fs.path_style() == PathStyle::Posix;
    for e in entries {
        // The drive check is about local drives; a remote file system decides itself in `trash`.
        if fs.is_local() && !platform::trash_available(&e.path) {
            reason = Some(if posix {
                t::dir::reason_no_bin_drive_posix()
            } else {
                t::dir::reason_no_bin_drive()
            });
            failed.push(e.clone());
            continue;
        }
        match fs.trash(&e.path) {
            Ok(()) => {}
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            // Only a missing trash is offered for deleting; other failures (file in use, no
            // permission) would fail there as well.
            Err(err) if err.kind() == ErrorKind::Unsupported => {
                if reason.is_none() {
                    let what = if posix {
                        t::dir::what_trash_posix()
                    } else {
                        t::dir::what_trash()
                    };
                    reason = Some(format::error_text(what, &err));
                }
                failed.push(e.clone());
            }
            Err(err) => errors.push(format::error_text(t::dir::what_move(e.name.as_str()), &err)),
        }
    }
    if failed.is_empty() && errors.is_empty() {
        OpDone::Done { select: None }
    } else {
        OpDone::TrashFailed {
            failed,
            reason: reason.unwrap_or_else(if posix {
                t::dir::reason_no_trash_posix
            } else {
                t::dir::reason_no_trash
            }),
            errors,
        }
    }
}

/// File name of the path of an error.
fn file_label(style: PathStyle, e: &FsError) -> String {
    style
        .file_name(e.path())
        .unwrap_or_else(|| e.path().to_owned())
}

/// Why `name` cannot be a file name (`None`: fine). On this machine the Windows rules apply
/// (stricter, names stay portable); on a remote POSIX machine (`posix_target`) only
/// `/` and NUL are forbidden, as there.
pub(crate) fn name_problem(name: &str, posix_target: bool) -> Option<Text> {
    if name.is_empty() {
        return Some(t::dir::name_empty());
    }
    if name == "." || name == ".." {
        return Some(t::dir::name_not_allowed());
    }
    if posix_target {
        if name.contains(['/', '\0']) {
            return Some(t::dir::name_slash());
        }
        return None;
    }
    if name.chars().any(|c| {
        matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control()
    }) {
        return Some(t::dir::name_chars());
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return Some(t::dir::name_dot_space());
    }
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit());
    if reserved {
        return Some(t::dir::name_reserved());
    }
    None
}

impl BlockContent for DirView {
    fn title(&self) -> String {
        let p = self.model.path();
        self.model
            .style()
            .file_name(p)
            .unwrap_or_else(|| p.to_owned())
    }

    fn tooltip(&self) -> String {
        self.model.path().to_owned()
    }

    fn menu(&self, block: BlockId) -> Vec<MenuRow> {
        let mut rows = self.context_rows(block, false);
        rows.push(MenuRow {
            label: Some(t::dir::menu_filter()),
            icon: "filter",
            shortcut: t::dir::key_ctrl_f().resolve(),
            cmd: Some(MenuCmd::View(block, item::FILTER)),
        });
        rows.push(MenuRow {
            label: Some(t::dir::menu_enter_path()),
            icon: "i-cursor",
            shortcut: t::dir::key_ctrl_l().resolve(),
            cmd: Some(MenuCmd::View(block, item::PATH)),
        });
        rows
    }

    fn menu_item(&mut self, host: &mut Host, it: u32) {
        self.run_item(host, it);
    }

    fn paint(
        &mut self,
        host: &mut Host,
        ui: &egui::Ui,
        g: &BlockGeom,
        active: bool,
        now: Instant,
    ) -> Painted {
        self.files_in_block = files_in_block(host);
        let wait = self.poll(now);
        self.poll_dialog(host);
        self.take_transfer_results(host);
        self.mouse_history(ui, g);
        let painted = {
            let _z = super::zscale::Scope::new(self.model.zoom);
            paint::paint(self, host, ui, g, active, now)
        };
        Painted {
            wait: match (wait, painted.wait) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            },
        }
    }

    fn key(&mut self, host: &mut Host, k: &KeyPress) -> bool {
        // AltGr characters (Ctrl+Alt on Windows) are text.
        if k.mods.ctrl
            && k.mods.alt
            && let Some(c) = crate::keys::ctrl_alt_char(k.physical, k.mods.shift)
        {
            self.insert_text(host, &c.to_string());
            return true;
        }
        let paste = (k.mods.ctrl && !k.mods.alt && k.key == egui::Key::V)
            || (k.mods.shift && k.key == egui::Key::Insert);
        if paste && self.paste(host) {
            return true;
        }
        if Self::question_open(host) {
            return Self::key_question(host, k);
        }
        if !matches!(self.mode, Mode::List) {
            return self.key_edit(host, k);
        }
        self.key_list(host, k)
    }

    fn text(&mut self, host: &mut Host, text: &str) {
        self.insert_text(host, text);
    }

    fn spec(&self) -> Option<BlockSpec> {
        Some(self.model.spec(self.src.source().clone()))
    }

    fn zoom_percent(&self) -> Option<u16> {
        Some(self.model.zoom)
    }

    fn set_zoom(&mut self, old: u16, new: u16) {
        self.rescale(f32::from(new) / f32::from(old.max(1)));
        self.model.zoom = new;
    }

    fn rescale(&mut self, ratio: f32) {
        // The scroll position is in points: keep the same rows in view.
        self.scroll *= ratio;
    }

    fn can_back(&self) -> bool {
        self.model.can_back()
    }

    fn back(&mut self, _host: &mut Host) {
        self.go_back();
    }

    fn file_drop(&self, pos: egui::Pos2) -> Option<crate::dnd::FileDrop> {
        self.drop_target(pos)
    }

    fn close(&mut self, _host: &mut Host) {
        // Dropping the handle ends watching (and the watch thread).
        self.watch = None;
        self.watch_job = None;
        self.load = None;
        self.ops.clear();
    }
}

/// Step in the folder history asked for by a mouse button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HistoryStep {
    Back,
    Forward,
}

/// The side buttons of the mouse: "back" (`Extra1`) and "forward" (`Extra2`).
pub(crate) fn history_step(button: egui::PointerButton) -> Option<HistoryStep> {
    match button {
        egui::PointerButton::Extra1 => Some(HistoryStep::Back),
        egui::PointerButton::Extra2 => Some(HistoryStep::Forward),
        _ => None,
    }
}

/// Sort column of a header click (paint.rs).
pub(super) fn sort_column(model: &mut DirModel, key: DirSort) {
    model.sort_by(key);
}

/// Whether ↑/↓ with `m` move the cursor of the list (the keys of the block navigation never get
/// here, see `key_list`). Alt+↑ goes up a folder.
fn cursor_arrow(m: egui::Modifiers) -> bool {
    !m.alt
}

#[cfg(test)]
mod tests {
    #[test]
    fn side_buttons_step_through_the_history() {
        use super::{HistoryStep, history_step};
        use eframe::egui::PointerButton as B;
        assert_eq!(history_step(B::Extra1), Some(HistoryStep::Back));
        assert_eq!(history_step(B::Extra2), Some(HistoryStep::Forward));
        assert_eq!(history_step(B::Primary), None);
        assert_eq!(history_step(B::Middle), None);
    }

    use super::*;
    use crate::view::source::tests::FakeFs;
    use tangram_layout::Source;

    #[test]
    fn block_navigation_is_not_the_list_cursor() {
        use egui::Modifiers as M;
        assert!(cursor_arrow(M::NONE));
        assert!(cursor_arrow(M::SHIFT));
        assert!(cursor_arrow(M::CTRL));
        assert!(!cursor_arrow(M::ALT));
        // Ctrl+Shift+Arrow (factory navigation) never reaches the cursor.
        assert!(crate::keys::is_nav_key(
            egui::Key::ArrowDown,
            None,
            M::CTRL | M::SHIFT
        ));
    }

    /// Picks up the running listing and watch job of `v`.
    fn settle(v: &mut DirView) {
        let end = Instant::now() + Duration::from_secs(10);
        while (v.load.is_some() || v.watch_job.is_some()) && Instant::now() < end {
            v.poll(Instant::now());
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(v.load.is_none(), "the listing finished");
    }

    fn names(v: &DirView) -> Vec<String> {
        let mut n: Vec<String> = (0..v.model.len())
            .filter_map(|i| v.model.row(i))
            .map(|r| r.entry.name.clone())
            .collect();
        n.sort();
        n
    }

    #[test]
    fn a_posix_source_is_listed_and_navigated_with_its_rules() {
        // Another machine with POSIX paths, without a helper: the view lists and
        // navigates through the source's worker and never touches this machine.
        let spec = BlockSpec::directory("").with_source(Source::unavailable());
        let mut v = DirView::new(FakeFs::handle(), &spec);
        assert_eq!(
            v.model.path(),
            "/home/u",
            "an empty path: the source's home"
        );
        assert!(!v.local, "host-bound actions are off");
        settle(&mut v);
        assert!(v.error().is_none());
        assert_eq!(names(&v), ["notes.md", "sub"]);
        // Into a folder (what Enter on it does) and up again.
        let sub = (0..v.model.len())
            .filter_map(|i| v.model.row(i))
            .find(|r| r.entry.name == "sub")
            .map(|r| r.entry.path.clone());
        assert_eq!(sub.as_deref(), Some("/home/u/sub"));
        v.navigate("/home/u/sub");
        settle(&mut v);
        assert_eq!(names(&v), ["c.txt", "deeper"]);
        v.up();
        settle(&mut v);
        assert_eq!(v.model.path(), "/home/u");
        v.go_back();
        settle(&mut v);
        assert_eq!(v.model.path(), "/home/u/sub");
        // The path field resolves with the source's rules.
        v.submit_path("deeper/../../sub/./deeper");
        settle(&mut v);
        assert_eq!(v.model.path(), "/home/u/sub/deeper");
        assert!(v.error().is_none());
        // The block keeps its source.
        assert_eq!(
            v.spec(),
            Some(BlockSpec::directory("/home/u/sub/deeper").with_source(Source::unavailable()))
        );
        // A folder that is not there: an error, no local fallback.
        v.navigate("/nowhere");
        settle(&mut v);
        assert!(v.error().is_some());
    }

    /// The commands of the context menu on the entry `name` of `v`.
    fn entry_items(v: &mut DirView, name: &str) -> Vec<u32> {
        let i = (0..v.model.len())
            .find(|i| v.model.row(*i).is_some_and(|r| r.entry.name == name))
            .unwrap();
        v.model.click(i, false, false);
        v.context_rows(BlockId(1), true)
            .iter()
            .filter_map(|r| match r.cmd {
                Some(MenuCmd::View(_, it)) => Some(it),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_menu_offers_the_counterpart_of_where_files_open() {
        let spec = BlockSpec::directory("").with_source(Source::unavailable());
        let mut v = DirView::new(FakeFs::handle(), &spec);
        settle(&mut v);
        // Default (`window.files_in_new_block` on): "Öffnen" and "Bearbeiten" go to the file
        // block, "Im selben Block öffnen" is the counterpart.
        assert!(v.files_in_block);
        let on = entry_items(&mut v, "notes.md");
        for it in [item::OPEN, item::SAME_BLOCK, item::EDIT, item::AS_LOG] {
            assert!(on.contains(&it), "{it}: {on:?}");
        }
        assert!(!on.contains(&item::VIEW_IN_BLOCK) && !on.contains(&item::EDIT_IN_BLOCK));
        // Off: as before, with "In neuem Block ansehen" and "In neuem Block bearbeiten".
        v.files_in_block = false;
        let off = entry_items(&mut v, "notes.md");
        for it in [
            item::OPEN,
            item::EDIT,
            item::VIEW_IN_BLOCK,
            item::EDIT_IN_BLOCK,
            item::AS_LOG,
        ] {
            assert!(off.contains(&it), "{it}: {off:?}");
        }
        assert!(!off.contains(&item::SAME_BLOCK));
        // Folders: none of these (they open in this view).
        for flag in [true, false] {
            v.files_in_block = flag;
            let dir = entry_items(&mut v, "sub");
            assert!(dir.contains(&item::OPEN));
            for it in [
                item::SAME_BLOCK,
                item::EDIT,
                item::VIEW_IN_BLOCK,
                item::EDIT_IN_BLOCK,
                item::AS_LOG,
            ] {
                assert!(!dir.contains(&it), "{it}: {dir:?}");
            }
        }
    }

    #[test]
    fn only_files_go_to_a_file_block_in_the_view_asked_for() {
        let e = |name: &str, dir: bool| Entry {
            name: name.to_owned(),
            path: format!("/t/{name}"),
            kind: if dir {
                tangram_fs::EntryKind::Dir
            } else {
                tangram_fs::EntryKind::File
            },
            size: 0,
            modified: None,
            hidden: false,
            read_only: false,
            link_target: None,
            target_is_dir: false,
            permissions: None,
        };
        let files = in_view(
            &[e("a.txt", false), e("sub", true), e("b.md", false)],
            FileView::Editor,
        );
        let got: Vec<(&str, FileView)> = files.iter().map(|f| (f.path.as_str(), f.view)).collect();
        assert_eq!(
            got,
            [
                ("/t/a.txt", FileView::Editor),
                ("/t/b.md", FileView::Editor)
            ]
        );
    }

    #[test]
    fn names_that_cannot_be_files() {
        assert!(name_problem("", false).is_some());
        assert!(name_problem("a/b", false).is_some());
        assert!(name_problem("a:b", false).is_some());
        assert!(name_problem("x.", false).is_some());
        assert!(name_problem("x ", false).is_some());
        assert!(name_problem("..", false).is_some());
        assert!(name_problem("CON", false).is_some());
        assert!(name_problem("com1.txt", false).is_some());
        assert!(name_problem("COMPUTER", false).is_none());
        assert!(name_problem("Neuer Ordner", false).is_none());
        assert!(name_problem(".gitignore", false).is_none());
        assert!(name_problem("Größe (2).txt", false).is_none());
        // A POSIX target: only `/` and NUL, besides the empty name and `.`/`..`.
        for ok in [
            "a:b",
            "x.",
            "x ",
            "CON",
            "com1.txt",
            r"a\b",
            "a*?<>|\"",
            "tab\tname",
        ] {
            assert!(name_problem(ok, true).is_none(), "{ok}");
        }
        for bad in ["", ".", "..", "a/b", "nul\0"] {
            assert!(name_problem(bad, true).is_some(), "{bad:?}");
        }
    }

    #[test]
    fn a_remote_folder_comes_through_the_helper_and_offers_no_local_actions() {
        // A remote source on a helper over pipes (POSIX fake file system).
        let (src, link) = crate::view::remote::tests::remote_handle();
        let web = Source::remote("web");
        let spec = BlockSpec::directory("").with_source(web.clone());
        let mut v = DirView::new(src, &spec);
        assert_eq!(v.model.path(), "/home/u", "the helper's home");
        assert!(!v.local);
        settle(&mut v);
        assert!(v.error().is_none());
        assert_eq!(names(&v), ["notes.md", "sub"]);
        v.navigate("/home/u/sub");
        settle(&mut v);
        assert_eq!(names(&v), ["c.txt", "deeper"]);
        assert_eq!(
            v.spec(),
            Some(BlockSpec::directory("/home/u/sub").with_source(web))
        );
        // No programs, Explorer or local terminals for a remote folder.
        let block = tangram_layout::BlockId(1);
        let labels: Vec<String> = v
            .context_rows(block, false)
            .iter()
            .chain(v.context_rows(block, true).iter())
            .filter_map(|r| {
                r.label
                    .as_ref()
                    .map(|l| l.resolve_in(tangram_i18n::Lang::De))
            })
            .collect();
        for hidden in [
            "Terminal hier öffnen",
            "Im Explorer zeigen",
            "Mit Standardprogramm öffnen",
        ] {
            assert!(!labels.iter().any(|l| l == hidden), "{hidden}: {labels:?}");
        }
        assert!(labels.iter().any(|l| l == "Neuer Ordner"));
        // The helper ends: reloading says the connection is gone (no local fallback).
        link.kill();
        v.reload();
        settle(&mut v);
        assert!(v.error().is_some(), "an error while disconnected");
        crate::view::remote::tests::poll_until(&*link, |s| {
            *s == crate::view::remote::LinkState::Ready
        });
        v.reload();
        settle(&mut v);
        assert!(v.error().is_none(), "works again after the restart");
    }
}
