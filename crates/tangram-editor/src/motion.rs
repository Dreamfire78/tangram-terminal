//! Cursor motions and line helpers on a rope (no UI): word boundaries, line ranges, smart Home.
//! All positions are char indices.

use std::borrow::Cow;
use std::ops::Range;

use ropey::Rope;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Class {
    Space,
    Word,
    Punct,
    Newline,
}

fn class(c: char) -> Class {
    if c == '\n' {
        Class::Newline
    } else if c.is_whitespace() {
        Class::Space
    } else if c.is_alphanumeric() || c == '_' {
        Class::Word
    } else {
        Class::Punct
    }
}

/// Text of line `line` without its line break.
pub fn line_text(rope: &Rope, line: usize) -> Cow<'_, str> {
    if line >= rope.len_lines() {
        return Cow::Borrowed("");
    }
    let slice = rope.line(line);
    let n = slice.len_chars();
    let slice = if n > 0 && slice.char(n - 1) == '\n' {
        slice.slice(..n - 1)
    } else {
        slice
    };
    slice.into()
}

/// Number of chars of line `line` without its line break.
pub fn line_len(rope: &Rope, line: usize) -> usize {
    if line >= rope.len_lines() {
        return 0;
    }
    let slice = rope.line(line);
    let n = slice.len_chars();
    if n > 0 && slice.char(n - 1) == '\n' {
        n - 1
    } else {
        n
    }
}

/// Char range of line `line` without its line break.
pub fn line_range(rope: &Rope, line: usize) -> Range<usize> {
    let start = rope.line_to_char(line.min(rope.len_lines()));
    start..start + line_len(rope, line)
}

/// Char range of line `line` including its line break (whole-line selection).
pub fn full_line_range(rope: &Rope, line: usize) -> Range<usize> {
    let start = rope.line_to_char(line.min(rope.len_lines()));
    let end = if line + 1 < rope.len_lines() {
        rope.line_to_char(line + 1)
    } else {
        rope.len_chars()
    };
    start..end
}

/// (line, column in chars) of `pos`.
pub fn line_col(rope: &Rope, pos: usize) -> (usize, usize) {
    let pos = pos.min(rope.len_chars());
    let line = rope.char_to_line(pos);
    (line, pos - rope.line_to_char(line))
}

/// Ctrl+Left: start of the previous word (stops at line breaks).
pub fn word_left(rope: &Rope, pos: usize) -> usize {
    let mut p = pos.min(rope.len_chars());
    if p == 0 {
        return 0;
    }
    if class(rope.char(p - 1)) == Class::Newline {
        return p - 1;
    }
    while p > 0 && class(rope.char(p - 1)) == Class::Space {
        p -= 1;
    }
    if p == 0 {
        return 0;
    }
    let c = class(rope.char(p - 1));
    if c == Class::Newline {
        return p;
    }
    while p > 0 && class(rope.char(p - 1)) == c {
        p -= 1;
    }
    p
}

/// Ctrl+Right: end of the next word (stops at line breaks).
pub fn word_right(rope: &Rope, pos: usize) -> usize {
    let len = rope.len_chars();
    let mut p = pos.min(len);
    if p == len {
        return len;
    }
    if class(rope.char(p)) == Class::Newline {
        return p + 1;
    }
    while p < len && class(rope.char(p)) == Class::Space {
        p += 1;
    }
    if p == len {
        return len;
    }
    let c = class(rope.char(p));
    if c == Class::Newline {
        return p;
    }
    while p < len && class(rope.char(p)) == c {
        p += 1;
    }
    p
}

/// The word (or run of spaces / punctuation) at `pos`, for double click.
pub fn word_at(rope: &Rope, pos: usize) -> Range<usize> {
    let len = rope.len_chars();
    let pos = pos.min(len);
    // Prefer the char right of the position; at a line end or text end use the one left of it.
    let probe = if pos < len && class(rope.char(pos)) != Class::Newline {
        pos
    } else if pos > 0 && class(rope.char(pos - 1)) != Class::Newline {
        pos - 1
    } else {
        return pos..pos;
    };
    let c = class(rope.char(probe));
    let mut start = probe;
    while start > 0 && class(rope.char(start - 1)) == c {
        start -= 1;
    }
    let mut end = probe + 1;
    while end < len && class(rope.char(end)) == c {
        end += 1;
    }
    start..end
}

