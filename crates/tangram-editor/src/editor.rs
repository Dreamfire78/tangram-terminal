//! The editor state and its editing commands (no drawing; see `view.rs` for that).

use std::ops::Range;
use std::time::{Duration, Instant};

use eframe::egui::{self, Id, Key, Modifiers};

use crate::buffer::{Buffer, Change, EditKind, Selection};
use crate::find::FindState;
use crate::highlight::{Highlighter, SyntaxChoice};
use crate::indent::{self, IndentUnit};
use crate::motion::{self, line_col, line_text};
use crate::text::{Encoding, LineEnding, PreparedText, TextSnapshot};
use crate::wrap::Wrap;

/// Smallest zoom factor (font size multiplier); [`Editor::set_zoom`](crate::Editor::set_zoom) clamps to it.
pub const MIN_ZOOM: f32 = 0.5;
/// Largest zoom factor (font size multiplier); [`Editor::set_zoom`](crate::Editor::set_zoom) clamps to it.
pub const MAX_ZOOM: f32 = 3.0;
const ZOOM_STEP: f32 = 1.1;

/// Something the caller should react to; collected during [`Editor::show`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditorEvent {
    /// Ctrl+S: the user wants to save. The editor does not write anything itself; take a
    /// [`Editor::snapshot`], write it and call [`Editor::mark_saved`].
    SaveRequested,
    /// The text changed (typing, undo, replace, ...).
    TextChanged,
    /// "Reopen with encoding" in the status bar (only with [Editor::offer_reopen]): the caller reads the
    /// file again in this encoding and loads it. The editor changes nothing itself.
    ReopenRequested(Encoding),
}

/// The text state at the last load / save (for "modified").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SavedMark {
    state: u64,
    line_ending: LineEnding,
    encoding: Encoding,
}

