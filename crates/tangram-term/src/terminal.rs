//! [`Terminal`]: one terminal session (program in a PTY + emulator + threads).
//!
//! Threads per session:
//! * reader: blocking reads from the PTY, hands chunks to the parser over a
//!   bounded channel (a flood of output applies back-pressure instead of
//!   growing memory),
//! * parser: feeds chunks into `alacritty_terminal` under the terminal lock,
//!   in batches of at most [`MAX_BATCH`] bytes so the UI can take snapshots in
//!   between; handles synchronized updates (DEC 2026) with timeout; scans for
//!   OSC 7; answers terminal queries; calls the waker once per batch,
//! * writer: writes keystrokes and query answers to the PTY, so neither the
//!   UI nor the parser ever blocks on a full input pipe.
//!
//! "PTY" stands for the session's data source, a [`Backend`] (local pseudo-terminal, SSH
//! channel, ...); a [`Starter`] starts it (again).
//!
//! Lock order: the terminal lock first, then the small mutexes in [`Shared`].

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tangram_i18n::t;

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Point};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{Config, Osc52, Term, TermMode, viewport_to_point};
use alacritty_terminal::vte::ansi::{self, Processor, StdSyncHandler};
use tangram_pty::{CommandSpec, PtyError, PtySize};

use crate::backend::{Backend, PtyStarter, Starter};
use crate::lock;

use crate::color::Palette;
use crate::input::{
    Key, KeyMode, Modifiers, MouseAction, MouseButton, MouseEncoding, MouseReport, encode_key,
    encode_mouse, encode_paste, encode_text,
};
use crate::osc7::Osc7Scanner;
use crate::osc133::{Osc133Scanner, PromptMark, PromptState};
use crate::replay::{Replay, split_replay};
use crate::search::{self, SearchMatch, SearchQuery, SearchResult, Viewport};
use crate::snapshot::{CursorShape, Snapshot};

/// Upper bound of bytes parsed per lock hold, so the UI can take snapshots in
/// between.
const MAX_BATCH: usize = 512 * 1024;
/// Chunks buffered between reader and parser (64 KiB each).
const READ_QUEUE: usize = 64;
/// Events kept for [`Terminal::drain_events`]; older ones are dropped.
const MAX_EVENTS: usize = 256;
/// How long the parser waits for the exit code after the output ended.
const EXIT_WAIT: Duration = Duration::from_secs(5);

/// Modes a dead program may have left behind; reset before the exit notice so
/// the notice is visible on the normal screen and input is plain again. (No
/// scroll-region or origin-mode reset: those move the cursor.)
const RESET_MODES: &[u8] = b"\x1b[?1049l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1005l\
\x1b[?1006l\x1b[?1004l\x1b[?2004l\x1b[?1l\x1b>\x1b[?7h\x1b[?25h\x1b[0 q\x1b[0m";

/// Before a wider resize: removes the wrap marks at the end of the last history row and of all
/// screen rows, so reflow joins no lines across the history/screen boundary or on the screen
/// (each join there would pull a history line into the screen). Lines in the history are still
/// joined among themselves.
fn unwrap_screen_rows(t: &mut Emulator) {
    use alacritty_terminal::index::Line;
    use alacritty_terminal::term::cell::Flags;
    let first = if t.grid().history_size() > 0 { -1 } else { 0 };
    let last = i32::try_from(t.screen_lines()).unwrap_or(i32::MAX) - 1;
    let col = t.grid().last_column();
    for line in first..=last {
        t.grid_mut()[Line(line)][col].flags.remove(Flags::WRAPLINE);
    }
}

/// After a narrower resize: the emulator keeps the bottom in place, so lines that now wrap push
/// the top rows into the history even when there is room below the cursor. ConPTY keeps the top
/// in place and only pushes lines out when the room runs out; its repaint would show the
/// pushed rows a second time. Other sources (SSH) do not repaint, so the top of the screen
/// would just be gone from view. Brings them back as far as empty rows below the cursor allow
/// (grow by that many rows, which pulls them from the history, then drop the empty bottom rows).
/// `pushed` comes from [`rows_pushed_out`], measured before the resize.
fn keep_top_rows(t: &mut Emulator, pushed: usize) {
    use alacritty_terminal::index::Line;
    if pushed == 0 {
        return;
    }
    let lines = t.screen_lines();
    let cursor = usize::try_from(t.grid().cursor.point.line.0).unwrap_or(0);
    let empty_below = (cursor + 1..lines)
        .rev()
        .take_while(|&l| t.grid()[Line(l as i32)].is_clear())
        .count();
    let n = pushed.min(empty_below).min(t.grid().history_size());
    if n == 0 {
        return;
    }
    let cols = t.columns();
    t.resize(GridSize {
        cols,
        lines: lines + n,
    });
    t.resize(GridSize { cols, lines });
}

/// How many rows of the screen a narrowing to `cols` columns pushes into the history. Not the
/// growth of the history: lines already in the history rewrap too (after a clear with
/// `ESC [2J` the cleared screen is there), and a full history does not grow at all. Measured by
/// reflowing a copy of just the screen rows (with the cursor) in a scratch emulator. A line that
/// starts in the history and wraps onto the screen counts from its first screen row (may be one
/// row off; the result only decides how many rows come back from the history).
fn rows_pushed_out(t: &Emulator, cols: usize) -> usize {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::index::Line;
    let lines = t.screen_lines();
    let old = GridSize {
        cols: t.columns(),
        lines,
    };
    let mut scratch = Term::new(Config::default(), &old, VoidListener);
    for l in 0..lines {
        let line = Line(i32::try_from(l).unwrap_or(i32::MAX));
        scratch.grid_mut()[line] = t.grid()[line].clone();
    }
    let cursor = &t.grid().cursor;
    scratch.grid_mut().cursor.point = cursor.point;
    scratch.grid_mut().cursor.input_needs_wrap = cursor.input_needs_wrap;
    scratch.resize(GridSize { cols, lines });
    scratch.grid().history_size()
}

/// After a resize that made the screen taller: pushes the lines the emulator pulled down from
/// the history back up, so the cursor is on row `before` again (rows added at the bottom).
fn keep_cursor_row(t: &mut Emulator, before: i32) {
    use alacritty_terminal::vte::ansi::Handler;
    let after = t.grid().cursor.point.line.0;
    let Ok(pulled) = usize::try_from(after - before) else {
        return;
    };
    if pulled == 0 {
        return;
    }
    // The scroll region is the whole screen after a resize, so this rotates into the history.
    t.scroll_up(pulled);
    let shift = i32::try_from(pulled).unwrap_or(i32::MAX);
    let grid = t.grid_mut();
    grid.cursor.point.line.0 -= shift;
    grid.saved_cursor.point.line.0 = (grid.saved_cursor.point.line.0 - shift).max(0);
}

/// Callback that asks the frontend to redraw (e.g. `egui::Context::request_repaint`).
/// Called from worker threads, at most once per parsed batch.
pub use tangram_base::Waker;

/// Terminal size: cells plus the size of one cell in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TermSize {
    /// Visible lines (at least 1 is used).
    pub rows: u16,
    /// Columns (at least 2 are used).
    pub cols: u16,
    /// Width of one cell in physical pixels (for `CSI 14 t`; 0 if unknown).
    pub cell_width: u16,
    /// Height of one cell in physical pixels (0 if unknown).
    pub cell_height: u16,
}

impl TermSize {
    /// A size in cells, without pixel information.
    pub const fn new(rows: u16, cols: u16) -> Self {
        Self {
            rows,
            cols,
            cell_width: 0,
            cell_height: 0,
        }
    }

    fn clamped(self) -> Self {
        Self {
            rows: self.rows.max(1),
            cols: self.cols.max(2),
            ..self
        }
    }

    fn grid(self) -> GridSize {
        GridSize {
            cols: usize::from(self.cols),
            lines: usize::from(self.rows),
        }
    }

    pub(crate) fn pty(self) -> PtySize {
        PtySize {
            rows: self.rows,
            cols: self.cols,
            pixel_width: self.cols.saturating_mul(self.cell_width),
            pixel_height: self.rows.saturating_mul(self.cell_height),
        }
    }
}

impl Default for TermSize {
    fn default() -> Self {
        Self::new(24, 80)
    }
}

/// Grid size in cells (implements alacritty's `Dimensions`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GridSize {
    pub(crate) cols: usize,
    pub(crate) lines: usize,
}

impl Dimensions for GridSize {
    fn total_lines(&self) -> usize {
        self.lines
    }
    fn screen_lines(&self) -> usize {
        self.lines
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

/// Options that can be changed while the terminal runs
/// ([`Terminal::set_options`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TermOptions {
    /// Colour scheme.
    pub palette: Palette,
    /// Maximum number of lines kept above the screen.
    pub scrollback: usize,
    /// Let applications write to the clipboard with OSC 52 (reported as
    /// [`TermEvent::ClipboardStore`]). Reading the clipboard via OSC 52 is
    /// never allowed.
    pub allow_osc52_write: bool,
    /// Cursor shape used until the application requests another one
    /// (DECSCUSR) and after it resets the cursor style.
    pub cursor_shape: CursorShape,
    /// Whether that default cursor blinks.
    pub cursor_blinking: bool,
}

impl Default for TermOptions {
    fn default() -> Self {
        Self {
            palette: Palette::default(),
            scrollback: 10_000,
            allow_osc52_write: false,
            cursor_shape: CursorShape::Block,
            cursor_blinking: false,
        }
    }
}

impl TermOptions {
    fn config(&self) -> Config {
        Config {
            scrolling_history: self.scrollback,
            osc52: if self.allow_osc52_write {
                Osc52::OnlyCopy
            } else {
                Osc52::Disabled
            },
            default_cursor_style: ansi::CursorStyle {
                shape: match self.cursor_shape {
                    CursorShape::Block => ansi::CursorShape::Block,
                    CursorShape::Underline => ansi::CursorShape::Underline,
                    CursorShape::Beam => ansi::CursorShape::Beam,
                    CursorShape::HollowBlock => ansi::CursorShape::HollowBlock,
                },
                blinking: self.cursor_blinking,
            },
            ..Config::default()
        }
    }

    /// Whether a change from `self` to `other` must be passed to the emulator
    /// (everything except the palette, which is read at snapshot time).
    fn emulator_differs(&self, other: &TermOptions) -> bool {
        self.scrollback != other.scrollback
            || self.allow_osc52_write != other.allow_osc52_write
            || self.cursor_shape != other.cursor_shape
            || self.cursor_blinking != other.cursor_blinking
    }
}

/// Text shown above a program's output, e.g. the content of the previous run restored after a
/// restart of the app ([`Terminal::spawn_with_history`]). Plain text only: control characters
/// (including escape sequences) are dropped, so it cannot change any terminal mode.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct History {
    /// Lines separated by `\n` (`\r\n` works too).
    pub text: String,
    /// Shown dimmed on its own line below the text (empty = no separator line).
    pub separator: String,
}

impl History {
    /// History with a separator line.
    pub fn new(text: impl Into<String>, separator: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            separator: separator.into(),
        }
    }

    /// Nothing to show.
    pub fn is_empty(&self) -> bool {
        self.text.is_empty() && self.separator.is_empty()
    }
}

/// Removes everything from a line that could act as a control function: C0 controls except
/// tab, DEL and C1 controls.
fn plain_line(line: &str) -> impl Iterator<Item = char> + '_ {
    // `char::is_control` covers exactly C0, DEL and C1.
    line.chars().filter(|&c| c == '\t' || !c.is_control())
}

/// The bytes that put `history` on the screen: its lines, then the separator in faint
/// (SGR 2), each line ended with CR LF so the cursor ends at the start of a new line.
fn history_bytes(history: &History) -> Vec<u8> {
    let mut out = String::new();
    if !history.text.is_empty() {
        for line in history.text.lines() {
            out.extend(plain_line(line));
            out.push_str("\r\n");
        }
    }
    if !history.separator.is_empty() {
        out.push_str("\x1b[0;2m");
        out.extend(plain_line(&history.separator).filter(|&c| c != '\t'));
        out.push_str("\x1b[0m\r\n");
    }
    out.into_bytes()
}

/// Something that happened in the terminal; collect with
/// [`Terminal::drain_events`] (the waker is called after new events).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TermEvent {
    /// The application changed the window title (OSC 0/2). An empty string
    /// means it reset the title.
    Title(String),
    /// Bell (BEL).
    Bell,
    /// The program ended and all its output was processed. `None` if the exit
    /// code is unknown (or the program was ended by a signal).
    Exited(Option<i32>),
    /// The connection of the data source was lost (e.g. SSH); all output received before
    /// was processed. The reason as reported by the backend.
    Disconnected(String),
    /// The shell announced its working directory (OSC 7), already decoded
    /// (Windows drive paths as `C:\...`).
    Cwd(String),
    /// The application asked to put this text on the clipboard (OSC 52; only
    /// if [`TermOptions::allow_osc52_write`]).
    ClipboardStore(String),
}

