//! Text buffer (rope with `\n` line breaks) with undo/redo and a state id for "modified since
//! saved".

use std::ops::Range;
use std::time::{Duration, Instant};

use ropey::Rope;

/// Selection as char indices; `head` is where the cursor is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    pub anchor: usize,
    pub head: usize,
}

impl Selection {
    pub fn caret(pos: usize) -> Self {
        Self {
            anchor: pos,
            head: pos,
        }
    }

    pub fn new(anchor: usize, head: usize) -> Self {
        Self { anchor, head }
    }

    pub fn range(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }

    pub(crate) fn clamped(self, len: usize) -> Self {
        Self {
            anchor: self.anchor.min(len),
            head: self.head.min(len),
        }
    }
}

/// What kind of change; consecutive typing / deleting is undone as one step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditKind {
    Typing,
    Backspace,
    Delete,
    Other,
}

#[derive(Debug)]
struct Edit {
    /// Char position of the change.
    pos: usize,
    removed: String,
    inserted: String,
}

#[derive(Debug)]
struct Group {
    /// Unique per text state: a new id whenever the group changes.
    id: u64,
    kind: EditKind,
    edits: Vec<Edit>,
    before: Selection,
    after: Selection,
    time: Instant,
    /// Later typing must not merge into this group (it was redone).
    sealed: bool,
}

/// Typing pauses longer than this start a new undo step.
const COALESCE: Duration = Duration::from_millis(1000);
/// Undo steps kept; older ones are dropped.
const MAX_UNDO: usize = 10_000;

pub(crate) struct Buffer {
    pub rope: Rope,
    undo: Vec<Group>,
    redo: Vec<Group>,
    next_id: u64,
}

/// Result of applying, undoing or redoing a change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Change {
    pub sel: Selection,
    /// First line whose text changed.
    pub first_line: usize,
    /// Lines added (positive) or removed (negative).
    pub line_delta: isize,
}

impl Buffer {
    pub fn new(rope: Rope) -> Self {
        Self {
            rope,
            undo: Vec::new(),
            redo: Vec::new(),
            next_id: 1,
        }
    }

    /// Identifies the current text: equal ids mean equal text (0 = as loaded).
    pub fn state_id(&self) -> u64 {
        self.undo.last().map_or(0, |g| g.id)
    }

    fn fresh_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Applies `edits` in order (each range refers to the text after the previous edits) as one
    /// undo step (or merged into the previous one for consecutive typing).
    pub fn apply(
        &mut self,
        edits: Vec<(Range<usize>, String)>,
        before: Selection,
        after: Selection,
        kind: EditKind,
    ) -> Option<Change> {
        let lines_before = self.rope.len_lines();
        let mut recorded = Vec::with_capacity(edits.len());
        let mut first = usize::MAX;
        for (range, text) in edits {
            let len = self.rope.len_chars();
            let range = range.start.min(len)..range.end.min(len);
            if range.is_empty() && text.is_empty() {
                continue;
            }
            first = first.min(self.rope.char_to_line(range.start));
            let removed = self.rope.slice(range.clone()).to_string();
            if removed == text {
                continue;
            }
            self.rope.remove(range.clone());
            self.rope.insert(range.start, &text);
            recorded.push(Edit {
                pos: range.start,
                removed,
                inserted: text,
            });
        }
        if recorded.is_empty() {
            return None;
        }
        self.redo.clear();
        let now = Instant::now();
        let merge = match self.undo.last() {
            Some(top) => {
                kind != EditKind::Other
                    && !top.sealed
                    && top.kind == kind
                    && now.duration_since(top.time) < COALESCE
                    && recorded.len() == 1
                    && top.edits.len() == 1
                    && continues(&top.edits[0], &recorded[0], kind)
            }
            None => false,
        };
        if merge {
            let id = self.fresh_id();
            if let Some(top) = self.undo.last_mut()
                && let Some(e) = top.edits.first_mut()
            {
                let r = &recorded[0];
                match kind {
                    EditKind::Typing => e.inserted.push_str(&r.inserted),
                    EditKind::Backspace => {
                        e.removed.insert_str(0, &r.removed);
                        e.pos = r.pos;
                    }
                    EditKind::Delete => e.removed.push_str(&r.removed),
                    EditKind::Other => {}
                }
                top.id = id;
                top.after = after;
                top.time = now;
            }
        } else {
            let id = self.fresh_id();
            self.undo.push(Group {
                id,
                kind,
                edits: recorded,
                before,
                after,
                time: now,
                sealed: false,
            });
            if self.undo.len() > MAX_UNDO {
                self.undo.remove(0);
            }
        }
        Some(Change {
            sel: after,
            first_line: first,
            line_delta: self.rope.len_lines() as isize - lines_before as isize,
        })
    }

    pub fn undo(&mut self) -> Option<Change> {
        let group = self.undo.pop()?;
        let lines_before = self.rope.len_lines();
        let mut first = usize::MAX;
        for e in group.edits.iter().rev() {
            let end = e.pos + e.inserted.chars().count();
            first = first.min(self.rope.char_to_line(e.pos.min(self.rope.len_chars())));
            self.rope.remove(e.pos..end);
            self.rope.insert(e.pos, &e.removed);
        }
        let sel = group.before;
        self.redo.push(group);
        Some(Change {
            sel,
            first_line: first,
            line_delta: self.rope.len_lines() as isize - lines_before as isize,
        })
    }

