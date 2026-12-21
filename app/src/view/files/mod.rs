//! File views: a file opened in a directory block shows in the same block in a fitting
//! view – text editor (`tangram-editor`), Markdown preview, picture, CSV table, or "cannot be
//! shown" ([`FileInfoView`]). [`kind`] chooses the view (the one place to extend, e.g. by the
//! log view); "Öffnen als …" in the block menu overrides it.
//!
//! One [`FileView`] per opened file: it loads through the worker threads (`tangram-fs`), watches
//! the file (bar "Datei wurde außerhalb geändert"), saves (Ctrl+S, conflict question), asks
//! before unsaved changes are lost (back, other file, reload; closing and quitting ask in the
//! app's close question) and remembers file, view, cursor, scroll position and wrapping for
//! the next start ([`OpenFile`] in the directory block's spec).

pub(crate) mod bg;
mod doc;
mod find;
pub(crate) mod kind;
#[cfg(test)]
mod legacy_enc_tests;
pub(crate) mod markdown;
mod picture;
mod table;
pub(crate) mod tabs;
#[cfg(test)]
mod utf16_tests;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, FontFamily, FontId, Id, Rect, UiBuilder, pos2, vec2};
use tangram_editor::{Editor, EditorEvent, EditorStyle, PreparedText, TextSnapshot};
use tangram_fs::{
    Entry, FileContent, FileInfo, FileSystem, FsError, PathStyle, Pending, TextFormat, WatchHandle,
};
use tangram_i18n::{Text, t};
use tangram_i18n_egui::{PainterText, ResponseText};
use tangram_layout::{BlockId, BlockSpec, FileView, OpenFile};

use self::doc::{Answer, Ask, Outside, Saved, Stamp, Step, Then};
use self::markdown::Doc;
use self::markdown::paint::{Out, Preview};
use self::picture::{Decoded, Picture};
use self::table::Table;
use self::table::paint::TableView;
use super::dir::format::error_text;
use super::dir::model::Row;
use super::dir::platform;
use super::fileinfo::FileInfoView;
use super::source::SourceHandle;
use super::ui::{self, font};
use super::{BlockContent, HeaderToggle, Host, KeyPress, Painted, ViewAction};
use crate::menu::{MenuCmd, MenuRow};
use crate::style;
use crate::tiles::BlockGeom;
use crate::view::ui::ButtonLook;

/// Entries of the block menu.
mod item {
    pub const BACK: u32 = 1;
    pub const SAVE: u32 = 2;
    pub const TOGGLE_EDIT: u32 = 3;
    pub const FIND: u32 = 4;
    pub const RELOAD: u32 = 5;
    pub const HEADER: u32 = 6;
    pub const OPEN_DEFAULT: u32 = 7;
    pub const SHOW: u32 = 8;
    pub const AUTO_RELOAD: u32 = 9;
    /// + index into `kind::OPEN_AS`.
    pub const OPEN_AS: u32 = 100;
    /// + index into `table::DELIMITERS`.
    pub const DELIM: u32 = 200;
}

/// Opens `path` in a new view; `want`: the view ("Bearbeiten", "Öffnen als …") or `Auto`.
pub(crate) fn open(
    host: &mut Host,
    src: Arc<SourceHandle>,
    path: &str,
    want: FileView,
) -> Box<dyn BlockContent> {
    let mut f = OpenFile::new(path);
    f.view = want;
    make(host, src, f, false)
}

/// The view of a file remembered in a directory block (after a restart).
pub(crate) fn restore(
    host: &mut Host,
    src: Arc<SourceHandle>,
    f: &OpenFile,
) -> Box<dyn BlockContent> {
    make(host, src, f.clone(), true)
}

/// The one place that creates file views. A view with its own [`BlockContent`] (the log view)
/// gets a branch here; [`FileBlock`] covers all others. Switching between such
/// views ("Öffnen als …") replaces the top view: [`ViewAction::Close`] then
/// [`ViewAction::Open`] with the result of [`open`].
fn make(
    host: &mut Host,
    src: Arc<SourceHandle>,
    f: OpenFile,
    restoring: bool,
) -> Box<dyn BlockContent> {
    match f.view {
        FileView::Log => {
            let spec = BlockSpec::log(f.path).with_source(src.source().clone());
            Box::new(super::log::LogView::new(host, src, &spec))
        }
        // The output of `tt view` in a tab: no file.
        FileView::Stream => Box::new(super::log::LogView::stream_tab(host, src, &f)),
        _ => Box::new(FileBlock::new(host, src, f, restoring)),
    }
}

/// What a load job found.
enum Loaded {
    Text {
        entry: Entry,
        view: FileView,
        format: TextFormat,
        info: FileInfo,
        built: Built,
        /// Shown above the view ("Reopen with encoding" did not work).
        note: Option<Text>,
        /// A file that is not text, opened anyway: how many NUL/CR symbols the text has.
        marks: usize,
    },
    Picture {
        entry: Entry,
        decoded: Decoded,
        /// External pictures that could not be read (after they were allowed).
        failed: usize,
    },
    Info {
        entry: Entry,
        note: Option<Text>,
    },
    Large {
        entry: Entry,
    },
    /// The file is missing and was opened as a new one (`tt edit`): an empty editor.
    New {
        built: Built,
    },
    Failed(Text),
}

/// The empty editor of a file that does not exist yet (`tt edit`).
fn new_file_job(fs: &dyn FileSystem, path: &str, dark: bool) -> Loaded {
    let style = fs.path_style();
    let dir = style.parent(path).unwrap_or_default();
    let name = style.file_name(path).unwrap_or_default();
    let built = build(
        FileView::Editor,
        Arc::from(""),
        &name,
        (&dir, style),
        TextFormat::default(),
        dark,
        false,
    );
    Loaded::New { built }
}

/// A view built from text (on a worker or background thread).
enum Built {
    Editor(PreparedText),
    Markdown(Doc, Arc<str>),
    Table(Table),
}

enum Body {
    Loading,
    Failed(Text),
    /// Text editor only.
    Editor,
    Markdown(Preview),
    Table(TableView),
    Picture(Picture),
    Info(FileInfoView),
}

/// Builds a view from text (Markdown parse + highlighting, CSV split, rope).
fn build(
    view: FileView,
    text: Arc<str>,
    name: &str,
    (dir, style): (&str, PathStyle),
    format: TextFormat,
    dark: bool,
    external: bool,
) -> Built {
    crate::fontfallback::note_text(&text);
    match view {
        FileView::Markdown => {
            let mut d = markdown::parse(&text, dir, style, external);
            markdown::highlight(&mut d, dark);
            Built::Markdown(d, text)
        }
        FileView::Table => Built::Table(Table::parse(text, None, kind::ext(name) == "tsv")),
        _ => {
            let (enc, le) = doc::to_editor(format);
            Built::Editor(PreparedText::with_line_ending(&text, enc, le))
        }
    }
}

/// `load_job_with` without SVG pictures and with the detected encoding (tests).
#[cfg(test)]
fn load_job(
    fs: &dyn FileSystem,
    path: &str,
    want: FileView,
    forced: bool,
    max_side: usize,
    dark: bool,
    external: bool,
) -> Loaded {
    load_job_with(fs, path, want, forced, max_side, dark, external, None, None)
}

/// Pictures an SVG references outside its folder, read beforehand, and how many could not be read.
type SvgFiles = (std::collections::HashMap<String, Arc<Vec<u8>>>, usize);

#[allow(clippy::too_many_arguments)]
fn load_job_with(
    fs: &dyn FileSystem,
    path: &str,
    want: FileView,
    forced: bool,
    max_side: usize,
    dark: bool,
    external: bool,
    svg_files: Option<SvgFiles>,
    read_as: Option<(tangram_editor::Encoding, bool)>,
) -> Loaded {
    let entry = match fs.stat(path) {
        Ok(e) => e,
        Err(e) => return Loaded::Failed(error_text(t::files::what_open_file(), &e)),
    };
    if entry.is_dir_like() {
        return Loaded::Failed(t::files::is_folder());
    }
    let style = fs.path_style();
    let dir = style.parent(path).unwrap_or_default();
    let view = kind::resolve(want, &entry.name, None);
    match view {
        FileView::Image => {
            let bytes = match fs.read_bytes(path, kind::IMAGE_LIMIT) {
                Ok(b) => b,
                Err(e) => {
                    return Loaded::Failed(error_text(t::files::what_open_image(), &e));
                }
            };
            // Pictures outside the SVG's folder come only from `svg_files` (read after the user allowed them).
            let mut ext = picture::Externals::none();
            ext.style = Some(style);
            let mut failed = 0;
            if let Some((files, f)) = svg_files {
                ext.files = files;
                failed = f;
            }
            match picture::decode(&entry.name, &bytes, max_side, &dir, fs.is_local(), &ext) {
                Ok(decoded) => Loaded::Picture {
                    entry,
                    decoded,
                    failed,
                },
                Err(msg) => Loaded::Info {
                    entry,
                    note: Some(msg),
                },
            }
        }
        FileView::Info => Loaded::Info { entry, note: None },
        _ => {
            if kind::needs_question(entry.size, forced) {
                return Loaded::Large { entry };
            }
            let limit = if forced {
                kind::TEXT_HARD_LIMIT
            } else {
                kind::TEXT_LIMIT
            };
            // "Reopen with encoding": if that fails, the detected encoding and a note.
            // A file that is not text, opened anyway, stays so (Windows-1252).
            let (read, note) = match read_as {
                Some((enc, raw)) => match fs.read_file_as(path, limit, doc::enc_to_fs(enc), raw) {
                    Err(e) if e.kind() != tangram_fs::ErrorKind::TooLarge => {
                        let again = if raw {
                            fs.read_file_as(path, limit, tangram_fs::Encoding::Windows1252, true)
                        } else {
                            fs.read_file(path, limit)
                        };
                        // Not even Windows-1252 (a helper too old for it): back to the info view, with the reason.
                        if raw && let Err(e2) = &again {
                            return Loaded::Info {
                                entry,
                                note: Some(doc::reopen_failed(
                                    tangram_editor::Encoding::Windows1252,
                                    e2,
                                )),
                            };
                        }
                        (again, Some(doc::reopen_failed(enc, &e)))
                    }
                    r => (r, None),
                },
                None => (fs.read_file(path, limit), None),
            };
            match read {
                Ok(FileContent::Text { text, format, info }) => {
                    let marks = if format.raw {
                        doc::raw_marks(text.chars())
                    } else {
                        0
                    };
                    let view = kind::resolve(want, &entry.name, Some(true));
                    let built = build(
                        view,
                        Arc::from(text),
                        &entry.name,
                        (&dir, style),
                        format,
                        dark,
                        external,
                    );
                    Loaded::Text {
                        entry,
                        view,
                        format,
                        info,
                        built,
                        note,
                        marks,
                    }
                }
                Ok(FileContent::Binary { .. }) => Loaded::Info {
                    note: (want != FileView::Auto).then(t::files::not_text),
                    entry,
                },
                Err(e) => Loaded::Failed(error_text(t::files::what_open_file(), &e)),
            }
        }
    }
}

