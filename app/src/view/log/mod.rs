//! The log view: a file followed like `tail -F`, with highlighting rules, levels and
//! a filter.
//!
//! - `model.rs`: the lines in memory (window of the file, levels, hits, shown lines).
//! - `rules.rs` / `filter.rs`: compiled rules and filter.
//! - this file: the view state, following and loading through the worker threads, keyboard,
//!   menus, search, restoring.
//! - `paint.rs`: drawing and mouse.
//!
//! Following runs on a thread of `tangram_fs::FileSystem::follow`; a small forwarding thread
//! splits new data into lines with their levels (rules shared with the view) and wakes the UI.
//! Loading above/below, counting the lines before the window (line numbers) and filtering big
//! windows run on the file worker threads, so the UI never waits.
//!
//! The same view shows the output of a command or a pipe (`tt view`, `stream.rs`): its lines
//! come from a [`stream::Feed`] instead of a file; nothing is loaded above or below.

mod chips;
pub(crate) mod filter;
pub(crate) mod model;
mod paint;
mod rows;
pub(crate) mod rules;
mod save;
pub(crate) mod stream;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui;
use regex::Regex;
use tangram_config::{LogLevelDef, LogRule, LogViewConfig, NO_LEVEL_ID, build_regex};
use tangram_fs::{Appended, FileSystem, FollowEvent, FollowHandle, FollowOptions, Pending};
use tangram_i18n::{Text, t};
use tangram_layout::{BlockId, BlockSpec, LogFilter, LogPattern};
use tangram_proto::pipe::{Channel, StreamEnd};

use super::lineedit::{EditOutcome, LineEdit};
use super::source::SourceHandle;
use super::{BlockContent, Chip, Host, KeyPress, Painted};
use crate::menu::{MenuCmd, MenuRow};
use crate::style::Tone;
use crate::tiles::BlockGeom;
use filter::{Filter, FilterErrors};
use model::{
    INITIAL_BYTES, INITIAL_LINES, LogLines, Marker, NewLine, PAGE_BYTES, Recomputed,
    read_lines_enc, recompute,
};
use rules::RuleSet;

/// Most lines waiting in the queue from following to the view (a block that is not drawn,
/// e.g. in another tab, takes nothing); more are counted and read anew on "to the end".
const MAX_QUEUED_LINES: usize = model::MAX_LINES;
/// Poll interval of following (`tangram_fs` polls; also works on network drives).
const FOLLOW_INTERVAL: Duration = Duration::from_millis(250);
/// Bytes per step when counting the lines before the window (line numbers).
const COUNT_STEP: u64 = 4 << 20;
/// Shown lines left above/below the visible part before more are loaded.
pub(super) const PRELOAD_ROWS: usize = 300;
/// Time per frame for searching (F3) in many lines; the rest continues next frame.
const FIND_BUDGET: Duration = Duration::from_millis(6);

/// Entries of the block menu.
pub(crate) mod item {
    pub const FOLLOW: u32 = 1;
    pub const WRAP: u32 = 2;
    pub const FILTER: u32 = 3;
    pub const COPY_PATH: u32 = 4;
    pub const COPY_LINES: u32 = 5;
    pub const SELECT_ALL: u32 = 6;
    pub const TO_END: u32 = 7;
    pub const RULES: u32 = 8;
    /// "Öffnen als Text (Editor)".
    pub const AS_EDITOR: u32 = 9;
    /// Output stream: standard output / standard error on or off.
    pub const STDOUT: u32 = 10;
    pub const STDERR: u32 = 11;
    /// Output stream: "Speichern unter …" (what is shown, as a file).
    pub const SAVE_AS: u32 = 12;
    /// A level that did not fit in the filter bar ("+N" menu): `LEVEL_BASE` + its slot.
    pub const LEVEL_BASE: u32 = 100;
}

/// Whether a file opens as a log by default (file patterns of `logview.toml`). The choice of
/// the view by file type can call this.
pub(crate) fn is_log_file(name: &str, size: u64, cfg: &LogViewConfig) -> bool {
    cfg.is_log_file(name, size)
}

/// Which loads the drawn state asks for: above when the user scrolls up near the first shown
/// line, below when scrolling down near the last one; nothing while following (the window
/// then stays at the end, also when a filter leaves only a few lines).
pub(super) fn wanted_loads(
    live: bool,
    dir: i8,
    first_drawn: usize,
    shown: usize,
    after_drawn: usize,
) -> (bool, bool) {
    if live {
        return (false, false);
    }
    (
        dir < 0 && first_drawn < PRELOAD_ROWS,
        dir > 0 && shown.saturating_sub(after_drawn) < PRELOAD_ROWS,
    )
}

/// Message of a read error.
fn error_text(e: &tangram_fs::FsError) -> Text {
    super::dir::format::error_text(t::log::what_read(), e)
}

/// What the forwarding thread hands to the view.
enum Ev {
    /// The end of the file when following starts.
    Initial {
        lines: Vec<NewLine>,
        end: u64,
    },
    Data(Vec<NewLine>),
    /// Lines not queued because the view did not take the earlier ones (not drawn): their
    /// number and the end offset.
    Skipped {
        lines: usize,
        end: u64,
    },
    Truncated,
    Rotated,
    Missing,
    Error(Text),
}

/// Result of starting to follow: the handle and the events.
type FollowStart = Result<(FollowHandle, Receiver<Ev>), Text>;
/// Lines read above/below the window: generation, offset, lines.
type Loaded = Option<(u32, u64, Vec<NewLine>)>;
/// The end of the file read anew: lines and end offset.
type Tail = Result<(Vec<NewLine>, u64), Text>;
/// Lines before the window counted: generation, offset of the first line, count.
type Counted = Option<(u32, u64, u64)>;

/// Rules shared with the forwarding thread (it splits new data into lines with levels).
type SharedRules = Arc<Mutex<Arc<RuleSet>>>;

/// A text field of the filter bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Field {
    Show,
    Hide,
    Search,
}

/// A text field with its pattern options.
#[derive(Debug, Clone, Default)]
pub(crate) struct PatternField {
    pub edit: LineEdit,
    pub regex: bool,
    pub case_sensitive: bool,
    pub scroll: f32,
}

impl PatternField {
    fn from(p: &LogPattern) -> Self {
        Self {
            // Cursor at the end, nothing selected (restored text is not "typed over").
            edit: LineEdit::with_selection(p.text.clone(), p.text.len(), p.text.len()),
            regex: p.regex,
            case_sensitive: p.case_sensitive,
            scroll: 0.0,
        }
    }

    fn pattern(&self) -> LogPattern {
        LogPattern {
            text: self.edit.text().to_owned(),
            regex: self.regex,
            case_sensitive: self.case_sensitive,
        }
    }
}

/// A running search for the next/previous match (F3), continued over frames.
struct Find {
    /// Shown index to look at next.
    at: usize,
    forward: bool,
    /// Lines left to look at (one full round).
    left: usize,
}