    pub fn redo(&mut self) -> Option<Change> {
        let mut group = self.redo.pop()?;
        let lines_before = self.rope.len_lines();
        let mut first = usize::MAX;
        for e in &group.edits {
            let end = e.pos + e.removed.chars().count();
            first = first.min(self.rope.char_to_line(e.pos.min(self.rope.len_chars())));
            self.rope.remove(e.pos..end);
            self.rope.insert(e.pos, &e.inserted);
        }
        let sel = group.after;
        // A redone group must not merge with later typing.
        group.sealed = true;
        self.undo.push(group);
        Some(Change {
            sel,
            first_line: first,
            line_delta: self.rope.len_lines() as isize - lines_before as isize,
        })
    }
}

/// `next` directly continues `prev` (same kind), so both are undone together.
fn continues(prev: &Edit, next: &Edit, kind: EditKind) -> bool {
    match kind {
        EditKind::Typing => {
            // A new word (whitespace after non-whitespace) starts a new undo step.
            let word_break = next.inserted.starts_with(char::is_whitespace)
                && !prev.inserted.ends_with(char::is_whitespace);
            next.removed.is_empty()
                && prev.removed.is_empty()
                && next.pos == prev.pos + prev.inserted.chars().count()
                && !word_break
                && !next.inserted.contains('\n')
        }
        EditKind::Backspace => {
            next.inserted.is_empty() && next.pos + next.removed.chars().count() == prev.pos
        }
        EditKind::Delete => next.inserted.is_empty() && next.pos == prev.pos,
        EditKind::Other => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buf(text: &str) -> Buffer {
        Buffer::new(Rope::from_str(text))
    }

    fn typ(b: &mut Buffer, pos: usize, s: &str) -> Option<Change> {
        let n = s.chars().count();
        b.apply(
            vec![(pos..pos, s.to_owned())],
            Selection::caret(pos),
            Selection::caret(pos + n),
            EditKind::Typing,
        )
    }

    #[test]
    fn typing_is_one_undo_step_per_word() {
        let mut b = buf("");
        for (i, c) in "ab cd".chars().enumerate() {
            typ(&mut b, i, &c.to_string());
        }
        assert_eq!(b.rope.to_string(), "ab cd");
        b.undo();
        assert_eq!(b.rope.to_string(), "ab");
        b.undo();
        assert_eq!(b.rope.to_string(), "");
        assert!(!b.can_undo());
        b.redo();
        b.redo();
        assert_eq!(b.rope.to_string(), "ab cd");
    }

    #[test]
    fn state_id_tracks_saved_state() {
        let mut b = buf("x");
        let loaded = b.state_id();
        typ(&mut b, 1, "a");
        let s1 = b.state_id();
        assert_ne!(s1, loaded);
        // Merged typing still yields a new id (the text changed).
        typ(&mut b, 2, "b");
        let s2 = b.state_id();
        assert_ne!(s2, s1);
        b.undo();
        assert_eq!(b.state_id(), loaded);
        b.redo();
        assert_eq!(b.state_id(), s2);
    }

    #[test]
    fn backspace_and_delete_merge() {
        let mut b = buf("abcdef");
        for pos in [6, 5, 4] {
            b.apply(
                vec![(pos - 1..pos, String::new())],
                Selection::caret(pos),
                Selection::caret(pos - 1),
                EditKind::Backspace,
            );
        }
        assert_eq!(b.rope.to_string(), "abc");
        b.undo();
        assert_eq!(b.rope.to_string(), "abcdef");
        for _ in 0..2 {
            b.apply(
                vec![(0..1, String::new())],
                Selection::caret(0),
                Selection::caret(0),
                EditKind::Delete,
            );
        }
        assert_eq!(b.rope.to_string(), "cdef");
        let c = b.undo().unwrap();
        assert_eq!(b.rope.to_string(), "abcdef");
        assert_eq!(c.sel, Selection::caret(0));
    }

    #[test]
    fn multi_edit_is_one_step_and_reports_lines() {
        let mut b = buf("a\nb\nc\n");
        let c = b
            .apply(
                vec![(4..4, "    ".into()), (2..2, "    ".into())],
                Selection::new(2, 5),
                Selection::new(6, 13),
                EditKind::Other,
            )
            .unwrap();
        assert_eq!(b.rope.to_string(), "a\n    b\n    c\n");
        assert_eq!(c.first_line, 1);
        assert_eq!(c.line_delta, 0);
        let c = b.undo().unwrap();
        assert_eq!(b.rope.to_string(), "a\nb\nc\n");
        assert_eq!(c.sel, Selection::new(2, 5));
    }

    #[test]
    fn line_delta_on_newline_insert_and_remove() {
        let mut b = buf("one\ntwo");
        let c = b
            .apply(
                vec![(3..3, "\nx\ny".into())],
                Selection::caret(3),
                Selection::caret(7),
                EditKind::Other,
            )
            .unwrap();
        assert_eq!((c.first_line, c.line_delta), (0, 2));
        let c = b.undo().unwrap();
        assert_eq!((c.first_line, c.line_delta), (0, -2));
    }

    #[test]
    fn noop_edits_are_ignored() {
        let mut b = buf("abc");
        assert!(
            b.apply(
                vec![(1..2, "b".into()), (5..5, String::new())],
                Selection::caret(0),
                Selection::caret(0),
                EditKind::Other,
            )
            .is_none()
        );
        assert!(!b.can_undo());
    }

    #[test]
    fn new_edit_clears_redo() {
        let mut b = buf("");
        typ(&mut b, 0, "a");
        b.undo();
        assert!(b.can_redo());
        typ(&mut b, 0, "b");
        assert!(!b.can_redo());
        assert_eq!(b.rope.to_string(), "b");
    }
}