/// Look of the editor from the app design and the terminal font.
fn editor_style(size: f32) -> EditorStyle {
    let dark = crate::palette::is_dark();
    let bg = crate::glass::bg(ui::BG.c());
    EditorStyle {
        font: FontId::new(size, FontFamily::Monospace),
        dark,
        background: bg,
        text: ui::TEXT.c(),
        cursor: ui::STRONG.c(),
        selection: ui::TEXT_SELECTION.c(),
        selection_text: ui::SELECTION_TEXT.c(),
        current_line: if dark {
            egui::Color32::from_white_alpha(8)
        } else {
            egui::Color32::from_black_alpha(10)
        },
        gutter_background: bg,
        line_number: ui::MUTED.c(),
        line_number_current: ui::DIM.c(),
        search_match: if dark {
            egui::Color32::from_rgb(0xEB, 0xCB, 0x8B)
        } else {
            egui::Color32::from_rgb(0xF5, 0xC0, 0x40)
        },
        search_current: egui::Color32::from_rgb(0xFF, 0x96, 0x1F),
        search_current_border: egui::Color32::from_rgb(0x8A, 0x3C, 0x00),
        search_match_text: egui::Color32::from_rgb(0x1A, 0x1A, 0x1A),
        accent: ui::ACCENT.c(),
        bar_background: ui::PANEL.c(),
        weak_text: ui::DIM.c(),
        error: ui::ERROR.c(),
        corner_radius: style::RADIUS_SM as u8,
    }
}

/// The keys bound to moving between blocks or tabs (factory: Ctrl+Shift+Arrow): switch the block,
/// also over an editor that gave its focus back.
fn released_nav_key(k: &KeyPress) -> bool {
    crate::keys::is_nav_key(k.key, k.physical, k.mods)
}

/// Whether the editor uses `k` (so that it does not run an app shortcut as well). The keys of the
/// block navigation as bound now are never the editor's.
fn editor_uses(k: &KeyPress) -> bool {
    use egui::Key;
    if released_nav_key(k) {
        return false;
    }
    let m = k.mods;
    if m.ctrl && m.alt {
        // AltGr characters.
        return crate::keys::ctrl_alt_char(k.physical, m.shift).is_some();
    }
    if m.alt {
        return k.key == Key::Z;
    }
    if m.ctrl {
        return matches!(
            k.key,
            Key::A
                | Key::C
                | Key::V
                | Key::X
                | Key::Z
                | Key::Y
                | Key::S
                | Key::F
                | Key::H
                | Key::G
                | Key::Home
                | Key::End
                | Key::ArrowLeft
                | Key::ArrowRight
                | Key::ArrowUp
                | Key::ArrowDown
                | Key::Backspace
                | Key::Delete
                | Key::Insert
                | Key::Enter
                | Key::Space
        );
    }
    if crate::keys::is_function_key(k.key) {
        // The editor only uses F3 (find next/previous); F7, F11, ... stay app shortcuts.
        return k.key == Key::F3;
    }
    true
}

/// Height of a bar above the view (outside change, read-only, messages).
const BAR_H: f32 = 30.0;

pub(crate) struct FileBlock {
    /// Serial of this view for its egui ids (not the block id: a block may hold several file
    /// views in tabs, and a view can move to another block).
    uid: u64,
    /// Where the file is.
    src: Arc<SourceHandle>,
    /// Path rules of the file system the file is on.
    style: PathStyle,
    path: String,
    name: String,
    /// The chosen view (`Auto`: by type).
    want: FileView,
    /// The view shown (resolved).
    shown: FileView,
    body: Body,
    /// Markdown / table: the editor is shown instead ("Bearbeiten").
    editing: bool,
    editor: Option<Editor>,
    /// The text as loaded (Markdown and table views without editor).
    text: Option<Arc<str>>,
    format: TextFormat,
    /// The file as read or saved (`None`: it does not exist any more).
    stamp: Option<Stamp>,
    read_only: bool,
    entry: Option<Entry>,
    load: Option<Pending<Loaded>>,
    loading_since: Instant,
    /// "Trotzdem öffnen" was answered.
    forced: bool,
    /// "Reopen with encoding" / "Open anyway": read the file in this encoding, as a file that is not text if
    /// `true` (until another file is shown).
    read_as: Option<(tangram_editor::Encoding, bool)>,
    /// A file that is not text, opened anyway, still read-only (until "Allow editing").
    raw_locked: bool,
    /// NUL/CR symbols of such a file as read or saved (more at saving: typed or pasted ones, see `doc::raw_marks`).
    raw_marks: usize,
    /// "Reopen with encoding" was chosen in the editor this frame.
    reopen_requested: Option<tangram_editor::Encoding>,
    ask: Option<Ask>,
    outside: Outside,
    watch: Option<WatchHandle>,
    watch_job: Option<Pending<Result<WatchHandle, FsError>>>,
    changed: Arc<AtomicBool>,
    check: Option<Pending<Result<FileInfo, FsError>>>,
    check_at: Option<Instant>,
    save: Option<(Pending<Result<FileInfo, FsError>>, TextSnapshot)>,
    /// Runs when the running save worked.
    after_save: Option<Then>,
    message: Option<(Text, bool)>,
    /// Files before this one (links followed in the preview).
    history: Vec<String>,
    /// State to apply after loading (restart, reload).
    restore: Option<OpenFile>,
    /// Lines to scroll to after the first frame of the editor.
    restore_top: Option<(usize, u8)>,
    zoom: u16,
    building: Option<(FileView, bg::Job<Built>)>,
    /// The editor text changed since the preview / table was built.
    stale: bool,
    focus_id: Option<Id>,
    had_keyboard: bool,
    /// Ctrl+S came from the editor this frame.
    save_requested: bool,
    /// The design (dark/light) the Markdown code colours were made for.
    built_dark: bool,
    /// The language the Markdown preview was built in (its picture placeholders are worded at parse time).
    built_lang: tangram_i18n::Lang,
    /// The user allowed pictures outside the file's folder for this block (never saved).
    external_ok: bool,
    /// SVG: references to pictures outside its folder that wait for permission.
    pic_refs: Vec<String>,
    /// External pictures of an SVG are loading, one after the other (the old view stays meanwhile).
    external_load: Option<ExtSvg>,
    /// The file did not exist when opened with `tt edit` and still does not: empty editor, saving creates it.
    new_file: bool,
    /// Reload without asking when the file changes outside (never over unsaved changes).
    auto_reload: bool,
    /// Line wrapping a new editor starts with: the remembered choice, else `window.wrap_by_default`
    /// (as of opening the file).
    wrap_start: bool,
}

/// A new serial for [`FileBlock::uid`].
fn next_uid() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// A running read of one picture: its reference, the job, and when it started.
type ExtRead = (String, Pending<Result<Vec<u8>, FsError>>, Instant);

/// Pictures outside an SVG's folder being read one by one, each with its own time limit.
struct ExtSvg {
    todo: Vec<String>,
    current: Option<ExtRead>,
    files: std::collections::HashMap<String, Arc<Vec<u8>>>,
    failed: usize,
    /// Reads that ran into the time limit: their worker threads may still be stuck.
    stuck: usize,
    decode: Option<Pending<Loaded>>,
}

/// A picture outside the folder that does not arrive within this time counts as unreadable.
const EXT_PIC_TIMEOUT: Duration = Duration::from_secs(15);
/// After this many stuck reads no more external pictures are tried (the worker threads are needed).
const EXT_PIC_STUCK_MAX: usize = 2;

impl FileBlock {
    fn new(host: &mut Host, src: Arc<SourceHandle>, f: OpenFile, restoring: bool) -> Self {
        let style = src.style();
        let name = style.file_name(&f.path).unwrap_or_else(|| f.path.clone());
        let mut v = Self {
            uid: next_uid(),
            src,
            style,
            path: f.path.clone(),
            name,
            want: f.view,
            shown: f.view,
            body: Body::Loading,
            editing: false,
            editor: None,
            text: None,
            format: TextFormat::default(),
            stamp: None,
            read_only: false,
            entry: None,
            load: None,
            loading_since: Instant::now(),
            forced: false,
            read_as: None,
            raw_locked: false,
            raw_marks: 0,
            reopen_requested: None,
            ask: None,
            outside: Outside::Same,
            watch: None,
            watch_job: None,
            changed: Arc::new(AtomicBool::new(false)),
            check: None,
            check_at: None,
            save: None,
            after_save: None,
            message: None,
            history: Vec::new(),
            restore: None,
            restore_top: None,
            zoom: f.zoom_percent,
            building: None,
            stale: false,
            focus_id: None,
            had_keyboard: false,
            save_requested: false,
            built_dark: crate::palette::is_dark(),
            built_lang: tangram_i18n::current(),
            external_ok: false,
            pic_refs: Vec::new(),
            external_load: None,
            new_file: f.new_file,
            auto_reload: f.auto_reload,
            wrap_start: doc::start_wrap(f.wrap, host.config().settings.window.wrap_by_default),
        };
        if restoring {
            v.restore = Some(f);
        }
        v
    }

    /// Pictures outside the file's folder that still wait for the user's permission.
    fn external_waiting(&self) -> usize {
        if self.external_ok {
            return 0;
        }
        match &self.body {
            Body::Markdown(p) if !self.editor_shown() => p.external_count(),
            Body::Picture(_) => self.pic_refs.len(),
            _ => 0,
        }
    }

