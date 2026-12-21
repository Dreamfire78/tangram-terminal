//! A one-line text field driven by the block's own key handling (block views get raw keys,
//! not egui widgets): cursor, selection with Shift, select all, word steps with Ctrl, undo, the
//! right-click menu of the other input fields ([`context_menu`]) and drawing with a caret that
//! stays in view.
//!
//! Why not `inputs::Field` (egui's text edit) here: block views are painted and get
//! their keys as raw events from the app ([`crate::view`] `Host`), not as egui widgets; an egui
//! field would need the whole key routing of the app (`field_focus`) in every view. This field
//! therefore has the same behaviour as the egui ones instead.

use eframe::egui::{self, Align2, Color32, FontId, Painter, Rect, Stroke, pos2};
use tangram_i18n::Text;
use tangram_i18n_egui::PainterText;

/// What a key did to the field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EditOutcome {
    /// Not a key of the field.
    Ignored,
    /// Cursor or selection moved.
    Moved,
    /// The text changed.
    Changed,
    /// Enter.
    Submit,
    /// Esc.
    Cancel,
}

/// Text, cursor and selection anchor (byte offsets on char boundaries).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct LineEdit {
    text: String,
    cursor: usize,
    anchor: usize,
    /// Undo history (boxed: the field sits in enums that must stay small).
    hist: Box<History>,
}

/// States (text, cursor, anchor) to go back to and forth between.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct History {
    /// Earlier states for Ctrl+Z, newest last.
    undo: Vec<(String, usize, usize)>,
    /// States undone, for Ctrl+Y.
    redo: Vec<(String, usize, usize)>,
    /// State of the mouse selection (kept here so that the field stays small).
    mouse: Mouse,
}

/// What a pressed mouse button selects while it moves.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Grab {
    /// Nothing is held.
    #[default]
    None,
    /// Single click: character by character.
    Chars,
    /// Double click: word by word, starting with this word (byte range).
    Words(usize, usize),
    /// Triple click: everything.
    All,
}

/// Mouse state of a field: what is held and the last press (for counting clicks).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Mouse {
    grab: Grab,
    /// Clicks in a row (1..=3).
    clicks: u8,
    /// Time of the last press in ms and its x position, rounded.
    last_ms: u64,
    last_x: i32,
}

/// Two presses within this time (ms) and [`CLICK_SLOP`] pixels count as a double click.
const DOUBLE_CLICK_MS: u64 = 500;
const CLICK_SLOP: f32 = 4.0;

/// Where the pointer is in the text: the nearest character boundary (for a click between
/// two characters) and the character under it (for words), as byte offsets, and the x
/// position (relative to the text start).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Hit {
    pub near: usize,
    pub under: usize,
    pub x: f32,
}

/// How many steps Ctrl+Z goes back.
const UNDO_DEPTH: usize = 100;