/// The program a command line starts, for the close question: its first word without a folder
/// (`/usr/bin/make -j8` → `make`); `None` for an empty line.
pub(crate) fn program_of(title: &str) -> Option<String> {
    let first = if let Some(rest) = title.strip_prefix('"') {
        rest.split('"').next().unwrap_or(rest)
    } else {
        title.split_whitespace().next().unwrap_or("")
    };
    let name = first.rsplit(['/', '\\']).next().unwrap_or(first);
    (!name.is_empty()).then(|| name.to_owned())
}

/// The output of a command or a pipe shown instead of a file.
pub(crate) struct StreamState {
    /// `None`: the stream is gone (a block from before a restart).
    feed: Option<Arc<stream::Feed>>,
    /// The command line (`tt view -- befehl`), empty for a pipe.
    pub title: String,
    /// Started by `tt view -- befehl` (two channels, an exit code).
    pub command: bool,
    /// The SSH connection of a remote shell; `None`: this computer.
    pub connection: Option<String>,
    /// Key of the stream while the program runs (`BlockSpec::Stream::live`).
    live: u64,
    /// How it ended, once it did.
    pub end: Option<StreamEnd>,
    /// Channels switched off (standard output, standard error).
    pub hidden: [bool; 2],
}

impl StreamState {
    /// While the stream is open: the program of the command (`tt view -- befehl`), nothing to
    /// name for a pipe. `None` once it ended (or for a stream of an earlier session).
    pub(crate) fn running_command(&self) -> Option<Vec<String>> {
        if self.end.is_some() || self.feed.as_ref().is_none_or(|f| f.is_closed()) {
            return None;
        }
        Some(if self.command {
            program_of(&self.title).into_iter().collect()
        } else {
            Vec::new()
        })
    }
}

impl Drop for StreamState {
    fn drop(&mut self) {
        // The block is gone: the reader drops the connection, `tt` ends its command.
        if let Some(f) = &self.feed {
            f.close();
        }
    }
}

pub(crate) struct LogView {
    /// Where the file is.
    src: Arc<SourceHandle>,
    pub path: String,
    pub name: String,
    pub lines: LogLines,
    rules: Arc<RuleSet>,
    rule_defs: Vec<LogRule>,
    level_defs: Vec<LogLevelDef>,
    shared_rules: SharedRules,
    /// Rules changed while a recompute without them was running.
    rules_dirty: bool,

    // ----- following and loading
    follow_job: Option<Pending<FollowStart>>,
    follow: Option<FollowHandle>,
    events: Option<Receiver<Ev>>,
    /// Lines queued by the forwarding thread and not taken yet.
    queued: Arc<AtomicUsize>,
    initial_done: bool,
    /// The file does not exist (any more).
    pub missing: bool,
    /// Last error of following (shown until data comes again).
    pub error: Option<Text>,
    above_job: Option<Pending<Loaded>>,
    below_job: Option<Pending<Loaded>>,
    tail_job: Option<Pending<Tail>>,
    count_job: Option<(Pending<Counted>, Arc<AtomicBool>)>,
    recompute_job: Option<Pending<Recomputed>>,
    pub opened: Instant,

    // ----- view state
    /// Mitlaufen: the view sticks to the end.
    pub live: bool,
    /// New lines while not live.
    pub unseen: usize,
    pub wrap: bool,
    /// Block zoom in percent.
    pub zoom: u16,
    /// First drawn line (seq) and how far it is scrolled out at the top (points).
    pub top: i64,
    pub top_off: f32,
    pub hscroll: f32,
    /// Selected lines (anchor, cursor) as seqs.
    pub sel: Option<(i64, i64)>,
    /// Rows per page (set while painting).
    pub page_rows: usize,
    /// Pending scroll in points (keys), applied while painting.
    pub scroll_by: f32,
    /// Direction of the last scrolling by the user (-1 up, 1 down, 0 none): loading above or
    /// below only happens where the user scrolls to.
    pub scroll_dir: i8,
    /// Most digits of a line number drawn so far (width of the gutter).
    pub num_digits: usize,

    // ----- filter bar and search
    pub filter_open: bool,
    /// The rows with input fields are folded away; filter and search keep working.
    pub folded: bool,
    pub show: PatternField,
    pub hide: PatternField,
    pub search: PatternField,
    /// Ids of the levels switched off (and "none"); ids that no level has are kept but do nothing.
    pub hidden_levels: Vec<String>,
    pub context: u8,
    pub focus: Option<Field>,
    pub errors: FilterErrors,
    pub search_error: Option<String>,
    search_re: Option<Regex>,
    /// Line of the current search match.
    pub found: Option<i64>,
    find: Option<Find>,
    pub not_found: bool,