    /// The user allows pictures outside the file's folder (until the block is closed).
    fn allow_external(&mut self, host: &mut Host, ctx: &egui::Context) {
        self.external_ok = true;
        if matches!(self.body, Body::Picture(_)) {
            // Popped from the end: local paths first, network paths (which may hang) last.
            let mut todo = self.pic_refs.clone();
            todo.sort_by_key(|h| std::cmp::Reverse(markdown::is_unc(h)));
            self.external_load = Some(ExtSvg {
                todo,
                current: None,
                files: Default::default(),
                failed: 0,
                stuck: 0,
                decode: None,
            });
            ctx.request_repaint();
        } else {
            self.rebuild(host, FileView::Markdown, None);
        }
    }

    /// Reads the external pictures of an SVG one by one (each with its own time limit), then decodes it again.
    fn poll_external(&mut self, host: &mut Host, ctx: &egui::Context) {
        let Some(mut st) = self.external_load.take() else {
            return;
        };
        loop {
            if let Some(job) = &st.decode {
                match job.try_take() {
                    Some(r) => {
                        self.loaded(host, ctx, r);
                        return;
                    }
                    None => break,
                }
            }
            if let Some((href, job, since)) = st.current.take() {
                match job.try_take() {
                    Some(Ok(b)) => {
                        st.files.insert(href, Arc::new(b));
                    }
                    Some(Err(_)) => st.failed += 1,
                    None if since.elapsed() > EXT_PIC_TIMEOUT => {
                        // The job is dropped; a stuck read stays on its worker thread.
                        st.failed += 1;
                        st.stuck += 1;
                    }
                    None => {
                        st.current = Some((href, job, since));
                        break;
                    }
                }
                continue;
            }
            if let Some(href) = st.todo.pop() {
                let unc = markdown::is_unc(&href);
                if (unc && st.stuck >= EXT_PIC_STUCK_MAX) || (unc && !self.src.is_local()) {
                    st.failed += 1;
                    continue;
                }
                let h = href.clone();
                let job = self
                    .src
                    .fs()
                    .run(move |fs: &dyn FileSystem| fs.read_bytes(&h, picture::SVG_PIC_BYTES));
                st.current = Some((href, job, Instant::now()));
                continue;
            }
            // All read: draw the SVG again with what arrived.
            let path = self.path.clone();
            let max_side = ctx.input(|i| i.max_texture_side);
            let dark = crate::palette::is_dark();
            let files = (std::mem::take(&mut st.files), st.failed);
            st.decode = Some(self.src.fs().run(move |fs: &dyn FileSystem| {
                load_job_with(
                    fs,
                    &path,
                    FileView::Image,
                    false,
                    max_side,
                    dark,
                    true,
                    Some(files),
                    None,
                )
            }));
        }
        self.external_load = Some(st);
    }

    fn modified(&self) -> bool {
        self.editor.as_ref().is_some_and(Editor::is_modified)
    }

    fn dir(&self) -> String {
        self.style.parent(&self.path).unwrap_or_default()
    }

    // ----- loading ---------------------------------------------------------------------------

    fn start_load(&mut self, ctx: &egui::Context) {
        let path = self.path.clone();
        let want = self.want;
        let forced = self.forced;
        let max_side = ctx.input(|i| i.max_texture_side);
        let dark = crate::palette::is_dark();
        let external = self.external_ok;
        let read_as = self.read_as;
        let create = self.new_file;
        self.load = Some(self.src.fs().run(move |fs: &dyn FileSystem| {
            // `tt edit` of a file that is not there (yet): an empty editor instead of an error.
            if create
                && matches!(fs.stat(&path), Err(e) if e.kind() == tangram_fs::ErrorKind::NotFound)
            {
                return new_file_job(fs, &path, dark);
            }
            load_job_with(
                fs, &path, want, forced, max_side, dark, external, None, read_as,
            )
        }));
        self.loading_since = Instant::now();
    }

    /// State of the editor / scroll position for a reload.
    fn snapshot_state(&self) -> OpenFile {
        self.open_file_state()
    }

    fn reload(&mut self) {
        self.restore = Some(self.snapshot_state());
        self.outside = Outside::Same;
        self.load = None;
        self.building = None;
        // The next paint starts loading (it has the egui context for the texture size).
        self.body = Body::Loading;
        self.editing = false;
        self.editor = None;
        self.text = None;
    }

    /// Switches "reload automatically" on or off. Switching on also takes over a change that waits.
    fn toggle_auto_reload(&mut self) {
        self.auto_reload = !self.auto_reload;
        if doc::auto_reloads(self.outside, self.auto_reload, self.modified()) {
            self.reload();
        }
    }

    /// Shows another file in this view (link, back).
    fn reset_to(&mut self, path: String) {
        self.path = path;
        self.name = self
            .style
            .file_name(&self.path)
            .unwrap_or_else(|| self.path.clone());
        self.want = FileView::Auto;
        self.shown = FileView::Auto;
        self.new_file = false;
        self.forced = false;
        self.read_as = None;
        self.raw_locked = false;
        // The permission for pictures outside the folder belongs to the file.
        self.external_ok = false;
        self.pic_refs.clear();
        self.external_load = None;
        self.stamp = None;
        self.entry = None;
        self.message = None;
        self.watch = None;
        self.watch_job = None;
        self.check = None;
        self.check_at = None;
        self.reload();
        self.restore = None;
    }

    fn loaded(&mut self, host: &mut Host, ctx: &egui::Context, r: Loaded) {
        let first = self.entry.is_none();
        // What is found now decides: a file that exists is no new file any more.
        if !matches!(r, Loaded::New { .. } | Loaded::Failed(_)) {
            self.new_file = false;
        }
        match r {
            Loaded::Failed(msg) => {
                self.body = Body::Failed(msg);
            }
            Loaded::New { built } => {
                self.shown = FileView::Editor;
                self.format = TextFormat::default();
                self.read_only = false;
                self.stamp = None;
                self.entry = None;
                self.install(built);
                // Nothing to watch yet: the folder is watched so that a file created meanwhile shows.
                if self.watch.is_none() && self.watch_job.is_none() {
                    self.start_watch(host);
                }
            }
            Loaded::Large { entry } => {
                self.ask = Some(Ask::Large(entry.size));
                self.entry = Some(entry);
                self.body = Body::Loading;
            }
            Loaded::Info { entry, note } => {
                self.shown = FileView::Info;
                // "Open anyway" did not work: no editor, so nothing stays locked or forced.
                self.read_as = None;
                self.raw_locked = false;
                self.message = note.map(|n| (n, false));
                self.body = Body::Info(
                    FileInfoView::new(Row::new(entry.clone()), self.src.is_local())
                        .offer_open_as_text(),
                );
                self.entry = Some(entry);
            }
            Loaded::Picture {
                entry,
                decoded,
                failed,
            } => {
                self.shown = FileView::Image;
                self.pic_refs = if self.external_ok {
                    Vec::new()
                } else {
                    decoded.external.clone()
                };
                if failed > 0 {
                    self.message = Some((t::files::ext_pics_failed(failed, failed), true));
                }
                self.stamp = Some(Stamp {
                    modified: entry.modified,
                    size: entry.size,
                });
                self.body = Body::Picture(Picture::new(ctx, &self.path, decoded, entry.size));
                self.entry = Some(entry);
            }
            Loaded::Text {
                entry,
                view,
                format,
                info,
                built,
                note,
                marks,
            } => {
                self.raw_marks = marks;
                if let Some(n) = note {
                    // Read with the detected encoding instead: a later reload detects again.
                    self.read_as = None;
                    self.message = Some((n, true));
                }
                self.shown = view;
                self.format = format;
                self.read_only = info.read_only;
                self.stamp = Some(Stamp::from(&info));
                self.entry = Some(entry);
                self.install(built);
            }
        }
        if first && self.entry.is_some() {
            self.start_watch(host);
        }
    }

    /// Puts a built view in place.
    fn install(&mut self, built: Built) {
        let restore = self.restore.take();
        match built {
            Built::Editor(prepared) => {
                let wrap_start = self.wrap_start;
                let mut ed = self.editor.take().unwrap_or_else(|| {
                    let mut e = Editor::new(("file-editor", self.uid, self.path.clone()));
                    e.set_wrap(wrap_start);
                    e.handle_zoom = false;
                    e.reserved_key = Some(|k, m| crate::keys::is_nav_key(k, None, m));
                    e.offer_reopen = true;
                    // The bar fields get the menu and clipboard of the app's other fields.
                    e.set_field_fn(|ui, id, edit| ui.add(crate::inputs::Field::new(id, edit)));
                    e
                });
                ed.load(prepared);
                ed.detect_syntax(std::path::Path::new(&self.path));
                ed.set_read_only(self.read_only || self.raw_locked);
                if let Some(r) = &restore {
                    ed.set_wrap(doc::start_wrap(r.wrap, wrap_start));
                    if r.cursor > 0 {
                        ed.select(r.cursor..r.cursor);
                    }
                    self.restore_top = Some((r.top_line, 8));
                }
                self.editor = Some(ed);
                if self.shown == FileView::Editor
                    || matches!(self.body, Body::Loading | Body::Failed(_))
                {
                    self.body = Body::Editor;
                } else {
                    self.editing = true;
                }
                self.stale = false;
            }
            Built::Markdown(d, text) => {
                match &mut self.body {
                    Body::Markdown(p) => p.set_doc(d),
                    _ => {
                        let mut p = Preview::new(d);
                        if let Some(r) = &restore {
                            p.scroll = r.top_line as f32;
                        }
                        self.body = Body::Markdown(p);
                    }
                }
                if self.editor.is_none() {
                    self.text = Some(text);
                }
            }
            Built::Table(t) => {
                let t = Arc::new(t);
                match &mut self.body {
                    Body::Table(tv) => tv.replace_table(t),
                    _ => {
                        let text = t.text().clone();
                        let mut tv = TableView::new(t);
                        if let Some(r) = &restore {
                            tv.set_top_row(r.top_line);
                        }
                        self.body = Body::Table(tv);
                        if self.editor.is_none() {
                            self.text = Some(text);
                        }
                    }
                }
            }
        }
    }

