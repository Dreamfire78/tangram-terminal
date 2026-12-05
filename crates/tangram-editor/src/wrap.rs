//! Visual rows: soft line wrapping and cursor motion by rows (no UI).
//!
//! The editor font is monospace, so wrapping works on display columns: a char takes one
//! column, East Asian wide chars and most emoji two, a tab advances to the next tab stop
//! (counted from the start of the visual row). A line breaks after whitespace when possible,
//! otherwise in the middle of a word. Without wrapping every line is one row.
//!
//! Positions are char indices into the rope; `col` values are display columns within a row.

use std::borrow::Cow;

use ropey::Rope;

use crate::indent::TAB_WIDTH;

/// Longer lines are only shown (and wrapped) up to this many chars; the rest stays in the
/// text but is not drawn.
pub const MAX_DISPLAY_CHARS: usize = 100_000;

/// Columns `c` takes when it starts at display column `col` of its row.
pub fn char_cols(c: char, col: usize) -> usize {
    if c == '\t' {
        TAB_WIDTH - col % TAB_WIDTH
    } else if is_wide(c) {
        2
    } else {
        1
    }
}

/// East Asian wide / fullwidth chars and emoji (approximation without Unicode tables).
fn is_wide(c: char) -> bool {
    matches!(u32::from(c),
        0x1100..=0x115F
        | 0x2E80..=0x303E
        | 0x3041..=0x33FF
        | 0x3400..=0x4DBF
        | 0x4E00..=0x9FFF
        | 0xA000..=0xA4CF
        | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE4F
        | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6
        | 0x1F300..=0x1F64F
        | 0x1F900..=0x1F9FF
        | 0x20000..=0x3FFFD)
}

/// Display columns of `chars` laid out from the start of a row.
pub fn cols_of(chars: impl IntoIterator<Item = char>) -> usize {
    chars.into_iter().fold(0, |col, c| col + char_cols(c, col))
}

/// Char index (into the row) nearest to display column `col`, at most `max`.
fn char_at_col(chars: impl IntoIterator<Item = char>, col: usize, max: usize) -> usize {
    let mut at = 0;
    for (i, c) in chars.into_iter().enumerate() {
        if i >= max {
            return max;
        }
        let w = char_cols(c, at);
        // Past the middle of the char: the position after it is nearer.
        if col < at + w.div_ceil(2) {
            return i;
        }
        at += w;
    }
    max
}

/// Start chars of the visual rows of `line` (always begins with 0). `width`: columns per row,
/// `None` = no wrapping.
pub fn row_starts(line: &str, width: Option<usize>) -> Vec<usize> {
    let Some(width) = width else {
        return vec![0];
    };
    let width = width.max(1);
    let chars: Vec<char> = line.chars().collect();
    let mut starts = vec![0];
    let mut row_start = 0;
    let mut col = 0;
    let mut last_break: Option<usize> = None;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let w = char_cols(c, col);
        // One whitespace char may hang over the edge (a space at the row end does not wrap).
        let hangs = c.is_whitespace() && col <= width;
        if col + w > width && i > row_start && !hangs {
            let brk = match last_break {
                Some(b) if b > row_start && b <= i => b,
                _ => i,
            };
            starts.push(brk);
            row_start = brk;
            last_break = None;
            col = cols_of(chars[brk..i].iter().copied());
            if col + char_cols(c, col) > width && i > row_start {
                // The rest of the word does not fit either (only with tab stops): break here.
                starts.push(i);
                row_start = i;
                col = 0;
            }
            continue;
        }
        col += w;
        if c.is_whitespace() {
            last_break = Some(i + 1);
        }
        i += 1;
    }
    starts
}

/// Text of `line` as shown (without line break, cut at [`MAX_DISPLAY_CHARS`]).
pub fn display_line(rope: &Rope, line: usize) -> Cow<'_, str> {
    if line >= rope.len_lines() {
        return Cow::Borrowed("");
    }
    let slice = rope.line(line);
    let mut n = slice.len_chars();
    if n > 0 && slice.char(n - 1) == '\n' {
        n -= 1;
    }
    slice.slice(..n.min(MAX_DISPLAY_CHARS)).into()
}

/// A position as row of its line and display column in that row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VisualPos {
    pub line: usize,
    pub row: usize,
    pub col: usize,
}