/// The cursor's line as [`Terminal::input_line`] reports it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InputLine {
    /// The alternate screen (a full-screen program such as `vim` or `less`) is active.
    pub alt_screen: bool,
    /// Text of the cursor's line from the left edge up to the cursor.
    pub before_cursor: String,
}

/// How a session ended: the program exited (with a code or by a signal) or the connection to
/// it was lost. Build it with [`ExitStatus::exited`], [`ExitStatus::signaled`] or
/// [`ExitStatus::disconnected`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExitStatus {
    /// Exit code, `None` if unknown.
    pub code: Option<i32>,
    /// Name of the signal that ended the program (e.g. `TERM` from an SSH server), if any.
    pub signal: Option<String>,
    /// Set if the connection was lost instead: the reason (already worded for the user, shown in the
    /// notice `[Connection lost: <reason>] – Enter: reconnect`, in the language of that moment).
    pub disconnected: Option<String>,
    /// Line shown instead of the standard notice (e.g. `Connection to x – Enter: connect`),
    /// see [`ExitStatus::with_notice`]. Shown as plain text on one line.
    pub notice: Option<String>,
}

impl ExitStatus {
    /// The program exited with `code` (`None` = unknown).
    pub fn exited(code: Option<i32>) -> Self {
        Self {
            code,
            ..Self::default()
        }
    }

    /// The program was ended by `signal` (name like `TERM`, `KILL`).
    pub fn signaled(signal: impl Into<String>) -> Self {
        Self {
            signal: Some(signal.into()),
            ..Self::default()
        }
    }

    /// The connection was lost; `reason` (worded for the user) is shown in the notice line.
    pub fn disconnected(reason: impl Into<String>) -> Self {
        Self {
            disconnected: Some(reason.into()),
            ..Self::default()
        }
    }

    /// Whether the connection was lost (rather than the program ending).
    pub fn is_disconnected(&self) -> bool {
        self.disconnected.is_some()
    }

    /// The same end, but `notice` is shown instead of the standard line (the event stays the
    /// same).
    pub fn with_notice(mut self, notice: impl Into<String>) -> Self {
        self.notice = Some(notice.into());
        self
    }

    /// The line shown in the terminal when the session has ended. Text from the backend is
    /// shown as plain text on one line (control characters removed).
    fn notice(&self) -> String {
        if let Some(n) = &self.notice {
            return one_line(n);
        }
        if let Some(reason) = &self.disconnected {
            let reason = one_line(reason);
            return if reason.is_empty() {
                t::term_exit::disconnected().resolve()
            } else {
                t::term_exit::disconnected_reason(reason).resolve()
            };
        }
        if let Some(signal) = &self.signal {
            return t::term_exit::signal(one_line(signal)).resolve();
        }
        exit_notice(self.code)
    }

    /// The event reported for this end.
    fn event(&self) -> TermEvent {
        match &self.disconnected {
            Some(reason) => TermEvent::Disconnected(reason.clone()),
            None => TermEvent::Exited(self.code),
        }
    }
}

/// `text` as plain text on one line: line breaks become spaces, other control characters
/// (also tabs) are dropped, surrounding blanks trimmed.
fn one_line(text: &str) -> String {
    let joined: String = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    plain_line(&joined).filter(|&c| c != '\t').collect()
}

/// Errors when starting a terminal session.
#[derive(Debug)]
pub enum TermError {
    /// The program could not be started in a pseudo-terminal.
    Spawn(PtyError),
    /// Another data source could not be started (e.g. an SSH channel could not be opened);
    /// the message comes from the [`Backend`] / [`Starter`].
    Start(Box<dyn std::error::Error + Send + Sync>),
    /// A worker thread could not be started.
    Thread(std::io::Error),
}

impl std::fmt::Display for TermError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TermError::Spawn(e) => write!(f, "{e}"),
            TermError::Start(e) => write!(f, "{e}"),
            TermError::Thread(e) => write!(f, "cannot start terminal worker thread: {e}"),
        }
    }
}

impl std::error::Error for TermError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            TermError::Spawn(e) => Some(e),
            TermError::Start(e) => Some(&**e),
            TermError::Thread(e) => Some(e),
        }
    }
}

/// A cell position in the visible area (0-based, line 0 = top line shown).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct CellPos {
    /// Visible line.
    pub line: usize,
    /// Column.
    pub col: usize,
}

impl CellPos {
    /// A position.
    pub const fn new(line: usize, col: usize) -> Self {
        Self { line, col }
    }
}

/// Which half of a cell the pointer is in (decides whether a selection
/// includes the cell).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Side {
    /// Left half.
    #[default]
    Left,
    /// Right half.
    Right,
}

/// Kind of selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SelectionKind {
    /// Character-wise (drag).
    #[default]
    Simple,
    /// Whole words (double click).
    Word,
    /// Whole lines (triple click).
    Line,
    /// Rectangular block (e.g. Alt+drag).
    Block,
}

/// A query answer waiting to be sent; resolved by the parser thread once the
/// batch is done (with the terminal still locked), in arrival order.
enum Reply {
    Bytes(Vec<u8>),
    Color(usize, Arc<dyn Fn(ansi::Rgb) -> String + Send + Sync>),
    TextAreaSize(Arc<dyn Fn(WindowSize) -> String + Send + Sync>),
}

/// State shared between the [`Terminal`] and its threads.
#[derive(Default)]
struct Shared {
    replies: Mutex<Vec<Reply>>,
    events: Mutex<VecDeque<TermEvent>>,
    title: Mutex<Option<String>>,
    cwd: Mutex<Option<String>>,
    /// What the shell's OSC 133 marks say; `Unknown` without integration.
    prompt: Mutex<PromptState>,
    /// Exit status of the current session once it ended.
    exit: Mutex<Option<ExitStatus>>,
    palette: Mutex<Palette>,
    /// Cell size in pixels (for `CSI 14 t`).
    cell_px: Mutex<(u16, u16)>,
    /// Incremented by [`Terminal::restart`]; threads of older sessions stop
    /// touching the terminal.
    generation: AtomicU64,
    /// Incremented whenever the content may have changed (see
    /// [`Terminal::content_version`]).
    version: AtomicU64,
    /// The view shows restored history above the program's output ([`pin_view`]).
    history_pinned: AtomicBool,
}

/// While restored history is pinned, scrolls the view so that the history fills the rows the
/// program does not use yet: the screen looks as if the old text were right above the new
/// output, although (for ConPTY) the screen starts empty. Ends for good when the output reaches
/// the bottom, on the alternate screen, with mouse reporting, or when the user scrolls.
fn pin_view(t: &mut Emulator, shared: &Shared) {
    use alacritty_terminal::index::Line;
    if !shared.history_pinned.load(Ordering::Acquire) {
        return;
    }
    let rows = t.screen_lines();
    let want = if t
        .mode()
        .intersects(TermMode::ALT_SCREEN | TermMode::MOUSE_MODE)
    {
        0
    } else {
        // Lowest row in use: the cursor or anything drawn below it (completion menus).
        let cursor = usize::try_from(t.grid().cursor.point.line.0).unwrap_or(0);
        let used = (cursor + 1..rows)
            .rev()
            .find(|&l| !t.grid()[Line(l as i32)].is_clear())
            .unwrap_or(cursor);
        rows.saturating_sub(used + 1).min(t.grid().history_size())
    };
    let current = t.grid().display_offset();
    if want != current {
        let delta = i64::try_from(want).unwrap_or(0) - i64::try_from(current).unwrap_or(0);
        t.scroll_display(Scroll::Delta(i32::try_from(delta).unwrap_or(0)));
    }
    if want == 0 {
        shared.history_pinned.store(false, Ordering::Release);
    }
}

/// Moves the rows in use on the screen (down to the cursor, or anything drawn below it) into
/// the history and leaves an empty screen with the cursor at the top left, for a program that
/// starts now. The view is pinned ([`pin_view`]) so that the old rows still show right above
/// the new output. See [`Terminal::write_history`] for why the program must get an empty
/// screen under ConPTY.
fn screen_to_history(t: &mut Emulator, shared: &Shared) {
    use alacritty_terminal::index::Line;
    use alacritty_terminal::vte::ansi::Handler;
    let rows = t.screen_lines();
    let cursor = t.grid().cursor.point;
    let cursor_rows =
        usize::try_from(cursor.line.0).unwrap_or(0) + usize::from(cursor.column.0 > 0);
    let drawn = (0..rows)
        .rev()
        .find(|&l| !t.grid()[Line(l as i32)].is_clear())
        .map_or(0, |l| l + 1);
    let used = cursor_rows.max(drawn).min(rows);
    // A scroll region left by the previous program would keep rows on the screen (and only
    // a region starting at the top scrolls into the history): back to the whole screen,
    // without origin mode.
    let mut p: Processor<StdSyncHandler> = Processor::new();
    p.advance(t, b"\x1b[?6l\x1b[r");
    if used > 0 {
        // The scroll region is the whole screen: this rotates the rows into the history.
        t.scroll_up(used);
    }
    t.goto(0, 0);
    // Show it above the (still empty) screen until the output needs the room.
    shared.history_pinned.store(true, Ordering::Release);
    pin_view(t, shared);
}

/// Prepares the screen for [`Terminal::restart`]: resets the modes the previous program may have
/// left (it may still be running, e.g. on the alternate screen). Then, for a data source that
/// repaints with absolute positions (ConPTY, `absolute`), moves the old content, including the
/// exit notice, into the history ([`screen_to_history`]), so the new session starts on an empty
/// screen. Otherwise (xterm-like, e.g. SSH) the new output simply continues on a new line below
/// the old content, as in any other terminal.
fn clear_for_restart(t: &mut Emulator, shared: &Shared, absolute: bool) {
    let mut p: Processor<StdSyncHandler> = Processor::new();
    p.advance(t, RESET_MODES);
    if absolute {
        screen_to_history(t, shared);
    } else if t.grid().cursor.point.column.0 != 0 {
        p.advance(t, b"\r\n");
    }
}

impl Shared {
    /// New content: bump the version, then ask for a redraw.
    fn content_changed(&self, waker: &Waker) {
        self.version.fetch_add(1, Ordering::AcqRel);
        waker();
    }

    fn push_event(&self, ev: TermEvent) {
        let mut q = lock(&self.events);
        if q.len() >= MAX_EVENTS {
            q.pop_front();
        }
        q.push_back(ev);
    }

    fn set_title(&self, title: Option<String>) {
        let mut cur = lock(&self.title);
        if *cur != title {
            self.push_event(TermEvent::Title(title.clone().unwrap_or_default()));
            *cur = title;
        }
    }

    fn apply_marks(&self, marks: &[PromptMark]) {
        if !marks.is_empty() {
            let mut cur = lock(&self.prompt);
            *cur = marks.iter().fold(*cur, |s, m| s.after(*m));
        }
    }

    fn set_cwd(&self, dir: String) {
        let mut cur = lock(&self.cwd);
        if cur.as_deref() != Some(dir.as_str()) {
            self.push_event(TermEvent::Cwd(dir.clone()));
            *cur = Some(dir);
        }
    }
}

/// Receives events from the emulator. Runs under the terminal lock, so it only
/// records them.
#[derive(Clone)]
pub(crate) struct Listener {
    shared: Arc<Shared>,
}

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        match event {
            // Answers to queries (cursor position, device attributes, ...). They must
            // reach the PTY: ConPTY stalls the shell at startup until `ESC[6n` is answered.
            Event::PtyWrite(s) => lock(&self.shared.replies).push(Reply::Bytes(s.into_bytes())),
            Event::ColorRequest(index, format) => {
                lock(&self.shared.replies).push(Reply::Color(index, format));
            }
            Event::TextAreaSizeRequest(format) => {
                lock(&self.shared.replies).push(Reply::TextAreaSize(format));
            }
            Event::Title(t) => self.shared.set_title(Some(t)),
            Event::ResetTitle => self.shared.set_title(None),
            Event::Bell => self.shared.push_event(TermEvent::Bell),
            // Only reaches us if allowed by the config (Osc52::OnlyCopy).
            Event::ClipboardStore(_, text) => {
                self.shared.push_event(TermEvent::ClipboardStore(text));
            }
            // Clipboard reads are disabled; the rest is irrelevant without
            // alacritty's own event loop and window.
            _ => {}
        }
    }
}

type Emulator = Term<Listener>;

