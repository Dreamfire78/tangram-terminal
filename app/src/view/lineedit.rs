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

    /// Puts the cursor at x position `x` (mouse click).
    pub fn click(&mut self, painter: &Painter, font: &FontId, x: f32, extend: bool) {
        let i = self.offset_at(painter, font, x);
        self.move_to(i, extend);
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

/// The right-click menu of a painted field (the entries of the egui fields, see
/// [`crate::inputs::Field`]): call with the response of the field's rectangle every frame.
/// Returns whether the menu changed the text.
pub(crate) fn context_menu(resp: &egui::Response, edit: &mut LineEdit) -> bool {
    use crate::inputs::{EditAction, FieldInfo, enabled};
    let mut changed = false;
    resp.context_menu(|ui| {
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
}