/// Row layout of a document for a given wrap width.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wrap {
    /// Columns per row; `None` = no wrapping.
    pub width: Option<usize>,
}

impl Wrap {
    pub fn rows(&self, rope: &Rope, line: usize) -> Vec<usize> {
        if self.width.is_none() {
            return vec![0];
        }
        row_starts(&display_line(rope, line), self.width)
    }

    pub fn row_count(&self, rope: &Rope, line: usize) -> usize {
        self.rows(rope, line).len()
    }

    /// Row and column of char position `pos`. A position at a soft break belongs to the next
    /// row.
    pub fn visual(&self, rope: &Rope, pos: usize) -> VisualPos {
        let pos = pos.min(rope.len_chars());
        let line = rope.char_to_line(pos);
        let col_chars = (pos - rope.line_to_char(line)).min(MAX_DISPLAY_CHARS);
        let text = display_line(rope, line);
        let starts = row_starts(&text, self.width);
        let row = starts
            .partition_point(|&s| s <= col_chars)
            .saturating_sub(1);
        let col = cols_of(text.chars().skip(starts[row]).take(col_chars - starts[row]));
        VisualPos { line, row, col }
    }

    /// Char position nearest to display column `col` in row `row` of `line`. On a row that
    /// continues on the next row, the position stays before the soft break.
    pub fn pos_at(&self, rope: &Rope, line: usize, row: usize, col: usize) -> usize {
        let line = line.min(rope.len_lines().saturating_sub(1));
        let text = display_line(rope, line);
        let starts = row_starts(&text, self.width);
        let row = row.min(starts.len() - 1);
        let start = starts[row];
        let len = text.chars().count();
        let max = match starts.get(row + 1) {
            Some(&next) => (next - start).saturating_sub(1),
            None => len - start,
        };
        let at = char_at_col(text.chars().skip(start), col, max);
        rope.line_to_char(line) + start + at
    }

    /// Moves `rows` visual rows down (positive) or up, keeping display column `want_col`.
    /// Stops at the first / last row.
    pub fn vertical(&self, rope: &Rope, pos: usize, want_col: usize, rows: isize) -> usize {
        let v = self.visual(rope, pos);
        let (line, row) = self.step_rows(rope, v.line, v.row, rows);
        if rows < 0 && (line, row) == (v.line, v.row) && v.line == 0 && v.row == 0 {
            return 0;
        }
        if rows > 0 && (line, row) == (v.line, v.row) {
            let last = rope.len_lines().saturating_sub(1);
            if line == last && row + 1 == self.row_count(rope, line) {
                return rope.len_chars();
            }
        }
        self.pos_at(rope, line, row, want_col)
    }