/// Answers all pending queries in order (called with the terminal locked).
fn flush_replies(term: &Emulator, shared: &Shared, to_pty: &Sender<Vec<u8>>) {
    let replies = std::mem::take(&mut *lock(&shared.replies));
    if replies.is_empty() {
        return;
    }
    let palette = *lock(&shared.palette);
    let (cw, ch) = *lock(&shared.cell_px);
    let mut out = Vec::new();
    for reply in replies {
        match reply {
            Reply::Bytes(b) => out.extend_from_slice(&b),
            Reply::Color(index, format) => {
                let rgb = palette.resolve_index(index, term.colors());
                out.extend_from_slice(format(rgb.into()).as_bytes());
            }
            Reply::TextAreaSize(format) => {
                let num_lines = u16::try_from(term.screen_lines())
                    .unwrap_or(u16::MAX)
                    .max(1);
                let num_cols = u16::try_from(term.columns()).unwrap_or(u16::MAX).max(1);
                // The formatter multiplies in u16; keep the products in range.
                let size = WindowSize {
                    num_lines,
                    num_cols,
                    cell_width: cw.min(u16::MAX / num_cols),
                    cell_height: ch.min(u16::MAX / num_lines),
                };
                out.extend_from_slice(format(size).as_bytes());
            }
        }
    }
    // Fails only when the session is gone; nothing to answer then.
    let _ = to_pty.send(out);
}

/// Parser state that lives as long as one session's output stream.
#[derive(Default)]
struct OutputParser {
    vt: Processor<StdSyncHandler>,
    osc7: Osc7Scanner,
    osc133: Osc133Scanner,
}

impl OutputParser {
    /// Feeds program output into the emulator. Returns the last directory announced via
    /// OSC 7 and the OSC 133 marks in `bytes`.
    fn advance(&mut self, term: &mut Emulator, bytes: &[u8]) -> (Option<String>, Vec<PromptMark>) {
        let cwd = self.osc7.scan(bytes);
        let marks = self.osc133.scan(bytes);
        self.vt.advance(term, bytes);
        (cwd, marks)
    }

    /// Like [`Self::advance`] for old output played again: nobody waits for answers to the queries in it, they
    /// are dropped.
    fn advance_replayed(
        &mut self,
        term: &mut Emulator,
        bytes: &[u8],
        shared: &Shared,
    ) -> (Option<String>, Vec<PromptMark>) {
        let r = self.advance(term, bytes);
        // An open synchronized update holds bytes back: queries among them must not come out later as live ones.
        self.vt.stop_sync(term);
        lock(&shared.replies).clear();
        r
    }
}

/// Handles to the threads of one running program.
struct Session {
    backend: Option<Arc<dyn Backend>>,
    to_pty: Sender<Vec<u8>>,
}

impl Session {
    /// A session without a program (start failed); input goes nowhere.
    fn dead() -> Self {
        let (to_pty, _) = mpsc::channel();
        Self {
            backend: None,
            to_pty,
        }
    }

    fn kill(&self) {
        if let Some(backend) = &self.backend {
            // Ends the program; the reader then sees EOF and all threads finish.
            backend.kill();
        }
    }
}

/// One terminal session: a program in a pseudo-terminal, its emulator state
/// and worker threads.
///
/// Methods that only read state or send input take `&self`; changing size,
/// options or restarting takes `&mut self`. Dropping the terminal ends the
/// program.
pub struct Terminal {
    term: Arc<FairMutex<Emulator>>,
    shared: Arc<Shared>,
    session: Session,
    starter: Box<dyn Starter>,
    /// [`Backend::redraws_with_absolute_positions`] of the last started session (kept while
    /// no session runs, e.g. after a failed restart).
    absolute_redraw: bool,
    size: TermSize,
    options: TermOptions,
    waker: Waker,
    mouse: Mutex<MouseState>,
}

#[derive(Debug, Default)]
struct MouseState {
    /// Button held since a reported press.
    pressed: Option<MouseButton>,
    /// Cell of the last report (motion is only reported on cell changes).
    last: Option<CellPos>,
}

impl Terminal {
    /// Starts `command` in a new pseudo-terminal of `size`.
    ///
    /// `waker` is called from worker threads after new output was processed
    /// (once per batch) and after new events; it should only schedule a
    /// redraw.
    pub fn spawn(
        command: CommandSpec,
        size: TermSize,
        options: TermOptions,
        waker: Waker,
    ) -> Result<Self, TermError> {
        Self::spawn_with_history(command, size, options, waker, &History::default())
    }

    /// Like [`Terminal::spawn`], but first writes `history` (e.g. the text of a previous run)
    /// into the terminal, followed by its separator line. The program's output starts on a fresh
    /// screen below: the history is in the scrollback, so the pseudo-terminal (which knows
    /// nothing about it) can never draw over it. Nothing of it is sent to the program.
    pub fn spawn_with_history(
        command: CommandSpec,
        size: TermSize,
        options: TermOptions,
        waker: Waker,
        history: &History,
    ) -> Result<Self, TermError> {
        Self::with_backend(PtyStarter::new(command), size, options, waker, history)
    }

    /// Starts a session of any data source: `starter` starts the first [`Backend`] now (and a
    /// new one on [`Terminal::restart`]). `history` as in [`Terminal::spawn_with_history`]
    /// (`&History::default()` for none). Fails if the first start fails.
    pub fn with_backend(
        starter: impl Starter + 'static,
        size: TermSize,
        options: TermOptions,
        waker: Waker,
        history: &History,
    ) -> Result<Self, TermError> {
        let size = size.clamped();
        let mut starter: Box<dyn Starter> = Box::new(starter);
        let backend = starter.start(size)?;
        let mut terminal = Self::new_detached(starter, size, options, waker);
        terminal.absolute_redraw = backend.redraws_with_absolute_positions();
        terminal.write_history(history);
        terminal.session = start_session(
            backend,
            &terminal.term,
            &terminal.shared,
            &terminal.waker,
            0,
        )?;
        Ok(terminal)
    }

    /// Emulator and shared state without a running program.
    fn new_detached(
        starter: Box<dyn Starter>,
        size: TermSize,
        options: TermOptions,
        waker: Waker,
    ) -> Self {
        let shared = Arc::new(Shared::default());
        *lock(&shared.palette) = options.palette;
        *lock(&shared.cell_px) = (size.cell_width, size.cell_height);
        let listener = Listener {
            shared: Arc::clone(&shared),
        };
        let term = Term::new(options.config(), &size.grid(), listener);
        Self {
            term: Arc::new(FairMutex::new(term)),
            shared,
            session: Session::dead(),
            starter,
            absolute_redraw: false,
            size,
            options,
            waker,
            mouse: Mutex::new(MouseState::default()),
        }
    }

    /// Writes restored text into the emulator (before the program starts) and scrolls it, with
    /// the separator, into the history, leaving an empty screen with the cursor at the top.
    ///
    /// Why the history goes into the scrollback instead of staying on the screen: ConPTY asks
    /// for the cursor position at start (`ESC[6n`) and then treats the rows above the cursor as
    /// its own, *empty* rows. Whenever it repaints (resize, `cls`, console API programs) it
    /// would blank whatever it does not know about (seen with `cls` in cmd: half of the old
    /// lines stayed, the prompt landed between them). Rows in the scrollback are out of its
    /// reach, and the program starts on an empty screen exactly as ConPTY assumes.
    fn write_history(&self, history: &History) {
        let bytes = history_bytes(history);
        if bytes.is_empty() {
            return;
        }
        let mut t = self.term.lock();
        let mut p: Processor<StdSyncHandler> = Processor::new();
        p.advance(&mut *t, &bytes);
        screen_to_history(&mut t, &self.shared);
        drop(t);
        self.shared.version.fetch_add(1, Ordering::AcqRel);
    }

    /// Whether the view still shows restored history above the program's output (see
    /// [`Terminal::spawn_with_history`]); the scroll position is then not the user's, so a
    /// frontend should not show it as "scrolled back".
    pub fn history_pinned(&self) -> bool {
        self.shared.history_pinned.load(Ordering::Acquire)
    }

    /// Ends the pinned view of restored history (the user scrolls himself).
    fn unpin(&self) {
        self.shared.history_pinned.store(false, Ordering::Release);
    }

    // ----- state ---------------------------------------------------------

    /// A copy of the visible area for drawing. Holds the terminal lock only
    /// while copying.
    pub fn snapshot(&self) -> Snapshot {
        let t = self.term.lock();
        let palette = *lock(&self.shared.palette);
        let mut snap = Snapshot::take(&t, &palette);
        snap.history_pinned = self.history_pinned();
        snap
    }

    /// Events since the last call, oldest first.
    pub fn drain_events(&self) -> Vec<TermEvent> {
        lock(&self.shared.events).drain(..).collect()
    }

    /// Window title set by the application, if any.
    pub fn title(&self) -> Option<String> {
        lock(&self.shared.title).clone()
    }

    /// Last working directory announced via OSC 7.
    pub fn cwd(&self) -> Option<String> {
        lock(&self.shared.cwd).clone()
    }

    /// How the program ended (or that the connection was lost); `None` while it runs.
    pub fn exit_status(&self) -> Option<ExitStatus> {
        lock(&self.shared.exit).clone()
    }

    /// What the shell's OSC 133 prompt marks say: waiting at the prompt, a command runs, or
    /// [`PromptState::Unknown`] (no marks seen in this session, e.g. no shell integration).
    /// Output of a remote program can forge marks; use it only for advisory decisions.
    pub fn prompt_state(&self) -> PromptState {
        *lock(&self.shared.prompt)
    }

    /// Whether the program is still running (input is only sent then).
    pub fn is_running(&self) -> bool {
        lock(&self.shared.exit).is_none()
    }

    /// The local command this terminal runs (and [`Terminal::restart`] starts again); `None`
    /// for data sources that run no local command (e.g. SSH).
    pub fn command(&self) -> Option<&CommandSpec> {
        self.starter.command()
    }

    /// Whether the data source repaints with absolute positions (ConPTY), see
    /// [`Backend::redraws_with_absolute_positions`].
    pub fn redraws_with_absolute_positions(&self) -> bool {
        self.absolute_redraw
    }

    /// Current size.
    pub fn size(&self) -> TermSize {
        self.size
    }

    /// Current options.
    pub fn options(&self) -> &TermOptions {
        &self.options
    }

    /// Process id of the running program, if known (local programs only).
    pub fn process_id(&self) -> Option<u32> {
        self.session.backend.as_ref().and_then(|b| b.process_id())
    }

    // ----- input ---------------------------------------------------------

    fn mode(&self) -> TermMode {
        *self.term.lock().mode()
    }

    /// Key modes currently requested by the application.
    pub fn key_mode(&self) -> KeyMode {
        let mode = self.mode();
        KeyMode {
            app_cursor: mode.contains(TermMode::APP_CURSOR),
            app_keypad: mode.contains(TermMode::APP_KEYPAD),
        }
    }

    /// Sends a key press (see [`encode_key`]). Returns `false` if the key has
    /// no encoding of its own (send its text with [`Terminal::send_text`]) or
    /// the program has ended. Jumps to the bottom of the scrollback.
    pub fn send_key(&self, key: Key, mods: Modifiers) -> bool {
        match encode_key(key, mods, self.key_mode()) {
            Some(bytes) => self.send_input(bytes),
            None => false,
        }
    }

    /// Sends typed text; `alt` prefixes ESC (Alt+letter). Jumps to the bottom
    /// of the scrollback.
    pub fn send_text(&self, text: &str, alt: bool) {
        if !text.is_empty() {
            self.send_input(encode_text(text, alt));
        }
    }

    /// Pastes text (bracketed if the application asked for it, control
    /// characters removed; see [`encode_paste`]). Jumps to the bottom.
    pub fn paste(&self, text: &str) {
        // Nothing left after the cleaning: no empty brackets.
        if encode_paste(text, false).is_empty() {
            return;
        }
        let bracketed = self.mode().contains(TermMode::BRACKETED_PASTE);
        self.send_input(encode_paste(text, bracketed));
    }

    /// Writes bytes to the program unchanged (no scrolling, no filtering).
    pub fn write_raw(&self, bytes: &[u8]) {
        if self.is_running() && !bytes.is_empty() {
            let _ = self.session.to_pty.send(bytes.to_vec());
        }
    }

    /// Tells the application about focus changes (only if it enabled focus
    /// reporting, mode 1004).
    pub fn set_focus(&self, focused: bool) {
        if self.mode().contains(TermMode::FOCUS_IN_OUT) {
            self.write_raw(if focused { b"\x1b[I" } else { b"\x1b[O" });
        }
    }

    fn send_input(&self, bytes: Vec<u8>) -> bool {
        if !self.is_running() {
            return false;
        }
        // A pinned view of restored history already shows the cursor.
        if !self.history_pinned() {
            self.scroll_to_bottom();
        }
        self.session.to_pty.send(bytes).is_ok()
    }

    // ----- mouse ---------------------------------------------------------

