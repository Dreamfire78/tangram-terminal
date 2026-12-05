//! Search in the terminal buffer (scrollback and screen), with the regex engine of
//! `alacritty_terminal` (lazy DFA over the grid; wrapped lines are searched as one line).
//!
//! Positions of matches are [`BufferPos`]itions: line 0 is the oldest line of the scrollback.
//! They stay valid while new output only adds lines to the history; once the history is full
//! (oldest lines are dropped) or the size changes, search again (see
//! [`Terminal::content_version`](crate::Terminal::content_version)).

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Direction, Point};
use alacritty_terminal::term::Term;
use alacritty_terminal::term::search::{RegexIter, RegexSearch};

/// What to search for.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SearchQuery {
    /// Search text (a regular expression if `regex` is set).
    pub text: String,
    /// Match upper/lower case exactly.
    pub case_sensitive: bool,
    /// `text` is a regular expression (Rust `regex` syntax) instead of plain text.
    pub regex: bool,
}

impl SearchQuery {
    /// Plain text search, ignoring case.
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            case_sensitive: false,
            regex: false,
        }
    }

    /// The pattern handed to the regex engine: escaped text (unless `regex`) behind an
    /// explicit case flag (the engine would otherwise use "smart case").
    pub fn pattern(&self) -> String {
        let flag = if self.case_sensitive { "(?-i)" } else { "(?i)" };
        if self.regex {
            format!("{flag}{}", self.text)
        } else {
            format!("{flag}{}", escape(&self.text))
        }
    }
}

/// Escapes all characters with a meaning in regular expressions.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        if "\\.+*?()|[]{}^$#&-~".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// A cell position in the whole buffer: `line` 0 is the oldest line of the scrollback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct BufferPos {
    /// Line from the top of the scrollback.
    pub line: usize,
    /// Column.
    pub col: usize,
}

impl BufferPos {
    /// A position.
    pub const fn new(line: usize, col: usize) -> Self {
        Self { line, col }
    }
}

/// One match: from `start` to `end`, both cells included.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SearchMatch {
    /// First cell.
    pub start: BufferPos,
    /// Last cell (inclusive).
    pub end: BufferPos,
}

impl SearchMatch {
    /// The parts of the match on screen as `(visible line, first column, last column)`, for
    /// highlighting. `history_size` and `display_offset` come from the snapshot (or
    /// [`Viewport`]) the highlight is drawn over.
    pub fn visible_spans(&self, view: &Viewport) -> Vec<(usize, usize, usize)> {
        let top = view.history_size.saturating_sub(view.display_offset);
        let last_col = view.columns.saturating_sub(1);
        (self.start.line..=self.end.line)
            .filter_map(|b| {
                let line = b.checked_sub(top).filter(|l| *l < view.screen_lines)?;
                let c0 = if b == self.start.line {
                    self.start.col
                } else {
                    0
                };
                let c1 = if b == self.end.line {
                    self.end.col
                } else {
                    last_col
                };
                Some((line, c0.min(last_col), c1.min(last_col)))
            })
            .collect()
    }
}

/// All matches of a search, top to bottom.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SearchResult {
    /// Matches in buffer order.
    pub matches: Vec<SearchMatch>,
    /// More matches exist than were collected (`max_matches`).
    pub truncated: bool,
}

/// The search text is not a valid regular expression (or too complex).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchError(pub String);

impl std::fmt::Display for SearchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "invalid search pattern: {}", self.0)
    }
}

impl std::error::Error for SearchError {}

/// Scroll state of the visible area.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Viewport {
    /// Lines the view is scrolled up into the history (0 = live screen).
    pub display_offset: usize,
    /// Lines in the history (scrollback) above the screen.
    pub history_size: usize,
    /// Visible lines.
    pub screen_lines: usize,
    /// Columns.
    pub columns: usize,
}

impl Viewport {
    pub(crate) fn of<T>(term: &Term<T>) -> Self {
        let grid = term.grid();
        Self {
            display_offset: grid.display_offset(),
            history_size: grid.history_size(),
            screen_lines: term.screen_lines(),
            columns: term.columns(),
        }
    }

