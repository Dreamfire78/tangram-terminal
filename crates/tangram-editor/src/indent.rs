//! Indentation: detecting tabs vs. spaces and building indent/outdent edits for line ranges.

use std::ops::Range;

use ropey::Rope;
use tangram_i18n::{Text, t};

use crate::motion::line_text;

/// Width of a tab stop in columns.
pub const TAB_WIDTH: usize = 4;
/// Lines inspected when detecting the indentation of a document.
const DETECT_LINES: usize = 2000;

/// One level of indentation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndentUnit {
    /// A tab character.
    Tab,
    /// This many spaces.
    Spaces(usize),
}

impl Default for IndentUnit {
    fn default() -> Self {
        Self::Spaces(TAB_WIDTH)
    }
}

impl IndentUnit {
    /// The text one level inserts: a tab or the spaces.
    pub fn text(self) -> String {
        match self {
            Self::Tab => "\t".to_owned(),
            Self::Spaces(n) => " ".repeat(n),
        }
    }

    /// Columns one level takes.
    pub fn width(self) -> usize {
        match self {
            Self::Tab => TAB_WIDTH,
            Self::Spaces(n) => n,
        }
    }

    /// Name for the status bar.
    pub fn label(self) -> Text {
        match self {
            Self::Tab => t::editor::indent_tabs(),
            Self::Spaces(n) => t::editor::indent_spaces(n),
        }
    }

    /// Detects the indentation from the first lines of `rope`: tabs when more lines start with a
    /// tab, otherwise spaces with the smallest common step (2, 4 or 8; default 4).
    pub fn detect(rope: &Rope) -> Self {
        let mut tabs = 0usize;
        let mut spaces = 0usize;
        let mut counts = [0usize; 9];
        let mut prev = 0usize;
        for l in 0..rope.len_lines().min(DETECT_LINES) {
            let text = line_text(rope, l);
            if text.trim().is_empty() {
                continue;
            }
            if text.starts_with('\t') {
                tabs += 1;
                continue;
            }
            let n = text.chars().take_while(|&c| c == ' ').count();
            if n > 0 {
                spaces += 1;
            }
            let step = n.abs_diff(prev);
            if (1..=8).contains(&step) {
                counts[step] += 1;
            }
            prev = n;
        }
        if tabs > spaces {
            return Self::Tab;
        }
        if spaces == 0 {
            return Self::default();
        }
        // The most frequent indentation change, preferring the common widths.
        let best = [4usize, 2, 8]
            .into_iter()
            .max_by_key(|&w| (counts[w], usize::from(w == 4)))
            .unwrap_or(TAB_WIDTH);
        if counts[best] == 0 {
            Self::default()
        } else {
            Self::Spaces(best)
        }
    }
}

/// Visual column of char `col` in `line` (tabs advance to the next tab stop).
pub fn vcol(line: &str, col: usize) -> usize {
    line.chars().take(col).fold(0, |v, c| {
        if c == '\t' {
            v + TAB_WIDTH - v % TAB_WIDTH
        } else {
            v + 1
        }
    })
}

/// Edits inserting `unit` at the start of every non-empty line in `lines` (last line first, so
/// each range is valid after the previous edits).
pub fn indent_edits(
    rope: &Rope,
    lines: Range<usize>,
    unit: IndentUnit,
) -> Vec<(Range<usize>, String)> {
    let text = unit.text();
    let mut edits = Vec::new();
    let single = lines.len() == 1;
    for l in lines.rev() {
        if !single && line_text(rope, l).trim().is_empty() {
            continue;
        }
        let p = rope.line_to_char(l);
        edits.push((p..p, text.clone()));
    }
    edits
}