    /// Builds `view` from the current text (editor or as loaded) in the background.
    fn rebuild(&mut self, host: &mut Host, view: FileView, delim: Option<u8>) {
        let text: Arc<str> = match (&self.editor, &self.text) {
            (Some(e), _) => Arc::from(e.text()),
            (None, Some(t)) => t.clone(),
            (None, None) => return,
        };
        let name = self.name.clone();
        let dir = self.dir();
        let style = self.style;
        let format = self.format;
        let dark = crate::palette::is_dark();
        let external = self.external_ok;
        let job = bg::Job::spawn("build", host.waker(), move || match (view, delim) {
            (FileView::Table, Some(d)) => Built::Table(Table::parse(text, Some(d), false)),
            _ => build(view, text, &name, (&dir, style), format, dark, external),
        });
        self.building = job.map(|j| (view, j));
    }

    // ----- watching --------------------------------------------------------------------------

    /// Watches the folder of the file (also sees the file deleted and created again).
    fn start_watch(&mut self, host: &mut Host) {
        let (tx, rx) = std::sync::mpsc::channel::<tangram_fs::FsEvent>();
        let flag = self.changed.clone();
        let waker = host.waker();
        let me = self.path.clone();
        let spawned = std::thread::Builder::new()
            .name("tangram-file-watch".into())
            .spawn(move || {
                while let Ok(ev) = rx.recv() {
                    if ev.paths.is_empty() || ev.paths.iter().any(|p| doc::same_path(p, &me)) {
                        flag.store(true, Ordering::Relaxed);
                        waker();
                    }
                }
            });
        if spawned.is_err() {
            return;
        }
        let dir = self.dir();
        self.watch_job = Some(
            self.src
                .fs()
                .run(move |fs: &dyn FileSystem| fs.watch(&dir, tx)),
        );
    }

    fn poll_watch(&mut self, now: Instant) -> Option<Duration> {
        if let Some(job) = &self.watch_job
            && let Some(r) = job.try_take()
        {
            self.watch_job = None;
            self.watch = r.ok();
        }
        if self.changed.swap(false, Ordering::Relaxed) {
            // Writers save in bursts: look a moment later.
            self.check_at = Some(now + Duration::from_millis(150));
        }
        if let Some(job) = &self.check
            && let Some(r) = job.try_take()
        {
            self.check = None;
            let now_stamp = r.as_ref().map(Stamp::from).map_err(FsError::kind);
            match doc::compare(self.stamp, now_stamp) {
                Outside::Same => {}
                o => {
                    if doc::auto_reloads(o, self.auto_reload, self.modified()) {
                        // The restore state keeps scroll position and cursor.
                        self.reload();
                    } else {
                        self.outside = o;
                    }
                    if o == Outside::Deleted {
                        self.stamp = None;
                    } else if self.stamp.is_none() {
                        // Created again: what is there now is the known state.
                        self.stamp = now_stamp.ok();
                    }
                }
            }
        }
        match self.check_at {
            Some(at)
                if at <= now
                    && self.check.is_none()
                    && self.save.is_none()
                    && self.load.is_none() =>
            {
                self.check_at = None;
                let path = self.path.clone();
                self.check = Some(
                    self.src
                        .fs()
                        .run(move |fs: &dyn FileSystem| fs.file_info(&path)),
                );
                None
            }
            Some(at) => Some(
                at.saturating_duration_since(now)
                    .max(Duration::from_millis(20)),
            ),
            None => None,
        }
    }

    // ----- saving ----------------------------------------------------------------------------

    fn save(&mut self, overwrite: bool) {
        let Some(ed) = &self.editor else {
            return;
        };
        if self.save.is_some() {
            return;
        }
        if self.read_only {
            self.message = Some((t::files::read_only_save(), true));
            self.after_save = None;
            return;
        }
        let snap = ed.snapshot();
        let raw = self.format.raw;
        // A file opened anyway: a NUL/CR symbol that was not read from the file would silently become a byte.
        if raw && doc::raw_marks(snap.rope().chars()) > self.raw_marks {
            self.message = Some((t::files::raw_typed_marks(), true));
            self.after_save = None;
            return;
        }
        // A character the encoding cannot hold: ask before writing anything (never a silent `?`).
        if let Some(u) = doc::unencodable(&snap, raw) {
            self.ask = Some(Ask::Unencodable {
                ch: u.ch,
                line: u.line,
                encoding: snap.encoding(),
                overwrite,
            });
            return;
        }
        let path = self.path.clone();
        let format = TextFormat {
            raw,
            ..doc::to_fs(snap.encoding(), snap.line_ending())
        };
        let expected = if overwrite {
            None
        } else {
            self.stamp.and_then(|s| s.modified)
        };
        let text_snap = snap.clone();
        let job = self.src.fs().run(move |fs: &dyn FileSystem| {
            let text = text_snap.rope().to_string();
            fs.write_file(&path, &text, format, expected)
        });
        self.save = Some((job, snap));
    }

    fn poll_save(&mut self, host: &mut Host) {
        let Some((job, _)) = &self.save else {
            return;
        };
        let Some(r) = job.try_take() else {
            return;
        };
        let Some((_, snap)) = self.save.take() else {
            return;
        };
        match doc::save_outcome(r) {
            Saved::Ok(info) => {
                if let Some(ed) = &mut self.editor {
                    ed.mark_saved(&snap);
                }
                self.format = TextFormat {
                    raw: self.format.raw,
                    ..doc::to_fs(snap.encoding(), snap.line_ending())
                };
                if self.format.raw {
                    self.raw_marks = doc::raw_marks(snap.rope().chars());
                }
                self.stamp = Some(Stamp::from(&info));
                self.outside = Outside::Same;
                self.message = None;
                // The file exists now; from here on it is watched like any other.
                self.new_file = false;
                if self.watch.is_none() && self.watch_job.is_none() {
                    self.start_watch(host);
                }
                if let Some(then) = self.after_save.take() {
                    self.run_then(host, then);
                }
            }
            Saved::Conflict => {
                self.ask = Some(Ask::Conflict);
            }
            Saved::Failed(msg) => {
                self.message = Some((msg, true));
                self.after_save = None;
            }
        }
    }

    // ----- questions and navigation ----------------------------------------------------------

    fn request(&mut self, host: &mut Host, then: Then) {
        match doc::guard(self.modified(), then) {
            Ok(t) => self.run_then(host, t),
            Err(ask) => self.ask = Some(ask),
        }
    }

    fn run_then(&mut self, host: &mut Host, then: Then) {
        match then {
            Then::Back => match self.history.pop() {
                Some(prev) => self.reset_to(prev),
                None => host.act(ViewAction::Close),
            },
            Then::Navigate(p) => {
                let name = self.style.file_name(&p).unwrap_or_default();
                if super::log::is_log_file(&name, 0, &host.config().log_view) {
                    // A linked log opens in the log view, replacing this one.
                    self.editor = None;
                    let mut f = OpenFile::new(p);
                    f.view = FileView::Log;
                    let log = make(host, self.src.clone(), f, false);
                    host.act(ViewAction::Close);
                    host.act(ViewAction::Open(log));
                    return;
                }
                self.history.push(self.path.clone());
                self.reset_to(p);
            }
            Then::Reload => self.reload(),
            Then::CloseTab => host.act(ViewAction::CloseFileTab),
            Then::Reopen(enc) => {
                self.read_as = Some((enc, self.format.raw));
                self.message = None;
                self.reload();
            }
            Then::OpenAs(FileView::Log) => {
                // The log view is a view of its own: it replaces this one.
                self.editor = None;
                let mut f = OpenFile::new(self.path.clone());
                f.view = FileView::Log;
                let log = make(host, self.src.clone(), f, false);
                host.act(ViewAction::Close);
                host.act(ViewAction::Open(log));
            }
            Then::OpenAs(v) => {
                self.want = v;
                self.shown = v;
                self.editor = None;
                self.reload();
                self.restore = None;
            }
        }
    }

    fn answer(&mut self, host: &mut Host, a: Answer) {
        let Some(ask) = self.ask.take() else {
            return;
        };
        match ask {
            Ask::Unsaved(then) => match doc::answer_unsaved(a, then) {
                Step::Run(t) => self.run_then(host, t),
                Step::SaveThen(t) => {
                    self.after_save = Some(t);
                    self.save(false);
                }
                Step::Stay => {}
            },
            Ask::Conflict => {
                if a == Answer::Yes {
                    self.save(true);
                } else {
                    self.after_save = None;
                }
            }
            Ask::Unencodable { overwrite, .. } => {
                if a == Answer::Yes {
                    // "Save as UTF-8": the encoding changes in the editor, the save goes on (and what was to
                    // follow it, e.g. closing).
                    if let Some(ed) = &mut self.editor {
                        ed.set_encoding(tangram_editor::Encoding::Utf8);
                    }
                    self.save(overwrite);
                } else {
                    self.after_save = None;
                }
            }
            Ask::Large(_) => match a {
                Answer::Yes => {
                    self.forced = true;
                    self.reload();
                }
                Answer::Log => self.run_then(host, Then::OpenAs(FileView::Log)),
                Answer::Discard | Answer::Cancel => self.run_then(host, Then::Back),
            },
        }
    }

    /// "Open anyway" in the view of a file that is not text: the editor shows it as Windows-1252, read-only until
    /// "Allow editing"; NUL and CR bytes as symbols that are written back as the same bytes.
    fn open_anyway(&mut self) {
        self.read_as = Some((tangram_editor::Encoding::Windows1252, true));
        self.raw_locked = true;
        self.want = FileView::Editor;
        self.shown = FileView::Editor;
        self.message = None;
        self.reload();
    }

    /// "Allow editing" of a file opened anyway.
    fn allow_raw_editing(&mut self) {
        self.raw_locked = false;
        if let Some(ed) = &mut self.editor {
            ed.set_read_only(self.read_only);
        }
    }

    /// "Öffnen als …".
    fn open_as(&mut self, host: &mut Host, v: FileView) {
        if v == self.shown && !self.editing {
            return;
        }
        let have_text = self.editor.is_some() || self.text.is_some();
        if kind::reads_text(v) && have_text {
            self.want = v;
            self.shown = v;
            self.editing = false;
            if v == FileView::Editor {
                if self.editor.is_some() {
                    self.body = Body::Editor;
                } else {
                    self.body = Body::Loading;
                    self.rebuild(host, v, None);
                }
            } else {
                self.body = Body::Loading;
                self.rebuild(host, v, None);
            }
            return;
        }
        self.request(host, Then::OpenAs(v));
    }