/// Scroll position and layout values remembered from the last frame.
#[derive(Clone, Debug)]
pub(crate) struct ViewState {
    /// First visible line and visual row of it.
    pub top_line: usize,
    pub top_row: usize,
    /// Pixels of the top row scrolled out of view (`0..row_height`).
    pub offset: f32,
    /// Horizontal scroll (no wrapping only).
    pub scroll_x: f32,
    /// Row layout used for the last frame (wrap width in columns).
    pub wrap: Wrap,
    /// Fully visible rows in the last frame.
    pub page_rows: usize,
    /// Bring the cursor into view in the next frame.
    pub reveal: Reveal,
    /// Widest row seen since the last reset (horizontal scroll range without wrapping).
    pub max_width: f32,
    /// Scroll bar thumb being dragged: pointer offset from the thumb start.
    pub vbar_grab: Option<f32>,
    pub hbar_grab: Option<f32>,
    /// Lines on screen in the last frame.
    pub visible: Range<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reveal {
    None,
    /// Scroll as little as possible.
    Nearest,
    /// Put the cursor line in the middle (go to line, search results far away).
    Center,
}

/// The "go to line" bar.
#[derive(Clone, Debug, Default)]
pub(crate) struct GotoState {
    pub input: String,
    pub focus: bool,
    pub error: bool,
}

/// A text editor. Create it once, [`Editor::load`] text and call [`Editor::show`] every frame.
pub struct Editor {
    pub(crate) id: Id,
    pub(crate) buf: Buffer,
    pub(crate) sel: Selection,
    /// Display column kept by up/down moves.
    pub(crate) want_col: Option<usize>,
    line_ending: LineEnding,
    mixed_line_endings: bool,
    encoding: Encoding,
    saved: SavedMark,
    read_only: bool,
    pub(crate) wrap_enabled: bool,
    zoom: f32,
    pub(crate) indent: IndentUnit,
    pub(crate) hl: Highlighter,
    pub(crate) view: ViewState,
    pub(crate) find: FindState,
    pub(crate) goto: Option<GotoState>,
    clipboard: Option<tangram_clipboard::Clipboard>,
    clipboard_failed: bool,
    /// IME composition text (shown at the cursor, not yet in the text).
    pub(crate) preedit: String,
    pub(crate) events: Vec<EditorEvent>,
    /// Cursor blinking restarts (visible) at this time.
    pub(crate) blink_start: Instant,
    /// A mouse selection is in progress.
    pub(crate) dragging: bool,
    /// Syntax names for the status bar menu (loaded when first opened).
    pub(crate) syntax_list: Option<Vec<String>>,
    pub(crate) want_focus: bool,
    /// Esc gave the keyboard focus back to the block: the text does not take it again
    /// until a click, typing or [`Editor::request_focus`].
    pub(crate) released: bool,
    /// The focus is surrendered in the next frame (set by Esc).
    pub(crate) surrender: bool,
    /// The text takes the events of the frame in which it regains the focus (typing after Esc).
    pub(crate) regain: bool,
    /// The next text event belongs to a key press the editor already handled.
    pub(crate) suppress_text: bool,
    /// Show the status bar (cursor position, line ending, encoding, ...).
    pub show_status_bar: bool,
    /// Ctrl+wheel and Ctrl+Plus/Minus/0 change the zoom (turn off when the host zooms).
    pub handle_zoom: bool,
    /// Keys that belong to the host (e.g. the keys that move between blocks): the editor ignores
    /// them completely, as if they were not typed. Asked for every key press.
    pub reserved_key: Option<fn(Key, Modifiers) -> bool>,
    /// The encoding menu offers "Reopen with encoding" ([EditorEvent::ReopenRequested]); only for a host that
    /// can read the file again.
    pub offer_reopen: bool,
    /// How the host draws the text fields of the find / replace / go-to bars (see [`FieldFn`]).
    pub(crate) field_fn: Option<FieldFn>,
}

/// Draws a text field of a bar of the editor, given the id the editor expects the field to have.
/// The host may set one with [`Editor::set_field_fn`] to give these fields the same behaviour as
/// all its other input fields (context menu, clipboard); without it they are plain egui text
/// fields and the editor itself passes the clipboard and AltGr characters on.
pub type FieldFn = fn(&mut egui::Ui, egui::Id, egui::TextEdit<'_>) -> egui::Response;

impl Editor {
    /// An empty editor; `id_salt` must be unique among the editors on screen.
    pub fn new(id_salt: impl std::hash::Hash + std::fmt::Debug) -> Self {
        let le = LineEnding::platform();
        Self {
            id: Id::unique(("tangram-editor", id_salt)),
            buf: Buffer::new(ropey::Rope::new()),
            sel: Selection::default(),
            want_col: None,
            line_ending: le,
            mixed_line_endings: false,
            encoding: Encoding::Utf8,
            saved: SavedMark {
                state: 0,
                line_ending: le,
                encoding: Encoding::Utf8,
            },
            read_only: false,
            wrap_enabled: false,
            zoom: 1.0,
            indent: IndentUnit::default(),
            hl: Highlighter::new(),
            view: ViewState {
                top_line: 0,
                top_row: 0,
                offset: 0.0,
                scroll_x: 0.0,
                wrap: Wrap { width: None },
                page_rows: 20,
                reveal: Reveal::None,
                max_width: 0.0,
                vbar_grab: None,
                hbar_grab: None,
                visible: 0..0,
            },
            find: FindState::default(),
            goto: None,
            clipboard: None,
            clipboard_failed: false,
            preedit: String::new(),
            events: Vec::new(),
            blink_start: Instant::now(),
            dragging: false,
            syntax_list: None,
            want_focus: false,
            released: false,
            surrender: false,
            regain: false,
            suppress_text: false,
            show_status_bar: true,
            handle_zoom: true,
            reserved_key: None,
            offer_reopen: false,
            field_fn: None,
        }
    }

    /// Lets the host draw the text fields of the bars (see [`FieldFn`]). The host then also
    /// does the clipboard and AltGr input of those fields.
    pub fn set_field_fn(&mut self, field_fn: FieldFn) {
        self.field_fn = Some(field_fn);
    }

    /// Replaces the whole document (undo history is cleared; the result counts as saved).
    pub fn load(&mut self, text: PreparedText) {
        self.buf = Buffer::new(text.rope);
        self.line_ending = text.line_ending;
        self.mixed_line_endings = text.mixed;
        self.encoding = text.encoding;
        self.saved = SavedMark {
            state: self.buf.state_id(),
            line_ending: self.line_ending,
            encoding: self.encoding,
        };
        self.indent = IndentUnit::detect(&self.buf.rope);
        self.sel = Selection::default();
        self.want_col = None;
        self.preedit.clear();
        self.dragging = false;
        self.view.max_width = 0.0;
        self.view.top_line = 0;
        self.view.top_row = 0;
        self.view.offset = 0.0;
        self.view.scroll_x = 0.0;
        self.hl.reset();
        self.find.text_changed();
    }

    /// Loads `text` as UTF-8 (convenience for tests and new documents).
    pub fn set_text(&mut self, text: &str) {
        self.load(PreparedText::new(text, Encoding::Utf8));
    }

    /// The document now (cheap, `Send`; for saving on a worker thread).
    pub fn snapshot(&self) -> TextSnapshot {
        TextSnapshot {
            rope: self.buf.rope.clone(),
            line_ending: self.line_ending,
            encoding: self.encoding,
            state: self.buf.state_id(),
        }
    }

    /// The text with the document's line endings.
    pub fn text(&self) -> String {
        self.snapshot().to_text()
    }

    /// `snapshot` was written successfully: the editor is unmodified while its text, line
    /// ending and encoding equal the snapshot's.
    pub fn mark_saved(&mut self, snapshot: &TextSnapshot) {
        self.saved = SavedMark {
            state: snapshot.state,
            line_ending: snapshot.line_ending,
            encoding: snapshot.encoding,
        };
    }

    /// Changed since loading or the last [`Self::mark_saved`] (for the unsaved-changes
    /// warning). Undoing back to the saved text clears it again.
    pub fn is_modified(&self) -> bool {
        self.saved
            != SavedMark {
                state: self.buf.state_id(),
                line_ending: self.line_ending,
                encoding: self.encoding,
            }
    }

    /// Whether edits are refused (view-only document).
    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// In read-only mode the text cannot be changed (moving, selecting, copying and searching
    /// still work).
    pub fn set_read_only(&mut self, read_only: bool) {
        self.read_only = read_only;
        if read_only {
            self.find.replace = false;
        }
    }

    /// Line ending the document is written with.
    pub fn line_ending(&self) -> LineEnding {
        self.line_ending
    }

    /// The loaded text used both LF and CRLF (it is written with [`Self::line_ending`]).
    pub fn has_mixed_line_endings(&self) -> bool {
        self.mixed_line_endings
    }

    /// Line ending for writing the document; changing it marks the document modified.
    pub fn set_line_ending(&mut self, le: LineEnding) {
        if le != self.line_ending {
            self.line_ending = le;
            self.mixed_line_endings = false;
            self.events.push(EditorEvent::TextChanged);
        }
    }

    /// Encoding the document is written with.
    pub fn encoding(&self) -> Encoding {
        self.encoding
    }

    /// Encoding for writing the document; changing it marks the document modified.
    pub fn set_encoding(&mut self, enc: Encoding) {
        if enc != self.encoding {
            self.encoding = enc;
            self.events.push(EditorEvent::TextChanged);
        }
    }

    /// Whether soft line wrapping is on.
    pub fn wrap(&self) -> bool {
        self.wrap_enabled
    }

    /// Soft line wrapping on / off.
    pub fn set_wrap(&mut self, wrap: bool) {
        if wrap != self.wrap_enabled {
            self.wrap_enabled = wrap;
            self.view.top_row = 0;
            self.view.scroll_x = 0.0;
            self.view.max_width = 0.0;
            self.view.reveal = Reveal::Nearest;
        }
    }

    /// Current zoom factor, between [`MIN_ZOOM`] and [`MAX_ZOOM`]; 1.0 is the style's font size.
    pub fn zoom(&self) -> f32 {
        self.zoom
    }

    /// Font size factor (1.0 = the style's font size).
    pub fn set_zoom(&mut self, zoom: f32) {
        let z = if zoom.is_finite() { zoom } else { 1.0 };
        self.zoom = z.clamp(MIN_ZOOM, MAX_ZOOM);
    }

    /// Zooms in by one step (10 %), up to [`MAX_ZOOM`].
    pub fn zoom_in(&mut self) {
        self.set_zoom(self.zoom * ZOOM_STEP);
    }

    /// Zooms out by one step (10 %), down to [`MIN_ZOOM`].
    pub fn zoom_out(&mut self) {
        self.set_zoom(self.zoom / ZOOM_STEP);
    }

    /// The indentation inserted by Tab and used for indenting lines.
    pub fn indent_unit(&self) -> IndentUnit {
        self.indent
    }

    /// Sets the indentation inserted by Tab; the text itself is not changed.
    pub fn set_indent_unit(&mut self, unit: IndentUnit) {
        self.indent = unit;
    }

    /// Syntax highlighting: plain, detected from the file name, or by name.
    pub fn set_syntax(&mut self, choice: SyntaxChoice) {
        self.hl.set_syntax(choice);
    }

    /// Detects the syntax from `path` and the first line of the current text.
    pub fn detect_syntax(&mut self, path: &std::path::Path) {
        let first_line = line_text(&self.buf.rope, 0).chars().take(256).collect();
        self.hl.set_syntax(SyntaxChoice::Detect {
            path: path.to_owned(),
            first_line,
        });
    }

    /// The syntax setting (as set, not resolved).
    pub fn syntax_choice(&self) -> &SyntaxChoice {
        self.hl.choice()
    }

    /// Some of `lines` (0-based) have no up-to-date colours yet (highlighting runs in the
    /// background).
    pub fn highlight_pending(&self, lines: Range<usize>) -> bool {
        self.hl.pending(lines)
    }

    /// Name of the syntax in use (`None` = plain text or still loading).
    pub fn syntax_name(&self) -> Option<&str> {
        self.hl.name().0
    }

    /// Cursor as (line, column), both 0-based, column in chars.
    pub fn cursor(&self) -> (usize, usize) {
        line_col(&self.buf.rope, self.sel.head)
    }

    /// Selected char range.
    pub fn selection(&self) -> Range<usize> {
        self.sel.range()
    }

    /// Selects `range` (char indices) and scrolls to it.
    pub fn select(&mut self, range: Range<usize>) {
        let len = self.buf.rope.len_chars();
        self.sel = Selection::new(range.start.min(len), range.end.min(len));
        self.want_col = None;
        self.view.reveal = Reveal::Center;
    }

    /// Number of lines; a trailing line break counts one more, empty line (as the rope reports it).
    pub fn len_lines(&self) -> usize {
        self.buf.rope.len_lines()
    }

    /// Number of characters (Unicode scalar values, not bytes); a line break is one.
    pub fn len_chars(&self) -> usize {
        self.buf.rope.len_chars()
    }

    /// Whether there is an edit to undo.
    pub fn can_undo(&self) -> bool {
        self.buf.can_undo()
    }

    /// Whether there is an undone edit to redo.
    pub fn can_redo(&self) -> bool {
        self.buf.can_redo()
    }

    /// Moves the cursor to the start of `line` (0-based, clamped) and centres it.
    pub fn goto_line(&mut self, line: usize) {
        let line = line.min(self.buf.rope.len_lines().saturating_sub(1));
        let p = self.buf.rope.line_to_char(line);
        self.sel = Selection::caret(p);
        self.want_col = None;
        self.view.reveal = Reveal::Center;
    }

    /// Gives the keyboard focus to the text in the next frame.
    pub fn request_focus(&mut self) {
        self.want_focus = true;
        self.released = false;
    }

    /// Whether Esc gave the focus back to the block and the text has not taken it again.
    pub fn is_released(&self) -> bool {
        self.released
    }

    /// Takes the focus back after Esc and handles the events of the current frame (the key or
    /// text that caused it) as usual.
    pub fn reclaim_focus(&mut self) {
        if self.released {
            self.request_focus();
            self.regain = true;
        }
    }

    /// Opens the find bar (Ctrl+F); a selection within one line becomes the search text.
    pub fn open_find(&mut self) {
        self.open_find_bar(false);
    }

    /// Opens find and replace (Ctrl+H); in read-only mode only find.
    pub fn open_replace(&mut self) {
        self.open_find_bar(!self.read_only);
    }

    /// Opens the "go to line" bar (Ctrl+G).
    pub fn open_goto(&mut self) {
        let (line, _) = self.cursor();
        self.goto = Some(GotoState {
            input: (line + 1).to_string(),
            focus: true,
            error: false,
        });
    }

    fn open_find_bar(&mut self, replace: bool) {
        let r = self.sel.range();
        let selected = (!r.is_empty() && r.len() < 1000)
            .then(|| self.buf.rope.slice(r).to_string())
            .filter(|s| !s.contains('\n'));
        self.find.open(selected, replace);
        self.goto = None;
    }

    /// Lines (0-based) shown in the last frame.
    pub fn visible_lines(&self) -> Range<usize> {
        self.view.visible.clone()
    }

    /// Scrolls the view by `lines` visual rows (positive = down) without moving the cursor.
    pub fn scroll_lines(&mut self, lines: isize) {
        self.scroll_rows(lines);
    }

    /// Replaces the selection with `text` (as if typed or pasted); ignored when read-only.
    pub fn insert_text(&mut self, text: &str) {
        let (normal, _) = crate::text::normalize(text);
        let kind = if normal.contains('\n') {
            EditKind::Other
        } else {
            EditKind::Typing
        };
        self.insert(&normal, kind);
    }

    /// Takes the events since the last call ([`Editor::show`] returns them too).
    pub fn take_events(&mut self) -> Vec<EditorEvent> {
        std::mem::take(&mut self.events)
    }

    // ----- Editing -------------------------------------------------------------------------

    pub(crate) fn after_change(&mut self, change: Option<Change>) {
        let Some(c) = change else {
            return;
        };
        self.sel = c.sel.clamped(self.buf.rope.len_chars());
        self.want_col = None;
        self.hl.edited(c.first_line, c.line_delta);
        self.find.text_changed();
        self.view.reveal = Reveal::Nearest;
        self.blink_start = Instant::now();
        self.events.push(EditorEvent::TextChanged);
    }

    /// Applies `edits` (each range valid after the previous edits) as one undo step.
    pub(crate) fn edit(
        &mut self,
        edits: Vec<(Range<usize>, String)>,
        after: Selection,
        kind: EditKind,
    ) {
        if self.read_only {
            return;
        }
        let change = self.buf.apply(edits, self.sel, after, kind);
        self.after_change(change);
    }

    /// Replaces the selection with `text`; the cursor ends up after it.
    pub(crate) fn insert(&mut self, text: &str, kind: EditKind) {
        let r = self.sel.range();
        let after = Selection::caret(r.start + text.chars().count());
        self.edit(vec![(r, text.to_owned())], after, kind);
    }

    /// Undoes the last edit; does nothing in a read-only document.
    pub fn undo(&mut self) {
        if self.read_only {
            return;
        }
        let change = self.buf.undo();
        self.after_change(change);
    }

    /// Redoes the last undone edit; does nothing in a read-only document.
    pub fn redo(&mut self) {
        if self.read_only {
            return;
        }
        let change = self.buf.redo();
        self.after_change(change);
    }

    /// Selects the whole text.
    pub fn select_all(&mut self) {
        self.sel = Selection::new(0, self.buf.rope.len_chars());
        self.want_col = None;
    }

    fn newline(&mut self) {
        let (line, col) = line_col(&self.buf.rope, self.sel.range().start);
        let text = line_text(&self.buf.rope, line);
        let ws: String = motion::leading_ws(&text).chars().take(col).collect();
        self.insert(&format!("\n{ws}"), EditKind::Other);
    }

    fn backspace(&mut self, word: bool) {
        let r = self.sel.range();
        if !r.is_empty() {
            self.edit(
                vec![(r.clone(), String::new())],
                Selection::caret(r.start),
                EditKind::Other,
            );
            return;
        }
        let pos = r.start;
        if pos == 0 {
            return;
        }
        let rope = &self.buf.rope;
        let start = if word {
            motion::word_left(rope, pos)
        } else {
            let (line, col) = line_col(rope, pos);
            let text = line_text(rope, line);
            let before: String = text.chars().take(col).collect();
            match self.indent {
                // In the indentation: back to the previous indent stop.
                IndentUnit::Spaces(n) if col > 0 && before.chars().all(|c| c == ' ') => {
                    pos - ((col - 1) % n.max(1) + 1)
                }
                _ => pos - 1,
            }
        };
        let kind = if word {
            EditKind::Other
        } else {
            EditKind::Backspace
        };
        self.edit(
            vec![(start..pos, String::new())],
            Selection::caret(start),
            kind,
        );
    }

    fn delete(&mut self, word: bool) {
        let r = self.sel.range();
        if !r.is_empty() {
            self.edit(
                vec![(r.clone(), String::new())],
                Selection::caret(r.start),
                EditKind::Other,
            );
            return;
        }
        let pos = r.start;
        let len = self.buf.rope.len_chars();
        if pos >= len {
            return;
        }
        let end = if word {
            motion::word_right(&self.buf.rope, pos)
        } else {
            pos + 1
        };
        let kind = if word {
            EditKind::Other
        } else {
            EditKind::Delete
        };
        self.edit(vec![(pos..end, String::new())], Selection::caret(pos), kind);
    }

    /// Tab: indents the selected lines, or inserts one indent step at the cursor.
    fn tab(&mut self) {
        let rope = &self.buf.rope;
        let r = self.sel.range();
        let lines = motion::selected_lines(rope, r.clone());
        // Several lines, or one whole line, selected: indent them.
        let whole_line = !r.is_empty() && r == motion::line_range(rope, lines.start);
        let multi = (!r.is_empty() && lines.len() > 1) || whole_line;
        if multi {
            let edits = indent::indent_edits(rope, lines, self.indent);
            self.shift_lines(edits);
            return;
        }
        let text = match self.indent {
            IndentUnit::Tab => "\t".to_owned(),
            IndentUnit::Spaces(n) => {
                let (line, col) = line_col(rope, r.start);
                let v = indent::vcol(&line_text(rope, line), col);
                let n = n.max(1);
                " ".repeat(n - v % n)
            }
        };
        self.insert(&text, EditKind::Other);
    }

    fn outdent(&mut self) {
        let rope = &self.buf.rope;
        let lines = motion::selected_lines(rope, self.sel.range());
        let edits = indent::outdent_edits(rope, lines, self.indent);
        self.shift_lines(edits);
    }

    /// Applies indent / outdent edits and moves the selection with the text.
    fn shift_lines(&mut self, edits: Vec<(Range<usize>, String)>) {
        if edits.is_empty() {
            return;
        }
        let after = Selection::new(
            indent::map_pos(self.sel.anchor, &edits),
            indent::map_pos(self.sel.head, &edits),
        );
        self.edit(edits, after, EditKind::Other);
    }

    // ----- Clipboard -----------------------------------------------------------------------

    fn clipboard(&mut self) -> Option<&mut tangram_clipboard::Clipboard> {
        if self.clipboard.is_none() && !self.clipboard_failed {
            self.clipboard = tangram_clipboard::Clipboard::new().ok();
            self.clipboard_failed = self.clipboard.is_none();
        }
        self.clipboard.as_mut()
    }

    /// Puts `text` on the system clipboard (falls back to egui's clipboard output).
    pub(crate) fn set_clipboard(&mut self, ctx: Option<&egui::Context>, text: String) {
        let text = if cfg!(windows) {
            text.replace('\n', "\r\n")
        } else {
            text
        };
        let done = self
            .clipboard()
            .is_some_and(|cb| cb.set_text(text.clone()).is_ok());
        if !done && let Some(ctx) = ctx {
            ctx.copy_text(text);
        }
    }

    pub(crate) fn get_clipboard(&mut self) -> Option<String> {
        self.clipboard().and_then(|cb| cb.get_text().ok())
    }

    /// Text for copy / cut: the selection, or the whole line without a selection.
    fn copy_target(&self) -> (String, Range<usize>) {
        let rope = &self.buf.rope;
        let r = self.sel.range();
        if !r.is_empty() {
            return (rope.slice(r.clone()).to_string(), r);
        }
        let (line, _) = line_col(rope, r.start);
        let range = motion::full_line_range(rope, line);
        let mut text = rope.slice(range.clone()).to_string();
        if !text.ends_with('\n') {
            text.push('\n');
        }
        (text, range)
    }

    pub(crate) fn copy(&mut self, ctx: Option<&egui::Context>) {
        let (text, _) = self.copy_target();
        self.set_clipboard(ctx, text);
    }

    pub(crate) fn cut(&mut self, ctx: Option<&egui::Context>) {
        if self.read_only {
            self.copy(ctx);
            return;
        }
        let (text, range) = self.copy_target();
        self.set_clipboard(ctx, text);
        let start = range.start;
        self.edit(
            vec![(range, String::new())],
            Selection::caret(start),
            EditKind::Other,
        );
    }

    pub(crate) fn paste(&mut self, text: &str) {
        let (normal, _) = crate::text::normalize(text);
        if !normal.is_empty() {
            self.insert(&normal, EditKind::Other);
        }
    }

    // ----- Keyboard ------------------------------------------------------------------------

    fn move_to(&mut self, pos: usize, extend: bool) {
        let pos = pos.min(self.buf.rope.len_chars());
        self.sel = if extend {
            Selection::new(self.sel.anchor, pos)
        } else {
            Selection::caret(pos)
        };
        self.view.reveal = Reveal::Nearest;
    }

    fn vertical(&mut self, rows: isize, extend: bool) {
        let wrap = self.view.wrap;
        let rope = &self.buf.rope;
        let r = self.sel.range();
        // Without Shift, a selection collapses towards the direction of the move.
        let from = match (extend, r.is_empty()) {
            (false, false) if rows < 0 => r.start,
            (false, false) => r.end,
            _ => self.sel.head,
        };
        let want = self.want_col.unwrap_or_else(|| wrap.visual(rope, from).col);
        let pos = wrap.vertical(rope, from, want, rows);
        self.move_to(pos, extend);
        self.want_col = Some(want);
    }

    /// Handles a key press; returns `true` when the editor used it.
    pub(crate) fn key(&mut self, ctx: Option<&egui::Context>, key: Key, m: Modifiers) -> bool {
        let ctrl = m.command || m.ctrl;
        let shift = m.shift;
        let rope = &self.buf.rope;
        let len = rope.len_chars();
        let head = self.sel.head.min(len);
        let r = self.sel.range();
        let keep_col = matches!(
            key,
            Key::ArrowUp | Key::ArrowDown | Key::PageUp | Key::PageDown
        ) && !ctrl;
        let page = self.view.page_rows.max(1) as isize;
        let handled = match key {
            Key::ArrowLeft => {
                let pos = if ctrl {
                    motion::word_left(rope, head)
                } else if !shift && !r.is_empty() {
                    r.start
                } else {
                    head.saturating_sub(1)
                };
                self.move_to(pos, shift);
                true
            }
            Key::ArrowRight => {
                let pos = if ctrl {
                    motion::word_right(rope, head)
                } else if !shift && !r.is_empty() {
                    r.end
                } else {
                    (head + 1).min(len)
                };
                self.move_to(pos, shift);
                true
            }
            Key::ArrowUp if ctrl => {
                self.scroll_rows(-1);
                true
            }
            Key::ArrowDown if ctrl => {
                self.scroll_rows(1);
                true
            }
            Key::ArrowUp => {
                self.vertical(-1, shift);
                true
            }
            Key::ArrowDown => {
                self.vertical(1, shift);
                true
            }
            Key::PageUp => {
                self.scroll_rows(-page);
                self.vertical(-page, shift);
                true
            }
            Key::PageDown => {
                self.scroll_rows(page);
                self.vertical(page, shift);
                true
            }
            Key::Home => {
                let pos = if ctrl {
                    0
                } else {
                    motion::smart_home(rope, head)
                };
                self.move_to(pos, shift);
                true
            }
            Key::End => {
                let pos = if ctrl {
                    len
                } else {
                    let (line, _) = line_col(rope, head);
                    motion::line_range(rope, line).end
                };
                self.move_to(pos, shift);
                true
            }
            Key::A if ctrl && !shift => {
                self.select_all();
                true
            }
            Key::C | Key::Insert if ctrl && !shift => {
                self.copy(ctx);
                true
            }
            Key::X if ctrl && !shift => {
                self.cut(ctx);
                true
            }
            Key::Delete if shift && !ctrl => {
                self.cut(ctx);
                true
            }
            Key::V if ctrl && !shift => {
                if let Some(t) = self.get_clipboard() {
                    self.paste(&t);
                }
                true
            }
            Key::Insert if shift && !ctrl => {
                if let Some(t) = self.get_clipboard() {
                    self.paste(&t);
                }
                true
            }
            Key::Z if ctrl && shift => {
                self.redo();
                true
            }
            Key::Z if ctrl => {
                self.undo();
                true
            }
            Key::Y if ctrl && !shift => {
                self.redo();
                true
            }
            Key::Z if m.alt && !ctrl => {
                let w = !self.wrap_enabled;
                self.set_wrap(w);
                true
            }
            Key::S if ctrl && !shift => {
                self.events.push(EditorEvent::SaveRequested);
                true
            }
            Key::F if ctrl && !shift => {
                self.open_find();
                true
            }
            Key::H if ctrl && !shift => {
                self.open_replace();
                true
            }
            Key::G if ctrl && !shift => {
                self.open_goto();
                true
            }
            Key::F3 if !ctrl => {
                self.find.step(&self.buf.rope, self.sel.range(), !shift);
                true
            }
            Key::Escape => {
                if self.find.is_open() {
                    self.find.close();
                } else if self.goto.is_some() {
                    self.goto = None;
                } else if !r.is_empty() {
                    self.sel = Selection::caret(head);
                } else {
                    // Nothing left to close or collapse: the block gets the focus back.
                    self.released = true;
                    self.surrender = true;
                }
                true
            }
            Key::Plus | Key::Equals if ctrl && self.handle_zoom => {
                self.zoom_in();
                true
            }
            Key::Minus if ctrl && self.handle_zoom => {
                self.zoom_out();
                true
            }
            Key::Num0 if ctrl && self.handle_zoom => {
                self.set_zoom(1.0);
                true
            }
            Key::Enter if !ctrl => {
                self.newline();
                true
            }
            Key::Backspace => {
                self.backspace(ctrl);
                true
            }
            Key::Delete if !shift => {
                self.delete(ctrl);
                true
            }
            Key::Tab if !ctrl => {
                if shift {
                    self.outdent();
                } else {
                    self.tab();
                }
                true
            }
            _ => false,
        };
        if handled {
            if !keep_col {
                self.want_col = None;
            }
            self.blink_start = Instant::now();
        }
        handled
    }

    /// Scrolls the view by whole rows without moving the cursor.
    pub(crate) fn scroll_rows(&mut self, rows: isize) {
        let (l, r) =
            self.view
                .wrap
                .step_rows(&self.buf.rope, self.view.top_line, self.view.top_row, rows);
        self.view.top_line = l;
        self.view.top_row = r;
        self.view.offset = 0.0;
    }

    /// Handles one input event while the text has the keyboard focus.
    pub(crate) fn event(&mut self, ctx: Option<&egui::Context>, ev: &egui::Event) {
        use egui::{Event, ImeEvent};
        match ev {
            Event::Key {
                key,
                physical_key,
                pressed: true,
                modifiers,
                ..
            } => {
                if self.reserved_key.is_some_and(|f| f(*key, *modifiers)) {
                    // A key of the host (block navigation): not ours, no word selection, no scrolling.
                    return;
                }
                self.suppress_text = false;
                if modifiers.ctrl
                    && modifiers.alt
                    && let Some(c) = crate::altgr::ctrl_alt_char(*physical_key, modifiers.shift)
                {
                    // AltGr character (e.g. '@', '{', '|' on German keyboards).
                    self.suppress_text = true;
                    self.insert(&c.to_string(), EditKind::Typing);
                    return;
                }
                // A shortcut with Alt / Ctrl may still produce a text event (e.g. Alt+Z): drop
                // it. Keys without modifiers that the editor handles produce no text. (Alt text of
                // keys the app handles is dropped by the app before the editor sees it; egui-winit
                // sends no text for Ctrl keys.)
                if self.key(ctx, *key, *modifiers)
                    && (modifiers.alt || modifiers.ctrl || modifiers.command)
                {
                    self.suppress_text = true;
                }
            }
            Event::Text(t) => {
                if std::mem::take(&mut self.suppress_text) {
                    return;
                }
                if !t.is_empty() && !t.chars().any(char::is_control) {
                    self.insert(t, EditKind::Typing);
                }
            }
            Event::Paste(t) => self.paste(t),
            Event::Copy => self.copy(ctx),
            Event::Cut => self.cut(ctx),
            Event::Ime(ImeEvent::Preedit { text, .. }) => {
                self.preedit.clone_from(text);
                self.blink_start = Instant::now();
            }
            Event::Ime(ImeEvent::Commit(t)) => {
                self.preedit.clear();
                if !t.is_empty() {
                    self.insert(t, EditKind::Typing);
                }
            }
            _ => {}
        }
    }

    /// Whether the cursor is drawn at `now` (blinking only while focused) and when it
    /// toggles next.
    pub(crate) fn blink(&self, now: Instant) -> (bool, Duration) {
        const HALF: Duration = Duration::from_millis(530);
        let t = now.saturating_duration_since(self.blink_start);
        let phase = t.as_millis() / HALF.as_millis();
        let into = Duration::from_millis((t.as_millis() % HALF.as_millis()) as u64);
        (phase.is_multiple_of(2), HALF.saturating_sub(into))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ed(text: &str) -> Editor {
        let mut e = Editor::new("test");
        e.load(PreparedText::with_line_ending(
            text,
            Encoding::Utf8,
            LineEnding::Lf,
        ));
        e
    }

    fn press(e: &mut Editor, key: Key, m: Modifiers) {
        e.event(
            None,
            &egui::Event::Key {
                key,
                physical_key: Some(key),
                pressed: true,
                repeat: false,
                modifiers: m,
            },
        );
    }

    fn typ(e: &mut Editor, s: &str) {
        for c in s.chars() {
            e.event(None, &egui::Event::Text(c.to_string()));
        }
    }

    fn text(e: &Editor) -> String {
        e.buf.rope.to_string()
    }

    const NONE: Modifiers = Modifiers::NONE;
    const SHIFT: Modifiers = Modifiers::SHIFT;
    const CTRL: Modifiers = Modifiers::COMMAND;

    #[test]
    fn typing_undo_redo_and_modified() {
        let mut e = ed("abc\n");
        assert!(!e.is_modified());
        press(&mut e, Key::End, NONE);
        typ(&mut e, "de f");
        assert_eq!(text(&e), "abcde f\n");
        assert!(e.is_modified());
        press(&mut e, Key::Z, CTRL);
        assert_eq!(text(&e), "abcde\n", "a new word is a new undo step");
        press(&mut e, Key::Z, CTRL);
        assert_eq!(text(&e), "abc\n");
        assert!(!e.is_modified(), "back at the loaded text");
        press(&mut e, Key::Y, CTRL);
        assert_eq!(text(&e), "abcde\n");
        let snap = e.snapshot();
        e.mark_saved(&snap);
        assert!(!e.is_modified());
        press(&mut e, Key::Z, Modifiers::COMMAND | Modifiers::SHIFT);
        assert_eq!(text(&e), "abcde f\n");
        assert!(e.is_modified());
    }

    #[test]
    fn read_only_rejects_edits_but_moves() {
        let mut e = ed("abc");
        e.set_read_only(true);
        typ(&mut e, "x");
        press(&mut e, Key::Backspace, NONE);
        press(&mut e, Key::End, NONE);
        press(&mut e, Key::Enter, NONE);
        assert_eq!(text(&e), "abc");
        assert_eq!(e.cursor(), (0, 3));
        assert!(!e.is_modified());
    }

    #[test]
    fn line_ending_and_encoding_are_document_state() {
        let mut e = Editor::new("t");
        e.load(PreparedText::new("a\r\nb\r\n", Encoding::Utf16Le));
        assert_eq!(e.line_ending(), LineEnding::CrLf);
        assert_eq!(e.encoding(), Encoding::Utf16Le);
        assert_eq!(e.text(), "a\r\nb\r\n");
        assert_eq!(e.len_lines(), 3);
        e.set_line_ending(LineEnding::Lf);
        assert!(e.is_modified());
        assert_eq!(e.text(), "a\nb\n");
        e.set_line_ending(LineEnding::CrLf);
        assert!(!e.is_modified(), "same as saved again");
        e.set_encoding(Encoding::Utf8);
        assert!(e.is_modified());
        let snap = e.snapshot();
        assert_eq!(snap.encoding(), Encoding::Utf8);
        e.mark_saved(&snap);
        assert!(!e.is_modified());
        assert!(e.take_events().contains(&EditorEvent::TextChanged));
    }

    #[test]
    fn enter_keeps_indentation_and_backspace_removes_a_level() {
        let mut e = ed("    foo");
        press(&mut e, Key::End, NONE);
        press(&mut e, Key::Enter, NONE);
        assert_eq!(text(&e), "    foo\n    ");
        press(&mut e, Key::Backspace, NONE);
        assert_eq!(text(&e), "    foo\n");
        typ(&mut e, "  ");
        press(&mut e, Key::Backspace, NONE);
        assert_eq!(
            text(&e),
            "    foo\n",
            "two spaces are one level back to column 0"
        );
    }

    #[test]
    fn tab_indents_lines_and_inserts_spaces() {
        let mut e = ed("a\nb\nc");
        typ(&mut e, "x");
        press(&mut e, Key::Tab, NONE);
        assert_eq!(text(&e), "x   a\nb\nc", "to the next tab stop");
        e.select(0..text(&e).chars().count());
        press(&mut e, Key::Tab, NONE);
        assert_eq!(text(&e), "    x   a\n    b\n    c");
        press(&mut e, Key::Tab, SHIFT);
        assert_eq!(text(&e), "x   a\nb\nc");
        let sel = e.selection();
        assert_eq!(
            sel,
            0..text(&e).chars().count(),
            "selection follows the text"
        );
    }

    #[test]
    fn cursor_moves_and_selects() {
        let mut e = ed("foo bar\n  baz\nx");
        press(&mut e, Key::ArrowRight, CTRL);
        assert_eq!(e.cursor(), (0, 3));
        press(
            &mut e,
            Key::ArrowRight,
            Modifiers::COMMAND | Modifiers::SHIFT,
        );
        assert_eq!(e.selection(), 3..7);
        press(&mut e, Key::ArrowLeft, NONE);
        assert_eq!(e.selection(), 3..3, "Left collapses to the selection start");
        press(&mut e, Key::ArrowDown, NONE);
        assert_eq!(e.cursor(), (1, 3));
        press(&mut e, Key::ArrowDown, NONE);
        assert_eq!(e.cursor(), (2, 1), "clamped to the short line");
        press(&mut e, Key::ArrowUp, NONE);
        assert_eq!(e.cursor(), (1, 3), "wanted column is kept");
        press(&mut e, Key::Home, NONE);
        assert_eq!(e.cursor(), (1, 2), "smart Home: first non-blank");
        press(&mut e, Key::Home, NONE);
        assert_eq!(e.cursor(), (1, 0));
        press(&mut e, Key::End, SHIFT);
        assert_eq!(e.selection(), 8..13);
        press(&mut e, Key::End, CTRL);
        assert_eq!(e.cursor(), (2, 1));
        press(&mut e, Key::Home, CTRL);
        assert_eq!(e.cursor(), (0, 0));
        press(&mut e, Key::A, CTRL);
        assert_eq!(e.selection(), 0..15);
    }

    #[test]
    fn page_keys_move_by_visible_rows() {
        let src: String = (0..100).map(|i| format!("line {i}\n")).collect();
        let mut e = ed(&src);
        e.view.page_rows = 10;
        press(&mut e, Key::PageDown, NONE);
        assert_eq!(e.cursor(), (10, 0));
        assert_eq!(e.view.top_line, 10);
        press(&mut e, Key::PageUp, SHIFT);
        assert_eq!(e.selection(), 0..e.buf.rope.line_to_char(10));
    }

    #[test]
    fn word_deletion_and_delete() {
        let mut e = ed("hello world");
        press(&mut e, Key::End, NONE);
        press(&mut e, Key::Backspace, CTRL);
        assert_eq!(text(&e), "hello ");
        press(&mut e, Key::Home, NONE);
        press(&mut e, Key::Delete, NONE);
        assert_eq!(text(&e), "ello ");
        press(&mut e, Key::Delete, CTRL);
        assert_eq!(text(&e), " ");
    }

    #[test]
    fn paste_normalizes_line_breaks_and_altgr_text_is_not_doubled() {
        let mut e = ed("");
        e.paste("a\r\nb");
        assert_eq!(text(&e), "a\nb");
        // A handled shortcut swallows the text event of the same key press.
        press(&mut e, Key::Z, Modifiers::ALT);
        assert!(e.wrap());
        typ(&mut e, "z");
        assert_eq!(text(&e), "a\nb");
        typ(&mut e, "c");
        assert_eq!(text(&e), "a\nbc");
    }

    #[test]
    fn save_and_bars_by_keyboard() {
        let mut e = ed("one two one");
        press(&mut e, Key::S, CTRL);
        assert_eq!(e.take_events(), vec![EditorEvent::SaveRequested]);
        e.select(0..3);
        press(&mut e, Key::F, CTRL);
        assert!(e.find.is_open());
        assert_eq!(e.find.pattern, "one");
        press(&mut e, Key::Escape, NONE);
        assert!(!e.find.is_open());
        press(&mut e, Key::G, CTRL);
        assert_eq!(e.goto.as_ref().map(|g| g.input.as_str()), Some("1"));
    }

    #[test]
    fn esc_closes_and_collapses_before_it_releases_the_focus() {
        let mut e = ed("one two one");
        // Open find: the first Esc closes it, the focus stays.
        press(&mut e, Key::F, CTRL);
        press(&mut e, Key::Escape, NONE);
        assert!(!e.find.is_open() && !e.is_released());
        // A selection is collapsed first.
        e.select(0..3);
        press(&mut e, Key::Escape, NONE);
        assert!(e.sel.range().is_empty() && !e.is_released());
        let (caret, text0) = (e.sel.head, text(&e));
        // Only then Esc gives the focus back; text and caret stay.
        press(&mut e, Key::Escape, NONE);
        assert!(e.is_released() && e.surrender);
        assert_eq!((e.sel.head, text(&e)), (caret, text0));
        // Typing, a click or an explicit request takes it back.
        e.reclaim_focus();
        assert!(!e.is_released() && e.want_focus && e.regain);
    }

    #[test]
    fn reserved_keys_of_the_host_do_nothing_in_the_editor() {
        let cs = Modifiers::COMMAND | Modifiers::SHIFT;
        let mut e = ed("one two three\nsecond\n");
        // Without a reservation Ctrl+Shift+Right selects a word.
        press(&mut e, Key::ArrowRight, cs);
        assert!(!e.selection().is_empty());
        let mut e = ed("one two three\nsecond\n");
        e.reserved_key = Some(|k, m| m.shift && matches!(k, Key::ArrowRight | Key::ArrowDown));
        press(&mut e, Key::ArrowRight, cs);
        press(&mut e, Key::ArrowDown, cs);
        assert!(e.selection().is_empty(), "no selection");
        assert_eq!(e.cursor(), (0, 0));
        // Keys that are not reserved still work (Ctrl+Shift+Left: word selection).
        press(&mut e, Key::ArrowRight, CTRL);
        press(&mut e, Key::ArrowLeft, cs);
        assert!(!e.selection().is_empty());
    }

    #[test]
    fn released_editor_keeps_unsaved_changes_and_selection_on_request_focus() {
        let mut e = ed("abc");
        typ(&mut e, "x");
        assert!(e.is_modified());
        press(&mut e, Key::Escape, NONE);
        assert!(e.is_released() && e.is_modified());
        e.request_focus();
        assert!(!e.is_released() && e.is_modified());
    }

    #[test]
    fn ime_commit_inserts_and_preedit_does_not() {
        let mut e = ed("");
        e.event(
            None,
            &egui::Event::Ime(egui::ImeEvent::Preedit {
                text: "ni".into(),
                active_range_chars: None,
            }),
        );
        assert_eq!(text(&e), "");
        assert_eq!(e.preedit, "ni");
        e.event(None, &egui::Event::Ime(egui::ImeEvent::Commit("你".into())));
        assert_eq!(text(&e), "你");
        assert!(e.preedit.is_empty());
    }

    #[test]
    fn blink_phases() {
        let e = ed("");
        let (on, next) = e.blink(e.blink_start + Duration::from_millis(100));
        assert!(on);
        assert_eq!(next, Duration::from_millis(430));
        let (on, _) = e.blink(e.blink_start + Duration::from_millis(600));
        assert!(!on);
    }
}