impl LineEdit {
    /// A field with `text`, everything selected (typing replaces it).
    pub fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        Self {
            cursor: text.len(),
            anchor: 0,
            text,
            ..Self::default()
        }
    }

    /// A field with `text` and the range `start..end` selected (e.g. the name without its
    /// extension when renaming).
    pub fn with_selection(text: impl Into<String>, start: usize, end: usize) -> Self {
        let text = text.into();
        let fix = |i: usize| {
            let mut i = i.min(text.len());
            while !text.is_char_boundary(i) {
                i -= 1;
            }
            i
        };
        let (a, c) = (fix(start), fix(end));
        Self {
            text,
            cursor: c,
            anchor: a,
            ..Self::default()
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    #[cfg(test)]
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// The selected byte range (empty if nothing is selected).
    pub fn selection(&self) -> std::ops::Range<usize> {
        self.anchor.min(self.cursor)..self.anchor.max(self.cursor)
    }

    pub fn selected_text(&self) -> &str {
        &self.text[self.selection()]
    }

    /// Remembers the current state before a change (Ctrl+Z).
    fn record(&mut self) {
        if self.hist.undo.len() >= UNDO_DEPTH {
            self.hist.undo.remove(0);
        }
        self.hist
            .undo
            .push((self.text.clone(), self.cursor, self.anchor));
        self.hist.redo.clear();
    }

    /// Goes back one change; returns whether there was one.
    pub fn undo(&mut self) -> bool {
        let Some((t, c, a)) = self.hist.undo.pop() else {
            return false;
        };
        self.hist.redo.push((
            std::mem::replace(&mut self.text, t),
            self.cursor,
            self.anchor,
        ));
        self.cursor = c;
        self.anchor = a;
        true
    }

    /// Repeats an undone change; returns whether there was one.
    pub fn redo(&mut self) -> bool {
        let Some((t, c, a)) = self.hist.redo.pop() else {
            return false;
        };
        self.hist.undo.push((
            std::mem::replace(&mut self.text, t),
            self.cursor,
            self.anchor,
        ));
        self.cursor = c;
        self.anchor = a;
        true
    }

    /// Whether Ctrl+Z has something to go back to.
    pub fn can_undo(&self) -> bool {
        !self.hist.undo.is_empty()
    }

    /// Selects the whole text.
    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.cursor = self.text.len();
    }

    fn delete_selection(&mut self) -> bool {
        let r = self.selection();
        if r.is_empty() {
            return false;
        }
        self.text.replace_range(r.clone(), "");
        self.cursor = r.start;
        self.anchor = r.start;
        true
    }

    /// Inserts typed or pasted text at the cursor (replacing the selection); line breaks and
    /// control characters are dropped.
    pub fn insert(&mut self, s: &str) -> bool {
        let clean: String = s.chars().filter(|c| !c.is_control()).collect();
        if clean.is_empty() {
            return false;
        }
        self.record();
        self.delete_selection();
        self.text.insert_str(self.cursor, &clean);
        self.cursor += clean.len();
        self.anchor = self.cursor;
        true
    }

    /// Cuts the selection; returns the removed text.
    pub fn cut(&mut self) -> Option<String> {
        let s = self.selected_text().to_owned();
        if s.is_empty() {
            return None;
        }
        self.record();
        self.delete_selection();
        Some(s)
    }

    fn prev(&self, i: usize) -> usize {
        self.text[..i].char_indices().last().map_or(0, |(j, _)| j)
    }

    fn next(&self, i: usize) -> usize {
        self.text[i..]
            .chars()
            .next()
            .map_or(self.text.len(), |c| i + c.len_utf8())
    }

    /// Start of the word before `i` (skips separators first).
    fn word_left(&self, mut i: usize) -> usize {
        let is_word = |c: char| c.is_alphanumeric() || c == '_';
        while i > 0 && !self.text[..i].chars().last().is_some_and(is_word) {
            i = self.prev(i);
        }
        while i > 0 && self.text[..i].chars().last().is_some_and(is_word) {
            i = self.prev(i);
        }
        i
    }

    /// End of the word after `i`.
    fn word_right(&self, mut i: usize) -> usize {
        let is_word = |c: char| c.is_alphanumeric() || c == '_';
        let n = self.text.len();
        while i < n && !self.text[i..].chars().next().is_some_and(is_word) {
            i = self.next(i);
        }
        while i < n && self.text[i..].chars().next().is_some_and(is_word) {
            i = self.next(i);
        }
        i
    }

    fn move_to(&mut self, i: usize, extend: bool) {
        self.cursor = i;
        if !extend {
            self.anchor = i;
        }
    }

    /// Handles a key (text arrives separately via [`insert`](Self::insert)). Clipboard keys
    /// are left to the caller.
    /// The keys bound to moving between blocks (factory: Ctrl+Shift+Arrow) are not the field's:
    /// they come back as [`EditOutcome::Ignored`] and the app switches the block.
    pub fn key(&mut self, key: egui::Key, mods: egui::Modifiers) -> EditOutcome {
        if crate::keys::is_nav_key(key, None, mods) {
            return EditOutcome::Ignored;
        }
        self.key_any(key, mods)
    }

    /// [`key`](Self::key) without the reservation of the navigation keys.
    fn key_any(&mut self, key: egui::Key, mods: egui::Modifiers) -> EditOutcome {
        use egui::Key;
        let word = mods.ctrl;
        let ext = mods.shift;
        match key {
            Key::Enter => EditOutcome::Submit,
            Key::Escape => EditOutcome::Cancel,
            Key::ArrowLeft => {
                let r = self.selection();
                let to = if !ext && !r.is_empty() {
                    r.start
                } else if word {
                    self.word_left(self.cursor)
                } else {
                    self.prev(self.cursor)
                };
                self.move_to(to, ext);
                EditOutcome::Moved
            }
            Key::ArrowRight => {
                let r = self.selection();
                let to = if !ext && !r.is_empty() {
                    r.end
                } else if word {
                    self.word_right(self.cursor)
                } else {
                    self.next(self.cursor)
                };
                self.move_to(to, ext);
                EditOutcome::Moved
            }
            Key::Home => {
                self.move_to(0, ext);
                EditOutcome::Moved
            }
            Key::End => {
                self.move_to(self.text.len(), ext);
                EditOutcome::Moved
            }
            Key::A if mods.ctrl => {
                self.select_all();
                EditOutcome::Moved
            }
            Key::Z if mods.ctrl && !mods.alt && !mods.shift => {
                if self.undo() {
                    EditOutcome::Changed
                } else {
                    EditOutcome::Moved
                }
            }
            Key::Y if mods.ctrl && !mods.alt => {
                if self.redo() {
                    EditOutcome::Changed
                } else {
                    EditOutcome::Moved
                }
            }
            Key::Backspace => {
                if self.selection().is_empty() && self.cursor > 0 || !self.selection().is_empty() {
                    self.record();
                }
                if !self.delete_selection() {
                    if self.cursor == 0 {
                        return EditOutcome::Moved;
                    }
                    let from = if word {
                        self.word_left(self.cursor)
                    } else {
                        self.prev(self.cursor)
                    };
                    self.text.replace_range(from..self.cursor, "");
                    self.cursor = from;
                    self.anchor = from;
                }
                EditOutcome::Changed
            }
            Key::Delete => {
                if !self.selection().is_empty() || self.cursor < self.text.len() {
                    self.record();
                }
                if !self.delete_selection() {
                    if self.cursor == self.text.len() {
                        return EditOutcome::Moved;
                    }
                    let to = if word {
                        self.word_right(self.cursor)
                    } else {
                        self.next(self.cursor)
                    };
                    self.text.replace_range(self.cursor..to, "");
                }
                EditOutcome::Changed
            }
            _ => EditOutcome::Ignored,
        }
    }

    /// The word at `off` (the character starting there, at the end the last one): a run of
    /// letters, digits and `_`, or else a run of anything else (the word steps of Ctrl+Arrow).
    fn word_span(&self, off: usize) -> (usize, usize) {
        let n = self.text.len();
        if n == 0 {
            return (0, 0);
        }
        let is_word = |c: char| c.is_alphanumeric() || c == '_';
        let i = if off >= n { self.prev(n) } else { off };
        let Some(c) = self.text[i..].chars().next() else {
            return (n, n);
        };
        let class = is_word(c);
        let mut s = i;
        while s > 0
            && self.text[..s]
                .chars()
                .last()
                .is_some_and(|c| is_word(c) == class)
        {
            s = self.prev(s);
        }
        let mut e = self.next(i);
        while e < n
            && self.text[e..]
                .chars()
                .next()
                .is_some_and(|c| is_word(c) == class)
        {
            e = self.next(e);
        }
        (s, e)
    }

    /// A mouse button went down at `hit` (`now_ms`: a clock for counting clicks). One click puts the
    /// cursor there (Shift: extends the selection), a second one in a row selects the word,
    /// a third everything; the next one starts again.
    pub fn press(&mut self, hit: Hit, shift: bool, now_ms: u64) {
        let m = self.hist.mouse;
        let again = m.clicks > 0
            && m.clicks < 3
            && now_ms.saturating_sub(m.last_ms) <= DOUBLE_CLICK_MS
            && (hit.x - m.last_x as f32).abs() <= CLICK_SLOP;
        let clicks = if shift {
            1
        } else if again {
            m.clicks + 1
        } else {
            1
        };
        self.hist.mouse = Mouse {
            grab: Grab::Chars,
            clicks,
            last_ms: now_ms,
            last_x: hit.x.round() as i32,
        };
        match clicks {
            1 => self.move_to(hit.near, shift),
            2 => {
                let (s, e) = self.word_span(hit.under);
                self.anchor = s;
                self.cursor = e;
                self.hist.mouse.grab = Grab::Words(s, e);
            }
            _ => {
                self.select_all();
                self.hist.mouse.grab = Grab::All;
            }
        }
    }

    /// The pointer moved to `hit` with the button held: extends the selection from where
    /// the press began, by characters or (after a double click) by words.
    pub fn drag(&mut self, hit: Hit) {
        match self.hist.mouse.grab {
            Grab::None | Grab::All => {}
            Grab::Chars => self.cursor = hit.near,
            Grab::Words(ws, we) => {
                let (s, e) = self.word_span(hit.under);
                if s < ws {
                    self.anchor = we;
                    self.cursor = s;
                } else {
                    self.anchor = ws;
                    self.cursor = e.max(we);
                }
            }
        }
    }

    /// The button went up.
    pub fn release(&mut self) {
        self.hist.mouse.grab = Grab::None;
    }

    /// The position one or more characters beyond the cursor, to the right (`dir > 0`) or
    /// left: for a drag outside of the field, which then scrolls on.
    pub fn hit_beyond(&self, dir: i32, steps: usize) -> Hit {
        let mut i = self.cursor;
        for _ in 0..steps.max(1) {
            i = if dir > 0 { self.next(i) } else { self.prev(i) };
        }
        Hit {
            near: i,
            under: i,
            x: 0.0,
        }
    }

    /// Where the pointer is for x position `x` (relative to the text start).
    pub fn hit_at(&self, painter: &Painter, font: &FontId, x: f32) -> Hit {
        let near = self.offset_at(painter, font, x);
        let mut under = 0;
        let mut i = 0;
        while i < self.text.len() {
            let n = self.next(i);
            if text_width(painter, &self.text[..n], font) > x {
                break;
            }
            i = n;
            under = i;
        }
        Hit { near, under, x }
    }

    /// Byte offset nearest to x position `x` (relative to the text start).
    pub fn offset_at(&self, painter: &Painter, font: &FontId, x: f32) -> usize {
        let mut best = (0usize, f32::MAX);
        let mut i = 0;
        loop {
            let w = text_width(painter, &self.text[..i], font);
            let d = (w - x).abs();
            if d < best.1 {
                best = (i, d);
            }
            if i >= self.text.len() || w > x {
                break;
            }
            i = self.next(i);
        }
        best.0
    }

    /// Draws text, selection and caret into `rect` (left-aligned, vertically centred); the
    /// text scrolls left so that the caret stays visible. `scroll` keeps that offset between
    /// frames.
    #[allow(clippy::too_many_arguments)]
    pub fn paint(
        &self,
        painter: &Painter,
        rect: Rect,
        font: &FontId,
        color: Color32,
        selection: Color32,
        caret: Option<Color32>,
        scroll: &mut f32,
    ) {
        let p = painter.with_clip_rect(rect.intersect(painter.clip_rect()));
        let caret_x = text_width(&p, &self.text[..self.cursor], font);
        let w = rect.width() - 4.0;
        if caret_x - *scroll > w {
            *scroll = caret_x - w;
        }
        if caret_x < *scroll {
            *scroll = caret_x;
        }
        *scroll = scroll.max(0.0);
        let x0 = rect.min.x + 2.0 - *scroll;
        let h = font.size + 4.0;
        let top = rect.center().y - h / 2.0;
        let r = self.selection();
        if !r.is_empty() {
            let a = text_width(&p, &self.text[..r.start], font);
            let b = text_width(&p, &self.text[..r.end], font);
            p.rect_filled(
                Rect::from_min_max(pos2(x0 + a, top), pos2(x0 + b, top + h)),
                2.0,
                selection,
            );
        }
        p.text_t(
            pos2(x0, rect.center().y),
            Align2::LEFT_CENTER,
            Text::data(&self.text),
            font.clone(),
            color,
        );
        if let Some(c) = caret {
            let x = (x0 + caret_x).round() + 0.5;
            p.line_segment([pos2(x, top), pos2(x, top + h)], Stroke::new(1.0, c));
        }
    }
}