    /// "Bearbeiten" / back to the preview (Markdown, table).
    fn toggle_edit(&mut self, host: &mut Host) {
        if !matches!(self.body, Body::Markdown(_) | Body::Table(_)) {
            return;
        }
        if self.editing {
            self.editing = false;
            if self.stale {
                self.stale = false;
                self.rebuild(host, self.shown, None);
            }
            return;
        }
        if let Some(ed) = &mut self.editor {
            ed.request_focus();
            self.editing = true;
        } else if self.building.is_none() {
            // The editor is prepared in the background; it opens when ready.
            let Some(text) = self.text.clone() else {
                return;
            };
            let format = self.format;
            let job = bg::Job::spawn("prepare", host.waker(), move || {
                let (enc, le) = doc::to_editor(format);
                Built::Editor(PreparedText::with_line_ending(&text, enc, le))
            });
            self.building = job.map(|j| (FileView::Editor, j));
        }
    }

    fn poll_build(&mut self) {
        let Some((_, job)) = &self.building else {
            return;
        };
        let Some(r) = job.poll() else {
            return;
        };
        self.building = None;
        match r {
            Ok(b) => self.install(b),
            Err(()) => self.body = Body::Failed(t::files::view_failed()),
        }
    }

    fn open_find(&mut self) {
        match (&mut self.body, self.editing) {
            (Body::Editor, _) | (_, true) => {
                if let Some(e) = &mut self.editor {
                    e.open_find();
                }
            }
            (Body::Markdown(p), false) => p.open_find(),
            (Body::Table(t), false) => t.open_find(),
            _ => {}
        }
    }

    fn open_target(&mut self, host: &mut Host, t: markdown::Target) {
        match t {
            markdown::Target::Web(u) | markdown::Target::Mail(u) => {
                if let Err(e) = platform::open_with_default(&u) {
                    self.message = Some((e, true));
                }
            }
            markdown::Target::Local(p) => self.request(host, Then::Navigate(p)),
            markdown::Target::Anchor(_) | markdown::Target::Unsupported(_) => {}
        }
    }

    /// The editor gave the focus back with Esc: the keys that reach the block now.
    /// `None`: the editor has the focus, nothing special.
    fn released_key(&mut self, k: &KeyPress) -> Option<bool> {
        let ed = self.editor.as_mut().filter(|e| e.is_released())?;
        let m = k.mods;
        if released_nav_key(k) {
            // Block navigation (the word selection of the editor is not meant here).
            return Some(false);
        }
        if k.key == egui::Key::Escape && m.is_none() {
            // A further Esc: the editor's Esc already did its work (find, selection) before.
            return Some(true);
        }
        if m.ctrl && k.key == egui::Key::S {
            return None;
        }
        if editor_uses(k) && crate::inputs::key_reclaims_fields(k.key, m) {
            ed.reclaim_focus();
            return Some(true);
        }
        None
    }

    /// The editor is shown (editor view, or Markdown / table while editing).
    fn editor_shown(&self) -> bool {
        self.editor.is_some() && (matches!(self.body, Body::Editor) || self.editing)
    }

    fn open_file_state(&self) -> OpenFile {
        let mut f = OpenFile::new(self.path.clone());
        f.view = self.want;
        f.zoom_percent = self.zoom;
        f.new_file = self.new_file;
        f.auto_reload = self.auto_reload;
        if let Some(e) = &self.editor {
            f.cursor = e.selection().end;
            f.wrap = Some(e.wrap());
        } else {
            f.wrap = Some(self.wrap_start);
        }
        f.top_line = match &self.body {
            Body::Editor => self.editor.as_ref().map_or(0, |e| e.visible_lines().start),
            Body::Markdown(p) => p.scroll.max(0.0) as usize,
            Body::Table(t) => t.top_row(),
            _ => 0,
        };
        // Before the first frame the remembered values still count.
        if let Some(r) = &self.restore {
            f.cursor = r.cursor;
            f.top_line = r.top_line;
            f.wrap = Some(doc::start_wrap(r.wrap, self.wrap_start));
        }
        if let Some((top, _)) = self.restore_top {
            f.top_line = top;
        }
        f
    }

    // ----- drawing ---------------------------------------------------------------------------

    /// Bars above the view; returns the remaining rect.
    fn bars(&mut self, host: &mut Host, ui: &egui::Ui, mut r: Rect) -> Rect {
        let id = Id::unique(("file-bars", self.uid));
        let modified = self.modified();
        if let Some((text, button)) = doc::outside_text(self.outside, modified) {
            let bar = Rect::from_min_size(r.min, vec2(r.width(), BAR_H));
            r.min.y = bar.max.y;
            let p = ui.painter_at(bar);
            p.rect_filled(bar, 0.0, ui::NOTICE.c());
            p.text_t(
                pos2(bar.min.x + 10.0, bar.center().y),
                Align2::LEFT_CENTER,
                &text,
                font(13.0),
                ui::TEXT.c(),
            );
            let mut x = bar.max.x - 8.0;
            let mut clicked = None;
            let keep = if self.outside == Outside::Deleted {
                t::files::bar_hide()
            } else {
                t::files::bar_keep()
            };
            let auto = (self.outside == Outside::Changed).then(t::files::bar_auto_reload);
            for (label, what) in [(Some(keep), 0), (button, 1), (auto, 2)] {
                let Some(label) = label else {
                    continue;
                };
                let w = ui::button_width(&p, &label);
                let b = Rect::from_min_size(pos2(x - w, bar.min.y + 4.0), vec2(w, BAR_H - 8.0));
                x -= w + 6.0;
                if ui::button(
                    ui,
                    &p,
                    b,
                    id.with(("outside", what)),
                    &label,
                    ButtonLook::PLAIN.focus(what == 1),
                ) {
                    clicked = Some(what);
                }
            }
            match clicked {
                Some(1) => self.reload(),
                Some(2) => {
                    self.auto_reload = true;
                    // Unsaved own changes stay: the bar remains until they are saved or dropped.
                    if !modified {
                        self.reload();
                    }
                }
                Some(_) => self.outside = Outside::Same,
                None => {}
            }
        }
        let waiting = self.external_waiting();
        if waiting > 0 || self.external_load.is_some() {
            let bar = Rect::from_min_size(r.min, vec2(r.width(), BAR_H));
            r.min.y = bar.max.y;
            let p = ui.painter_at(bar);
            p.rect_filled(bar, 0.0, ui::NOTICE.c());
            let text = if self.external_load.is_some() {
                t::files::ext_pics_loading()
            } else {
                t::files::ext_pics(waiting, waiting)
            };
            let label = t::files::ext_pics_load();
            let ask = self.external_load.is_none();
            let w = ui::button_width(&p, &label);
            // The text gives way to the button in a narrow block.
            let text_end = if ask { bar.max.x - w - 16.0 } else { bar.max.x };
            let tp = p.with_clip_rect(Rect::from_min_max(bar.min, pos2(text_end, bar.max.y)));
            tp.text_t(
                pos2(bar.min.x + 10.0, bar.center().y),
                Align2::LEFT_CENTER,
                &text,
                font(13.0),
                ui::TEXT.c(),
            );
            if ask {
                let b = Rect::from_min_size(
                    pos2(bar.max.x - 8.0 - w, bar.min.y + 4.0),
                    vec2(w, BAR_H - 8.0),
                );
                if ui::button(
                    ui,
                    &p,
                    b,
                    id.with("ext-pics"),
                    &label,
                    ButtonLook::PLAIN.focus(true),
                ) {
                    self.allow_external(host, ui.ctx());
                }
            }
        }
        if self.raw_locked && self.editor_shown() && self.editor.is_some() {
            let bar = Rect::from_min_size(r.min, vec2(r.width(), BAR_H));
            r.min.y = bar.max.y;
            let p = ui.painter_at(bar);
            p.rect_filled(bar, 0.0, ui::NOTICE.c());
            let label = t::files::raw_allow_edit();
            let w = ui::button_width(&p, &label);
            let text_r = Rect::from_min_max(bar.min, pos2(bar.max.x - w - 16.0, bar.max.y));
            // Cut off in a narrow block: the whole hint on hover.
            ui.interact(text_r, id.with("raw-hint"), egui::Sense::hover())
                .on_hover_t(t::files::raw_hint());
            let tp = p.with_clip_rect(text_r);
            tp.text_t(
                pos2(bar.min.x + 10.0, bar.center().y),
                Align2::LEFT_CENTER,
                t::files::raw_hint(),
                font(13.0),
                ui::TEXT.c(),
            );
            let b = Rect::from_min_size(
                pos2(bar.max.x - 8.0 - w, bar.min.y + 4.0),
                vec2(w, BAR_H - 8.0),
            );
            if ui::button(
                ui,
                &p,
                b,
                id.with("raw-edit"),
                &label,
                ButtonLook::PLAIN.focus(true),
            ) {
                self.allow_raw_editing();
            }
        }
        let read_only_hint = self.read_only && self.editor_shown();
        let msg = match &self.message {
            Some((m, err)) => Some((m.clone(), *err)),
            None if read_only_hint => Some((t::files::read_only_hint(), false)),
            None if self.new_file && self.editor_shown() => {
                Some((t::files::new_file_hint(), false))
            }
            None => None,
        };
        if let Some((text, err)) = msg {
            // The text wraps left of the close button; a narrow block gets a taller bar instead of a cut text.
            let wrap =
                (r.width() - 10.0 - if self.message.is_some() { 36.0 } else { 10.0 }).max(40.0);
            let galley = ui.painter().layout_t(
                &text,
                font(13.0),
                if err { ui::ERROR.c() } else { ui::DIM.c() },
                wrap,
            );
            let bar =
                Rect::from_min_size(r.min, vec2(r.width(), BAR_H.max(galley.size().y + 12.0)));
            r.min.y = bar.max.y;
            let p = ui.painter_at(bar);
            p.rect_filled(
                bar,
                0.0,
                if err {
                    ui::NOTICE_ERROR.c()
                } else {
                    ui::PANEL.c()
                },
            );
            p.galley(
                pos2(bar.min.x + 10.0, bar.center().y - galley.size().y / 2.0),
                galley,
                if err { ui::ERROR.c() } else { ui::DIM.c() },
            );
            if self.message.is_some() {
                let b =
                    Rect::from_min_size(pos2(bar.max.x - 28.0, bar.min.y + 4.0), vec2(22.0, 22.0));
                if ui::icon_button(
                    ui,
                    &p,
                    b,
                    id.with("msg-close"),
                    "xmark",
                    &t::files::bar_hide(),
                    false,
                ) {
                    self.message = None;
                }
            }
        }
        let _ = host;
        r
    }

