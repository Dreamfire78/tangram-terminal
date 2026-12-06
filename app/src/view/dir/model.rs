//! State of a directory listing without drawing or file access: the entries in sort order,
//! the visible rows (hidden files, filter), selection, keyboard cursor, back/forward history
//! and jumping to a name by typing. The selection and the cursor are kept by name, so they
//! survive reloading the directory.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use tangram_fs::{Entry, PathStyle, SortKey, SortOptions, compare_entries};
use tangram_i18n::Text;
use tangram_layout::{BlockSpec, DEFAULT_ZOOM_PERCENT, DirSort, Source};

/// Typed characters within this time form one prefix ("pro" jumps to "projekte").
pub(crate) const TYPE_AHEAD: Duration = Duration::from_millis(1000);

/// An entry with the texts of its columns (made in the worker thread, resolved in the language of the
/// moment when drawn).
#[derive(Debug, Clone)]
pub(crate) struct Row {
    pub entry: Entry,
    pub size: Text,
    pub modified: Text,
    pub kind: Text,
    /// Lower-case name for filtering and type-ahead.
    pub lower: String,
}

impl Row {
    pub fn new(entry: Entry) -> Self {
        Self {
            size: super::format::size_cell(&entry),
            modified: super::format::modified_cell(entry.modified),
            kind: super::format::kind_cell(&entry),
            lower: entry.name.to_lowercase(),
            entry,
        }
    }
}

pub(crate) fn sort_key(s: DirSort) -> SortKey {
    match s {
        DirSort::Name => SortKey::Name,
        DirSort::Size => SortKey::Size,
        DirSort::Modified => SortKey::Modified,
        DirSort::Kind => SortKey::Kind,
    }
}

/// Path rules of the folder's file system; the host's rules unless set.
#[derive(Debug, Clone, Copy)]
struct Style(PathStyle);

