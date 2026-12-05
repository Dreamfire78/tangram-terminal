//! State of the find / replace bar and the editor commands behind it.

use std::ops::Range;
use std::time::{Duration, Instant};

use ropey::Rope;

use crate::buffer::{EditKind, Selection};
use crate::editor::{Editor, Reveal};
use crate::search::{self, CountTask, FindTask, MatchCount, Poll, SearchQuery};

/// Matches counted at most (the bar shows "10000+").
pub const COUNT_LIMIT: usize = 10_000;

#[derive(Debug, Default)]
pub(crate) struct FindState {
    open: bool,
    /// The replace row is shown.
    pub replace: bool,
    pub pattern: String,
    pub replacement: String,
    pub case_sensitive: bool,
    pub use_regex: bool,
    /// Compiled `pattern` (`None` while empty, `Err` with the regex error).
    query: Option<Result<SearchQuery, String>>,
    dirty: bool,
    task: Option<FindTask>,
    count_task: Option<CountTask>,
    count: Option<MatchCount>,
    /// The last search found nothing.
    pub not_found: bool,
    /// Focus (and select the text of) the find field in the next frame.
    pub focus_field: bool,
}

impl FindState {
    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn open(&mut self, selected: Option<String>, replace: bool) {
        self.open = true;
        self.replace = replace;
        if let Some(s) = selected
            && s != self.pattern
        {
            self.pattern = s;
            self.dirty = true;
        }
        if self.query.is_none() {
            self.dirty = true;
        }
        self.focus_field = true;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.task = None;
        self.count_task = None;
    }

    /// Pattern or options changed.
    pub fn changed(&mut self) {
        self.dirty = true;
        self.not_found = false;
    }

    /// The document changed: counts are out of date.
    pub fn text_changed(&mut self) {
        self.count = None;
        self.count_task = None;
        if self.open && matches!(self.query, Some(Ok(_))) {
            self.count_task = Some(CountTask::new(COUNT_LIMIT));
        }
    }

    fn compile(&mut self) {
        if !self.dirty {
            return;
        }
        self.dirty = false;
        self.query = (!self.pattern.is_empty())
            .then(|| SearchQuery::new(&self.pattern, self.case_sensitive, self.use_regex));
        self.task = None;
        self.count = None;
        self.count_task = None;
        self.text_changed();
    }

    /// The compiled query, if valid.
    pub fn query(&mut self) -> Option<&SearchQuery> {
        self.compile();
        match &self.query {
            Some(Ok(q)) => Some(q),
            _ => None,
        }
    }

    /// The query without compiling (for drawing match marks).
    pub fn current_query(&self) -> Option<&SearchQuery> {
        match (&self.query, self.open) {
            (Some(Ok(q)), true) => Some(q),
            _ => None,
        }
    }

    pub fn error(&self) -> Option<&str> {
        match &self.query {
            Some(Err(e)) => Some(e),
            _ => None,
        }
    }

    pub fn count(&self) -> Option<MatchCount> {
        self.count
    }

    /// F3 / Shift+F3 / Enter: search from the selection in a direction.
    pub fn step(&mut self, rope: &Rope, sel: Range<usize>, forward: bool) {
        if self.query().is_none() {
            return;
        }
        let from = if forward { sel.end } else { sel.start };
        self.task = Some(FindTask::new(rope, from, forward));
    }

    /// Search as you type: from the selection start, so the current match stays selected.
    pub fn restart(&mut self, rope: &Rope, sel: Range<usize>) {
        if self.query().is_none() {
            self.task = None;
            return;
        }
        self.task = Some(FindTask::new(rope, sel.start, true));
    }

    /// Works on the running search and count until `deadline`. Returns a found match
    /// (`Some(Some(range))`), "nothing found" (`Some(None)`) or `None` (nothing finished).
    pub fn poll(&mut self, rope: &Rope, deadline: Instant) -> Option<Option<Range<usize>>> {
        self.compile();
        let Some(Ok(q)) = &self.query else {
            self.task = None;
            self.count_task = None;
            return None;
        };
        let mut result = None;
        if let Some(task) = &mut self.task
            && let Poll::Ready(found) = task.poll(rope, q, deadline)
        {
            self.task = None;
            self.not_found = found.is_none();
            result = Some(found);
        }
        if let Some(task) = &mut self.count_task
            && let Poll::Ready(c) = task.poll(rope, q, deadline)
        {
            self.count = Some(c);
            self.count_task = None;
        }
        result
    }

    /// A search or count is still running.
    pub fn busy(&self) -> bool {
        self.dirty || self.task.is_some() || self.count_task.is_some()
    }
}

impl Editor {
    /// Runs the find bar's searches for at most `budget`; returns `true` while work is left.
    pub(crate) fn find_poll(&mut self, budget: Duration) -> bool {
        let deadline = Instant::now() + budget;
        if let Some(found) = self.find.poll(&self.buf.rope, deadline)
            && let Some(r) = found
        {
            self.sel = Selection::new(r.start, r.end);
            self.want_col = None;
            self.view.reveal = Reveal::Center;
        }
        self.find.busy()
    }

    /// Next (or previous) match from the selection.
    pub(crate) fn find_next(&mut self, forward: bool) {
        self.find.step(&self.buf.rope, self.sel.range(), forward);
    }