    /// The output of a command or a pipe instead of a file.
    pub stream: Option<StreamState>,
    /// "Speichern unter …" on its way (dialog open or file being written).
    saving: Option<save::Saving>,
    /// Repaints when the dialog answers or the file is written.
    saving_wake: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl LogView {
    /// Opens `spec` (a `BlockSpec::Log`); starts following at once.
    pub fn new(host: &mut Host, src: Arc<SourceHandle>, spec: &BlockSpec) -> Self {
        let mut v = Self::base(host, src, spec);
        v.start_follow(host);
        v
    }

    /// Shows an output stream (`spec`: a `BlockSpec::Stream`) from `feed`; `None`: the stream is
    /// gone (restored after a restart), the block says so. `src`: this computer (worker threads
    /// for filtering).
    pub fn stream(
        host: &mut Host,
        src: Arc<SourceHandle>,
        spec: &BlockSpec,
        feed: Option<Arc<stream::Feed>>,
    ) -> Self {
        let mut v = Self::base(host, src, spec);
        let (title, command, connection, live) = match spec {
            BlockSpec::Stream {
                title,
                command,
                connection,
                live,
                ..
            } => (title.clone(), *command, connection.clone(), *live),
            _ => (String::new(), false, None, 0),
        };
        v.lines = LogLines::for_stream();
        v.initial_done = true;
        v.live = true;
        let shown = if title.is_empty() {
            t::log::stream_pipe_title().resolve()
        } else {
            title.clone()
        };
        v.name = match &connection {
            Some(c) => t::log::stream_on(Text::data(c.as_str()), Text::data(shown)).resolve(),
            None => shown,
        };
        let gone = feed.is_none();
        if let Some(f) = &feed {
            f.set_rules(v.rules.clone());
        }
        v.stream = Some(StreamState {
            feed,
            title,
            command,
            connection,
            live,
            end: None,
            hidden: [false; 2],
        });
        if gone {
            v.lines.push_marker(Marker::StreamGone);
        }
        v.apply_filter();
        v
    }

    /// The output stream of a tab of a file block ([`tangram_layout::FileView::Stream`]): takes its
    /// waiting stream, if it still waits. Filtering runs on this computer's worker threads, also
    /// in a block of a remote connection (`src` only if this computer has none).
    pub fn stream_tab(
        host: &mut Host,
        src: Arc<SourceHandle>,
        f: &tangram_layout::OpenFile,
    ) -> Self {
        let s = f
            .stream
            .as_deref()
            .cloned()
            .unwrap_or_else(|| tangram_layout::StreamTab {
                title: String::new(),
                command: false,
                connection: None,
                live: 0,
            });
        let feed = host.app.take_stream_feed(s.live);
        let local = host
            .app
            .source(&tangram_layout::Source::Local)
            .unwrap_or(src);
        let spec = BlockSpec::Stream {
            title: s.title,
            command: s.command,
            connection: s.connection,
            wrap: f.wrap,
            zoom_percent: f.zoom_percent,
            live: s.live,
        };
        Self::stream(host, local, &spec, feed)
    }

    fn base(host: &mut Host, src: Arc<SourceHandle>, spec: &BlockSpec) -> Self {
        let (path, follow, wrap, f, zoom) = match spec {
            BlockSpec::Log {
                path,
                follow,
                wrap,
                filter,
                zoom_percent,
                ..
            } => (path.clone(), *follow, *wrap, filter.clone(), *zoom_percent),
            BlockSpec::Stream {
                wrap, zoom_percent, ..
            } => (
                String::new(),
                true,
                *wrap,
                LogFilter::default(),
                *zoom_percent,
            ),
            _ => (
                String::new(),
                true,
                None,
                LogFilter::default(),
                tangram_layout::DEFAULT_ZOOM_PERCENT,
            ),
        };
        // Not decided yet (a file just opened): the setting.
        let wrap = wrap.unwrap_or(host.app.config.settings.window.wrap_by_default);
        let name = src.style().file_name(&path).unwrap_or_else(|| path.clone());
        let rule_defs = host.app.config.log_view.rules.clone();
        let level_defs = host.app.config.log_view.levels.clone();
        let rules = Arc::new(RuleSet::with_levels(&rule_defs, &level_defs));
        let mut hidden_levels = f.hidden_levels.clone();
        filter::prune_hidden(&mut hidden_levels, &rules);
        let mut v = Self {
            src,
            name,
            lines: LogLines::new(),
            shared_rules: Arc::new(Mutex::new(rules.clone())),
            rules,
            rule_defs,
            level_defs,
            rules_dirty: false,
            follow_job: None,
            follow: None,
            events: None,
            queued: Arc::new(AtomicUsize::new(0)),
            initial_done: false,
            missing: false,
            error: None,
            above_job: None,
            below_job: None,
            tail_job: None,
            count_job: None,
            recompute_job: None,
            opened: Instant::now(),
            live: follow,
            unseen: 0,
            wrap,
            zoom,
            top: 0,
            top_off: 0.0,
            hscroll: 0.0,
            sel: None,
            page_rows: 20,
            scroll_by: 0.0,
            scroll_dir: 0,
            num_digits: 0,
            filter_open: f.open,
            folded: f.open && f.folded,
            show: PatternField::from(&f.show),
            hide: PatternField::from(&f.hide),
            search: PatternField::default(),
            hidden_levels,
            context: f.context.min(filter::MAX_CONTEXT),
            focus: None,
            errors: FilterErrors::default(),
            search_error: None,
            search_re: None,
            found: None,
            find: None,
            not_found: false,
            stream: None,
            saving: None,
            saving_wake: None,
            path,
        };
        v.apply_filter();
        v
    }

    /// Lines of the output stream that came since the last frame.
    fn take_stream(&mut self) {
        let Some(feed) = self.stream.as_ref().and_then(|s| s.feed.clone()) else {
            return;
        };
        let taken = feed.take();
        if taken.skipped > 0 {
            self.lines.push_marker(Marker::StreamSkipped(taken.skipped));
        }
        if !taken.lines.is_empty() {
            let rules = self.rules.clone();
            // Never kept back for a paused view: the stream cannot be read again.
            let n = self.lines.append(taken.lines, &rules, None);
            if !self.live {
                self.unseen += n;
            }
        }
        if let Some(end) = taken.end
            && let Some(s) = &mut self.stream
        {
            s.end = Some(end);
            self.lines.push_marker(Marker::StreamEnd(end));
        }
    }

    /// "Speichern unter …": asks where to save what the block shows now (one save at a time).
    fn ask_save(&mut self, host: &mut Host) {
        let Some(s) = &self.stream else {
            return;
        };
        if self.saving.is_some() {
            return;
        }
        let program = if s.command {
            program_of(&s.title)
        } else {
            None
        };
        let name = save::file_name(program.as_deref());
        self.lines.refresh();
        let text = self.lines.shown_text();
        let waker = host.app.waker.clone();
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || waker());
        self.error = None;
        self.saving = Some(save::start(text, name, wake.clone()));
        self.saving_wake = Some(wake);
    }

    /// Standard output (`Channel::Out`) or standard error on or off.
    pub(super) fn toggle_channel(&mut self, c: Channel) {
        if let Some(s) = &mut self.stream {
            let i = match c {
                Channel::Out => 0,
                Channel::Err => 1,
            };
            s.hidden[i] = !s.hidden[i];
            self.apply_filter();
        }
    }

    /// The filter as stored in the session.
    pub fn filter_spec(&self) -> LogFilter {
        LogFilter {
            open: self.filter_open,
            folded: self.filter_open && self.folded,
            // Only ids a level has now (a deleted level leaves no trace in the session).
            hidden_levels: self
                .hidden_levels
                .iter()
                .filter(|id| {
                    id.as_str() == NO_LEVEL_ID || self.rules.levels().iter().any(|l| &l.id == *id)
                })
                .cloned()
                .collect(),
            show: self.show.pattern(),
            hide: self.hide.pattern(),
            context: self.context,
        }
    }

    // ----- following -------------------------------------------------------------------------

    fn start_follow(&mut self, host: &mut Host) {
        self.follow = None;
        self.events = None;
        self.initial_done = false;
        let path = self.path.clone();
        let rules = self.shared_rules.clone();
        let waker = host.app.waker.clone();
        self.queued = Arc::new(AtomicUsize::new(0));
        let queued = self.queued.clone();
        self.follow_job = Some(self.src.fs().run(move |fs: &dyn FileSystem| {
            let (ftx, frx) = std::sync::mpsc::channel::<FollowEvent>();
            let (tx, rx) = std::sync::mpsc::channel::<Ev>();
            // Forwarding: lines with levels, then wake the UI. Ends when following ends.
            std::thread::Builder::new()
                .name("tangram-log-follow".into())
                .spawn(move || {
                    let mut first = true;
                    while let Ok(ev) = frx.recv() {
                        let rules = rules.lock().map(|r| r.clone()).unwrap_or_default();
                        let out = match ev {
                            FollowEvent::Data(c) if first => {
                                // Cut by the byte limit: the text starts inside a line.
                                let partial = c.start > 0 && c.end - c.start + 4 >= INITIAL_BYTES;
                                Ev::Initial {
                                    lines: read_lines_enc(
                                        &c.text, c.start, partial, false, c.wide, &rules,
                                    ),
                                    end: c.end,
                                }
                            }
                            FollowEvent::Data(c) => {
                                let lines =
                                    read_lines_enc(&c.text, c.start, false, false, c.wide, &rules);
                                let n = lines.len();
                                if queued.load(Ordering::Relaxed) + n > MAX_QUEUED_LINES {
                                    Ev::Skipped {
                                        lines: lines.iter().filter(|l| l.complete).count(),
                                        end: c.end,
                                    }
                                } else {
                                    queued.fetch_add(n, Ordering::Relaxed);
                                    Ev::Data(lines)
                                }
                            }
                            FollowEvent::Truncated => Ev::Truncated,
                            FollowEvent::Rotated => Ev::Rotated,
                            FollowEvent::Missing => Ev::Missing,
                            FollowEvent::Error(e) => Ev::Error(error_text(&e)),
                        };
                        first = false;
                        if tx.send(out).is_err() {
                            return;
                        }
                        waker();
                    }
                })
                .map_err(|e| Text::data(e.to_string()))?;
            let opts = FollowOptions {
                initial_lines: INITIAL_LINES,
                interval: FOLLOW_INTERVAL,
                max_chunk: INITIAL_BYTES,
            };
            let handle = fs.follow(&path, opts, ftx).map_err(|e| error_text(&e))?;
            Ok((handle, rx))
        }));
    }