    /// Whether the application wants mouse reports. If so, the frontend
    /// forwards clicks with the `mouse_*` methods (unless Shift is held, which
    /// conventionally selects text instead).
    pub fn mouse_reporting(&self) -> bool {
        self.mode().intersects(TermMode::MOUSE_MODE)
    }

    fn report_mouse(&self, mode: TermMode, action: MouseAction, pos: CellPos, mods: Modifiers) {
        let encoding = if mode.contains(TermMode::SGR_MOUSE) {
            MouseEncoding::Sgr
        } else if mode.contains(TermMode::UTF8_MOUSE) {
            MouseEncoding::Utf8
        } else {
            MouseEncoding::Default
        };
        let report = MouseReport {
            action,
            line: pos.line,
            col: pos.col,
            mods,
        };
        if let Some(bytes) = encode_mouse(report, encoding) {
            self.write_raw(&bytes);
        }
    }

    /// Reports a button press to the application. Returns `false` (and does
    /// nothing) if mouse reporting is off or the program has ended.
    pub fn mouse_press(&self, button: MouseButton, pos: CellPos, mods: Modifiers) -> bool {
        let mode = self.mode();
        if !mode.intersects(TermMode::MOUSE_MODE) || !self.is_running() {
            return false;
        }
        {
            let mut m = lock(&self.mouse);
            m.pressed = Some(button);
            m.last = Some(pos);
        }
        self.report_mouse(mode, MouseAction::Press(button), pos, mods);
        true
    }

    /// Reports a button release. Returns `false` if mouse reporting is off.
    pub fn mouse_release(&self, button: MouseButton, pos: CellPos, mods: Modifiers) -> bool {
        let mode = self.mode();
        lock(&self.mouse).pressed = None;
        if !mode.intersects(TermMode::MOUSE_MODE) || !self.is_running() {
            return false;
        }
        self.report_mouse(mode, MouseAction::Release(button), pos, mods);
        true
    }

    /// Reports pointer movement (only if the application asked for motion
    /// events: any motion in mode 1003, motion with a button held in mode
    /// 1002; only when the cell changes). Returns whether a report was sent.
    pub fn mouse_move(&self, pos: CellPos, mods: Modifiers) -> bool {
        let mode = self.mode();
        if !self.is_running() {
            return false;
        }
        let pressed = {
            let mut m = lock(&self.mouse);
            let wanted = mode.contains(TermMode::MOUSE_MOTION)
                || (mode.contains(TermMode::MOUSE_DRAG) && m.pressed.is_some());
            if !wanted || m.last == Some(pos) {
                return false;
            }
            m.last = Some(pos);
            m.pressed
        };
        self.report_mouse(mode, MouseAction::Motion(pressed), pos, mods);
        true
    }

    /// Mouse wheel, `lines` steps (positive = up/back into history):
    /// reported to the application if it uses the mouse, sent as arrow keys
    /// in full-screen applications (alternate screen) otherwise, or scrolls
    /// the scrollback.
    pub fn scroll_wheel(&self, lines: i32, pos: CellPos, mods: Modifiers) {
        if lines == 0 {
            return;
        }
        let mode = self.mode();
        let steps = lines.unsigned_abs() as usize;
        if mode.intersects(TermMode::MOUSE_MODE) && self.is_running() {
            let action = if lines > 0 {
                MouseAction::WheelUp
            } else {
                MouseAction::WheelDown
            };
            for _ in 0..steps {
                self.report_mouse(mode, action, pos, mods);
            }
        } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
            let key: &[u8] = match (lines > 0, mode.contains(TermMode::APP_CURSOR)) {
                (true, false) => b"\x1b[A",
                (true, true) => b"\x1bOA",
                (false, false) => b"\x1b[B",
                (false, true) => b"\x1bOB",
            };
            self.write_raw(&key.repeat(steps));
        } else {
            self.scroll_lines(lines);
        }
    }

    // ----- selection -----------------------------------------------------

    fn grid_point(term: &Emulator, pos: CellPos) -> Point {
        let line = pos.line.min(term.screen_lines().saturating_sub(1));
        let col = pos.col.min(term.columns().saturating_sub(1));
        viewport_to_point(term.grid().display_offset(), Point::new(line, Column(col)))
    }

    /// Starts a new selection at a visible cell. Word and line selections
    /// expand to word/line boundaries immediately.
    pub fn start_selection(&self, pos: CellPos, side: Side, kind: SelectionKind) {
        let ty = match kind {
            SelectionKind::Simple => SelectionType::Simple,
            SelectionKind::Word => SelectionType::Semantic,
            SelectionKind::Line => SelectionType::Lines,
            SelectionKind::Block => SelectionType::Block,
        };
        let mut t = self.term.lock();
        let point = Self::grid_point(&t, pos);
        t.selection = Some(Selection::new(ty, point, side.into()));
    }

    /// Moves the end of the current selection (while dragging).
    pub fn update_selection(&self, pos: CellPos, side: Side) {
        let mut t = self.term.lock();
        let point = Self::grid_point(&t, pos);
        if let Some(sel) = t.selection.as_mut() {
            sel.update(point, side.into());
        }
    }

    /// Removes the selection.
    pub fn clear_selection(&self) {
        self.term.lock().selection = None;
    }

    /// The selected text (lines joined with `\n`, wrapped lines joined
    /// without), or `None` if nothing is selected.
    pub fn selected_text(&self) -> Option<String> {
        self.term
            .lock()
            .selection_to_string()
            .filter(|s| !s.is_empty())
    }

    // ----- search --------------------------------------------------------

    /// Finds all matches of `query` in the scrollback and on the screen (at most
    /// `max_matches`, top to bottom). Holds the terminal lock while searching.
    pub fn search(
        &self,
        query: &SearchQuery,
        max_matches: usize,
    ) -> Result<SearchResult, search::SearchError> {
        search::find_all(&self.term.lock(), query, max_matches)
    }

    /// Scrolls the view so that the first line of `m` is visible (no scrolling if it is).
    pub fn scroll_to_match(&self, m: &SearchMatch) {
        let mut t = self.term.lock();
        let view = Viewport::of(&t);
        let target = view.offset_showing(m.start.line);
        let delta = i64::try_from(target).unwrap_or(i64::MAX)
            - i64::try_from(view.display_offset).unwrap_or(i64::MAX);
        if delta != 0 {
            self.unpin();
            let delta = i32::try_from(delta).unwrap_or(if delta > 0 { i32::MAX } else { i32::MIN });
            t.scroll_display(Scroll::Delta(delta));
        }
    }

    /// Scroll position and size of the visible area (cheap, no snapshot).
    pub fn viewport(&self) -> Viewport {
        Viewport::of(&self.term.lock())
    }

    /// A number that changes whenever the content may have changed (new output, resize,
    /// clear, restart). Lets the frontend redo work like a search only when needed.
    pub fn content_version(&self) -> u64 {
        self.shared.version.load(Ordering::Acquire)
    }

    // ----- scrollback ----------------------------------------------------

    /// Scrolls the view by `n` lines (positive = up into the history).
    pub fn scroll_lines(&self, n: i32) {
        if n != 0 {
            self.unpin();
            self.term.lock().scroll_display(Scroll::Delta(n));
        }
    }

    /// Scrolls the view by `n` pages (positive = up).
    pub fn scroll_pages(&self, n: i32) {
        let mut t = self.term.lock();
        let page = i32::try_from(t.screen_lines()).unwrap_or(i32::MAX);
        if n != 0 {
            self.unpin();
            t.scroll_display(Scroll::Delta(n.saturating_mul(page)));
        }
    }

    /// Scrolls to the oldest line of the history.
    pub fn scroll_to_top(&self) {
        self.unpin();
        self.term.lock().scroll_display(Scroll::Top);
    }

    /// Scrolls back to the live screen.
    pub fn scroll_to_bottom(&self) {
        self.unpin();
        let mut t = self.term.lock();
        if t.grid().display_offset() != 0 {
            t.scroll_display(Scroll::Bottom);
        }
    }

    /// Plain text of the history and screen for saving: at most the
    /// last `max_lines` lines, wrapped lines joined, trailing blanks and empty
    /// trailing lines removed. On the alternate screen this is the
    /// full-screen application's content.
    pub fn export_text(&self, max_lines: usize) -> String {
        if max_lines == 0 {
            return String::new();
        }
        let t = self.term.lock();
        let start = Point::new(t.grid().topmost_line(), Column(0));
        let end = Point::new(t.grid().bottommost_line(), t.grid().last_column());
        let all = t.bounds_to_string(start, end);
        drop(t);
        let mut lines: Vec<&str> = all.lines().map(str::trim_end).collect();
        while lines.last().is_some_and(|l| l.is_empty()) {
            lines.pop();
        }
        let skip = lines.len().saturating_sub(max_lines);
        lines[skip..].join("\n")
    }

    /// What the screen shows where input goes: whether the alternate screen is active
    /// and the text of the cursor's line left of the cursor, spaces included. Lets the app
    /// guess whether a shell waits at its prompt without any help from the shell.
    pub fn input_line(&self) -> InputLine {
        use alacritty_terminal::term::cell::Flags;
        let t = self.term.lock();
        let alt_screen = t.mode().contains(TermMode::ALT_SCREEN);
        let point = t.grid().cursor.point;
        let row = &t.grid()[point.line];
        let end = point.column.0.min(t.columns());
        let mut before_cursor = String::new();
        for c in 0..end {
            let cell = &row[Column(c)];
            if cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                continue;
            }
            before_cursor.push(cell.c);
        }
        InputLine {
            alt_screen,
            before_cursor,
        }
    }

    // ----- size, options, lifecycle --------------------------------------

    /// Changes the size of terminal and pseudo-terminal. Only a change of the
    /// cell count resizes; the pixel size is just remembered. (Throttling
    /// while the user drags is up to the caller.)
    pub fn resize(&mut self, size: TermSize) {
        let size = size.clamped();
        *lock(&self.shared.cell_px) = (size.cell_width, size.cell_height);
        let cells_changed = size.rows != self.size.rows || size.cols != self.size.cols;
        self.size = size;
        if !cells_changed {
            return;
        }
        {
            let mut t = self.term.lock();
            // A data source that repaints with absolute positions (ConPTY) keeps no scrollback:
            // when it grows, it adds empty rows at the bottom and keeps the cursor where it was.
            // Lines the emulator pulled down from the scrollback (like xterm: a taller screen
            // shows more history, unwrapping on a wider screen pulls history lines in at the
            // top) would be overwritten by its repaint (seen in tests: restored text vanished
            // when a block grew). So then the screen grows at the bottom and lines that wrap
            // into or on the screen are not joined when it gets wider.
            let primary = !t.mode().contains(TermMode::ALT_SCREEN);
            let keep_history = self.absolute_redraw && primary;
            if t.screen_lines() != usize::from(size.rows) {
                // Rows first, alone: then any cursor movement is lines pulled from the
                // history, and the column change below starts from the final screen.
                // (A column change moves the cursor by reflowing wrapped lines.)
                let taller = t.screen_lines() < usize::from(size.rows);
                let before = t.grid().cursor.point.line.0;
                let cols = t.columns();
                t.resize(GridSize {
                    cols,
                    lines: usize::from(size.rows),
                });
                if keep_history && taller {
                    keep_cursor_row(&mut t, before);
                }
            }
            let narrower = t.columns() > usize::from(size.cols);
            if keep_history && t.columns() < usize::from(size.cols) {
                unwrap_screen_rows(&mut t);
            }
            let pushed = if primary && narrower {
                rows_pushed_out(&t, usize::from(size.cols))
            } else {
                0
            };
            t.resize(size.grid());
            // Narrower: lines that now wrap take empty rows below the cursor instead of pushing
            // the top of the screen into the history (for every data source: on SSH a
            // long line at the top showed only its end with the screen half empty).
            if primary && narrower {
                keep_top_rows(&mut t, pushed);
            }
            pin_view(&mut t, &self.shared);
        }
        self.shared.version.fetch_add(1, Ordering::AcqRel);
        if let Some(backend) = &self.session.backend {
            // Fails after the program ended; nothing to do then.
            let _ = backend.resize(size);
        }
    }

    /// Applies new options (colour scheme, scrollback size, OSC 52, default
    /// cursor style).
    pub fn set_options(&mut self, options: TermOptions) {
        *lock(&self.shared.palette) = options.palette;
        if options.emulator_differs(&self.options) {
            self.term.lock().set_options(options.config());
        }
        self.options = options;
    }

    /// Ends the running program without starting another (the block shows the usual end notice;
    /// [`Terminal::restart`] starts it again). No effect if nothing runs.
    pub fn end(&self) {
        self.session.kill();
    }

    /// Starts the data source again in this terminal (local: the same command, SSH: a new
    /// channel; see [`Starter`]). A program that is still running is ended first (without exit
    /// notice). For ConPTY ([`Backend::redraws_with_absolute_positions`]) the old content,
    /// including the exit notice, moves into the history and the new program starts on an
    /// empty screen, like after [`Terminal::spawn_with_history`] (the view is pinned so the old
    /// content shows right above the new output); otherwise the new output continues below
    /// the old content. If the start fails, nothing changes.
    pub fn restart(&mut self) -> Result<(), TermError> {
        let backend = self.starter.start(self.size)?;
        let absolute = backend.redraws_with_absolute_positions();
        let generation = {
            let mut t = self.term.lock();
            // From here on, threads of the old session no longer touch the terminal.
            let g = self.shared.generation.fetch_add(1, Ordering::AcqRel) + 1;
            lock(&self.shared.replies).clear();
            *lock(&self.shared.exit) = None;
            *lock(&self.shared.prompt) = PromptState::Unknown;
            // Before the new reader starts: ConPTY asks for the cursor position at start and
            // must find it at the top left of an empty screen.
            clear_for_restart(&mut t, &self.shared, absolute);
            g
        };
        self.absolute_redraw = absolute;
        self.shared.version.fetch_add(1, Ordering::AcqRel);
        self.session.kill();
        *lock(&self.mouse) = MouseState::default();
        match start_session(backend, &self.term, &self.shared, &self.waker, generation) {
            Ok(session) => {
                self.session = session;
                Ok(())
            }
            Err(e) => {
                self.session = Session::dead();
                *lock(&self.shared.exit) = Some(ExitStatus::default());
                Err(e)
            }
        }
    }

    /// Clears the terminal display: the scrollback is dropped and the lines
    /// above the cursor line (usually the prompt) are erased. The cursor and
    /// the lines from the cursor down stay where they are: moving them would
    /// put the display out of step with programs that position the cursor
    /// absolutely (ConPTY and PSReadLine do), so the next output would land
    /// in the wrong place. On the alternate screen (full-screen applications)
    /// only the scrollback is dropped. Nothing is sent to the program.
    pub fn clear(&self) {
        self.unpin();
        let mut t = self.term.lock();
        let mut p: Processor<StdSyncHandler> = Processor::new();
        let line = t.grid().cursor.point.line.0;
        if !t.mode().contains(TermMode::ALT_SCREEN) && line > 0 {
            // Save cursor, erase from the top to the end of the line above, restore.
            let seq = format!("7[{line};1H[1J[2K8");
            p.advance(&mut *t, seq.as_bytes());
        }
        p.advance(&mut *t, b"[3J");
        t.scroll_display(Scroll::Bottom);
        drop(t);
        self.shared.content_changed(&self.waker);
    }

    /// Writes a notice (e.g. an error message) into the terminal display, in
    /// red on its own line. Nothing is sent to the program.
    pub fn show_message(&self, text: &str) {
        let mut t = self.term.lock();
        let mut p: Processor<StdSyncHandler> = Processor::new();
        let nl = if t.grid().cursor.point.column.0 != 0 {
            "\r\n"
        } else {
            ""
        };
        p.advance(&mut *t, format!("{nl}\x1b[31m{text}\x1b[0m\r\n").as_bytes());
        drop(t);
        self.shared.content_changed(&self.waker);
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.session.kill();
    }
}