    /// The display offset that shows buffer line `line`: unchanged if it is visible, otherwise
    /// the line is placed a third from the top.
    pub fn offset_showing(&self, line: usize) -> usize {
        let top = self.history_size.saturating_sub(self.display_offset);
        if line >= top && line < top + self.screen_lines {
            return self.display_offset;
        }
        let wanted_top = line.saturating_sub(self.screen_lines / 3);
        self.history_size
            .saturating_sub(wanted_top)
            .min(self.history_size)
    }
}

/// Finds all matches in `term`, at most `max_matches`.
pub(crate) fn find_all<T>(
    term: &Term<T>,
    query: &SearchQuery,
    max_matches: usize,
) -> Result<SearchResult, SearchError> {
    if query.text.is_empty() {
        return Ok(SearchResult::default());
    }
    let mut regex = RegexSearch::new(&query.pattern()).map_err(|e| SearchError(e.to_string()))?;
    let top = term.topmost_line();
    let start = Point::new(top, Column(0));
    let end = Point::new(term.bottommost_line(), term.last_column());
    let to_buf = |p: Point| BufferPos {
        line: usize::try_from(p.line.0 - top.0).unwrap_or(0),
        col: p.column.0,
    };
    let mut result = SearchResult::default();
    for m in RegexIter::new(start, end, Direction::Right, term, &mut regex) {
        if result.matches.len() >= max_matches {
            result.truncated = true;
            break;
        }
        result.matches.push(SearchMatch {
            start: to_buf(*m.start()),
            end: to_buf(*m.end()),
        });
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};

    use crate::terminal::GridSize;

    /// An emulator (no program) that has received `bytes` as output.
    fn test_term(rows: u16, cols: u16, bytes: &[u8]) -> (Term<VoidListener>, ()) {
        let size = GridSize {
            cols: usize::from(cols),
            lines: usize::from(rows),
        };
        let mut term = Term::new(Config::default(), &size, VoidListener);
        let mut p: Processor<StdSyncHandler> = Processor::new();
        p.advance(&mut term, bytes);
        (term, ())
    }

    fn find(bytes: &[u8], rows: u16, cols: u16, q: &SearchQuery) -> SearchResult {
        let (term, _) = test_term(rows, cols, bytes);
        find_all(&term, q, 1000).unwrap()
    }

    fn pos(m: &SearchMatch) -> ((usize, usize), (usize, usize)) {
        ((m.start.line, m.start.col), (m.end.line, m.end.col))
    }

    #[test]
    fn plain_text_ignores_case_by_default() {
        let r = find(
            b"Hello world\r\nhello again\r\nHELLO",
            5,
            20,
            &SearchQuery::plain("hello"),
        );
        let p: Vec<_> = r.matches.iter().map(pos).collect();
        assert_eq!(p, [((0, 0), (0, 4)), ((1, 0), (1, 4)), ((2, 0), (2, 4))]);
        assert!(!r.truncated);
    }

    #[test]
    fn case_sensitive_with_lower_and_upper_case() {
        let mut q = SearchQuery::plain("hello");
        q.case_sensitive = true;
        let r = find(b"Hello hello HELLO", 3, 30, &q);
        assert_eq!(
            r.matches.iter().map(pos).collect::<Vec<_>>(),
            [((0, 6), (0, 10))]
        );
        // Upper case in the text does not switch to "smart case" when insensitive.
        let r = find(b"Hello hello HELLO", 3, 30, &SearchQuery::plain("HeLLo"));
        assert_eq!(r.matches.len(), 3);
    }

    #[test]
    fn plain_text_is_escaped_regex_is_not() {
        let r = find(b"a.b axb (x) a+b", 3, 30, &SearchQuery::plain("a.b"));
        assert_eq!(r.matches.len(), 1);
        let r = find(b"a.b axb (x) a+b", 3, 30, &SearchQuery::plain("(x)"));
        assert_eq!(
            r.matches.iter().map(pos).collect::<Vec<_>>(),
            [((0, 8), (0, 10))]
        );
        let r = find(b"a.b axb (x) a+b", 3, 30, &SearchQuery::plain("a+b"));
        assert_eq!(r.matches.len(), 1);
        let q = SearchQuery {
            text: "a.b".into(),
            case_sensitive: false,
            regex: true,
        };
        let r = find(b"a.b axb (x) a+b", 3, 30, &q);
        assert_eq!(r.matches.len(), 3);
        let q = SearchQuery {
            text: r"\d+".into(),
            case_sensitive: false,
            regex: true,
        };
        let r = find(b"port 8080 and 22", 3, 30, &q);
        assert_eq!(
            r.matches.iter().map(pos).collect::<Vec<_>>(),
            [((0, 5), (0, 8)), ((0, 14), (0, 15))]
        );
    }

    #[test]
    fn invalid_regex_is_an_error_and_empty_text_finds_nothing() {
        let (term, _) = test_term(3, 20, b"abc");
        let q = SearchQuery {
            text: "(unclosed".into(),
            case_sensitive: false,
            regex: true,
        };
        assert!(find_all(&term, &q, 10).is_err());
        let r = find_all(&term, &SearchQuery::plain(""), 10).unwrap();
        assert!(r.matches.is_empty());
    }

    #[test]
    fn searches_the_scrollback_and_counts_from_its_top() {
        // 10 lines into a 3-line screen: 7 (or 8) lines end up in the history.
        let mut out = Vec::new();
        for i in 0..10 {
            out.extend_from_slice(format!("line {i}\r\n").as_bytes());
        }
        let (term, _) = test_term(3, 20, &out);
        let r = find_all(&term, &SearchQuery::plain("line 0"), 10).unwrap();
        assert_eq!(r.matches.len(), 1);
        assert_eq!(r.matches[0].start, BufferPos::new(0, 0));
        let r = find_all(&term, &SearchQuery::plain("line 9"), 10).unwrap();
        let view = Viewport::of(&term);
        assert_eq!(r.matches[0].start.line, 9);
        // On the live screen: history 8 lines (screen shows line 8, 9 and the empty last line).
        assert_eq!(view.history_size, 8);
        assert_eq!(r.matches[0].visible_spans(&view), vec![(1, 0, 5)]);
        // Line 0 is not visible until scrolled there.
        let r0 = find_all(&term, &SearchQuery::plain("line 0"), 10).unwrap();
        assert!(r0.matches[0].visible_spans(&view).is_empty());
        let off = view.offset_showing(0);
        assert_eq!(off, 8);
        let scrolled = Viewport {
            display_offset: off,
            ..view
        };
        assert_eq!(r0.matches[0].visible_spans(&scrolled), vec![(0, 0, 5)]);
    }

    #[test]
    fn wrapped_lines_match_across_the_wrap() {
        // 10 columns: "abcdefghij" fills line 0, "klm" wraps to line 1.
        let r = find(b"abcdefghijklm", 3, 10, &SearchQuery::plain("ijkl"));
        assert_eq!(r.matches.len(), 1);
        let m = r.matches[0];
        assert_eq!(pos(&m), ((0, 8), (1, 1)));
        let view = Viewport {
            display_offset: 0,
            history_size: 0,
            screen_lines: 3,
            columns: 10,
        };
        assert_eq!(m.visible_spans(&view), vec![(0, 8, 9), (1, 0, 1)]);
    }

    #[test]
    fn limit_truncates() {
        let r = {
            let (term, _) = test_term(3, 40, b"x x x x x x x x");
            find_all(&term, &SearchQuery::plain("x"), 3).unwrap()
        };
        assert_eq!(r.matches.len(), 3);
        assert!(r.truncated);
    }

    #[test]
    fn offset_showing_keeps_visible_lines() {
        let v = Viewport {
            display_offset: 0,
            history_size: 100,
            screen_lines: 30,
            columns: 80,
        };
        assert_eq!(v.offset_showing(110), 0); // on screen
        assert_eq!(v.offset_showing(100), 0);
        // Line 40 above: placed a third (10 lines) from the top -> top = 30 -> offset 70.
        assert_eq!(v.offset_showing(40), 70);
        assert_eq!(v.offset_showing(0), 100);
        assert_eq!(v.offset_showing(5), 100);
    }

    #[test]
    fn escape_covers_meta_characters() {
        assert_eq!(escape(r"a.b*c\d"), r"a\.b\*c\\d");
        assert_eq!(SearchQuery::plain("x").pattern(), "(?i)x");
        let q = SearchQuery {
            text: "X".into(),
            case_sensitive: true,
            regex: true,
        };
        assert_eq!(q.pattern(), "(?-i)X");
    }
}