    /// Picks up finished jobs and new data; returns when to look again.
    fn poll(&mut self) -> Option<Duration> {
        let mut wait = None;
        self.take_stream();
        if let Some(w) = self.saving_wake.clone() {
            match save::poll(&mut self.saving, &w) {
                Ok(true) => {}
                Ok(false) => self.saving_wake = None,
                Err(e) => {
                    self.error = Some(e);
                    self.saving_wake = None;
                }
            }
        }
        if let Some(job) = &self.follow_job {
            match job.try_take() {
                Some(Ok((h, rx))) => {
                    self.follow = Some(h);
                    self.events = Some(rx);
                    self.follow_job = None;
                }
                Some(Err(e)) => {
                    self.error = Some(e);
                    self.follow_job = None;
                }
                None => wait = Some(Duration::from_millis(100)),
            }
        }
        self.take_events();
        if let Some(job) = &self.above_job
            && let Some(r) = job.try_take()
        {
            self.above_job = None;
            // Back at the end meanwhile: lines above would push the end out of memory.
            if let Some((g, to, lines)) = r.filter(|_| !self.live) {
                self.lines.prepend(g, to, lines);
            }
        }
        if let Some(job) = &self.below_job
            && let Some(r) = job.try_take()
        {
            self.below_job = None;
            if let Some((g, from, lines)) = r {
                self.lines.extend_below(g, from, lines);
            }
        }
        if let Some(job) = &self.tail_job
            && let Some(r) = job.try_take()
        {
            self.tail_job = None;
            match r {
                Ok((lines, end)) => {
                    self.lines.reset(lines, end);
                    self.start_count();
                }
                Err(e) => self.error = Some(e),
            }
        }
        if let Some((job, _)) = &self.count_job
            && let Some(r) = job.try_take()
        {
            self.count_job = None;
            if let Some((g, start, n)) = r {
                self.lines.set_first_number(g, start, n);
            }
        }
        if let Some(job) = &self.recompute_job
            && let Some(r) = job.try_take()
        {
            self.recompute_job = None;
            let rules = self.rules.clone();
            self.lines.apply(r, &rules);
            if self.rules_dirty {
                self.rules_dirty = false;
                self.refilter(true);
            }
        }
        let busy = self.above_job.is_some()
            || self.below_job.is_some()
            || self.tail_job.is_some()
            || self.recompute_job.is_some();
        if busy {
            wait = Some(wait.map_or(Duration::from_millis(100), |w: Duration| {
                w.min(Duration::from_millis(100))
            }));
        }
        wait
    }

    fn take_events(&mut self) {
        let Some(rx) = &self.events else { return };
        let mut evs = Vec::new();
        loop {
            match rx.try_recv() {
                Ok(e) => evs.push(e),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break,
            }
        }
        for ev in evs {
            match ev {
                Ev::Initial { lines, end } => {
                    self.initial_done = true;
                    self.missing = false;
                    self.error = None;
                    self.lines.reset(lines, end);
                    // Paused (restored so): still start at the end.
                    self.top = self.lines.end_seq();
                    self.top_off = 0.0;
                    self.start_count();
                }
                Ev::Skipped { lines, end } => {
                    self.lines.skip(end);
                    if self.live {
                        self.go_to_end();
                    } else {
                        self.unseen += lines;
                    }
                }
                Ev::Data(lines) => {
                    let _ = self
                        .queued
                        .try_update(Ordering::Relaxed, Ordering::Relaxed, |q| {
                            Some(q.saturating_sub(lines.len()))
                        });
                    self.missing = false;
                    self.error = None;
                    if !self.initial_done {
                        // The file appeared after "missing": it starts at 0.
                        self.initial_done = true;
                    }
                    let keep = (!self.live).then_some(self.top);
                    let rules = self.rules.clone();
                    let n = self.lines.append(lines, &rules, keep);
                    if !self.live {
                        self.unseen += n;
                    }
                }
                Ev::Truncated => self.lines.new_generation(Marker::Truncated),
                Ev::Rotated => {
                    self.missing = false;
                    self.lines.new_generation(Marker::Rotated);
                }
                Ev::Missing => {
                    self.missing = true;
                    if !self.initial_done {
                        self.initial_done = true;
                        self.lines.reset(Vec::new(), 0);
                    }
                }
                Ev::Error(e) => self.error = Some(e),
            }
        }
    }

    /// Counts the lines before the window (worker thread) for the line numbers.
    fn start_count(&mut self) {
        if let Some((_, cancel)) = self.count_job.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        let Some(first) = self.lines.get(self.lines.first_seq()) else {
            return;
        };
        if first.start == 0 || first.marker.is_some() {
            return;
        }
        let (g, start) = (first.generation, first.start);
        let path = self.path.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let c = cancel.clone();
        let job = self.src.fs().run(move |fs: &dyn FileSystem| {
            let mut at = 0u64;
            let mut n = 0u64;
            while at < start {
                if c.load(Ordering::Relaxed) {
                    return None;
                }
                let want = COUNT_STEP.min(start - at);
                match fs.read_appended(&path, at, want) {
                    Ok(Appended::Data(chunk)) if chunk.end > at => {
                        n += chunk.text.bytes().filter(|b| *b == b'\n').count() as u64;
                        at = chunk.end;
                    }
                    _ => return None,
                }
            }
            Some((g, start, n))
        });
        self.count_job = Some((job, cancel));
    }

    /// Loads lines above the window if there are some and nothing is loading. Returns whether
    /// a load started.
    pub(super) fn load_above(&mut self) -> bool {
        if self.above_job.is_some() || self.stream.is_some() {
            return false;
        }
        let Some((g, from, to)) = self.lines.above_range() else {
            return false;
        };
        let path = self.path.clone();
        let rules = self.rules.clone();
        self.above_job = Some(self.src.fs().run(move |fs: &dyn FileSystem| {
            match fs.read_appended(&path, from, to - from).ok()? {
                Appended::Data(c) if c.end == to => Some((
                    g,
                    to,
                    read_lines_enc(&c.text, c.start, from > 0, false, c.wide, &rules),
                )),
                _ => None,
            }
        }));
        true
    }