/// Mouse handling of a painted field: press, double and triple click, Shift+click and drag
/// (also beyond the field, which scrolls on), and the text cursor. `resp` is the response of the
/// field's rectangle (sense: click and drag), `inner` the rectangle given to
/// [`LineEdit::paint`] and `scroll` its scroll offset. Returns whether the primary button was
/// pressed in the field (it takes the focus). The right button changes nothing: a selection stays
/// for the menu ([`context_menu`]).
pub(crate) fn mouse(
    ui: &egui::Ui,
    resp: &egui::Response,
    edit: &mut LineEdit,
    painter: &Painter,
    font: &FontId,
    inner: Rect,
    scroll: f32,
) -> bool {
    if resp.hovered() || resp.is_pointer_button_down_on() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
    }
    let (pressed, down, pos, now) = ui.input(|i| {
        (
            i.pointer.primary_pressed(),
            i.pointer.primary_down(),
            i.pointer.latest_pos(),
            (i.time * 1000.0) as u64,
        )
    });
    let Some(pos) = pos else {
        return false;
    };
    let origin = inner.min.x + 2.0 - scroll;
    if pressed && resp.is_pointer_button_down_on() {
        let hit = edit.hit_at(painter, font, pos.x - origin);
        edit.press(hit, ui.input(|i| i.modifiers.shift), now);
        return true;
    }
    if !down {
        edit.release();
    } else if resp.is_pointer_button_down_on() {
        let beyond = if pos.x > inner.max.x {
            Some((1, pos.x - inner.max.x))
        } else if pos.x < inner.min.x {
            Some((-1, inner.min.x - pos.x))
        } else {
            None
        };
        let hit = match beyond {
            Some((dir, dist)) => {
                ui.ctx().request_repaint();
                edit.hit_beyond(dir, 1 + (dist / 24.0) as usize)
            }
            None => edit.hit_at(painter, font, pos.x - origin),
        };
        edit.drag(hit);
    }
    false
}