impl Default for Style {
    fn default() -> Self {
        Self(PathStyle::host())
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct DirModel {
    style: Style,
    path: String,
    rows: Vec<Row>,
    /// Indices into `rows` that are shown (hidden files and filter applied), in order.
    visible: Vec<usize>,
    pub sort: DirSort,
    pub descending: bool,
    pub show_hidden: bool,
    filter: String,
    selected: BTreeSet<String>,
    /// Entry with the keyboard cursor.
    cursor: Option<String>,
    /// Start of a Shift range.
    anchor: Option<String>,
    history: Vec<String>,
    pos: usize,
    /// Entry to put the cursor on once the listing arrives (the folder we came up from).
    pending_select: Option<String>,
    typed: String,
    typed_at: Option<Instant>,
    /// The cursor moved: the view scrolls it into sight.
    pub reveal: bool,
    /// Block zoom in percent.
    pub zoom: u16,
}

impl DirModel {
    #[cfg(test)]
    pub fn new(path: impl Into<String>) -> Self {
        Self::with_style(path, PathStyle::host())
    }

    /// A model of a folder on a file system with the path rules `style`.
    pub fn with_style(path: impl Into<String>, style: PathStyle) -> Self {
        let path = path.into();
        Self {
            style: Style(style),
            history: vec![path.clone()],
            path,
            zoom: DEFAULT_ZOOM_PERCENT,
            ..Self::default()
        }
    }

    pub fn style(&self) -> PathStyle {
        self.style.0
    }

    /// From a stored block (path, sort, hidden files).
    pub fn from_spec(spec: &BlockSpec, fallback: &str, style: PathStyle) -> Self {
        match spec {
            BlockSpec::Directory {
                path,
                sort,
                descending,
                show_hidden,
                zoom_percent,
                ..
            } => {
                let path = if path.is_empty() { fallback } else { path };
                let mut m = Self::with_style(path, style);
                m.sort = *sort;
                m.descending = *descending;
                m.show_hidden = *show_hidden;
                m.zoom = *zoom_percent;
                m
            }
            _ => Self::with_style(fallback, style),
        }
    }

    /// What is stored for restoring; `source`: where the files are (the view knows).
    pub fn spec(&self, source: Source) -> BlockSpec {
        BlockSpec::Directory {
            path: self.path.clone(),
            sort: self.sort,
            descending: self.descending,
            show_hidden: self.show_hidden,
            source,
            zoom_percent: self.zoom,
        }
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn sort_options(&self) -> SortOptions {
        SortOptions {
            key: sort_key(self.sort),
            descending: self.descending,
            dirs_first: true,
        }
    }

    // ----- navigation ------------------------------------------------------------------------

    /// Goes to `path` (a new history entry). Returns `false` if it is the current folder.
    pub fn navigate(&mut self, path: &str) -> bool {
        if path == self.path {
            return false;
        }
        self.history.truncate(self.pos + 1);
        self.history.push(path.to_owned());
        self.pos = self.history.len() - 1;
        self.enter(path.to_owned());
        true
    }

    fn enter(&mut self, path: String) {
        self.path = path;
        self.rows.clear();
        self.visible.clear();
        self.selected.clear();
        self.cursor = None;
        self.anchor = None;
        self.filter.clear();
        self.pending_select = None;
        self.typed.clear();
    }

    /// One folder up; the folder we came from gets the cursor. `None` at the root.
    pub fn up(&mut self) -> Option<String> {
        let parent = self
            .style()
            .parent(&self.path)
            .filter(|p| *p != self.path)?;
        let from = self.style().file_name(&self.path);
        self.navigate(&parent);
        self.pending_select = from;
        Some(parent)
    }

    pub fn can_back(&self) -> bool {
        self.pos > 0
    }

    pub fn can_forward(&self) -> bool {
        self.pos + 1 < self.history.len()
    }

    /// Back in the history; the folder we left gets the cursor if it is inside.
    pub fn back(&mut self) -> Option<String> {
        if !self.can_back() {
            return None;
        }
        let from = self.path.clone();
        self.pos -= 1;
        let to = self.history[self.pos].clone();
        self.enter(to.clone());
        self.pending_select = self.style().child_of(&to, &from);
        Some(to)
    }

    pub fn forward(&mut self) -> Option<String> {
        if !self.can_forward() {
            return None;
        }
        self.pos += 1;
        let to = self.history[self.pos].clone();
        self.enter(to.clone());
        Some(to)
    }

    // ----- entries ---------------------------------------------------------------------------

    /// New listing of the current folder (first load or reload). Selection and cursor stay on
    /// the same names; a cursor whose entry is gone moves to the row where it was.
    pub fn set_rows(&mut self, mut rows: Vec<Row>) {
        let old_row = self.cursor_row();
        // Files still being transferred appear under their name only when complete.
        rows.retain(|r| !tangram_fs::transfer::is_part_name(&r.entry.name));
        let opts = self.sort_options();
        rows.sort_by(|a, b| compare_entries(&a.entry, &b.entry, opts));
        self.rows = rows;
        self.update_visible();
        let names: BTreeSet<&str> = self.rows.iter().map(|r| r.entry.name.as_str()).collect();
        self.selected.retain(|n| names.contains(n.as_str()));
        if let Some(p) = self.pending_select.take()
            && names.contains(p.as_str())
        {
            self.select_only(&p);
            self.reveal = true;
            return;
        }
        if self.cursor.as_ref().is_some_and(|c| !self.is_visible(c)) {
            self.cursor = old_row
                .map(|r| r.min(self.visible.len().saturating_sub(1)))
                .and_then(|r| self.name_at(r));
        }
        if self
            .anchor
            .as_ref()
            .is_some_and(|a| !names.contains(a.as_str()))
        {
            self.anchor = self.cursor.clone();
        }
    }

    /// Number of rows shown.
    pub fn len(&self) -> usize {
        self.visible.len()
    }

    /// Number of entries in the folder (including hidden and filtered ones).
    pub fn total(&self) -> usize {
        self.rows.len()
    }

    /// Row `i` of the shown rows.
    pub fn row(&self, i: usize) -> Option<&Row> {
        self.visible.get(i).and_then(|&j| self.rows.get(j))
    }

    fn name_at(&self, i: usize) -> Option<String> {
        self.row(i).map(|r| r.entry.name.clone())
    }

    fn row_of(&self, name: &str) -> Option<usize> {
        self.visible
            .iter()
            .position(|&j| self.rows.get(j).is_some_and(|r| r.entry.name == name))
    }

    fn is_visible(&self, name: &str) -> bool {
        self.row_of(name).is_some()
    }

    /// Whether any entry has Unix permissions (the "Rechte" column is shown then).
    pub fn has_permissions(&self) -> bool {
        self.rows.iter().any(|r| r.entry.permissions.is_some())
    }

    fn update_visible(&mut self) {
        let f = self.filter.to_lowercase();
        self.visible = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| self.show_hidden || !r.entry.hidden)
            .filter(|(_, r)| f.is_empty() || r.lower.contains(&f))
            .map(|(i, _)| i)
            .collect();
    }

    // ----- sorting, hidden files, filter -----------------------------------------------------

    /// Click on a column header: the same column flips the direction, another one sorts
    /// ascending by it.
    pub fn sort_by(&mut self, key: DirSort) {
        if self.sort == key {
            self.descending = !self.descending;
        } else {
            self.sort = key;
            self.descending = false;
        }
        let opts = self.sort_options();
        self.rows
            .sort_by(|a, b| compare_entries(&a.entry, &b.entry, opts));
        self.update_visible();
        self.reveal = true;
    }

    pub fn toggle_hidden(&mut self) {
        self.show_hidden = !self.show_hidden;
        self.update_visible();
        self.drop_invisible_selection();
    }

    pub fn filter(&self) -> &str {
        &self.filter
    }

    /// Shows only entries whose name contains `text` (case-insensitive). The cursor goes to
    /// the first match if its entry is filtered out.
    pub fn set_filter(&mut self, text: &str) {
        if self.filter == text {
            return;
        }
        self.filter = text.to_owned();
        self.update_visible();
        self.drop_invisible_selection();
        if self.cursor.is_none() {
            self.cursor = self.name_at(0);
            self.anchor = self.cursor.clone();
        }
        self.reveal = true;
    }

    fn drop_invisible_selection(&mut self) {
        let shown: BTreeSet<String> = (0..self.len()).filter_map(|i| self.name_at(i)).collect();
        self.selected.retain(|n| shown.contains(n));
        if self.cursor.as_ref().is_some_and(|c| !shown.contains(c)) {
            self.cursor = None;
        }
        if self.anchor.as_ref().is_some_and(|a| !shown.contains(a)) {
            self.anchor = self.cursor.clone();
        }
    }

    // ----- selection and cursor --------------------------------------------------------------

    pub fn is_selected(&self, name: &str) -> bool {
        self.selected.contains(name)
    }

    #[cfg(test)]
    pub fn cursor_name(&self) -> Option<&str> {
        self.cursor.as_deref()
    }

    pub fn cursor_row(&self) -> Option<usize> {
        self.cursor.as_deref().and_then(|c| self.row_of(c))
    }

    pub fn cursor_entry(&self) -> Option<&Entry> {
        self.cursor_row()
            .and_then(|i| self.row(i))
            .map(|r| &r.entry)
    }

    /// Selected entries in list order (only shown ones).
    pub fn selected_entries(&self) -> Vec<&Entry> {
        (0..self.len())
            .filter_map(|i| self.row(i))
            .filter(|r| self.selected.contains(&r.entry.name))
            .map(|r| &r.entry)
            .collect()
    }

    pub fn selected_count(&self) -> usize {
        self.selected.len()
    }

    /// The entries an action works on: the selection, or the entry with the cursor.
    pub fn targets(&self) -> Vec<&Entry> {
        let s = self.selected_entries();
        if s.is_empty() {
            self.cursor_entry().into_iter().collect()
        } else {
            s
        }
    }

    /// Selects only `name` and puts the cursor on it.
    pub fn select_only(&mut self, name: &str) {
        self.selected.clear();
        self.selected.insert(name.to_owned());
        self.cursor = Some(name.to_owned());
        self.anchor = Some(name.to_owned());
        self.reveal = true;
    }

    /// Puts the cursor on `name` once the next listing arrives (after creating or renaming).
    pub fn select_after_load(&mut self, name: &str) {
        self.pending_select = Some(name.to_owned());
    }

    pub fn select_all(&mut self) {
        self.selected = (0..self.len()).filter_map(|i| self.name_at(i)).collect();
    }

    pub fn clear_selection(&mut self) {
        self.selected.clear();
    }

    /// Mouse click on row `i`: plain selects it alone, Ctrl toggles it, Shift selects the
    /// range from the anchor (Ctrl+Shift adds the range).
    pub fn click(&mut self, i: usize, ctrl: bool, shift: bool) {
        let Some(name) = self.name_at(i) else {
            self.selected.clear();
            return;
        };
        if shift {
            let anchor = self
                .anchor
                .as_deref()
                .and_then(|a| self.row_of(a))
                .unwrap_or(i);
            if !ctrl {
                self.selected.clear();
            }
            let (a, b) = (anchor.min(i), anchor.max(i));
            for j in a..=b {
                if let Some(n) = self.name_at(j) {
                    self.selected.insert(n);
                }
            }
            if self.anchor.is_none() {
                self.anchor = Some(name.clone());
            }
            self.cursor = Some(name);
        } else if ctrl {
            if !self.selected.remove(&name) {
                self.selected.insert(name.clone());
            }
            self.cursor = Some(name.clone());
            self.anchor = Some(name);
        } else {
            self.select_only(&name);
        }
        self.reveal = true;
    }

    /// Keyboard: moves the cursor by `delta` rows (clamped). Shift extends the selection from
    /// the anchor, Ctrl moves only the cursor, otherwise the new row is selected alone.
    pub fn move_cursor(&mut self, delta: isize, shift: bool, ctrl: bool) {
        let n = self.len();
        if n == 0 {
            return;
        }
        let to = match self.cursor_row() {
            None => {
                if delta < 0 {
                    n - 1
                } else {
                    0
                }
            }
            Some(r) => (r as isize + delta).clamp(0, n as isize - 1) as usize,
        };
        self.move_to(to, shift, ctrl);
    }

    /// Keyboard: cursor to row `to` (Home/End/PageUp/PageDown).
    pub fn move_to(&mut self, to: usize, shift: bool, ctrl: bool) {
        let n = self.len();
        if n == 0 {
            return;
        }
        let to = to.min(n - 1);
        if shift {
            self.click(to, false, true);
        } else if ctrl {
            self.cursor = self.name_at(to);
            self.reveal = true;
        } else if let Some(name) = self.name_at(to) {
            self.select_only(&name);
        }
    }

    /// Ctrl+Space: toggles the entry with the cursor.
    pub fn toggle_cursor(&mut self) {
        if let Some(i) = self.cursor_row() {
            self.click(i, true, false);
        }
    }

    /// Typed text jumps to the first entry starting with what was typed recently. Typing the
    /// same letter again goes to the next entry with that letter. Returns whether it found one.
    pub fn type_ahead(&mut self, text: &str, now: Instant) -> bool {
        let text = text.to_lowercase();
        if text.trim().is_empty() && self.typed.is_empty() {
            return false;
        }
        let fresh = self
            .typed_at
            .is_none_or(|t| now.saturating_duration_since(t) > TYPE_AHEAD);
        if fresh {
            self.typed.clear();
        }
        self.typed_at = Some(now);
        let repeat = !fresh && self.typed.chars().count() == 1 && self.typed == text;
        if !repeat {
            self.typed.push_str(&text);
        }
        let n = self.len();
        if n == 0 {
            return false;
        }
        // A repeated letter or a new search starts after the cursor; a longer prefix may stay.
        let start = match self.cursor_row() {
            Some(r) if repeat || self.typed.chars().count() == 1 => r + 1,
            Some(r) => r,
            None => 0,
        };
        let found = (0..n).map(|k| (start + k) % n).find(|&i| {
            self.row(i)
                .is_some_and(|r| r.lower.starts_with(&self.typed))
        });
        match found.and_then(|i| self.name_at(i)) {
            Some(name) => {
                self.select_only(&name);
                true
            }
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tangram_fs::EntryKind;

    fn row(name: &str, dir: bool, size: u64, hidden: bool) -> Row {
        Row::new(Entry {
            name: name.into(),
            path: format!("C:\\t\\{name}"),
            kind: if dir { EntryKind::Dir } else { EntryKind::File },
            size,
            modified: None,
            hidden,
            read_only: false,
            link_target: None,
            target_is_dir: dir,
            permissions: None,
        })
    }

    fn names(m: &DirModel) -> Vec<String> {
        (0..m.len())
            .map(|i| m.row(i).unwrap().entry.name.clone())
            .collect()
    }

    fn sample() -> DirModel {
        let mut m = DirModel::new("C:\\t");
        m.set_rows(vec![
            row("b10.txt", false, 5, false),
            row("b2.txt", false, 50, false),
            row("src", true, 0, false),
            row(".git", true, 0, true),
            row("alpha.md", false, 7, false),
            row("Docs", true, 0, false),
        ]);
        m
    }

    #[test]
    fn folders_first_natural_order_hidden_off() {
        let m = sample();
        assert_eq!(names(&m), ["Docs", "src", "alpha.md", "b2.txt", "b10.txt"]);
        assert_eq!(m.total(), 6);
    }

    #[test]
    fn sorting_by_column_toggles_direction() {
        let mut m = sample();
        m.sort_by(DirSort::Size);
        assert_eq!(names(&m), ["Docs", "src", "b10.txt", "alpha.md", "b2.txt"]);
        m.sort_by(DirSort::Size);
        assert!(m.descending);
        assert_eq!(names(&m), ["src", "Docs", "b2.txt", "alpha.md", "b10.txt"]);
        m.sort_by(DirSort::Name);
        assert!(!m.descending);
        assert_eq!(m.spec(Source::Local), {
            let mut s = BlockSpec::directory("C:\\t");
            if let BlockSpec::Directory { sort, .. } = &mut s {
                *sort = DirSort::Name;
            }
            s
        });
    }

    #[test]
    fn hidden_toggle_and_filter() {
        let mut m = sample();
        m.toggle_hidden();
        assert_eq!(names(&m)[0], ".git");
        m.click(0, false, false);
        m.toggle_hidden();
        assert_eq!(
            m.selected_count(),
            0,
            "a hidden entry does not stay selected"
        );
        m.set_filter("TXT");
        assert_eq!(names(&m), ["b2.txt", "b10.txt"]);
        assert_eq!(m.cursor_name(), Some("b2.txt"));
        m.set_filter("");
        assert_eq!(m.len(), 5);
    }

    #[test]
    fn click_ctrl_and_shift_selection() {
        let mut m = sample();
        m.click(1, false, false);
        assert_eq!(m.selected_entries().len(), 1);
        m.click(3, false, true);
        let sel: Vec<_> = m
            .selected_entries()
            .iter()
            .map(|e| e.name.clone())
            .collect();
        assert_eq!(sel, ["src", "alpha.md", "b2.txt"]);
        m.click(2, true, false);
        let sel: Vec<_> = m
            .selected_entries()
            .iter()
            .map(|e| e.name.clone())
            .collect();
        assert_eq!(sel, ["src", "b2.txt"]);
        m.click(0, false, false);
        assert_eq!(m.targets()[0].name, "Docs");
        m.select_all();
        assert_eq!(m.selected_count(), 5);
    }

    #[test]
    fn keyboard_moves_and_extends() {
        let mut m = sample();
        m.move_cursor(1, false, false);
        assert_eq!(
            m.cursor_name(),
            Some("Docs"),
            "first press lands on the first row"
        );
        m.move_cursor(2, false, false);
        assert_eq!(m.cursor_name(), Some("alpha.md"));
        m.move_cursor(1, true, false);
        assert_eq!(m.selected_count(), 2);
        m.move_cursor(-10, false, true);
        assert_eq!(m.cursor_name(), Some("Docs"));
        assert_eq!(m.selected_count(), 2, "Ctrl moves only the cursor");
        m.toggle_cursor();
        assert_eq!(m.selected_count(), 3);
        m.move_to(usize::MAX, false, false);
        assert_eq!(m.cursor_name(), Some("b10.txt"));
        assert_eq!(m.selected_count(), 1);
    }

    #[test]
    fn type_ahead_jumps_and_cycles() {
        let mut m = sample();
        let t0 = Instant::now();
        assert!(m.type_ahead("b", t0));
        assert_eq!(m.cursor_name(), Some("b2.txt"));
        assert!(m.type_ahead("b", t0 + Duration::from_millis(100)));
        assert_eq!(m.cursor_name(), Some("b10.txt"), "same letter: next match");
        assert!(m.type_ahead("s", t0 + Duration::from_secs(5)));
        assert_eq!(m.cursor_name(), Some("src"));
        let t1 = t0 + Duration::from_secs(10);
        assert!(m.type_ahead("a", t1));
        assert!(m.type_ahead("l", t1 + Duration::from_millis(200)));
        assert_eq!(m.cursor_name(), Some("alpha.md"));
        assert!(!m.type_ahead("z", t1 + Duration::from_millis(300)));
        assert_eq!(m.cursor_name(), Some("alpha.md"));
    }

    #[test]
    fn reload_keeps_selection_and_moves_a_lost_cursor() {
        let mut m = sample();
        m.click(3, false, false); // b2.txt
        m.click(4, true, false); // + b10.txt
        m.set_rows(vec![
            row("src", true, 0, false),
            row("Docs", true, 0, false),
            row("alpha.md", false, 7, false),
            row("b2.txt", false, 50, false),
            row("new.txt", false, 1, false),
        ]);
        assert_eq!(m.selected_count(), 1, "b10.txt is gone");
        assert!(m.is_selected("b2.txt"));
        // The cursor was on b10.txt (row 4): it stays at row 4.
        assert_eq!(m.cursor_name(), Some("new.txt"));
    }

    #[test]
    fn history_back_forward_up() {
        // Windows paths on Windows, the same folders as POSIX paths elsewhere (host path rules).
        let p = |s: &str| {
            if cfg!(windows) {
                s.to_owned()
            } else {
                s.trim_start_matches("C:").replace('\\', "/")
            }
        };
        let mut m = DirModel::new(p("C:\\a"));
        assert!(!m.navigate(&p("C:\\a")));
        assert!(m.navigate(&p("C:\\a\\b")));
        assert!(m.navigate(&p("C:\\a\\b\\c")));
        assert_eq!(m.back(), Some(p("C:\\a\\b")));
        m.set_rows(vec![row("c", true, 0, false), row("d", true, 0, false)]);
        assert_eq!(
            m.cursor_name(),
            Some("c"),
            "the folder we left gets the cursor"
        );
        assert_eq!(m.back(), Some(p("C:\\a")));
        assert!(m.back().is_none());
        assert_eq!(m.forward(), Some(p("C:\\a\\b")));
        // Navigating cuts off the forward history.
        assert!(m.navigate(&p("C:\\x")));
        assert!(!m.can_forward());
        assert_eq!(m.back(), Some(p("C:\\a\\b")));
        assert_eq!(m.up(), Some(p("C:\\a")));
        m.set_rows(vec![row("b", true, 0, false), row("z", false, 1, false)]);
        assert_eq!(m.cursor_name(), Some("b"));
        assert!(m.is_selected("b"));
        assert_eq!(m.back(), Some(p("C:\\a\\b")));
    }

    #[cfg(windows)]
    #[test]
    fn up_stops_at_the_root() {
        let mut m = DirModel::new("C:\\");
        assert!(m.up().is_none());
        let mut u = DirModel::new("\\\\server\\share\\dir");
        assert_eq!(u.up().as_deref(), Some("\\\\server\\share\\"));
    }

    /// A folder on a POSIX file system (a remote Linux target): the same on every host.
    #[test]
    fn posix_folder_navigation() {
        let mut m = DirModel::with_style("/home/u/a", PathStyle::Posix);
        assert_eq!(m.style(), PathStyle::Posix);
        assert!(m.navigate("/home/u/a/b"));
        assert_eq!(m.up().as_deref(), Some("/home/u/a"));
        assert_eq!(m.cursor_name(), None);
        m.set_rows(vec![row("b", true, 0, false), row("z", false, 1, false)]);
        assert_eq!(m.cursor_name(), Some("b"), "the folder we came from");
        assert_eq!(m.up().as_deref(), Some("/home/u"));
        assert_eq!(m.up().as_deref(), Some("/home"));
        assert_eq!(m.up().as_deref(), Some("/"));
        assert!(m.up().is_none(), "the root has no parent");
        // Back goes through the history and puts the cursor on the folder we left.
        assert_eq!(m.back().as_deref(), Some("/home"));
        assert!(m.navigate("/home/u/x"));
        assert_eq!(m.back().as_deref(), Some("/home"));
        m.set_rows(vec![row("u", true, 0, false)]);
        assert_eq!(m.cursor_name(), Some("u"), "the left folder is inside");
        // A backslash is an ordinary character: no parent split inside the name.
        let mut w = DirModel::with_style("/tmp/a\\b", PathStyle::Posix);
        assert_eq!(w.up().as_deref(), Some("/tmp"));
    }

    #[test]
    fn posix_spec_uses_the_given_style() {
        let m = DirModel::from_spec(&BlockSpec::directory(""), "/home/u", PathStyle::Posix);
        assert_eq!(m.path(), "/home/u");
        assert_eq!(m.style(), PathStyle::Posix);
        assert_eq!(m.style().join(m.path(), "x.txt"), "/home/u/x.txt");
    }

    #[test]
    fn spec_roundtrip_and_fallback() {
        let spec = BlockSpec::Directory {
            path: "C:\\t".into(),
            sort: DirSort::Kind,
            descending: true,
            show_hidden: true,
            source: Source::Local,
            zoom_percent: 130,
        };
        let m = DirModel::from_spec(&spec, "C:\\home", PathStyle::Windows);
        assert_eq!(m.spec(Source::Local), spec);
        let empty = DirModel::from_spec(&BlockSpec::directory(""), "C:\\home", PathStyle::Windows);
        assert_eq!(empty.path(), "C:\\home");
    }
}