    /// Loads lines below the window if some were dropped. Returns whether a load started.
    pub(super) fn load_below(&mut self) -> bool {
        if self.below_job.is_some() || self.tail_job.is_some() || self.stream.is_some() {
            return false;
        }
        let Some((g, from)) = self.lines.below_from() else {
            return false;
        };
        let path = self.path.clone();
        let rules = self.rules.clone();
        let known_end = self.lines.follow_end;
        self.below_job = Some(self.src.fs().run(move |fs: &dyn FileSystem| {
            match fs.read_appended(&path, from, PAGE_BYTES).ok()? {
                Appended::Data(c) => {
                    let at_end = c.end >= known_end;
                    Some((
                        g,
                        from,
                        read_lines_enc(&c.text, c.start, false, !at_end, c.wide, &rules),
                    ))
                }
                Appended::Truncated { .. } => None,
            }
        }));
        true
    }

    /// "To the end": follow again; reads the end of the file anew if lines below were dropped.
    pub fn go_to_end(&mut self) {
        self.live = true;
        self.scroll_dir = 0;
        self.unseen = 0;
        self.sel = None;
        if self.lines.bottom_cut && self.tail_job.is_none() && self.stream.is_none() {
            let path = self.path.clone();
            let rules = self.rules.clone();
            self.below_job = None;
            self.tail_job = Some(self.src.fs().run(move |fs: &dyn FileSystem| {
                let c = fs
                    .read_tail(&path, INITIAL_LINES, INITIAL_BYTES)
                    .map_err(|e| error_text(&e))?;
                let partial = c.start > 0 && c.end - c.start + 4 >= INITIAL_BYTES;
                Ok((
                    read_lines_enc(&c.text, c.start, partial, false, c.wide, &rules),
                    c.end,
                ))
            }));
        }
    }

    // ----- rules and filter ------------------------------------------------------------------

    /// Picks up changed rules from the configuration (live).
    fn check_rules(&mut self, host: &mut Host) {
        let cfg = &host.app.config.log_view;
        if cfg.rules == self.rule_defs && cfg.levels == self.level_defs {
            return;
        }
        // The slot of a level is its position in the list: a new order or a deleted level changes the slots, so
        // the filter is compiled again with the rules.
        let levels_changed = cfg.levels != self.level_defs;
        self.rule_defs = cfg.rules.clone();
        self.level_defs = cfg.levels.clone();
        self.rules = Arc::new(RuleSet::with_levels(&self.rule_defs, &self.level_defs));
        filter::prune_hidden(&mut self.hidden_levels, &self.rules);
        if let Ok(mut r) = self.shared_rules.lock() {
            *r = self.rules.clone();
        }
        if let Some(f) = self.stream.as_ref().and_then(|s| s.feed.as_ref()) {
            f.set_rules(self.rules.clone());
        }
        if self.recompute_job.is_some() {
            self.rules_dirty = true;
            return;
        }
        if levels_changed {
            self.refilter(true);
            return;
        }
        let rules = self.rules.clone();
        if let Some(snap) = self.lines.set_rules(&rules) {
            self.spawn_recompute(snap, true);
        }
    }

    /// Whether the level in `slot` (or "no level") is switched off.
    pub(super) fn level_hidden(&self, slot: usize) -> bool {
        filter::slot_id(&self.rules, slot)
            .is_some_and(|id| self.hidden_levels.iter().any(|n| n == id))
    }

    /// Switches the level in `slot` on or off.
    pub(super) fn toggle_level(&mut self, slot: usize) {
        let Some(id) = filter::slot_id(&self.rules, slot).map(str::to_owned) else {
            return;
        };
        if let Some(i) = self.hidden_levels.iter().position(|n| *n == id) {
            self.hidden_levels.remove(i);
        } else {
            self.hidden_levels.push(id);
        }
        self.apply_filter();
    }

    fn spawn_recompute(&mut self, snap: model::Snapshot, with_rules: bool) {
        let rules = with_rules.then(|| self.rules.clone());
        let filter = self.lines.filter().clone();
        let generation = self.lines.filter_gen();
        self.recompute_job = Some(self.src.fs().run(move |_fs: &dyn FileSystem| {
            recompute(snap, rules.as_deref(), &filter, generation)
        }));
    }

    /// The filter fields or switches changed: compile and apply (invalid regex: keep the old
    /// filter, mark the field).
    pub(super) fn apply_filter(&mut self) {
        self.refilter(false);
    }

    fn refilter(&mut self, with_rules: bool) {
        let spec = LogFilter {
            open: true,
            ..self.filter_spec()
        };
        let spec = if self.filter_open {
            spec
        } else {
            // A closed bar filters nothing (the settings stay for the next time).
            LogFilter::default()
        };
        match Filter::new(&spec, &self.rules) {
            Ok(mut f) => {
                // The channel switches are in the tool line: they apply with the bar closed too.
                if let Some(s) = &self.stream {
                    f.hidden_channels = s.hidden;
                }
                self.errors = FilterErrors::default();
                if let Some(snap) = self.lines.set_filter(f) {
                    let rules = with_rules || self.rules_dirty;
                    self.rules_dirty = false;
                    self.spawn_recompute(snap, rules);
                } else if with_rules {
                    let r = self.rules.clone();
                    if let Some(snap) = self.lines.set_rules(&r) {
                        self.spawn_recompute(snap, true);
                    }
                }
            }
            Err(e) => self.errors = e,
        }
    }

    fn update_search(&mut self) {
        self.found = None;
        self.find = None;
        self.not_found = false;
        let p = self.search.pattern();
        if p.text.is_empty() {
            self.search_re = None;
            self.search_error = None;
            return;
        }
        match build_regex(&p.text, p.regex, p.case_sensitive) {
            Ok(r) => {
                self.search_re = Some(r);
                self.search_error = None;
            }
            Err(e) => {
                self.search_re = None;
                self.search_error = Some(e);
            }
        }
    }

    pub(super) fn search_regex(&self) -> Option<&Regex> {
        self.search_re.as_ref()
    }

    /// Starts looking for the next (previous) shown line with a search match.
    pub(super) fn find_next(&mut self, forward: bool) {
        if self.search_re.is_none() || !self.filter_open {
            self.open_filter(Field::Search);
            if self.search_re.is_none() {
                return;
            }
        }
        let n = self.lines.shown_len();
        if n == 0 {
            return;
        }
        let from = match self.found.or(self.sel.map(|s| s.1)) {
            Some(seq) => {
                let i = self.lines.shown_index(seq);
                let on = self.lines.shown(i) == Some(seq);
                if forward {
                    if on { i + 1 } else { i }
                } else {
                    i.checked_sub(1).unwrap_or(n - 1)
                }
            }
            None => {
                let i = self.lines.shown_index(self.top);
                if forward { i } else { i.saturating_sub(1) }
            }
        };
        self.find = Some(Find {
            at: from % n,
            forward,
            left: n,
        });
        self.not_found = false;
    }