/// The right-click menu of a painted field (the entries of the egui fields, see
/// [`crate::inputs::Field`]): call with the response of the field's rectangle every frame.
/// Returns whether the menu changed the text.
pub(crate) fn context_menu(resp: &egui::Response, edit: &mut LineEdit) -> bool {
    use crate::inputs::{EditAction, FieldInfo, enabled};
    let mut changed = false;
    crate::menu::context_menu(resp, |ui| {
        let r = edit.selection();
        let info = FieldInfo {
            chars: edit.text.chars().count(),
            selection: (
                edit.text[..r.start].chars().count(),
                edit.text[..r.end].chars().count(),
            ),
            password: false,
            editable: true,
            can_undo: edit.can_undo(),
        };
        for action in EditAction::ALL {
            if action == EditAction::Delete {
                ui.separator();
            }
            let b = tangram_i18n_egui::button_shortcut(action.label(), action.shortcut());
            if ui.add_enabled(enabled(action, &info), b).clicked() {
                changed |= edit.run(action);
                ui.close();
            }
        }
    });
    changed
}

impl LineEdit {
    /// Runs a menu entry; returns whether the text changed. The clipboard is the system's.
    fn run(&mut self, action: crate::inputs::EditAction) -> bool {
        use crate::inputs::EditAction;
        let clip = |s: String| {
            if let Ok(mut cb) = tangram_clipboard::Clipboard::new() {
                let _ = cb.set_text(s);
            }
        };
        match action {
            EditAction::Undo => self.undo(),
            EditAction::Cut => self.cut().map(clip).is_some(),
            EditAction::Copy => {
                let s = self.selected_text().to_owned();
                if !s.is_empty() {
                    clip(s);
                }
                false
            }
            EditAction::Paste => {
                let text = tangram_clipboard::Clipboard::new()
                    .ok()
                    .and_then(|mut cb| cb.get_text().ok());
                text.is_some_and(|t| self.insert(&t))
            }
            EditAction::Delete => {
                if self.selection().is_empty() {
                    return false;
                }
                self.record();
                self.delete_selection()
            }
            EditAction::SelectAll => {
                self.select_all();
                false
            }
        }
    }
}