    /// The question over the view (modal inside the block).
    fn paint_ask(&mut self, host: &mut Host, ui: &egui::Ui, body: Rect) {
        let Some(ask) = &self.ask else {
            return;
        };
        let p = ui.painter_at(body);
        p.rect_filled(body, 0.0, egui::Color32::from_black_alpha(90));
        let text = doc::question(ask, &self.name);
        let buttons = doc::buttons(ask);
        let w = (body.width() - 32.0).clamp(160.0, 460.0);
        let galley = p.layout_t(&text, font(14.0), ui::TEXT.c(), w - 32.0);
        // The keys the question reacts to, from the table its key handling uses.
        let hint = crate::dialog_keys::layout(&p, &doc::key_hints(ask), ui::DIM.c(), w - 32.0);
        let hint_h = hint.as_ref().map_or(0.0, |h| h.size().y + 8.0);
        let h = galley.size().y + 32.0 + 40.0 + hint_h;
        let card = Rect::from_center_size(body.center(), vec2(w, h));
        p.rect_filled(card, style::round(style::RADIUS), ui::PANEL.c());
        p.rect_stroke(
            card,
            style::round(style::RADIUS),
            egui::Stroke::new(1.0, ui::PANEL_BORDER),
            egui::StrokeKind::Inside,
        );
        // Clicks outside the card do nothing (block the view below).
        let _ = ui.interact(
            body,
            Id::unique(("file-ask-block", self.uid)),
            egui::Sense::click_and_drag(),
        );
        p.galley(card.min + vec2(16.0, 16.0), galley.clone(), ui::TEXT.c());
        let mut x = card.min.x + 16.0;
        let y = card.min.y + 16.0 + galley.size().y + 12.0;
        let mut chosen = None;
        for (i, (a, label)) in buttons.iter().enumerate() {
            let bw = ui::button_width(&p, label);
            let r = Rect::from_min_size(pos2(x, y), vec2(bw, 28.0));
            x += bw + 8.0;
            let danger = *a == Answer::Discard;
            if ui::button(
                ui,
                &p,
                r,
                Id::unique(("file-ask", self.uid, i)),
                label,
                ButtonLook::PLAIN.danger(danger).focus(i == 0),
            ) {
                chosen = Some(*a);
            }
        }
        if let Some(h) = hint {
            p.galley(
                pos2(card.min.x + 16.0, card.max.y - 16.0 - h.size().y),
                h,
                ui::DIM.c(),
            );
        }
        if let Some(a) = chosen {
            self.answer(host, a);
        }
    }

    fn paint_loading(&self, ui: &egui::Ui, r: Rect, now: Instant) -> Option<Duration> {
        let p = ui.painter_at(r);
        let wait = now.saturating_duration_since(self.loading_since);
        if wait >= Duration::from_millis(250) {
            p.text_t(
                r.center(),
                Align2::CENTER_CENTER,
                t::files::loading(),
                font(14.0),
                ui::DIM.c(),
            );
            None
        } else {
            Some(Duration::from_millis(250) - wait)
        }
    }
}

impl BlockContent for FileBlock {
    fn kind_label(&self) -> Option<Text> {
        Some(match self.shown {
            FileView::Editor => t::files::chip_editor(),
            FileView::Markdown => t::files::chip_markdown(),
            FileView::Table => t::files::chip_table(),
            FileView::Image => t::files::chip_image(),
            FileView::Log | FileView::Stream => t::files::chip_log(),
            FileView::Info | FileView::Auto => t::files::chip_file(),
        })
    }

    fn title(&self) -> String {
        if self.modified() {
            format!("● {}", self.name)
        } else {
            self.name.clone()
        }
    }

    fn tooltip(&self) -> String {
        if self.modified() {
            t::files::tooltip_unsaved(&self.path).resolve()
        } else {
            self.path.clone()
        }
    }

    fn header_toggle(&self) -> Option<HeaderToggle> {
        matches!(self.body, Body::Markdown(_) | Body::Table(_)).then(|| HeaderToggle {
            on: self.editing,
            tip: if self.editing {
                t::files::tip_back_to_preview()
            } else {
                t::files::tip_edit()
            },
            item: item::TOGGLE_EDIT,
        })
    }