    /// The pattern or options were edited.
    pub(crate) fn find_changed(&mut self) {
        self.find.changed();
        self.find.restart(&self.buf.rope, self.sel.range());
    }

    /// Replaces the selected match and searches the next one; without a selected match it only
    /// searches.
    pub(crate) fn replace_current(&mut self) {
        if self.is_read_only() {
            return;
        }
        let r = self.sel.range();
        let replacement = self.find.replacement.clone();
        let text = match self.find.query() {
            Some(q) if q.is_match_at(&self.buf.rope, r.clone()) => {
                let found = self.buf.rope.slice(r.clone()).to_string();
                Some(q.expand(&found, &replacement))
            }
            _ => None,
        };
        if let Some(text) = text {
            let after = Selection::caret(r.start + text.chars().count());
            self.edit(vec![(r, text)], after, EditKind::Other);
        }
        self.find_next(true);
    }

    /// Replaces every match as one undo step; returns the number of replacements.
    pub(crate) fn replace_all(&mut self) -> usize {
        if self.is_read_only() {
            return 0;
        }
        let replacement = self.find.replacement.clone();
        let Some(q) = self.find.query() else {
            return 0;
        };
        let edits = search::replace_all_edits(&self.buf.rope, q, &replacement);
        let n = edits.len();
        if n > 0 {
            // Keep the cursor roughly where it was.
            let pos = self.sel.head.min(self.buf.rope.len_chars());
            let after = Selection::caret(pos);
            self.edit(edits, after, EditKind::Other);
            let len = self.buf.rope.len_chars();
            self.sel = self.sel.clamped(len);
        }
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::{Encoding, LineEnding, PreparedText};

    fn ed(text: &str) -> Editor {
        let mut e = Editor::new("find-test");
        e.load(PreparedText::with_line_ending(
            text,
            Encoding::Utf8,
            LineEnding::Lf,
        ));
        e
    }

    fn settle(e: &mut Editor) {
        let end = Instant::now() + Duration::from_secs(10);
        while e.find_poll(Duration::from_millis(5)) {
            assert!(Instant::now() < end, "search did not finish");
        }
    }

    fn search(e: &mut Editor, pattern: &str) {
        e.open_find();
        e.find.pattern = pattern.to_owned();
        e.find_changed();
        settle(e);
    }

    #[test]
    fn search_as_you_type_then_next_and_previous() {
        let mut e = ed("Alpha beta\nalpha BETA\nalpha");
        search(&mut e, "alpha");
        assert_eq!(e.selection(), 0..5, "case-insensitive by default");
        assert_eq!(e.find.count().map(|c| c.count), Some(3));
        e.find_next(true);
        settle(&mut e);
        assert_eq!(e.selection(), 11..16);
        e.find_next(true);
        settle(&mut e);
        assert_eq!(e.selection(), 22..27);
        e.find_next(true);
        settle(&mut e);
        assert_eq!(e.selection(), 0..5, "wraps around");
        e.find_next(false);
        settle(&mut e);
        assert_eq!(e.selection(), 22..27, "backwards wraps too");
    }

    #[test]
    fn case_sensitive_and_regex_options() {
        let mut e = ed("Alpha beta\nalpha BETA\nalpha");
        e.find.case_sensitive = true;
        search(&mut e, "BETA");
        assert_eq!(e.selection(), 17..21);
        assert_eq!(e.find.count().map(|c| c.count), Some(1));
        e.find.use_regex = true;
        search(&mut e, "a(l|x)p");
        assert_eq!(e.find.count().map(|c| c.count), Some(2));
        search(&mut e, "a(");
        assert!(e.find.error().is_some());
        search(&mut e, "nothing");
        assert!(e.find.not_found);
    }

    #[test]
    fn replace_one_and_all() {
        let mut e = ed("cat dog cat\ncat");
        search(&mut e, "cat");
        e.find.replacement = "cow".into();
        e.replace_current();
        settle(&mut e);
        assert_eq!(e.buf.rope.to_string(), "cow dog cat\ncat");
        assert_eq!(e.selection(), 8..11, "next match selected");
        assert_eq!(e.replace_all(), 2);
        assert_eq!(e.buf.rope.to_string(), "cow dog cow\ncow");
        // Replace all is one undo step.
        e.undo();
        assert_eq!(e.buf.rope.to_string(), "cow dog cat\ncat");
        // Regex with groups.
        e.find.use_regex = true;
        search(&mut e, r"(\w+) (\w+)");
        e.find.replacement = "$2 $1".into();
        assert_eq!(e.replace_all(), 1);
        assert_eq!(e.buf.rope.to_string(), "dog cow cat\ncat");
    }

    #[test]
    fn replace_is_disabled_when_read_only() {
        let mut e = ed("cat");
        e.set_read_only(true);
        search(&mut e, "cat");
        e.find.replacement = "dog".into();
        e.replace_current();
        assert_eq!(e.replace_all(), 0);
        assert_eq!(e.buf.rope.to_string(), "cat");
    }

    #[test]
    fn count_follows_edits() {
        let mut e = ed("a a");
        search(&mut e, "a");
        assert_eq!(e.find.count().map(|c| c.count), Some(2));
        e.select(3..3);
        e.insert(" a", EditKind::Typing);
        assert_eq!(e.find.count(), None);
        settle(&mut e);
        assert_eq!(e.find.count().map(|c| c.count), Some(3));
    }
}