/// Leading whitespace (spaces and tabs) of `line`.
pub fn leading_ws(line: &str) -> &str {
    let end = line
        .char_indices()
        .find(|&(_, c)| c != ' ' && c != '\t')
        .map_or(line.len(), |(i, _)| i);
    &line[..end]
}

/// Home: first non-blank char of the line, or the line start when already there.
pub fn smart_home(rope: &Rope, pos: usize) -> usize {
    let (line, col) = line_col(rope, pos);
    let start = rope.line_to_char(line);
    let indent = leading_ws(&line_text(rope, line)).chars().count();
    if col == indent { start } else { start + indent }
}

/// Lines touched by `sel`; a selection ending at a line start does not include that line.
pub fn selected_lines(rope: &Rope, sel: Range<usize>) -> Range<usize> {
    let first = rope.char_to_line(sel.start.min(rope.len_chars()));
    let mut last = rope.char_to_line(sel.end.min(rope.len_chars()));
    if last > first && rope.line_to_char(last) == sel.end {
        last -= 1;
    }
    first..last + 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_motion() {
        let r = Rope::from_str("foo bar_1(x)\n  baz");
        assert_eq!(word_right(&r, 0), 3);
        assert_eq!(word_right(&r, 3), 9);
        assert_eq!(word_right(&r, 9), 10);
        assert_eq!(word_right(&r, 12), 13);
        assert_eq!(word_right(&r, 13), 18);
        assert_eq!(word_left(&r, 18), 15);
        assert_eq!(word_left(&r, 15), 13);
        assert_eq!(word_left(&r, 13), 12);
        assert_eq!(word_left(&r, 12), 11);
        assert_eq!(word_left(&r, 9), 4);
        assert_eq!(word_left(&r, 4), 0);
        assert_eq!(word_left(&r, 0), 0);
        assert_eq!(word_right(&r, 18), 18);
    }

    #[test]
    fn word_motion_unicode() {
        let r = Rope::from_str("größe 測試 x");
        assert_eq!(word_right(&r, 0), 5);
        assert_eq!(word_right(&r, 5), 8);
        assert_eq!(word_left(&r, 8), 6);
    }

    #[test]
    fn word_at_pos() {
        let r = Rope::from_str("let foo_bar = 1;\nx");
        assert_eq!(word_at(&r, 5), 4..11);
        assert_eq!(word_at(&r, 4), 4..11);
        assert_eq!(word_at(&r, 11), 11..12);
        // At the line end: the word left of it.
        assert_eq!(word_at(&r, 16), 15..16);
        assert_eq!(word_at(&r, 18), 17..18);
        let empty = Rope::from_str("\n\n");
        assert_eq!(word_at(&empty, 1), 1..1);
    }

    #[test]
    fn line_helpers() {
        let r = Rope::from_str("ab\r\ncd\nlast");
        assert_eq!(line_text(&r, 0), "ab\r");
        assert_eq!(line_len(&r, 1), 2);
        assert_eq!(line_text(&r, 2), "last");
        assert_eq!(line_text(&r, 9), "");
        assert_eq!(line_range(&r, 1), 4..6);
        assert_eq!(full_line_range(&r, 1), 4..7);
        assert_eq!(full_line_range(&r, 2), 7..11);
        assert_eq!(line_col(&r, 8), (2, 1));
        assert_eq!(line_col(&r, 99), (2, 4));
    }

    #[test]
    fn smart_home_toggles() {
        let r = Rope::from_str("x\n    let a;");
        assert_eq!(smart_home(&r, 10), 6);
        assert_eq!(smart_home(&r, 6), 2);
        assert_eq!(smart_home(&r, 2), 6);
        assert_eq!(leading_ws("\t  x"), "\t  ");
        assert_eq!(leading_ws("   "), "   ");
    }

    #[test]
    fn selection_ending_at_line_start_excludes_line() {
        let r = Rope::from_str("a\nb\nc\n");
        assert_eq!(selected_lines(&r, 0..4), 0..2);
        assert_eq!(selected_lines(&r, 0..5), 0..3);
        assert_eq!(selected_lines(&r, 2..2), 1..2);
    }
}