/// Width of `s` in `font`.
pub(crate) fn text_width(p: &Painter, s: &str, font: &FontId) -> f32 {
    if s.is_empty() {
        return 0.0;
    }
    p.layout_no_wrap_t(Text::data(s), font.clone(), Color32::WHITE)
        .size()
        .x
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Key, Modifiers};

    const NONE: Modifiers = Modifiers::NONE;
    const SHIFT: Modifiers = Modifiers::SHIFT;
    const CTRL: Modifiers = Modifiers::CTRL;

    #[test]
    fn typing_replaces_the_initial_selection() {
        let mut e = LineEdit::new("C:\\Users");
        assert_eq!(e.selected_text(), "C:\\Users");
        e.insert("D:");
        assert_eq!(e.text(), "D:");
        assert_eq!(e.cursor(), 2);
        assert!(e.selection().is_empty());
    }

    #[test]
    fn rename_selects_the_stem() {
        let mut e = LineEdit::with_selection("bericht.txt", 0, 7);
        assert_eq!(e.selected_text(), "bericht");
        e.insert("notiz");
        assert_eq!(e.text(), "notiz.txt");
    }

    #[test]
    fn cursor_keys_and_deleting() {
        let mut e = LineEdit::new("abc");
        assert_eq!(e.key(Key::End, NONE), EditOutcome::Moved);
        assert_eq!(e.key(Key::ArrowLeft, NONE), EditOutcome::Moved);
        e.insert("X");
        assert_eq!(e.text(), "abXc");
        assert_eq!(e.key(Key::Backspace, NONE), EditOutcome::Changed);
        assert_eq!(e.text(), "abc");
        e.key(Key::Home, NONE);
        assert_eq!(e.key(Key::Delete, NONE), EditOutcome::Changed);
        assert_eq!(e.text(), "bc");
        // Nothing left of the cursor: no change.
        assert_eq!(e.key(Key::Backspace, NONE), EditOutcome::Moved);
        assert_eq!(e.key(Key::Enter, NONE), EditOutcome::Submit);
        assert_eq!(e.key(Key::Escape, NONE), EditOutcome::Cancel);
        assert_eq!(e.key(Key::F5, NONE), EditOutcome::Ignored);
    }

    #[test]
    fn shift_selects_and_ctrl_jumps_words() {
        let mut e = LineEdit::new("foo bar.baz");
        e.key(Key::End, NONE);
        e.key(Key::ArrowLeft, CTRL);
        assert_eq!(e.cursor(), 8);
        // Ctrl+Shift+Arrow is the block navigation (factory): the field leaves it to the app.
        assert_eq!(e.key(Key::ArrowLeft, CTRL | SHIFT), EditOutcome::Ignored);
        assert_eq!(e.selected_text(), "");
        e.key_any(Key::ArrowLeft, CTRL | SHIFT);
        assert_eq!(e.selected_text(), "bar.");
        assert_eq!(e.cut().as_deref(), Some("bar."));
        assert_eq!(e.text(), "foo baz");
        e.key(Key::A, CTRL);
        assert_eq!(e.selected_text(), "foo baz");
        e.key(Key::Backspace, NONE);
        assert_eq!(e.text(), "");
    }

    #[test]
    fn multibyte_text_stays_on_char_boundaries() {
        let mut e = LineEdit::new("Größe");
        e.key(Key::End, NONE);
        e.key(Key::ArrowLeft, NONE);
        e.key(Key::ArrowLeft, NONE);
        e.key(Key::ArrowLeft, NONE);
        e.key(Key::Backspace, NONE);
        assert_eq!(e.text(), "Göße");
        let e2 = LineEdit::with_selection("äb", 0, 1);
        assert_eq!(e2.selected_text(), "");
    }

    #[test]
    fn undo_and_redo_go_back_and_forth() {
        let mut e = LineEdit::new("abc");
        e.key(Key::End, NONE);
        e.insert("d");
        e.key(Key::Backspace, NONE);
        assert_eq!(e.text(), "abc");
        assert_eq!(e.key(Key::Z, CTRL), EditOutcome::Changed);
        assert_eq!(e.text(), "abcd");
        assert_eq!(e.key(Key::Z, CTRL), EditOutcome::Changed);
        assert_eq!(e.text(), "abc");
        assert_eq!(e.key(Key::Y, CTRL), EditOutcome::Changed);
        assert_eq!(e.text(), "abcd");
        // A new change drops what was undone.
        e.insert("e");
        assert_eq!(e.key(Key::Y, CTRL), EditOutcome::Moved);
        // Nothing left to go back to (the field's start state is the oldest).
        while e.can_undo() {
            e.undo();
        }
        assert_eq!(e.text(), "abc");
        assert_eq!(e.key(Key::Z, CTRL), EditOutcome::Moved);
    }

    #[test]
    fn insert_drops_line_breaks() {
        let mut e = LineEdit::default();
        assert!(e.insert("a\r\nb\t"));
        assert_eq!(e.text(), "ab");
        assert!(!e.insert("\n"));
    }

    /// A hit at char boundary `i` of a text of 10 px wide characters.
    fn hit(e: &LineEdit, px: f32) -> Hit {
        let chars: Vec<usize> = e.text.char_indices().map(|(i, _)| i).collect();
        let n = (px / 10.0).round() as usize;
        let u = (px / 10.0).floor() as usize;
        Hit {
            near: chars.get(n).copied().unwrap_or(e.text.len()),
            under: chars.get(u).copied().unwrap_or(e.text.len()),
            x: px,
        }
    }

    #[test]
    fn press_and_drag_select_characters() {
        let mut e = LineEdit::new("hello world");
        e.press(hit(&e, 20.0), false, 1000);
        assert!(e.selection().is_empty());
        assert_eq!(e.cursor(), 2);
        e.drag(hit(&e, 70.0));
        assert_eq!(e.selected_text(), "llo w");
        // Back past the start of the press.
        e.drag(hit(&e, 0.0));
        assert_eq!(e.selected_text(), "he");
        e.release();
        e.drag(hit(&e, 100.0));
        assert_eq!(e.selected_text(), "he", "no drag without a press");
    }

    #[test]
    fn shift_click_extends() {
        let mut e = LineEdit::new("hello world");
        e.press(hit(&e, 30.0), false, 1000);
        e.release();
        e.press(hit(&e, 80.0), true, 5000);
        assert_eq!(e.selected_text(), "lo wo");
        e.release();
        e.press(hit(&e, 10.0), true, 9000);
        assert_eq!(e.selected_text(), "el");
    }

    #[test]
    fn double_click_selects_the_word_and_drags_by_words() {
        let mut e = LineEdit::new("foo bar.baz qux");
        e.press(hit(&e, 45.0), false, 1000);
        e.release();
        e.press(hit(&e, 45.0), false, 1200);
        assert_eq!(e.selected_text(), "bar");
        e.drag(hit(&e, 125.0));
        assert_eq!(e.selected_text(), "bar.baz qux");
        e.drag(hit(&e, 85.0));
        assert_eq!(e.selected_text(), "bar.baz");
        // Before the first word: the word start and the end of the pressed word.
        e.drag(hit(&e, 5.0));
        assert_eq!(e.selected_text(), "foo bar");
        e.release();
        // A separator run is a word too.
        let mut e = LineEdit::new("foo  bar");
        e.press(hit(&e, 35.0), false, 0);
        e.press(hit(&e, 35.0), false, 100);
        assert_eq!(e.selected_text(), "  ");
    }

    #[test]
    fn triple_click_selects_all_and_the_fourth_starts_again() {
        let mut e = LineEdit::new("foo bar");
        for (i, t) in [0u64, 100, 200].into_iter().enumerate() {
            e.press(hit(&e, 15.0), false, t);
            e.release();
            let want = ["", "foo", "foo bar"][i];
            assert_eq!(e.selected_text(), want);
        }
        e.press(hit(&e, 15.0), false, 300);
        assert_eq!(e.selected_text(), "");
        assert_eq!(e.cursor(), 2);
    }

    #[test]
    fn slow_or_distant_second_click_is_a_single_click() {
        let mut e = LineEdit::new("foo bar");
        e.press(hit(&e, 15.0), false, 0);
        e.press(hit(&e, 15.0), false, 2000);
        assert_eq!(e.selected_text(), "");
        e.press(hit(&e, 55.0), false, 2100);
        assert_eq!(e.selected_text(), "");
    }

    #[test]
    fn words_with_umlauts_and_wide_characters() {
        let mut e = LineEdit::new("Größe 日本語 ok");
        let at = |e: &LineEdit, c: usize| {
            let i = e
                .text
                .char_indices()
                .nth(c)
                .map_or(e.text.len(), |(i, _)| i);
            Hit {
                near: i,
                under: i,
                x: c as f32 * 10.0,
            }
        };
        e.press(at(&e, 2), false, 0);
        e.press(at(&e, 2), false, 50);
        assert_eq!(e.selected_text(), "Größe");
        e.release();
        e.press(at(&e, 7), false, 5000);
        e.press(at(&e, 7), false, 5050);
        assert_eq!(e.selected_text(), "日本語");
        // Drag to the end: the cursor stays on character boundaries.
        e.drag(at(&e, 20));
        assert_eq!(e.selected_text(), "日本語 ok");
    }

    #[test]
    fn drag_beyond_the_field_steps_on() {
        let mut e = LineEdit::new("abcdef");
        e.press(
            Hit {
                near: 2,
                under: 2,
                x: 20.0,
            },
            false,
            0,
        );
        let h = e.hit_beyond(1, 2);
        e.drag(h);
        assert_eq!(e.selected_text(), "cd");
        let h = e.hit_beyond(1, 99);
        e.drag(h);
        assert_eq!(e.selected_text(), "cdef");
        let h = e.hit_beyond(-1, 99);
        e.drag(h);
        assert_eq!(e.selected_text(), "ab");
    }
}