    /// Continues a running search within the time budget. Returns whether it is still running.
    pub(super) fn step_find(&mut self) -> bool {
        let Some(f) = &mut self.find else {
            return false;
        };
        let Some(re) = &self.search_re else {
            self.find = None;
            return false;
        };
        let n = self.lines.shown_len();
        if n == 0 {
            self.find = None;
            return false;
        }
        let deadline = Instant::now() + FIND_BUDGET;
        let mut checked = 0usize;
        while f.left > 0 {
            let i = f.at % n;
            if let Some(seq) = self.lines.shown(i)
                && let Some(l) = self.lines.get(seq)
                && l.marker.is_none()
                && re.is_match(&l.text)
            {
                self.found = Some(seq);
                self.sel = Some((seq, seq));
                self.find = None;
                self.reveal(seq);
                return false;
            }
            f.left -= 1;
            f.at = if f.forward {
                (i + 1) % n
            } else {
                i.checked_sub(1).unwrap_or(n - 1)
            };
            checked += 1;
            if checked.is_multiple_of(512) && Instant::now() > deadline {
                return true;
            }
        }
        self.find = None;
        self.not_found = true;
        false
    }

    /// Scrolls so that line `seq` is in view (paused).
    pub(super) fn reveal(&mut self, seq: i64) {
        let i = self.lines.shown_index(seq);
        let top = self.lines.shown_index(self.top);
        let rows = self.page_rows.max(1);
        if i < top || i >= top + rows || self.live {
            let at = i.saturating_sub(rows / 3);
            if let Some(s) = self.lines.shown(at) {
                self.top = s;
                self.top_off = 0.0;
            }
            self.live = false;
        }
    }

    // ----- selection and clipboard -----------------------------------------------------------

    fn copy_text(host: &mut Host, text: String) {
        if let Some(cb) = host.app.clipboard.as_mut() {
            let _ = cb.set_text(text);
        }
    }

    fn copy_lines(&self, host: &mut Host) {
        if let Some((a, b)) = self.sel {
            let t = self.lines.text_between(a, b);
            if !t.is_empty() {
                Self::copy_text(host, t);
            }
        }
    }

    fn select_all(&mut self) {
        let n = self.lines.shown_len();
        if let (Some(a), Some(b)) = (self.lines.shown(0), self.lines.shown(n.saturating_sub(1))) {
            self.sel = Some((a, b));
        }
    }

    /// Moves the selection cursor by `d` shown lines (Shift: extends).
    fn move_cursor(&mut self, d: isize, extend: bool) {
        let n = self.lines.shown_len();
        if n == 0 {
            return;
        }
        let cur = self.sel.map(|s| s.1).unwrap_or(self.top);
        let i = self.lines.shown_index(cur) as isize;
        let j = (i + d).clamp(0, n as isize - 1) as usize;
        let Some(seq) = self.lines.shown(j) else {
            return;
        };
        self.sel = Some(match (self.sel, extend) {
            (Some((a, _)), true) => (a, seq),
            _ => (seq, seq),
        });
        self.reveal(seq);
    }

    // ----- keyboard --------------------------------------------------------------------------

    fn field_mut(&mut self, f: Field) -> &mut PatternField {
        match f {
            Field::Show => &mut self.show,
            Field::Hide => &mut self.hide,
            Field::Search => &mut self.search,
        }
    }

    /// A field's text changed.
    pub(super) fn field_changed(&mut self, f: Field) {
        match f {
            Field::Search => self.update_search(),
            _ => self.apply_filter(),
        }
    }

    fn insert_text(&mut self, text: &str) {
        if let Some(f) = self.focus {
            let clean: String = text.chars().filter(|c| !c.is_control()).collect();
            if self.field_mut(f).edit.insert(&clean) {
                self.field_changed(f);
            }
        }
    }

    pub(super) fn open_filter(&mut self, focus: Field) {
        let was = self.filter_open;
        self.filter_open = true;
        // Typing into a field (Ctrl+F, no search text for F3) unfolds the bar.
        self.folded = false;
        self.focus = Some(focus);
        if !was {
            self.apply_filter();
        }
    }

    pub(super) fn close_filter(&mut self) {
        self.filter_open = false;
        self.folded = false;
        self.focus = None;
        self.apply_filter();
    }

    /// Folds the rows with input fields away (or back); the input goes back to the list.
    pub(super) fn set_folded(&mut self, folded: bool) {
        if self.filter_open && self.folded != folded {
            self.folded = folded;
            self.focus = None;
        }
    }

    /// What the folded bar shows: the filled fields as "Show: db" parts, the context only
    /// where it takes effect.
    pub(super) fn fold_parts(&self) -> Vec<Text> {
        let mut parts = Vec::new();
        let mut part = |label: Text, text: &str| {
            parts.push(t::log::fold_part(label, Text::data(text)));
        };
        if !self.show.edit.text().is_empty() {
            part(t::log::label_show(), self.show.edit.text());
        }
        if !self.hide.edit.text().is_empty() {
            part(t::log::label_hide(), self.hide.edit.text());
        }
        if !self.search.edit.text().is_empty() {
            part(t::log::label_search(), self.search.edit.text());
        }
        if self.context > 0 && !self.show.edit.text().is_empty() {
            part(t::log::context(), &self.context.to_string());
        }
        parts
    }

    /// The first error of an invalid regular expression in the three fields.
    pub(super) fn field_error(&self) -> Option<&str> {
        self.errors
            .show
            .as_deref()
            .or(self.errors.hide.as_deref())
            .or(self.search_error.as_deref())
    }

    fn key_field(&mut self, host: &mut Host, f: Field, k: &KeyPress) -> bool {
        use egui::Key;
        let ctrl = k.mods.ctrl && !k.mods.alt;
        match k.key {
            Key::Tab => {
                let order = [Field::Show, Field::Hide, Field::Search];
                let i = order.iter().position(|x| *x == f).unwrap_or(0);
                let j = if k.mods.shift { i + 2 } else { i + 1 } % 3;
                self.focus = Some(order[j % 3]);
                return true;
            }
            Key::C if ctrl => {
                let s = self.field_mut(f).edit.selected_text().to_owned();
                if !s.is_empty() {
                    Self::copy_text(host, s);
                }
                return true;
            }
            Key::X if ctrl => {
                if let Some(s) = self.field_mut(f).edit.cut() {
                    Self::copy_text(host, s);
                    self.field_changed(f);
                }
                return true;
            }
            Key::V if ctrl => {
                let t = host
                    .app
                    .clipboard
                    .as_mut()
                    .and_then(|cb| cb.get_text().ok());
                if let Some(t) = t {
                    let one = t.lines().next().unwrap_or("").to_owned();
                    self.insert_text(&one);
                }
                return true;
            }
            Key::F3 => {
                self.find_next(!k.mods.shift);
                return true;
            }
            _ => {}
        }
        match self.field_mut(f).edit.key(k.key, k.mods) {
            EditOutcome::Ignored => false,
            EditOutcome::Moved => true,
            EditOutcome::Changed => {
                self.field_changed(f);
                true
            }
            EditOutcome::Submit => {
                if f == Field::Search {
                    self.find_next(!k.mods.shift);
                } else {
                    self.focus = None;
                }
                true
            }
            EditOutcome::Cancel => {
                self.focus = None;
                true
            }
        }
    }