impl From<Side> for alacritty_terminal::index::Side {
    fn from(s: Side) -> Self {
        match s {
            Side::Left => alacritty_terminal::index::Side::Left,
            Side::Right => alacritty_terminal::index::Side::Right,
        }
    }
}

enum Chunk {
    Data(Vec<u8>),
    Eof,
}

fn start_session(
    backend: Arc<dyn Backend>,
    term: &Arc<FairMutex<Emulator>>,
    shared: &Arc<Shared>,
    waker: &Waker,
    generation: u64,
) -> Result<Session, TermError> {
    let mut reader = match backend.take_reader() {
        Ok(r) => r,
        Err(e) => {
            // Nobody would ever read this session's output.
            backend.kill();
            return Err(e);
        }
    };
    let (to_pty, from_ui) = mpsc::channel::<Vec<u8>>();
    let (chunk_tx, chunk_rx) = mpsc::sync_channel::<Chunk>(READ_QUEUE);

    std::thread::Builder::new()
        .name("tangram-term-reader".into())
        .spawn(move || read_loop(&mut *reader, chunk_tx))
        .map_err(TermError::Thread)?;

    let writer = Arc::clone(&backend);
    std::thread::Builder::new()
        .name("tangram-term-writer".into())
        .spawn(move || {
            while let Ok(bytes) = from_ui.recv() {
                if writer.write(&bytes).is_err() {
                    break;
                }
            }
        })
        .map_err(TermError::Thread)?;

    let ctx = ParserCtx {
        replay: backend.replay(),
        backend: Arc::clone(&backend),
        term: Arc::clone(term),
        shared: Arc::clone(shared),
        waker: Arc::clone(waker),
        to_pty: to_pty.clone(),
        generation,
    };
    std::thread::Builder::new()
        .name("tangram-term-parser".into())
        .spawn(move || ctx.run(chunk_rx))
        .map_err(TermError::Thread)?;

    Ok(Session {
        backend: Some(backend),
        to_pty,
    })
}

fn read_loop(reader: &mut dyn std::io::Read, tx: SyncSender<Chunk>) {
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        match reader.read(&mut buf) {
            Ok(0) | Err(_) => {
                let _ = tx.send(Chunk::Eof);
                return;
            }
            Ok(n) => {
                if tx.send(Chunk::Data(buf[..n].to_vec())).is_err() {
                    return;
                }
            }
        }
    }
}

struct ParserCtx {
    backend: Arc<dyn Backend>,
    /// Which output is a replay ([`Backend::replay`]).
    replay: Option<Arc<Replay>>,
    term: Arc<FairMutex<Emulator>>,
    shared: Arc<Shared>,
    waker: Waker,
    to_pty: Sender<Vec<u8>>,
    generation: u64,
}

impl ParserCtx {
    fn current(&self) -> bool {
        self.shared.generation.load(Ordering::Acquire) == self.generation
    }

    fn run(self, rx: Receiver<Chunk>) {
        let mut parser = OutputParser::default();
        loop {
            // Wait for output; while a synchronized update (DEC 2026) is open, only
            // until its deadline, then flush it.
            let first = match parser.vt.sync_timeout().sync_timeout() {
                Some(deadline) => {
                    let left = deadline.saturating_duration_since(Instant::now());
                    match rx.recv_timeout(left) {
                        Ok(c) => c,
                        Err(RecvTimeoutError::Timeout) => {
                            let mut t = self.term.lock();
                            if !self.current() {
                                return;
                            }
                            parser.vt.stop_sync(&mut *t);
                            flush_replies(&t, &self.shared, &self.to_pty);
                            pin_view(&mut t, &self.shared);
                            drop(t);
                            self.shared.content_changed(&self.waker);
                            continue;
                        }
                        Err(RecvTimeoutError::Disconnected) => Chunk::Eof,
                    }
                }
                None => rx.recv().unwrap_or(Chunk::Eof),
            };

            let mut eof = false;
            let mut cwd = None;
            let mut marks: Vec<PromptMark> = Vec::new();
            {
                let mut t = self.term.lock();
                if !self.current() {
                    return;
                }
                let mut pending = Some(first);
                let mut parsed = 0usize;
                while let Some(chunk) = pending.take() {
                    match chunk {
                        Chunk::Data(bytes) => {
                            for (piece, replayed) in split_replay(self.replay.as_deref(), &bytes) {
                                let (dir, found) = if replayed {
                                    // Answers to what came before the replay are still wanted.
                                    flush_replies(&t, &self.shared, &self.to_pty);
                                    parser.advance_replayed(&mut t, piece, &self.shared)
                                } else {
                                    parser.advance(&mut t, piece)
                                };
                                if dir.is_some() {
                                    cwd = dir;
                                }
                                marks.extend(found);
                            }
                            parsed += bytes.len();
                        }
                        Chunk::Eof => {
                            eof = true;
                            break;
                        }
                    }
                    if parsed < MAX_BATCH {
                        pending = rx.try_recv().ok();
                    }
                }
                flush_replies(&t, &self.shared, &self.to_pty);
                pin_view(&mut t, &self.shared);
            }
            if let Some(dir) = cwd {
                self.shared.set_cwd(dir);
            }
            self.shared.apply_marks(&marks);
            self.shared.content_changed(&self.waker);

            if eof {
                self.finish(&mut parser);
                return;
            }
        }
    }

    /// Output ended: wait for the exit code, show the notice, report `Exited` (or
    /// `Disconnected`).
    fn finish(&self, parser: &mut OutputParser) {
        let status = self.backend.wait_end(EXIT_WAIT).unwrap_or_default();
        let mut t = self.term.lock();
        if !self.current() {
            return;
        }
        parser.vt.stop_sync(&mut *t);
        parser.vt.advance(&mut *t, RESET_MODES);
        let nl = if t.grid().cursor.point.column.0 != 0 {
            "\r\n"
        } else {
            ""
        };
        let msg = format!("{nl}{}\r\n", status.notice());
        parser.vt.advance(&mut *t, msg.as_bytes());
        pin_view(&mut t, &self.shared);
        // Nobody is left to answer.
        lock(&self.shared.replies).clear();
        self.shared.push_event(status.event());
        *lock(&self.shared.exit) = Some(status);
        drop(t);
        self.shared.content_changed(&self.waker);
    }
}