    fn menu(&self, block: BlockId) -> Vec<MenuRow> {
        let row = |label: Text, icon: &'static str, item: u32, shortcut: Text| MenuRow {
            label: Some(label),
            icon,
            shortcut: shortcut.resolve(),
            cmd: Some(MenuCmd::View(block, item)),
        };
        let sep = || MenuRow {
            label: None,
            icon: "",
            shortcut: String::new(),
            cmd: None,
        };
        let mut v = Vec::new();
        if self.editor.is_some() {
            v.push(row(
                t::files::menu_save(),
                "floppy-disk",
                item::SAVE,
                t::files::key_ctrl_s(),
            ));
        }
        if matches!(self.body, Body::Markdown(_) | Body::Table(_)) {
            if self.editing {
                v.push(row(
                    t::files::menu_back_to_preview(),
                    "eye",
                    item::TOGGLE_EDIT,
                    t::files::key_ctrl_e(),
                ));
            } else {
                v.push(row(
                    t::files::menu_edit(),
                    "pen",
                    item::TOGGLE_EDIT,
                    t::files::key_ctrl_e(),
                ));
            }
        }
        if matches!(self.body, Body::Editor | Body::Markdown(_) | Body::Table(_)) {
            let label = if matches!(self.body, Body::Table(_)) && !self.editing {
                t::files::menu_filter()
            } else {
                t::files::menu_find()
            };
            v.push(row(
                label,
                "magnifying-glass",
                item::FIND,
                t::files::key_ctrl_f(),
            ));
        }
        if let Body::Table(t) = &self.body
            && !self.editing
        {
            v.push(sep());
            v.push(row(
                t::files::menu_header(),
                if t.header { "check" } else { "" },
                item::HEADER,
                Text::data(""),
            ));
            for (i, (d, label)) in table::DELIMITERS.iter().enumerate() {
                let icon = if *d == t.table.delim { "check" } else { "" };
                v.push(row(label(), icon, item::DELIM + i as u32, Text::data("")));
            }
        }
        v.push(sep());
        for (i, (view, icon)) in kind::OPEN_AS.iter().enumerate() {
            let current = *view == self.shown;
            v.push(row(
                kind::open_as_label(*view),
                if current { "check" } else { icon },
                item::OPEN_AS + i as u32,
                Text::data(""),
            ));
        }
        v.push(sep());
        v.push(row(
            t::files::menu_reload(),
            "rotate-right",
            item::RELOAD,
            Text::data(""),
        ));
        v.push(row(
            t::files::menu_auto_reload(),
            if self.auto_reload { "check" } else { "" },
            item::AUTO_RELOAD,
            Text::data(""),
        ));
        // Programs and Explorer only for files on this machine.
        if self.src.is_local() {
            v.push(row(
                t::files::menu_open_default(),
                "up-right-from-square",
                item::OPEN_DEFAULT,
                Text::data(""),
            ));
            v.push(row(
                t::files::menu_show_in_explorer(),
                "folder-open",
                item::SHOW,
                Text::data(""),
            ));
        }
        v.push(row(
            t::files::menu_back(),
            "arrow-left",
            item::BACK,
            t::files::key_alt_left(),
        ));
        v
    }

    fn menu_item(&mut self, host: &mut Host, it: u32) {
        match it {
            item::BACK => self.request(host, Then::Back),
            item::SAVE => self.save(false),
            item::TOGGLE_EDIT => self.toggle_edit(host),
            item::FIND => self.open_find(),
            item::RELOAD => self.request(host, Then::Reload),
            item::AUTO_RELOAD => self.toggle_auto_reload(),
            item::HEADER => {
                if let Body::Table(t) = &mut self.body {
                    let on = !t.header;
                    t.set_header(on);
                }
            }
            item::OPEN_DEFAULT | item::SHOW if !self.src.is_local() => {}
            item::OPEN_DEFAULT => {
                if let Err(e) = platform::open_with_default(&self.path) {
                    self.message = Some((e, true));
                }
            }
            item::SHOW => {
                if let Err(e) = platform::show_in_file_manager(&self.path) {
                    self.message = Some((e, true));
                }
            }
            i if (item::DELIM..item::DELIM + table::DELIMITERS.len() as u32).contains(&i) => {
                let d = table::DELIMITERS[(i - item::DELIM) as usize].0;
                self.rebuild(host, FileView::Table, Some(d));
            }
            i if (item::OPEN_AS..item::OPEN_AS + kind::OPEN_AS.len() as u32).contains(&i) => {
                let v = kind::OPEN_AS[(i - item::OPEN_AS) as usize].0;
                self.open_as(host, v);
            }
            _ => {}
        }
    }

    fn paint(
        &mut self,
        host: &mut Host,
        ui: &egui::Ui,
        g: &BlockGeom,
        active: bool,
        now: Instant,
    ) -> Painted {
        let ctx = ui.ctx().clone();
        let body = g.body;
        let p = ui.painter_at(body);
        p.rect_filled(
            body,
            style::round_bottom(style::RADIUS),
            crate::glass::bg(ui::BG.c()),
        );

        let mut wait: Option<Duration> = None;
        let mut soon = |d: Duration| {
            wait = Some(wait.map_or(d, |w: Duration| w.min(d)));
        };
        // Jobs.
        if matches!(self.body, Body::Loading)
            && self.load.is_none()
            && self.building.is_none()
            && self.ask.is_none()
        {
            self.start_load(&ctx);
        }
        if let Some(job) = &self.load
            && let Some(r) = job.try_take()
        {
            self.load = None;
            self.loaded(host, &ctx, r);
        }
        if self.load.is_some() {
            soon(Duration::from_millis(200));
        }
        if self.external_load.is_some() {
            self.poll_external(host, &ctx);
            if self.external_load.is_some() {
                soon(Duration::from_millis(100));
            }
        }
        self.poll_build();
        self.poll_save(host);
        // The app design changed: code colours of the preview follow (live).
        // The language changed: the placeholders for web pictures ("[Image]") are worded when the text is parsed,
        // so the preview is built again (live, like the design).
        let dark = crate::palette::is_dark();
        let lang = tangram_i18n::current();
        if dark != self.built_dark || lang != self.built_lang {
            if !matches!(self.body, Body::Markdown(_)) {
                self.built_dark = dark;
                self.built_lang = lang;
            } else if self.building.is_none() {
                self.built_dark = dark;
                self.built_lang = lang;
                self.rebuild(host, FileView::Markdown, None);
            }
        }
        if let Some(d) = self.poll_watch(now) {
            soon(d);
        }

        let keyboard = active && self.ask.is_none() && host.views_have_keyboard();
        let rest = self.bars(host, ui, body);
        let scale = g.m.font_size / host.config().settings.terminal.font_size.max(1.0);
        let id = Id::unique(("file-view", self.uid));

        if self.editor_shown() {
            if !keyboard {
                if let Some(f) = self.focus_id.take() {
                    ui.memory_mut(|m| m.surrender_focus(f));
                }
            } else if (!self.had_keyboard || ui.memory(|m| m.focused()).is_none())
                && let Some(e) = &mut self.editor
                && !e.is_released()
            {
                // The block got the keyboard, or nothing has it (a status bar menu closed).
                e.request_focus();
            }
            self.had_keyboard = keyboard;
            // The block zoom goes to the editor's own zoom (its status bar shows it).
            let factor = (f32::from(self.zoom) / 100.0)
                .clamp(tangram_editor::MIN_ZOOM, tangram_editor::MAX_ZOOM);
            let style = editor_style(g.m.font_size / factor);
            let mut child = egui::Ui::new(
                ctx.clone(),
                Id::unique(("file-ed", self.uid)),
                UiBuilder::new().max_rect(rest).layer_id(ui.layer_id()),
            );
            child.set_clip_rect(rest.intersect(ui.clip_rect()));
            if let Some(ed) = &mut self.editor {
                if (ed.zoom() - factor).abs() > 0.001 {
                    ed.set_zoom(factor);
                }
                let out = ed.show(&mut child, &style);
                if keyboard {
                    self.focus_id = ui.memory(|m| m.focused()).or(Some(out.response.id));
                }
                for ev in out.events {
                    match ev {
                        EditorEvent::SaveRequested => self.save_requested = true,
                        EditorEvent::TextChanged => self.stale = true,
                        EditorEvent::ReopenRequested(e) => self.reopen_requested = Some(e),
                    }
                }
                // Scrolls in visual rows: with wrapping it takes a few frames to reach the line.
                if let Some((top, tries)) = self.restore_top.take() {
                    let cur = ed.visible_lines().start;
                    if cur != top && tries > 0 {
                        ed.scroll_lines(top as isize - cur as isize);
                        self.restore_top = Some((top, tries - 1));
                        ctx.request_repaint();
                    }
                }
            }
            if std::mem::take(&mut self.save_requested) {
                self.save(false);
            }
            if let Some(enc) = self.reopen_requested.take() {
                self.request(host, Then::Reopen(enc));
            }
        } else {
            self.had_keyboard = false;
            match &mut self.body {
                Body::Loading => {
                    if let Some(d) = self.paint_loading(ui, rest, now) {
                        soon(d);
                    }
                }
                Body::Failed(msg) => {
                    let p = ui.painter_at(rest);
                    let galley = p.layout_t(
                        msg,
                        font(14.0),
                        ui::ERROR.c(),
                        (rest.width() - 32.0).max(80.0),
                    );
                    p.galley(
                        pos2(rest.center().x - galley.size().x / 2.0, rest.min.y + 40.0),
                        galley,
                        ui::ERROR.c(),
                    );
                }
                Body::Editor => {}
                Body::Markdown(prev) => {
                    let fs = self.src.fs();
                    let (out, loading) = prev.paint(ui, rest, id, scale, fs, keyboard);
                    if loading {
                        soon(Duration::from_millis(100));
                    }
                    if let Out::Open(t) = out {
                        self.open_target(host, t);
                    }
                }
                Body::Table(t) => {
                    let wake = host.waker();
                    t.paint(ui, rest, id, scale, keyboard, &wake);
                    if t.busy() {
                        soon(Duration::from_millis(100));
                    }
                }
                Body::Picture(pic) => pic.paint(ui, rest, id, now),
                Body::Info(info) => {
                    let g2 = BlockGeom { body: rest, ..*g };
                    info.paint(host, ui, &g2, active, now);
                    if info.take_open_as_text() {
                        self.open_anyway();
                    }
                }
            }
        }
        if self.building.is_some() {
            soon(Duration::from_millis(100));
        }
        if self.auto_reload && self.ask.is_none() {
            // Small and quiet: only there while the mode is on; a click switches it off.
            let b =
                Rect::from_min_size(pos2(rest.max.x - 44.0, rest.min.y + 4.0), vec2(20.0, 20.0));
            let p = ui.painter_at(rest);
            if ui::icon_button(
                ui,
                &p,
                b,
                id.with("auto-reload"),
                "rotate-right",
                &t::files::auto_reload_tip(),
                false,
            ) {
                self.auto_reload = false;
            }
        }
        self.paint_ask(host, ui, body);
        Painted { wait }
    }

    fn key(&mut self, host: &mut Host, k: &KeyPress) -> bool {
        use egui::Key;
        if self.ask.is_some() {
            if let Some(a) = doc::key_answer(k.key) {
                self.answer(host, a);
            }
            return true;
        }
        let ctrl = k.mods.ctrl && !k.mods.alt;
        if k.mods.alt && !k.mods.ctrl && k.key == Key::ArrowLeft {
            self.request(host, Then::Back);
            return true;
        }
        if ctrl && k.key == Key::E && matches!(self.body, Body::Markdown(_) | Body::Table(_)) {
            self.toggle_edit(host);
            return true;
        }
        if self.editor_shown() {
            if let Some(used) = self.released_key(k) {
                return used;
            }
            // Ctrl+S also when a bar of the editor has the focus (saving twice is ignored).
            if ctrl && k.key == Key::S {
                self.save(false);
                return true;
            }
            // The editor reads its keys itself; only keep app shortcuts away from them.
            return editor_uses(k);
        }
        if ctrl && k.key == Key::S && self.editor.is_some() {
            self.save(false);
            return true;
        }
        if ctrl && k.key == Key::F {
            self.open_find();
            return true;
        }
        match &mut self.body {
            Body::Markdown(p) => {
                if let Some(f) = &mut p.find {
                    match f.key(host, k) {
                        find::FindKey::Ignored => {}
                        find::FindKey::Used => return true,
                        find::FindKey::Changed => {
                            p.query_changed();
                            return true;
                        }
                        find::FindKey::Next => {
                            p.step_hit(true);
                            return true;
                        }
                        find::FindKey::Prev => {
                            p.step_hit(false);
                            return true;
                        }
                        find::FindKey::Close => {
                            p.find = None;
                            return true;
                        }
                    }
                }
                if p.scroll_key(k.key, k.mods) {
                    return true;
                }
            }
            Body::Table(t) => {
                if let Some(f) = &mut t.find {
                    match f.key(host, k) {
                        find::FindKey::Ignored => {}
                        find::FindKey::Close => {
                            t.find = None;
                            return true;
                        }
                        _ => return true,
                    }
                }
                if t.scroll_key(k.key, k.mods) {
                    return true;
                }
            }
            Body::Picture(pic) => {
                if pic.key(k.key, k.mods) {
                    return true;
                }
            }
            _ => {}
        }
        if k.mods.is_none() && matches!(k.key, Key::Backspace | Key::Escape) {
            self.request(host, Then::Back);
            return true;
        }
        false
    }

    fn text(&mut self, _host: &mut Host, text: &str) {
        if self.ask.is_some() || self.editor_shown() {
            if let Some(e) = self.editor.as_mut().filter(|e| e.is_released()) {
                e.reclaim_focus();
            }
            return;
        }
        match &mut self.body {
            Body::Markdown(p) => {
                if p.find.as_mut().is_some_and(|f| f.text(text)) {
                    p.query_changed();
                }
            }
            Body::Table(t) => {
                if let Some(f) = &mut t.find {
                    f.text(text);
                }
            }
            _ => {}
        }
    }

    fn mouse_back(&self) -> bool {
        true
    }

    fn can_back(&self) -> bool {
        // Back is handled here: previous file, or the question before leaving.
        true
    }

    fn back_leaves(&self) -> bool {
        self.history.is_empty()
    }

    fn back(&mut self, host: &mut Host) {
        self.request(host, Then::Back);
    }

    fn close_tab(&mut self, host: &mut Host) {
        self.request(host, Then::CloseTab);
    }

    fn shown_again(&mut self) {
        // The editor of the tab shown before took the egui focus: ask for it again.
        self.had_keyboard = false;
    }

    fn close(&mut self, _host: &mut Host) {
        self.watch = None;
        self.watch_job = None;
        self.editor = None;
    }

    fn spec(&self) -> Option<BlockSpec> {
        BlockSpec::file_block(vec![self.open_file_state()], 0, self.src.source().clone())
    }

    fn unsaved(&self) -> Option<String> {
        self.modified().then(|| self.name.clone())
    }

    fn save_unsaved(&mut self, _host: &mut Host) {
        if self.modified() {
            self.after_save = None;
            self.save(false);
        }
    }

    fn saving(&self) -> bool {
        self.save.is_some()
    }

    fn poll_saving(&mut self, host: &mut Host) {
        self.poll_save(host);
    }

    fn zoom_percent(&self) -> Option<u16> {
        (!matches!(self.body, Body::Picture(_))).then_some(self.zoom)
    }

    fn set_zoom(&mut self, old: u16, new: u16) {
        if let Body::Picture(pic) = &mut self.body {
            if new == old {
                pic.fit();
            } else {
                let steps = (f32::from(new.max(1)) / f32::from(old.max(1))).ln() / 1.1f32.ln();
                let steps = steps.round() as i32;
                pic.zoom_steps(if steps == 0 {
                    (new as i32 - old as i32).signum()
                } else {
                    steps
                });
            }
            return;
        }
        self.zoom = new;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(key: egui::Key, mods: egui::Modifiers) -> KeyPress {
        KeyPress {
            key,
            physical: Some(key),
            mods,
            area: Rect::NOTHING,
            m: crate::render::Metrics {
                font_size: 14.0,
                cell_w: 8.0,
                cell_h: 16.0,
                font: None,
            },
            ppp: 1.0,
            now: Instant::now(),
        }
    }

    #[test]
    fn a_file_on_a_posix_source_opens_with_its_rules() {
        // A machine with POSIX paths: the load runs on the source's worker, links
        // resolve with its rules, nothing is read on this machine.
        let src = crate::view::source::tests::FakeFs::handle();
        let job = src.fs().run(|fs: &dyn FileSystem| {
            load_job(
                fs,
                "/home/u/notes.md",
                FileView::Auto,
                false,
                4096,
                true,
                false,
            )
        });
        match job.wait() {
            Some(Loaded::Text {
                entry,
                view: FileView::Markdown,
                built: Built::Markdown(doc, _),
                ..
            }) => {
                assert_eq!(entry.name, "notes.md");
                assert!(
                    doc.links
                        .contains(&markdown::Target::Local("/home/u/sub/c.txt".into())),
                    "{:?}",
                    doc.links
                );
            }
            _ => panic!("not opened as Markdown"),
        }
        let job = src.fs().run(|fs: &dyn FileSystem| {
            load_job(
                fs,
                "/home/u/sub/c.txt",
                FileView::Auto,
                false,
                4096,
                true,
                false,
            )
        });
        assert!(matches!(
            job.wait(),
            Some(Loaded::Text {
                view: FileView::Editor,
                ..
            })
        ));
        let job = src.fs().run(|fs: &dyn FileSystem| {
            load_job(fs, "/home/u/sub", FileView::Auto, false, 4096, true, false)
        });
        assert!(matches!(job.wait(), Some(Loaded::Failed(_))), "a folder");
    }

    #[test]
    fn released_editor_lets_block_navigation_through() {
        use egui::{Key, Modifiers};
        let cs = Modifiers::CTRL | Modifiers::SHIFT;
        for k in [
            Key::ArrowLeft,
            Key::ArrowRight,
            Key::ArrowUp,
            Key::ArrowDown,
        ] {
            assert!(released_nav_key(&key(k, cs)), "{k:?}");
            // In the focused editor the chord is not the editor's either: the block switches.
            assert!(!editor_uses(&key(k, cs)));
        }
        assert!(!released_nav_key(&key(Key::ArrowLeft, Modifiers::CTRL)));
        assert!(!released_nav_key(&key(Key::A, cs)));
        assert!(!released_nav_key(&key(Key::Escape, Modifiers::NONE)));
    }

    #[test]
    fn editor_keeps_its_keys_from_app_shortcuts() {
        use egui::{Key, Modifiers};
        assert!(editor_uses(&key(Key::A, Modifiers::NONE)));
        assert!(editor_uses(&key(Key::S, Modifiers::CTRL)));
        assert!(editor_uses(&key(
            Key::Z,
            Modifiers::CTRL | Modifiers::SHIFT
        )));
        assert!(editor_uses(&key(Key::Z, Modifiers::ALT)));
        // Global zoom, tabs and other app shortcuts stay with the app.
        assert!(!editor_uses(&key(Key::Plus, Modifiers::CTRL)));
        assert!(!editor_uses(&key(Key::Tab, Modifiers::CTRL)));
        assert!(!editor_uses(&key(Key::ArrowLeft, Modifiers::ALT)));
        assert!(!editor_uses(&key(Key::Comma, Modifiers::CTRL)));
        // F3 searches in the editor; other function keys are app shortcuts.
        assert!(editor_uses(&key(Key::F3, Modifiers::NONE)));
        assert!(editor_uses(&key(Key::F3, Modifiers::SHIFT)));
        assert!(!editor_uses(&key(Key::F7, Modifiers::NONE)));
        assert!(!editor_uses(&key(Key::F11, Modifiers::NONE)));
        assert!(!editor_uses(&key(Key::F9, Modifiers::SHIFT)));
    }

    /// A picture on a remote source comes through the helper (`read_bytes`): a file of
    /// several stream chunks arrives whole, one over the limit is refused, the loader shows it.
    #[test]
    fn remote_pictures_are_read_through_the_helper() {
        let dir = tangram_testutil::TestDir::new("pic");
        // Noise does not compress: the PNG is far larger than one chunk.
        let mut seed = 0x2545_f491_u32;
        let img = image::RgbaImage::from_fn(300, 300, |_, _| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            image::Rgba(seed.to_le_bytes())
        });
        let mut png = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        assert!(png.len() > 256 * 1024, "{} bytes", png.len());
        let path = dir.join("noise.png");
        std::fs::write(&path, &png).unwrap();
        let path = path.to_string_lossy().into_owned();

        let (src, _link) = crate::view::remote::tests::local_helper();
        let fs = src.fs().fs();
        assert!(!fs.is_local());
        assert_eq!(fs.read_bytes(&path, png.len() as u64).unwrap(), png);
        let e = fs.read_bytes(&path, png.len() as u64 - 1).unwrap_err();
        assert_eq!(e.kind(), tangram_fs::ErrorKind::TooLarge);
        let r = load_job(&**fs, &path, FileView::Auto, false, 4096, true, false);
        match r {
            Loaded::Picture { decoded, .. } => assert_eq!(decoded.natural, [300, 300]),
            _ => panic!("not loaded as a picture"),
        }
    }

    #[test]
    fn a_new_file_opens_empty_and_exists_only_after_saving() {
        let dir = tangram_testutil::TestDir::new("newfile");
        let fs = tangram_fs::LocalFs::new();
        let path = dir.join("neu.md").to_string_lossy().into_owned();
        // Only an editor, also for a name that has a preview (`tt edit` forces the editor).
        assert!(matches!(
            new_file_job(&fs, &path, true),
            Loaded::New {
                built: Built::Editor(_)
            }
        ));
        assert!(
            !std::path::Path::new(&path).exists(),
            "opening creates nothing"
        );
        // Without the mark a missing file stays an error.
        let r = load_job(&fs, &path, FileView::Editor, false, 4096, true, false);
        assert!(matches!(r, Loaded::Failed(_)));
        // Saving (what `FileBlock::save` runs) creates it, with the format of a new file.
        fs.write_file(&path, "x\n", TextFormat::default(), None)
            .unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "x\n");
    }

    #[test]
    fn load_job_chooses_the_view() {
        let dir = tangram_testutil::TestDir::new("load");
        let w = |n: &str, b: &[u8]| {
            let p = dir.join(n);
            std::fs::write(&p, b).unwrap();
            p.to_string_lossy().into_owned()
        };
        let fs = tangram_fs::LocalFs::new();
        let txt = w("a.rs", b"fn main() {}\n");
        let md = w("b.md", b"# T\n");
        let csv = w("c.csv", b"a;b\n1;2\n");
        let bin = w("d.bin", &[0u8, 159, 146, 150, 0]);
        let r = load_job(&fs, &txt, FileView::Auto, false, 4096, true, false);
        assert!(matches!(
            r,
            Loaded::Text {
                view: FileView::Editor,
                built: Built::Editor(_),
                ..
            }
        ));
        let r = load_job(&fs, &md, FileView::Auto, false, 4096, true, false);
        assert!(matches!(
            r,
            Loaded::Text {
                view: FileView::Markdown,
                built: Built::Markdown(..),
                ..
            }
        ));
        let r = load_job(&fs, &csv, FileView::Auto, false, 4096, true, false);
        assert!(matches!(
            r,
            Loaded::Text {
                view: FileView::Table,
                built: Built::Table(_),
                ..
            }
        ));
        let r = load_job(&fs, &md, FileView::Editor, false, 4096, true, false);
        assert!(
            matches!(
                r,
                Loaded::Text {
                    view: FileView::Editor,
                    ..
                }
            ),
            "Öffnen als wins"
        );
        let r = load_job(&fs, &bin, FileView::Auto, false, 4096, true, false);
        assert!(matches!(r, Loaded::Info { note: None, .. }));
        let r = load_job(&fs, &bin, FileView::Editor, false, 4096, true, false);
        assert!(
            matches!(r, Loaded::Info { note: Some(_), .. }),
            "binary as text: hint"
        );
        let r = load_job(
            &fs,
            &dir.join("missing.txt").to_string_lossy(),
            FileView::Auto,
            false,
            4096,
            true,
            false,
        );
        assert!(
            matches!(&r, Loaded::Failed(m) if m.resolve_in(tangram_i18n::Lang::De).contains("existiert nicht"))
        );
        let r = load_job(
            &fs,
            &dir.to_string_lossy(),
            FileView::Auto,
            false,
            4096,
            true,
            false,
        );
        assert!(matches!(r, Loaded::Failed(_)));
    }

    #[test]
    fn svg_pictures_outside_the_folder_need_permission() {
        let dir = tangram_testutil::TestDir::new("svg");
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 255]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        std::fs::create_dir_all(dir.join("ext")).unwrap();
        std::fs::create_dir_all(dir.join("docs")).unwrap();
        let png_path = dir.join("ext").join("p.png");
        std::fs::write(&png_path, &png).unwrap();
        let href = png_path.to_string_lossy().replace('\\', "/");
        let svg = format!(
            "<svg xmlns='http://www.w3.org/2000/svg' xmlns:xlink='http://www.w3.org/1999/xlink'              width='8' height='8'><image xlink:href='{href}' width='8' height='8'/></svg>"
        );
        let svg_path = dir.join("docs").join("t.svg");
        std::fs::write(&svg_path, svg).unwrap();
        let svg_path = svg_path.to_string_lossy().into_owned();
        let fs = tangram_fs::LocalFs::new();
        // Without permission nothing is read: the reference is only counted.
        let Loaded::Picture {
            decoded, failed, ..
        } = load_job(&fs, &svg_path, FileView::Auto, false, 4096, true, false)
        else {
            panic!("expected a picture");
        };
        assert_eq!(decoded.external, vec![href.clone()]);
        assert_eq!(failed, 0);
        assert!(decoded.image.pixels().iter().all(|c| c.a() == 0));
        // With the bytes read after the permission it is drawn; an unreadable one is counted.
        let files = [(href.clone(), Arc::new(png))].into_iter().collect();
        let Loaded::Picture {
            decoded, failed, ..
        } = load_job_with(
            &fs,
            &svg_path,
            FileView::Auto,
            false,
            4096,
            true,
            true,
            Some((files, 1)),
            None,
        )
        else {
            panic!("expected a picture");
        };
        assert_eq!(failed, 1);
        assert!(decoded.image.pixels().iter().any(|c| c.a() > 0));
    }
}