    /// The row `rows` rows after (or before) `(line, row)`, clamped to the document.
    pub fn step_rows(&self, rope: &Rope, line: usize, row: usize, rows: isize) -> (usize, usize) {
        let last = rope.len_lines().saturating_sub(1);
        let (mut line, mut row) = (line.min(last), row);
        if self.width.is_none() {
            let l = line.saturating_add_signed(rows).min(last);
            return (l, 0);
        }
        let mut count = self.row_count(rope, line);
        row = row.min(count - 1);
        if rows >= 0 {
            for _ in 0..rows {
                if row + 1 < count {
                    row += 1;
                } else if line < last {
                    line += 1;
                    row = 0;
                    count = self.row_count(rope, line);
                } else {
                    break;
                }
            }
        } else {
            for _ in 0..rows.unsigned_abs() {
                if row > 0 {
                    row -= 1;
                } else if line > 0 {
                    line -= 1;
                    row = self.row_count(rope, line) - 1;
                } else {
                    break;
                }
            }
        }
        (line, row)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows_text(line: &str, width: usize) -> Vec<String> {
        let chars: Vec<char> = line.chars().collect();
        let starts = row_starts(line, Some(width));
        starts
            .iter()
            .enumerate()
            .map(|(i, &s)| {
                let e = starts.get(i + 1).copied().unwrap_or(chars.len());
                chars[s..e].iter().collect()
            })
            .collect()
    }

    #[test]
    fn widths() {
        assert_eq!(char_cols('a', 0), 1);
        assert_eq!(char_cols('\t', 0), 4);
        assert_eq!(char_cols('\t', 3), 1);
        assert_eq!(char_cols('\t', 4), 4);
        assert_eq!(char_cols('漢', 0), 2);
        assert_eq!(cols_of("a\tb".chars()), 5);
    }

    #[test]
    fn wraps_after_whitespace() {
        assert_eq!(
            rows_text("hello world foo", 8),
            vec!["hello ", "world ", "foo"]
        );
        assert_eq!(rows_text("short", 8), vec!["short"]);
        assert_eq!(rows_text("", 8), vec![""]);
        assert_eq!(row_starts("anything", None), vec![0]);
    }

    #[test]
    fn breaks_long_words() {
        assert_eq!(rows_text("abcdefghij", 4), vec!["abcd", "efgh", "ij"]);
        assert_eq!(
            rows_text("ab abcdefghij", 4),
            vec!["ab ", "abcd", "efgh", "ij"]
        );
        // Width 1 still makes progress, wide chars do not get lost.
        assert_eq!(rows_text("漢字", 1), vec!["漢", "字"]);
        assert_eq!(rows_text("a漢字", 3), vec!["a漢", "字"]);
    }

    #[test]
    fn tabs_count_to_the_next_stop() {
        // "\t" = 4 columns, then 4 chars: 8 columns fill the row exactly.
        assert_eq!(rows_text("\tabcd efg", 8), vec!["\tabcd ", "efg"]);
    }

    #[test]
    fn visual_position_and_back() {
        let rope = Rope::from_str("hello world foo\nx\n");
        let w = Wrap { width: Some(8) };
        // 'w' of "world" is char 6, first char of row 1.
        assert_eq!(
            w.visual(&rope, 6),
            VisualPos {
                line: 0,
                row: 1,
                col: 0
            }
        );
        assert_eq!(
            w.visual(&rope, 8),
            VisualPos {
                line: 0,
                row: 1,
                col: 2
            }
        );
        assert_eq!(w.pos_at(&rope, 0, 1, 2), 8);
        // Past the end of a continued row: stays before the soft break.
        assert_eq!(w.pos_at(&rope, 0, 0, 50), 5);
        // Past the end of the last row: line end.
        assert_eq!(w.pos_at(&rope, 0, 2, 50), 15);
        assert_eq!(w.visual(&rope, 15).row, 2);
        assert_eq!(w.pos_at(&rope, 1, 0, 9), 17);
    }

    #[test]
    fn vertical_motion_by_rows() {
        let rope = Rope::from_str("hello world foo\nab\nlast line");
        let wrap = Wrap { width: Some(8) };
        // From "hel|lo" (col 3) down: row 1 "wor|ld", row 2 "foo|", next line "ab|" (col 2).
        let p = wrap.vertical(&rope, 3, 3, 1);
        assert_eq!(p, 9);
        let p = wrap.vertical(&rope, p, 3, 1);
        assert_eq!(p, 15);
        let p = wrap.vertical(&rope, p, 3, 1);
        assert_eq!(p, 18);
        // Back up again with the same wanted column.
        assert_eq!(wrap.vertical(&rope, p, 3, -1), 15);
        // Up from the first row: document start; down from the last: document end.
        assert_eq!(wrap.vertical(&rope, 2, 2, -1), 0);
        let end = rope.len_chars();
        assert_eq!(wrap.vertical(&rope, end - 2, 7, 1), end);
        // Without wrapping, rows are lines.
        let nowrap = Wrap { width: None };
        assert_eq!(nowrap.vertical(&rope, 3, 3, 1), 18);
        assert_eq!(nowrap.vertical(&rope, 3, 3, 2), 22);
        assert_eq!(nowrap.step_rows(&rope, 0, 0, 100), (2, 0));
        assert_eq!(wrap.step_rows(&rope, 2, 0, -2), (0, 2));
    }

    #[test]
    fn tabs_and_columns() {
        let rope = Rope::from_str("\tx\nabcdef");
        let w = Wrap { width: None };
        assert_eq!(w.visual(&rope, 1).col, 4);
        // Column 5 (after 'x') on line 0; column 2 inside the tab snaps to its nearer edge.
        assert_eq!(w.pos_at(&rope, 0, 0, 5), 2);
        assert_eq!(w.pos_at(&rope, 0, 0, 1), 0);
        assert_eq!(w.pos_at(&rope, 0, 0, 3), 1);
        // Down from after the tab (col 4) lands on col 4 of the next line.
        assert_eq!(w.vertical(&rope, 1, 4, 1), 3 + 4);
    }
}