/// The line shown when the program has ended.
fn exit_notice(code: Option<i32>) -> String {
    match code {
        // Windows NTSTATUS codes (e.g. 0xC000013A for Ctrl+C) read better in hex.
        Some(c) if c < 0 => t::term_exit::code_hex(format!("{:08X}", c as u32)).resolve(),
        Some(c) => t::term_exit::code(c).resolve(),
        None => t::term_exit::ended().resolve(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::KeypadKey;
    use crate::snapshot::CellAttrs;
    use tangram_i18n::{Lang, with_language};

    /// A terminal without a program (data source repainting with absolute positions, like
    /// ConPTY); returns what it would send to the PTY.
    fn detached(rows: u16, cols: u16) -> (Terminal, Receiver<Vec<u8>>) {
        detached_with(rows, cols, true)
    }

    /// Like [`detached`], with [`Backend::redraws_with_absolute_positions`] = `absolute`.
    fn detached_with(rows: u16, cols: u16, absolute: bool) -> (Terminal, Receiver<Vec<u8>>) {
        let waker: Waker = Arc::new(|| {});
        let mut t = Terminal::new_detached(
            Box::new(PtyStarter::new(CommandSpec::new("none"))),
            TermSize::new(rows, cols),
            TermOptions::default(),
            waker,
        );
        t.absolute_redraw = absolute;
        let (tx, rx) = mpsc::channel();
        t.session = Session {
            backend: None,
            to_pty: tx,
        };
        (t, rx)
    }

    /// Feeds program output like the parser thread does.
    fn feed(t: &Terminal, parser: &mut OutputParser, bytes: &[u8]) {
        let mut term = t.term.lock();
        let (cwd, marks) = parser.advance(&mut term, bytes);
        flush_replies(&term, &t.shared, &t.session.to_pty);
        pin_view(&mut term, &t.shared);
        drop(term);
        if let Some(d) = cwd {
            t.shared.set_cwd(d);
        }
        t.shared.apply_marks(&marks);
    }

    fn sent(rx: &Receiver<Vec<u8>>) -> Vec<u8> {
        rx.try_iter().flatten().collect()
    }

    #[test]
    fn answers_cursor_position_and_device_attributes_in_order() {
        let (t, rx) = detached(10, 20);
        let mut p = OutputParser::default();
        feed(&t, &mut p, b"ab\x1b[6n\x1b]11;?\x07\x1b[c");
        let out = String::from_utf8(sent(&rx)).unwrap();
        // Cursor at line 1, column 3; then background colour, then DA.
        assert!(out.starts_with("\x1b[1;3R"), "{out:?}");
        let bg = out.find("\x1b]11;rgb:0c0c/0c0c/0c0c").unwrap();
        let da = out.find("\x1b[?6c").unwrap();
        assert!(bg < da, "{out:?}");
    }

    #[test]
    fn replayed_queries_get_no_answer_even_when_a_sync_update_holds_them_back() {
        let (t, rx) = detached(5, 20);
        let mut p = OutputParser::default();
        let replay = |p: &mut OutputParser, bytes: &[u8]| {
            p.advance_replayed(&mut t.term.lock(), bytes, &t.shared);
        };
        replay(&mut p, b"old\x1b[6n\x1b[c\x1b]11;?\x07\x1b[14t");
        // The replay ends inside a synchronized update; its end arrives live.
        replay(&mut p, b"\x1b[?2026hheld\x1b[6n");
        feed(&t, &mut p, b"\x1b[?2026l");
        assert_eq!(sent(&rx), b"");
        assert_eq!(t.export_text(5), "oldheld");
        // Live again.
        feed(&t, &mut p, b"\x1b[6n");
        assert_eq!(sent(&rx), b"\x1b[1;8R");
    }

    #[test]
    fn colour_query_sees_app_override_and_palette_change() {
        let (mut t, rx) = detached(5, 20);
        let mut p = OutputParser::default();
        feed(&t, &mut p, b"\x1b]4;1;rgb:12/34/56\x07\x1b]4;1;?\x07");
        let out = String::from_utf8(sent(&rx)).unwrap();
        assert!(out.contains("rgb:1212/3434/5656"), "{out:?}");
        let mut o = TermOptions::default();
        o.palette.foreground = crate::Rgb::new(1, 2, 3);
        t.set_options(o);
        feed(&t, &mut p, b"\x1b]10;?\x07");
        let out = String::from_utf8(sent(&rx)).unwrap();
        assert!(out.contains("rgb:0101/0202/0303"), "{out:?}");
        assert_eq!(t.snapshot().foreground, crate::Rgb::new(1, 2, 3));
    }

    #[test]
    fn text_area_size_query() {
        let (mut t, rx) = detached(5, 20);
        t.resize(TermSize {
            rows: 5,
            cols: 20,
            cell_width: 8,
            cell_height: 16,
        });
        let mut p = OutputParser::default();
        feed(&t, &mut p, b"\x1b[14t");
        let out = String::from_utf8(sent(&rx)).unwrap();
        assert_eq!(out, "\x1b[4;80;160t");
    }

    #[test]
    fn prompt_marks_set_the_prompt_state_and_nothing_else() {
        let (t, _rx) = detached(5, 40);
        let mut p = OutputParser::default();
        assert_eq!(t.prompt_state(), PromptState::Unknown);
        feed(&t, &mut p, b"hello\r\n");
        assert_eq!(t.prompt_state(), PromptState::Unknown);
        feed(
            &t,
            &mut p,
            b"\x1b]133;D;0\x07\x1b]133;A\x07PS> \x1b]133;B\x07",
        );
        // Prompt marks without a `C` yet claim nothing.
        assert_eq!(t.prompt_state(), PromptState::Unknown);
        // A sequence split across chunks counts.
        feed(&t, &mut p, b"ls\r\n\x1b]133;");
        assert_eq!(t.prompt_state(), PromptState::Unknown);
        feed(&t, &mut p, b"C\x07out");
        assert_eq!(t.prompt_state(), PromptState::Running);
        // Broken and unknown marks change nothing.
        feed(&t, &mut p, b"\x1b]133;X\x07\x1b]133;\x07\x1b]133;A");
        assert_eq!(t.prompt_state(), PromptState::Running);
        feed(&t, &mut p, b"\x07\x1b]133;C\x07\x1b]133;D;1\x07");
        assert_eq!(t.prompt_state(), PromptState::Idle);
        // The marks are invisible and trigger no events.
        let text = t.input_line().before_cursor;
        assert!(!text.contains("133"), "{text:?}");
        assert!(t.drain_events().is_empty());
    }

    #[test]
    fn title_bell_cwd_and_clipboard_events() {
        let (t, _rx) = detached(5, 20);
        let mut p = OutputParser::default();
        feed(
            &t,
            &mut p,
            b"\x1b]0;hello\x07\x07\x1b]7;file://pc/C:/Users/x\x1b\\\x1b]52;c;aGk=\x07",
        );
        assert_eq!(
            t.drain_events(),
            vec![
                TermEvent::Title("hello".into()),
                TermEvent::Bell,
                TermEvent::Cwd("C:\\Users\\x".into()),
            ]
        );
        assert_eq!(t.title().as_deref(), Some("hello"));
        assert_eq!(t.cwd().as_deref(), Some("C:\\Users\\x"));
        // Same title / same directory again: no new events.
        feed(
            &t,
            &mut p,
            b"\x1b]2;hello\x07\x1b]7;file://pc/C:/Users/x\x07",
        );
        assert!(t.drain_events().is_empty());
        // Title reset.
        feed(&t, &mut p, b"\x1b]2;\x07");
        assert_eq!(t.drain_events(), vec![TermEvent::Title(String::new())]);
    }

    #[test]
    fn input_line_is_the_text_left_of_the_cursor() {
        let (t, _rx) = detached(5, 20);
        let mut p = OutputParser::default();
        feed(&t, &mut p, b"out\r\nuser@host:~$ ");
        let l = t.input_line();
        assert_eq!(l.before_cursor, "user@host:~$ ");
        assert!(!l.alt_screen);
        feed(&t, &mut p, b"ls\x1b[2D");
        assert_eq!(t.input_line().before_cursor, "user@host:~$ ");
        feed(&t, &mut p, b"\x1b[?1049h");
        let l = t.input_line();
        assert!(l.alt_screen);
        assert_eq!(l.before_cursor.trim(), "", "the alternate screen is empty");
    }

    #[test]
    fn osc52_only_when_allowed() {
        let (mut t, rx) = detached(5, 20);
        t.set_options(TermOptions {
            allow_osc52_write: true,
            ..TermOptions::default()
        });
        let mut p = OutputParser::default();
        // Store is reported; load is never answered.
        feed(&t, &mut p, b"\x1b]52;c;aGk=\x07\x1b]52;c;?\x07");
        assert_eq!(
            t.drain_events(),
            vec![TermEvent::ClipboardStore("hi".into())]
        );
        assert!(sent(&rx).is_empty());
    }

    #[test]
    fn keys_text_paste_and_modes() {
        let (t, rx) = detached(5, 20);
        let mut p = OutputParser::default();
        assert!(t.send_key(Key::Up, Modifiers::NONE));
        assert!(!t.send_key(Key::Char('a'), Modifiers::NONE));
        t.send_text("ä", true);
        t.paste("a\nb");
        assert_eq!(
            sent(&rx),
            "\x1b[A\x1bä".bytes().chain(*b"a\rb").collect::<Vec<_>>()
        );
        // Application cursor/keypad and bracketed paste.
        feed(&t, &mut p, b"\x1b[?1h\x1b=\x1b[?2004h");
        assert_eq!(
            t.key_mode(),
            KeyMode {
                app_cursor: true,
                app_keypad: true
            }
        );
        assert!(t.send_key(Key::Up, Modifiers::NONE));
        assert!(t.send_key(Key::Keypad(KeypadKey::Enter), Modifiers::NONE));
        t.paste("x");
        assert_eq!(sent(&rx), b"\x1bOA\x1bOM\x1b[200~x\x1b[201~");
        // Focus reporting only when enabled.
        t.set_focus(true);
        assert!(sent(&rx).is_empty());
        feed(&t, &mut p, b"\x1b[?1004h");
        t.set_focus(false);
        assert_eq!(sent(&rx), b"\x1b[O");
    }

    #[test]
    fn no_input_after_exit() {
        let (t, rx) = detached(5, 20);
        *lock(&t.shared.exit) = Some(ExitStatus::exited(Some(0)));
        assert!(!t.is_running());
        assert!(!t.send_key(Key::Enter, Modifiers::NONE));
        t.send_text("x", false);
        t.write_raw(b"y");
        assert!(sent(&rx).is_empty());
    }

    fn fill_lines(t: &Terminal, p: &mut OutputParser, n: usize) {
        let mut s = String::new();
        for i in 0..n {
            s.push_str(&format!("line{i}\r\n"));
        }
        feed(t, p, s.as_bytes());
    }

    #[test]
    fn scrollback_and_input_jumps_to_bottom() {
        let (t, _rx) = detached(5, 20);
        let mut p = OutputParser::default();
        fill_lines(&t, &mut p, 30);
        let s = t.snapshot();
        assert_eq!(s.history_size, 26);
        t.scroll_lines(3);
        assert_eq!(t.snapshot().display_offset, 3);
        t.scroll_pages(1);
        assert_eq!(t.snapshot().display_offset, 8);
        t.scroll_pages(-1);
        assert_eq!(t.snapshot().display_offset, 3);
        t.scroll_to_top();
        let s = t.snapshot();
        assert_eq!(s.display_offset, 26);
        assert_eq!(s.line_text(0), "line0");
        // New output keeps the view where it is.
        feed(&t, &mut p, b"more\r\n");
        assert_eq!(t.snapshot().line_text(0), "line0");
        // Input jumps to the end.
        t.send_text("x", false);
        assert_eq!(t.snapshot().display_offset, 0);
        t.scroll_lines(2);
        t.scroll_to_bottom();
        assert_eq!(t.snapshot().display_offset, 0);
    }

    #[test]
    fn scrollback_size_can_change() {
        let (mut t, _rx) = detached(5, 20);
        let mut p = OutputParser::default();
        t.set_options(TermOptions {
            scrollback: 10,
            ..TermOptions::default()
        });
        fill_lines(&t, &mut p, 50);
        assert_eq!(t.snapshot().history_size, 10);
    }

    #[test]
    fn clear_erases_history_and_lines_above_the_cursor() {
        let (t, rx) = detached(5, 20);
        let mut p = OutputParser::default();
        fill_lines(&t, &mut p, 30);
        feed(&t, &mut p, b"PS> ab");
        assert!(t.snapshot().history_size > 0);
        t.scroll_lines(3);
        t.clear();
        let s = t.snapshot();
        assert_eq!(s.history_size, 0);
        assert_eq!(s.display_offset, 0);
        // The cursor line (the prompt) stays in place, everything above is blank.
        assert_eq!((s.cursor.line, s.cursor.col), (4, 6));
        assert_eq!(s.line_text(4), "PS> ab");
        for l in 0..4 {
            assert_eq!(s.line_text(l), "", "line {l}");
        }
        // Nothing went to the program.
        assert!(sent(&rx).is_empty());
        // On the alternate screen only the scrollback goes.
        feed(
            &t,
            &mut p,
            b"\r\nx\r\ny\r\nz\r\nw\r\nv\r\n\x1b[?1049h\x1b[Hfull",
        );
        t.clear();
        let s = t.snapshot();
        assert_eq!(s.line_text(0), "full");
        assert_eq!(s.history_size, 0);
    }

    #[test]
    fn default_cursor_style_comes_from_options() {
        let (mut t, _rx) = detached(5, 20);
        assert_eq!(t.snapshot().cursor.shape, CursorShape::Block);
        assert!(!t.snapshot().cursor.blinking);
        t.set_options(TermOptions {
            cursor_shape: CursorShape::Beam,
            cursor_blinking: true,
            ..TermOptions::default()
        });
        let s = t.snapshot();
        assert_eq!(s.cursor.shape, CursorShape::Beam);
        assert!(s.cursor.blinking);
        // The application can still choose its own shape (DECSCUSR 4 = steady underline)
        // and fall back to the default (DECSCUSR 0).
        let mut p = OutputParser::default();
        feed(&t, &mut p, b"[4 q");
        assert_eq!(t.snapshot().cursor.shape, CursorShape::Underline);
        feed(&t, &mut p, b"[0 q");
        assert_eq!(t.snapshot().cursor.shape, CursorShape::Beam);
    }

    #[test]
    fn wheel_scrolls_or_sends_arrows_or_reports() {
        let (t, rx) = detached(5, 20);
        let mut p = OutputParser::default();
        fill_lines(&t, &mut p, 30);
        t.scroll_wheel(2, CellPos::new(0, 0), Modifiers::NONE);
        assert_eq!(t.snapshot().display_offset, 2);
        t.scroll_wheel(-2, CellPos::new(0, 0), Modifiers::NONE);
        assert_eq!(t.snapshot().display_offset, 0);
        assert!(sent(&rx).is_empty());
        // Alternate screen without mouse mode: arrow keys.
        feed(&t, &mut p, b"\x1b[?1049h");
        t.scroll_wheel(2, CellPos::new(0, 0), Modifiers::NONE);
        t.scroll_wheel(-1, CellPos::new(0, 0), Modifiers::NONE);
        assert_eq!(sent(&rx), b"\x1b[A\x1b[A\x1b[B");
        // Mouse mode with SGR: wheel reports.
        feed(&t, &mut p, b"\x1b[?1000h\x1b[?1006h");
        t.scroll_wheel(1, CellPos::new(2, 4), Modifiers::NONE);
        assert_eq!(sent(&rx), b"\x1b[<64;5;3M");
    }

    #[test]
    fn mouse_modes() {
        let (t, rx) = detached(5, 20);
        let mut p = OutputParser::default();
        let none = Modifiers::NONE;
        let at = CellPos::new;
        // Off: nothing is reported.
        assert!(!t.mouse_reporting());
        assert!(!t.mouse_press(MouseButton::Left, at(0, 0), none));
        assert!(!t.mouse_move(at(1, 1), none));
        assert!(sent(&rx).is_empty());

        // 1000: clicks only, default encoding.
        feed(&t, &mut p, b"\x1b[?1000h");
        assert!(t.mouse_reporting());
        assert!(t.mouse_press(MouseButton::Left, at(0, 0), none));
        assert!(!t.mouse_move(at(0, 1), none));
        assert!(t.mouse_release(MouseButton::Left, at(0, 1), none));
        assert_eq!(sent(&rx), b"\x1b[M\x20\x21\x21\x1b[M\x23\x22\x21");

        // 1002 + SGR: motion while a button is held, once per cell.
        feed(&t, &mut p, b"\x1b[?1002h\x1b[?1006h");
        assert!(!t.mouse_move(at(1, 1), none));
        assert!(t.mouse_press(MouseButton::Right, at(1, 1), none));
        assert!(t.mouse_move(at(1, 2), none));
        assert!(!t.mouse_move(at(1, 2), none));
        assert!(t.mouse_release(MouseButton::Right, at(1, 2), none));
        assert!(!t.mouse_move(at(1, 3), none));
        assert_eq!(
            String::from_utf8(sent(&rx)).unwrap(),
            "\x1b[<2;2;2M\x1b[<34;3;2M\x1b[<2;3;2m"
        );

        // 1003: any motion.
        feed(&t, &mut p, b"\x1b[?1003h");
        assert!(t.mouse_move(at(3, 3), Modifiers::CTRL));
        assert_eq!(String::from_utf8(sent(&rx)).unwrap(), "\x1b[<51;4;4M");

        // Off again.
        feed(&t, &mut p, b"\x1b[?1003l");
        assert!(!t.mouse_reporting());
    }

    #[test]
    fn selection_simple_word_line() {
        let (t, _rx) = detached(5, 30);
        let mut p = OutputParser::default();
        feed(&t, &mut p, b"hello brave world\r\nsecond line");
        t.start_selection(CellPos::new(0, 6), Side::Left, SelectionKind::Simple);
        t.update_selection(CellPos::new(0, 10), Side::Right);
        assert_eq!(t.selected_text().as_deref(), Some("brave"));
        let s = t.snapshot();
        assert!(s.cell(0, 6).unwrap().attrs.contains(CellAttrs::SELECTED));
        assert!(!s.cell(0, 5).unwrap().attrs.contains(CellAttrs::SELECTED));

        t.start_selection(CellPos::new(0, 13), Side::Left, SelectionKind::Word);
        assert_eq!(t.selected_text().as_deref(), Some("world"));

        t.start_selection(CellPos::new(1, 2), Side::Left, SelectionKind::Line);
        assert_eq!(t.selected_text().as_deref(), Some("second line\n"));

        // Across lines; positions outside the grid are clamped.
        t.start_selection(CellPos::new(0, 12), Side::Left, SelectionKind::Simple);
        t.update_selection(CellPos::new(1, 99), Side::Right);
        assert_eq!(t.selected_text().as_deref(), Some("world\nsecond line"));

        t.clear_selection();
        assert_eq!(t.selected_text(), None);
        assert!(!t.snapshot().has_selection);
    }

    #[test]
    fn selection_in_scrolled_view() {
        let (t, _rx) = detached(3, 20);
        let mut p = OutputParser::default();
        fill_lines(&t, &mut p, 10);
        t.scroll_to_top();
        t.start_selection(CellPos::new(0, 0), Side::Left, SelectionKind::Line);
        assert_eq!(t.selected_text().as_deref(), Some("line0\n"));
    }

    #[test]
    fn export_text_limits_and_trims() {
        let (t, _rx) = detached(5, 10);
        let mut p = OutputParser::default();
        assert_eq!(t.export_text(100), "");
        fill_lines(&t, &mut p, 20);
        // Wrapped line counts as one line.
        feed(&t, &mut p, b"0123456789abcdef   \r\n");
        let all = t.export_text(1000);
        let lines: Vec<_> = all.lines().collect();
        assert_eq!(lines.len(), 21);
        assert_eq!(lines[0], "line0");
        assert_eq!(lines[20], "0123456789abcdef");
        assert_eq!(t.export_text(2), "line19\n0123456789abcdef");
        assert_eq!(t.export_text(0), "");
    }

    #[test]
    fn resize_changes_grid() {
        let (mut t, _rx) = detached(5, 10);
        t.resize(TermSize::new(8, 40));
        let s = t.snapshot();
        assert_eq!((s.lines, s.cols), (8, 40));
        // Degenerate sizes are clamped.
        t.resize(TermSize::new(0, 0));
        let s = t.snapshot();
        assert_eq!((s.lines, s.cols), (1, 2));
        assert_eq!(t.size(), TermSize::new(1, 2));
    }

    #[test]
    fn sync_update_is_applied() {
        let (t, _rx) = detached(3, 20);
        let mut p = OutputParser::default();
        feed(&t, &mut p, b"\x1b[?2026hhidden");
        // Inside a synchronized update the screen is not updated yet.
        assert_eq!(t.snapshot().line_text(0), "");
        feed(&t, &mut p, b"\x1b[?2026l");
        assert_eq!(t.snapshot().line_text(0), "hidden");
    }

    #[test]
    fn show_message_and_exit_notice() {
        let (t, _rx) = detached(5, 40);
        let mut p = OutputParser::default();
        feed(&t, &mut p, b"prompt>");
        t.show_message("Fehler");
        let s = t.snapshot();
        assert_eq!(s.line_text(0), "prompt>");
        assert_eq!(s.line_text(1), "Fehler");
        assert_eq!(s.cell(1, 0).unwrap().fg, Palette::default().ansi[1]);
        let de = |c| with_language(Lang::De, || exit_notice(c));
        assert_eq!(de(Some(0)), "[Prozess beendet, Code 0]");
        assert_eq!(de(Some(3)), "[Prozess beendet, Code 3]");
        assert_eq!(
            with_language(Lang::En, || exit_notice(Some(3))),
            "[Process ended, code 3]"
        );
        assert_eq!(
            de(Some(0xC000013Au32 as i32)),
            "[Prozess beendet, Code 0xC000013A]"
        );
        assert_eq!(de(None), "[Prozess beendet]");
    }

    #[test]
    fn history_bytes_are_plain_text_and_separator() {
        assert!(history_bytes(&History::default()).is_empty());
        let h = History::new("a\x1b[31mb\r\nc\x07\x7f\u{9b}d\n\te", "── x ──");
        let s = String::from_utf8(history_bytes(&h)).unwrap();
        // ESC, BEL, DEL and C1 are gone (the rest of a sequence stays as text), tab stays.
        assert_eq!(s, "a[31mb\r\ncd\r\n\te\r\n\x1b[0;2m── x ──\x1b[0m\r\n");
        let only_text = String::from_utf8(history_bytes(&History::new("x", ""))).unwrap();
        assert_eq!(only_text, "x\r\n");
    }

    #[test]
    fn history_goes_into_the_scrollback_above_an_empty_screen() {
        let (t, rx) = detached(5, 20);
        t.write_history(&History::new("one\ntwo", "sep"));
        // All of it is in the history; the screen is empty with the cursor at the top.
        let v = t.viewport();
        assert_eq!(v.history_size, 3);
        assert_eq!(t.export_text(100), "one\ntwo\nsep");
        // The view is pinned so that the history shows above the screen.
        let s = t.snapshot();
        assert!(s.history_pinned && t.history_pinned());
        assert_eq!(s.display_offset, 3);
        assert_eq!(s.line_text(0), "one");
        assert_eq!(s.line_text(2), "sep");
        assert_eq!((s.cursor.line, s.cursor.col), (3, 0));
        // The separator is faint, the text is not.
        assert!(!s.cell(0, 0).unwrap().attrs.contains(CellAttrs::DIM));
        assert!(s.cell(2, 0).unwrap().attrs.contains(CellAttrs::DIM));
        // Output continues on the screen, with default attributes, right below.
        let mut p = OutputParser::default();
        feed(&t, &mut p, b"PS> ");
        let s = t.snapshot();
        assert_eq!(s.line_text(3), "PS>");
        assert!(!s.cell(3, 0).unwrap().attrs.contains(CellAttrs::DIM));
        assert_eq!(t.export_text(100), "one\ntwo\nsep\nPS>");
        // Typing keeps the view (it already shows the cursor).
        t.send_text("x", false);
        assert_eq!(t.snapshot().display_offset, 3);
        assert_eq!(sent(&rx), b"x");
        // As the output grows, the history moves up, as on a normal screen.
        feed(&t, &mut p, b"x\r\nout\r\n");
        let s = t.snapshot();
        assert_eq!(s.display_offset, 2);
        assert_eq!(s.line_text(0), "two");
        assert_eq!(s.line_text(1), "sep");
        assert_eq!(s.line_text(2), "PS> x");
        assert_eq!(s.line_text(3), "out");
        assert_eq!(s.cursor.line, 4);
        // Once the output reaches the bottom, the pin ends for good.
        feed(&t, &mut p, b"a\r\nb\r\n");
        let s = t.snapshot();
        assert!(!s.history_pinned);
        assert_eq!(s.display_offset, 0);
        feed(&t, &mut p, b"\x1b[2J\x1b[H");
        assert_eq!(t.snapshot().display_offset, 0);
        assert!(!t.history_pinned());
    }

    #[test]
    fn pinned_history_ends_with_scrolling_alt_screen_or_mouse() {
        let pinned = || {
            let (t, rx) = detached(5, 20);
            t.write_history(&History::new("one\ntwo", "sep"));
            assert!(t.history_pinned());
            (t, rx)
        };
        let (t, _rx) = pinned();
        t.scroll_lines(1);
        assert!(!t.history_pinned());
        assert_eq!(t.snapshot().display_offset, 3);
        let (t, _rx) = pinned();
        t.scroll_to_bottom();
        assert!(!t.history_pinned());
        assert_eq!(t.snapshot().display_offset, 0);
        let (t, _rx) = pinned();
        feed(&t, &mut OutputParser::default(), b"\x1b[?1049h");
        assert!(!t.history_pinned());
        assert_eq!(t.snapshot().display_offset, 0);
        let (t, _rx) = pinned();
        feed(&t, &mut OutputParser::default(), b"\x1b[?1000h");
        assert!(!t.history_pinned());
        let (t, _rx) = pinned();
        t.clear();
        assert!(!t.history_pinned());
        // Something drawn below the cursor (a completion menu) stays visible.
        let (t, _rx) = pinned();
        feed(
            &t,
            &mut OutputParser::default(),
            b"> \x1b7\r\n\r\nmenu\x1b8",
        );
        let s = t.snapshot();
        assert_eq!(s.display_offset, 2);
        assert_eq!(s.line_text(4), "menu");
        assert_eq!(s.cursor.line, 2);
        // A taller screen shows more history.
        let (mut t, _rx) = pinned();
        t.resize(TermSize::new(3, 20));
        assert_eq!(t.snapshot().display_offset, 2);
        t.resize(TermSize::new(8, 20));
        let s = t.snapshot();
        assert_eq!(s.display_offset, 3);
        assert_eq!(s.line_text(0), "one");
        assert_eq!(s.cursor.line, 3);
    }

    #[test]
    fn history_longer_than_the_screen() {
        let (t, _rx) = detached(3, 20);
        let text: Vec<String> = (0..10).map(|i| format!("l{i}")).collect();
        t.write_history(&History::new(text.join("\n"), "--"));
        let s = t.snapshot();
        assert_eq!(s.history_size, 11);
        // Pinned: the last history lines above the (empty) first screen row.
        assert_eq!((s.cursor.line, s.cursor.col), (2, 0));
        assert_eq!(s.line_text(0), "l9");
        assert_eq!(s.line_text(1), "--");
        assert_eq!(s.line_text(2), "");
        assert!(t.export_text(100).ends_with("l9\n--"));
        // The answer to ConPTY's cursor query is the top left corner.
        let (t, rx) = detached(3, 20);
        t.write_history(&History::new("x", ""));
        let mut p = OutputParser::default();
        feed(&t, &mut p, b"\x1b[6n");
        assert_eq!(sent(&rx), b"\x1b[1;1R");
    }

    #[test]
    fn empty_history_changes_nothing() {
        let (t, _rx) = detached(3, 20);
        let v = t.content_version();
        t.write_history(&History::default());
        assert_eq!(t.content_version(), v);
        assert_eq!(t.snapshot().history_size, 0);
        assert!(History::default().is_empty());
        assert!(!History::new("", "sep").is_empty());
    }

    /// What [`Terminal::restart`] does to the screen before the new program starts.
    fn clear_for_restart_now(t: &Terminal) {
        clear_for_restart(&mut t.term.lock(), &t.shared, t.absolute_redraw);
    }

    #[test]
    fn restart_moves_the_screen_into_the_history() {
        let (t, rx) = detached(5, 40);
        let mut p = OutputParser::default();
        feed(&t, &mut p, b"> one\r\ntwo\r\n");
        feed(
            &t,
            &mut p,
            format!("{}\r\n", with_language(Lang::De, || exit_notice(Some(0)))).as_bytes(),
        );
        clear_for_restart_now(&t);
        // Everything, the notice included, is in the history; the screen is empty.
        let v = t.viewport();
        assert_eq!(v.history_size, 3);
        assert_eq!(t.export_text(100), "> one\ntwo\n[Prozess beendet, Code 0]");
        // Pinned: the old content shows right above the cursor at the top of the screen.
        let s = t.snapshot();
        assert!(s.history_pinned);
        assert_eq!(s.display_offset, 3);
        assert_eq!(s.line_text(2), "[Prozess beendet, Code 0]");
        assert_eq!((s.cursor.line, s.cursor.col), (3, 0));
        // The new program finds the cursor at the top left (ConPTY's start query).
        feed(&t, &mut p, b"\x1b[6n");
        assert_eq!(sent(&rx), b"\x1b[1;1R");
        // A full repaint of the new program's screen leaves the old content alone.
        feed(&t, &mut p, b"\x1b[2J\x1b[HPS> ");
        assert_eq!(
            t.export_text(100),
            "> one\ntwo\n[Prozess beendet, Code 0]\nPS>"
        );
        t.scroll_to_bottom();
        let s = t.snapshot();
        assert_eq!(s.line_text(0), "PS>");
        assert!((1..5).all(|l| s.line_text(l).is_empty()));
    }

    #[test]
    fn restart_takes_rows_drawn_below_the_cursor_and_a_full_screen() {
        // Something drawn below the cursor goes too.
        let (t, _rx) = detached(5, 20);
        let mut p = OutputParser::default();
        feed(&t, &mut p, b"top\x1b[4;1Hlow\x1b[2;3H");
        clear_for_restart_now(&t);
        assert_eq!(t.viewport().history_size, 4);
        assert_eq!(t.export_text(100), "top\n\n\nlow");
        assert_eq!(t.snapshot().cursor.line, 4);
        // A screen full to the last row (cursor at the end of it).
        let (t, _rx) = detached(3, 20);
        feed(&t, &mut p, b"a\r\nb\r\nc");
        clear_for_restart_now(&t);
        assert_eq!(t.viewport().history_size, 3);
        let s = t.snapshot();
        assert_eq!(s.display_offset, 2);
        assert_eq!(
            (s.line_text(0), s.line_text(1)),
            ("b".to_owned(), "c".to_owned())
        );
        assert_eq!((s.cursor.line, s.cursor.col), (2, 0));
    }

    #[test]
    fn restart_while_running_leaves_alt_screen_and_scroll_region() {
        let (t, rx) = detached(6, 20);
        let mut p = OutputParser::default();
        feed(&t, &mut p, b"shell\r\n");
        // A full-screen program with a scroll region and mouse reporting still runs.
        feed(
            &t,
            &mut p,
            b"\x1b[?1049h\x1b[?1000h\x1b[2;4r\x1b[?6h\x1b[Hfull",
        );
        clear_for_restart_now(&t);
        let s = t.snapshot();
        assert!(!s.alt_screen && !s.mouse_reporting);
        assert_eq!(t.export_text(100), "shell");
        assert_eq!(s.history_size, 1);
        assert_eq!((s.cursor.line, s.cursor.col), (1, 0));
        // The region is the whole screen again: output scrolls at the bottom row.
        feed(&t, &mut p, b"\x1b[6n");
        assert_eq!(sent(&rx), b"\x1b[1;1R");
        let lines: String = (0..8).map(|i| format!("n{i}\r\n")).collect();
        feed(&t, &mut p, lines.as_bytes());
        assert!(t.export_text(100).starts_with("shell\nn0\nn1\n"));
    }

    #[test]
    fn resize_with_absolute_redraw_keeps_history_out_of_the_screen() {
        resize_cases(true);
    }

    #[test]
    fn resize_like_xterm_pulls_history_into_the_screen() {
        resize_cases(false);
    }

    /// Resize behaviour for a data source that repaints with absolute positions (ConPTY) or not
    /// (xterm-like, e.g. SSH).
    fn resize_cases(absolute: bool) {
        let detached = |rows, cols| detached_with(rows, cols, absolute);
        let (mut t, _rx) = detached(5, 20);
        let mut p = OutputParser::default();
        fill_lines(&t, &mut p, 10);
        feed(&t, &mut p, b"> ");
        let before = t.snapshot();
        assert_eq!(before.cursor.line, 4);
        t.resize(TermSize::new(8, 20));
        let s = t.snapshot();
        if absolute {
            // Rows were added at the bottom; no line came back from the history.
            assert_eq!(s.cursor.line, 4);
            assert_eq!(s.history_size, before.history_size);
            assert_eq!(s.line_text(4), ">");
            assert_eq!(s.line_text(5), "");
        } else {
            assert_eq!(s.cursor.line, 7);
        }
        assert_eq!(s.cursor.col, 2);
        // Nothing got lost either way.
        assert!(t.export_text(100).starts_with("line0\nline1"));
        // Narrower: a line that now wraps takes an empty row below (top stays, like ConPTY;
        // for every source); only without room do lines go into the history.
        let (mut t, _rx) = detached(5, 20);
        feed(
            &t,
            &mut OutputParser::default(),
            b"a\r\n0123456789abcde\r\n> ",
        );
        t.resize(TermSize::new(5, 10));
        let s = t.snapshot();
        assert_eq!(s.history_size, 0);
        assert_eq!(s.line_text(0), "a");
        assert_eq!(s.line_text(1), "0123456789");
        assert_eq!((s.cursor.line, s.cursor.col), (3, 2));
        assert_eq!(t.export_text(100), "a\n0123456789abcde\n>");
        let (mut t, _rx) = detached(3, 20);
        feed(
            &t,
            &mut OutputParser::default(),
            b"a\r\n0123456789abcde\r\n> ",
        );
        t.resize(TermSize::new(3, 10));
        let s = t.snapshot();
        assert_eq!(s.history_size, 1);
        assert_eq!(s.line_text(2), ">");
        // Taller and narrower at once: no history line comes into the screen; reflowing the
        // narrower lines may push lines up (the emulator keeps the bottom in place).
        let (mut t, _rx) = detached(3, 20);
        let mut p = OutputParser::default();
        fill_lines(&t, &mut p, 4);
        feed(&t, &mut p, b"0123456789abcde\r\n> ");
        let before = t.snapshot();
        t.resize(TermSize::new(6, 10));
        let s = t.snapshot();
        if absolute {
            assert!(s.history_size >= before.history_size);
            assert_eq!(s.line_text(s.cursor.line), ">");
            assert_eq!(s.line_text(s.cursor.line + 1), "");
        }
        assert_eq!(
            t.export_text(100),
            "line0\nline1\nline2\nline3\n0123456789abcde\n>"
        );
        // Wider: lines wrapped across the history/screen boundary or on the screen are not
        // joined (that would pull history lines into the screen); the history is unchanged.
        let (mut t, _rx) = detached(3, 10);
        let mut p = OutputParser::default();
        fill_lines(&t, &mut p, 3);
        feed(&t, &mut p, b"0123456789abcdefghij0123\r\n> ");
        let before = t.snapshot();
        assert_eq!(before.line_text(0), "abcdefghij");
        t.resize(TermSize::new(3, 30));
        let s = t.snapshot();
        if absolute {
            assert_eq!(s.history_size, before.history_size);
            assert_eq!(s.line_text(0), "abcdefghij");
            assert_eq!(s.line_text(2), ">");
            let all = t.export_text(100);
            assert!(all.starts_with("line0\nline1\nline2\n0123456789"), "{all}");
            assert!(all.ends_with("abcdefghij\n0123\n>"), "{all}");
        } else {
            assert_eq!(s.line_text(s.cursor.line - 1), "0123456789abcdefghij0123");
        }
        // Without history to pull there is nothing to undo.
        let (mut t, _rx) = detached(5, 20);
        feed(&t, &mut OutputParser::default(), b"a\r\nb");
        t.resize(TermSize::new(9, 20));
        let s = t.snapshot();
        assert_eq!((s.cursor.line, s.cursor.col), (1, 1));
        assert_eq!(s.line_text(0), "a");
    }

    /// A long line at the top of a cleared screen, the prompt below and room
    /// under it (SSH: the server does not repaint after a resize). Narrower and wider again: the
    /// line keeps its start in row 0, nothing goes into the history, and the shell's repaint of
    /// its prompt line (readline after SIGWINCH: CR, erase line, prompt) leaves one prompt.
    #[test]
    fn narrower_keeps_the_top_of_the_screen_without_repaint() {
        let (mut t, _rx) = detached_with(30, 100, false);
        let mut p = OutputParser::default();
        let long: String = (0..14).map(|i| format!("w{i:02}-abcdefgh ")).collect();
        feed(&t, &mut p, format!("{long}\r\nsecond\r\n\r\n$ ").as_bytes());
        let text = t.export_text(100);
        for cols in [60, 45, 100, 50, 30] {
            t.resize(TermSize::new(30, cols));
            let s = t.snapshot();
            assert!(
                s.line_text(0).starts_with("w00-abcdefgh"),
                "{cols}: {}",
                s.line_text(0)
            );
            assert_eq!(s.history_size, 0, "{cols}");
            assert_eq!(s.line_text(s.cursor.line), "$", "{cols}");
            assert_eq!(t.export_text(100), text, "{cols}");
            feed(&t, &mut p, b"\r\x1b[K$ ");
            assert_eq!(t.export_text(100), text, "{cols}");
        }
        // Without room below, the top goes into the history as before (nothing is lost).
        let (mut t, _rx) = detached_with(3, 40, false);
        feed(&t, &mut p, format!("{long}\r\n$ ").as_bytes());
        let text = t.export_text(100);
        t.resize(TermSize::new(3, 20));
        let s = t.snapshot();
        assert!(s.history_size > 0);
        assert_eq!(s.line_text(2), "$");
        assert_eq!(t.export_text(100), text);
    }

    /// After Ctrl+L-like clearing (`ESC [H ESC [2J`: the screen goes into the history) there is a history to
    /// rewrap as well: only rows that left the screen may come back, never cleared ones.
    #[test]
    fn narrower_after_clear_does_not_bring_back_cleared_lines() {
        let (mut t, _rx) = detached_with(10, 40, false);
        let mut p = OutputParser::default();
        let lines: String = (0..15)
            .map(|i| format!("{i:02}{}\r\n", "x".repeat(28)))
            .collect();
        feed(&t, &mut p, lines.as_bytes());
        feed(&t, &mut p, b"\x1b[H\x1b[2Ja\r\n$ ");
        let text = t.export_text(100);
        t.resize(TermSize::new(10, 20));
        let s = t.snapshot();
        assert_eq!(s.line_text(0), "a");
        assert_eq!((s.cursor.line, s.cursor.col), (1, 2));
        assert_eq!(t.export_text(100), text);
        // With the history full it cannot grow; the rows pushed out still come back.
        let (mut t, _rx) = detached_with(10, 40, false);
        t.set_options(TermOptions {
            scrollback: 5,
            ..TermOptions::default()
        });
        feed(&t, &mut p, lines.as_bytes());
        let long: String = (0..6).map(|i| format!("w{i:02}-abcdefgh ")).collect();
        feed(&t, &mut p, format!("\x1b[H\x1b[J{long}\r\n$ ").as_bytes());
        assert_eq!(t.snapshot().history_size, 5);
        t.resize(TermSize::new(10, 20));
        let s = t.snapshot();
        assert!(s.line_text(0).starts_with("w00-"), "{}", s.line_text(0));
        assert_eq!(s.line_text(s.cursor.line), "$");
    }

    #[test]
    fn terminal_is_send() {
        fn assert_send<T: Send>() {}
        assert_send::<Terminal>();
    }

    /// The markers of a terminal as another user (an OSC the terminal does not know) show nothing, also
    /// unfiltered (e.g. the replay of an old session's ring) and split over chunks.
    #[test]
    fn an_unknown_osc_shows_nothing() {
        let (t, _rx) = detached(4, 60);
        let mut p = OutputParser::default();
        feed(&t, &mut p, b"a\x1b]5379;%TANGRAM-RUNAS-PW-0123abcd:\x07b");
        feed(&t, &mut p, b"\x1b]5379;%TANGRAM-RUN");
        feed(&t, &mut p, b"AS-OK-0123abcd\x07c");
        assert_eq!(t.export_text(100), "abc");
    }
}