/// Edits removing one level of indentation (a tab or up to `unit.width()` spaces) from every
/// line in `lines` (last line first).
pub fn outdent_edits(
    rope: &Rope,
    lines: Range<usize>,
    unit: IndentUnit,
) -> Vec<(Range<usize>, String)> {
    let mut edits = Vec::new();
    for l in lines.rev() {
        let text = line_text(rope, l);
        let mut n = 0;
        for c in text.chars() {
            if c == '\t' {
                if n == 0 {
                    n = 1;
                }
                break;
            }
            if c != ' ' || n == unit.width() {
                break;
            }
            n += 1;
        }
        if n > 0 {
            let p = rope.line_to_char(l);
            edits.push((p..p + n, String::new()));
        }
    }
    edits
}

/// Where char position `pos` ends up after `edits` (applied in order).
pub fn map_pos(pos: usize, edits: &[(Range<usize>, String)]) -> usize {
    let mut pos = pos;
    for (r, text) in edits {
        let inserted = text.chars().count();
        if pos >= r.end {
            pos = pos - (r.end - r.start) + inserted;
        } else if pos > r.start {
            pos = r.start + inserted.min(pos - r.start);
        }
    }
    pos
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(rope: &mut Rope, edits: &[(Range<usize>, String)]) {
        for (r, t) in edits {
            rope.remove(r.clone());
            rope.insert(r.start, t);
        }
    }

    #[test]
    fn indent_and_outdent_lines() {
        let mut r = Rope::from_str("a\n\nb\n  c\n");
        let e = indent_edits(&r, 0..4, IndentUnit::Spaces(4));
        apply(&mut r, &e);
        assert_eq!(r.to_string(), "    a\n\n    b\n      c\n");
        let e = outdent_edits(&r, 0..4, IndentUnit::Spaces(4));
        apply(&mut r, &e);
        assert_eq!(r.to_string(), "a\n\nb\n  c\n");
        let e = outdent_edits(&r, 0..4, IndentUnit::Spaces(4));
        apply(&mut r, &e);
        assert_eq!(r.to_string(), "a\n\nb\nc\n");
    }

    #[test]
    fn tabs_indent_and_outdent() {
        let mut r = Rope::from_str("x\n\ty\n");
        let e = indent_edits(&r, 0..2, IndentUnit::Tab);
        apply(&mut r, &e);
        assert_eq!(r.to_string(), "\tx\n\t\ty\n");
        let e = outdent_edits(&r, 0..2, IndentUnit::Tab);
        apply(&mut r, &e);
        assert_eq!(r.to_string(), "x\n\ty\n");
    }

    #[test]
    fn detection() {
        let r = Rope::from_str("fn a() {\n    x;\n    if y {\n        z;\n    }\n}\n");
        assert_eq!(IndentUnit::detect(&r), IndentUnit::Spaces(4));
        let r = Rope::from_str("a:\n  b:\n    c: 1\n  d: 2\n");
        assert_eq!(IndentUnit::detect(&r), IndentUnit::Spaces(2));
        let r = Rope::from_str("a {\n\tb;\n\tc;\n}\n");
        assert_eq!(IndentUnit::detect(&r), IndentUnit::Tab);
        let r = Rope::from_str("plain\ntext\n");
        assert_eq!(IndentUnit::detect(&r), IndentUnit::Spaces(4));
    }

    #[test]
    fn visual_columns() {
        assert_eq!(vcol("\tx", 1), 4);
        assert_eq!(vcol("ab\tx", 3), 4);
        assert_eq!(vcol("abcd\tx", 5), 8);
        assert_eq!(vcol("abc", 2), 2);
    }

    #[test]
    fn positions_follow_edits() {
        let e = vec![(10..10, "    ".to_owned()), (2..2, "    ".to_owned())];
        assert_eq!(map_pos(0, &e), 0);
        assert_eq!(map_pos(2, &e), 6);
        assert_eq!(map_pos(12, &e), 20);
        let e = vec![(5..9, String::new())];
        assert_eq!(map_pos(7, &e), 5);
        assert_eq!(map_pos(10, &e), 6);
    }
}