    fn key_list(&mut self, host: &mut Host, k: &KeyPress) -> bool {
        use egui::Key;
        let ctrl = k.mods.ctrl && !k.mods.alt;
        let plain = !k.mods.ctrl && !k.mods.alt;
        let row = 20.0 * crate::view::zscale::combined(crate::view::zscale::global(), self.zoom);
        match k.key {
            // Back to the view below (the directory), like the other file views.
            Key::ArrowLeft if k.mods.alt && !k.mods.ctrl => {
                host.act(super::ViewAction::Close);
            }
            Key::F if ctrl => self.open_filter(Field::Show),
            Key::F3 if !k.mods.ctrl && !k.mods.alt => self.find_next(!k.mods.shift),
            Key::C if ctrl => self.copy_lines(host),
            Key::A if ctrl => self.select_all(),
            Key::End if plain || ctrl => self.go_to_end(),
            Key::Home if plain || ctrl => {
                self.live = false;
                self.top = self.lines.first_seq();
                self.top_off = 0.0;
                self.scroll_dir = -1;
            }
            Key::ArrowUp if plain && self.sel.is_some() => self.move_cursor(-1, k.mods.shift),
            Key::ArrowDown if plain && self.sel.is_some() => self.move_cursor(1, k.mods.shift),
            Key::ArrowUp if plain => self.scroll_by -= row,
            Key::ArrowDown if plain => self.scroll_by += row,
            Key::PageUp if plain => self.scroll_by -= row * self.page_rows.max(2) as f32 - row,
            Key::PageDown if plain => {
                self.scroll_by += row * self.page_rows.max(2) as f32 - row;
            }
            Key::Escape if plain => {
                if self.sel.is_some() {
                    self.sel = None;
                } else if self.filter_open {
                    self.close_filter();
                } else {
                    return false;
                }
            }
            _ => return false,
        }
        true
    }

    fn run_item(&mut self, host: &mut Host, it: u32) {
        match it {
            item::FOLLOW => {
                if self.live {
                    self.live = false;
                } else {
                    self.go_to_end();
                }
            }
            item::WRAP => {
                self.wrap = !self.wrap;
                self.hscroll = 0.0;
            }
            item::FILTER => {
                if self.filter_open {
                    self.close_filter();
                } else {
                    self.open_filter(Field::Show);
                }
            }
            item::COPY_PATH => Self::copy_text(host, self.path.clone()),
            item::SAVE_AS => self.ask_save(host),
            item::STDOUT => self.toggle_channel(Channel::Out),
            item::STDERR => self.toggle_channel(Channel::Err),
            item::COPY_LINES => self.copy_lines(host),
            item::SELECT_ALL => self.select_all(),
            item::TO_END => self.go_to_end(),
            item::RULES => host
                .app
                .open_settings(Some(crate::settings::SectionId::LogView)),
            item::AS_EDITOR => {
                // Replaces the log in this block.
                let src = self.src.clone();
                let editor = crate::view::files::open(
                    host,
                    src,
                    &self.path,
                    tangram_layout::FileView::Editor,
                );
                host.act(crate::view::ViewAction::Close);
                host.act(crate::view::ViewAction::Open(editor));
            }
            it if it >= item::LEVEL_BASE => self.toggle_level((it - item::LEVEL_BASE) as usize),
            _ => {}
        }
    }

    pub(super) fn row(
        label: Text,
        icon: &'static str,
        block: BlockId,
        it: u32,
        sc: Text,
    ) -> MenuRow {
        MenuRow {
            label: Some(label),
            icon,
            shortcut: sc.resolve(),
            cmd: Some(MenuCmd::View(block, it)),
        }
    }

    /// Rows of the context menu of the lines.
    pub(super) fn context_rows(&self, block: BlockId) -> Vec<MenuRow> {
        let mut v = Vec::new();
        if self.sel.is_some() {
            v.push(Self::row(
                t::log::menu_copy_lines(),
                "copy",
                block,
                item::COPY_LINES,
                t::log::key_ctrl_c(),
            ));
        }
        v.push(Self::row(
            t::log::menu_select_all(),
            "check-double",
            block,
            item::SELECT_ALL,
            t::log::key_ctrl_a(),
        ));
        v.push(MenuRow {
            label: None,
            icon: "",
            shortcut: String::new(),
            cmd: None,
        });
        v.extend(self.menu(block));
        v
    }
}

impl BlockContent for LogView {
    fn chip(&self) -> Option<Chip> {
        if let Some(s) = &self.stream {
            return Some(match s.end {
                None if s.feed.is_some() => Chip {
                    label: t::log::chip_stream_running(),
                    tone: Tone::Ok,
                },
                Some(StreamEnd::Exit(0) | StreamEnd::Eof) => Chip {
                    label: t::log::chip_stream_ended(),
                    tone: Tone::Neutral,
                },
                Some(StreamEnd::Exit(c)) => Chip {
                    label: t::log::chip_stream_exit(Text::data(c.to_string())),
                    tone: Tone::Err,
                },
                _ => Chip {
                    label: t::log::chip_stream_ended(),
                    tone: Tone::Warn,
                },
            });
        }
        Some(if self.live {
            Chip {
                label: t::log::chip_following(),
                tone: Tone::Ok,
            }
        } else {
            Chip {
                label: t::log::chip_paused(),
                tone: Tone::Warn,
            }
        })
    }

    fn remote_name(&self) -> Option<String> {
        self.stream.as_ref().and_then(|s| s.connection.clone())
    }

    fn running_command(&self) -> Option<Vec<String>> {
        self.stream.as_ref().and_then(StreamState::running_command)
    }

    fn title(&self) -> String {
        self.name.clone()
    }

    fn tooltip(&self) -> String {
        match &self.stream {
            Some(s) if s.command => {
                t::log::tip_stream_command(Text::data(s.title.as_str())).resolve()
            }
            Some(_) => t::log::tip_stream_pipe().resolve(),
            None => self.path.clone(),
        }
    }

    fn menu(&self, block: BlockId) -> Vec<MenuRow> {
        let mut rows = self.menu_rows(block);
        if let Some(s) = &self.stream {
            // A stream has no file: no path to copy, nothing to open as text.
            rows.retain(|r| {
                !matches!(
                    r.cmd,
                    Some(MenuCmd::View(_, item::COPY_PATH | item::AS_EDITOR))
                )
            });
            rows.push(Self::row(
                t::log::menu_save_as(),
                "floppy-disk",
                block,
                item::SAVE_AS,
                Text::data(""),
            ));
            if s.command {
                rows.push(Self::row(
                    t::log::tip_stdout(),
                    if s.hidden[0] { "eye-slash" } else { "eye" },
                    block,
                    item::STDOUT,
                    Text::data(""),
                ));
                rows.push(Self::row(
                    t::log::tip_stderr(),
                    if s.hidden[1] { "eye-slash" } else { "eye" },
                    block,
                    item::STDERR,
                    Text::data(""),
                ));
            }
        }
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
        self.paint_view(host, ui, g, active, now)
    }

    fn key(&mut self, host: &mut Host, k: &KeyPress) -> bool {
        self.key_view(host, k)
    }

    fn text(&mut self, _host: &mut Host, text: &str) {
        self.insert_text(text);
    }

    fn mouse_back(&self) -> bool {
        true
    }

    fn spec(&self) -> Option<BlockSpec> {
        if let Some(s) = &self.stream {
            return Some(BlockSpec::Stream {
                title: s.title.clone(),
                command: s.command,
                connection: s.connection.clone(),
                wrap: Some(self.wrap),
                zoom_percent: self.zoom,
                live: s.live,
            });
        }
        Some(BlockSpec::Log {
            path: self.path.clone(),
            follow: self.live,
            wrap: Some(self.wrap),
            filter: self.filter_spec(),
            source: self.src.source().clone(),
            below: None,
            zoom_percent: self.zoom,
        })
    }

    fn zoom_percent(&self) -> Option<u16> {
        Some(self.zoom)
    }

    fn set_zoom(&mut self, old: u16, new: u16) {
        self.rescale(f32::from(new) / f32::from(old.max(1)));
        self.zoom = new;
    }

    fn rescale(&mut self, ratio: f32) {
        self.top_off *= ratio;
        self.hscroll *= ratio;
    }

    fn close(&mut self, host: &mut Host) {
        self.close_view(host);
    }
}

impl LogView {
    fn menu_rows(&self, block: BlockId) -> Vec<MenuRow> {
        vec![
            if self.live {
                Self::row(
                    t::log::menu_pause(),
                    "pause",
                    block,
                    item::FOLLOW,
                    Text::data(""),
                )
            } else {
                Self::row(
                    t::log::menu_follow(),
                    "play",
                    block,
                    item::FOLLOW,
                    t::log::key_ctrl_end(),
                )
            },
            Self::row(
                if self.filter_open {
                    t::log::menu_filter_close()
                } else {
                    t::log::menu_filter()
                },
                "filter",
                block,
                item::FILTER,
                t::log::key_ctrl_f(),
            ),
            Self::row(
                if self.wrap {
                    t::log::menu_wrap_off()
                } else {
                    t::log::menu_wrap_on()
                },
                "text-width",
                block,
                item::WRAP,
                Text::data(""),
            ),
            Self::row(
                t::log::menu_copy_path(),
                "copy",
                block,
                item::COPY_PATH,
                Text::data(""),
            ),
            Self::row(
                t::log::menu_rules(),
                "gear",
                block,
                item::RULES,
                Text::data(""),
            ),
            Self::row(
                t::files::menu_open_as_text(),
                "pen",
                block,
                item::AS_EDITOR,
                Text::data(""),
            ),
        ]
    }

    fn paint_view(
        &mut self,
        host: &mut Host,
        ui: &egui::Ui,
        g: &BlockGeom,
        active: bool,
        now: Instant,
    ) -> Painted {
        self.check_rules(host);
        let wait = self.poll();
        let finding = self.step_find();
        let painted = {
            let _z = super::zscale::Scope::new(self.zoom);
            paint::paint(self, host, ui, g, active, now)
        };
        let mut wait = match (wait, painted.wait) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        if finding {
            wait = Some(Duration::ZERO);
        }
        Painted { wait }
    }

    fn key_view(&mut self, host: &mut Host, k: &KeyPress) -> bool {
        // The keys bound to the block navigation are never the list's or a field's.
        if crate::keys::is_nav_key(k.key, k.physical, k.mods) {
            return false;
        }
        // AltGr characters (Ctrl+Alt on Windows) are text in a field.
        if self.focus.is_some()
            && k.mods.ctrl
            && k.mods.alt
            && let Some(c) = crate::keys::ctrl_alt_char(k.physical, k.mods.shift)
        {
            self.insert_text(&c.to_string());
            return true;
        }
        if let Some(f) = self.focus {
            if k.key == egui::Key::F && k.mods.ctrl && !k.mods.alt {
                self.focus = Some(Field::Show);
                return true;
            }
            return self.key_field(host, f, k);
        }
        self.key_list(host, k)
    }

    fn close_view(&mut self, _host: &mut Host) {
        if let Some(f) = self.stream.as_ref().and_then(|s| s.feed.as_ref()) {
            f.close();
        }
        // Dropping the handle ends following (and with it the forwarding thread).
        self.follow = None;
        self.events = None;
        self.follow_job = None;
        if let Some((_, cancel)) = self.count_job.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.above_job = None;
        self.below_job = None;
        self.tail_job = None;
        self.recompute_job = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_close_question_names_the_program_of_a_command() {
        assert_eq!(program_of("ping -t localhost").as_deref(), Some("ping"));
        assert_eq!(program_of("/usr/bin/make -j8").as_deref(), Some("make"));
        assert_eq!(
            program_of(r#""C:\Program Files\Git\bin\bash.exe" -c "echo a""#).as_deref(),
            Some("bash.exe")
        );
        assert_eq!(program_of(""), None);
    }

    #[test]
    fn closing_asks_only_while_the_stream_is_open() {
        let feed = stream::Feed::new(Arc::new(RuleSet::new(&[])), Arc::new(|| {}));
        let mut s = StreamState {
            feed: Some(Arc::clone(&feed)),
            title: "ping -t localhost".into(),
            command: true,
            connection: None,
            live: 1,
            end: None,
            hidden: [false; 2],
        };
        assert_eq!(s.running_command(), Some(vec!["ping".to_owned()]));
        // A pipe names no program.
        s.command = false;
        assert_eq!(s.running_command(), Some(Vec::new()));
        // Ended, or a stream of an earlier session: nothing runs.
        s.end = Some(StreamEnd::Eof);
        assert_eq!(s.running_command(), None);
        s.end = None;
        s.feed = None;
        assert_eq!(s.running_command(), None);
    }

    #[test]
    fn loads_follow_the_scroll_direction() {
        // Following with a filter that leaves 5 lines: nothing loads.
        assert_eq!(wanted_loads(true, -1, 0, 5, 5), (false, false));
        assert_eq!(wanted_loads(true, 1, 0, 5, 5), (false, false));
        // Paused, no scrolling: nothing.
        assert_eq!(wanted_loads(false, 0, 0, 5, 5), (false, false));
        // Scrolling up near the top: above only; down near the end: below only.
        assert_eq!(wanted_loads(false, -1, 10, 5000, 60), (true, false));
        assert_eq!(wanted_loads(false, 1, 10, 5000, 60), (false, false));
        assert_eq!(wanted_loads(false, 1, 4900, 5000, 4950), (false, true));
        assert_eq!(wanted_loads(false, -1, 4900, 5000, 4950), (false, false));
    }

    #[test]
    fn default_patterns_open_as_log() {
        let cfg = LogViewConfig::default();
        assert!(is_log_file("server.log", 1, &cfg));
        assert!(is_log_file("server.log.3", 1, &cfg));
        assert!(!is_log_file("readme.txt", 1024, &cfg));
        assert!(is_log_file("dump.txt", 64 << 20, &cfg));
    }
}
