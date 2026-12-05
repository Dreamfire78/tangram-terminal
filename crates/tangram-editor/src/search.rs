//! Find and replace, line by line (matches do not span line breaks).
//!
//! Plain text and regular expressions both go through `regex` (plain text is escaped), with
//! optional Unicode case folding. Searching a large document is resumable: a [`FindTask`] /
//! [`CountTask`] works through the lines until a deadline and continues in the next frame, so
//! the UI never blocks on a long search.

use std::ops::Range;
use std::time::Instant;

use regex::{Regex, RegexBuilder};
use ropey::Rope;

use crate::motion::line_text;

/// Lines between deadline checks.
const CHECK_EVERY: usize = 256;
/// Limit for compiled regexes (protects against huge patterns).
const REGEX_SIZE_LIMIT: usize = 4 * 1024 * 1024;

/// What to look for.
#[derive(Clone, Debug)]
pub struct SearchQuery {
    regex: Regex,
    use_regex: bool,
}

impl SearchQuery {
    /// Compiles the query; `Err` holds the regex error message.
    pub fn new(pattern: &str, case_sensitive: bool, use_regex: bool) -> Result<Self, String> {
        let source = if use_regex {
            pattern.to_owned()
        } else {
            regex::escape(pattern)
        };
        let regex = RegexBuilder::new(&source)
            .case_insensitive(!case_sensitive)
            .size_limit(REGEX_SIZE_LIMIT)
            .build()
            .map_err(|e| match e {
                regex::Error::Syntax(s) => s.lines().last().unwrap_or("").trim().to_owned(),
                other => other.to_string(),
            })?;
        Ok(Self { regex, use_regex })
    }

    /// Non-empty matches in `line` as byte ranges.
    fn byte_matches<'a>(&'a self, line: &'a str) -> impl Iterator<Item = Range<usize>> + 'a {
        self.regex
            .find_iter(line)
            .filter(|m| !m.is_empty())
            .map(|m| m.range())
    }

    /// Non-empty matches in `line` as char ranges.
    pub fn matches_in_line(&self, line: &str) -> Vec<Range<usize>> {
        let mut out = Vec::new();
        let mut chars = 0;
        let mut at = 0;
        for r in self.byte_matches(line) {
            chars += line[at..r.start].chars().count();
            let len = line[r.clone()].chars().count();
            out.push(chars..chars + len);
            chars += len;
            at = r.end;
        }
        out
    }

    /// The replacement text for a match `text` (with `$1`, `${name}` expanded for regexes).
    pub fn expand(&self, text: &str, replacement: &str) -> String {
        if !self.use_regex {
            return replacement.to_owned();
        }
        match self.regex.captures(text) {
            Some(caps) => {
                let mut out = String::new();
                caps.expand(replacement, &mut out);
                out
            }
            None => replacement.to_owned(),
        }
    }

    /// `range` (chars) is exactly one match of the query.
    pub fn is_match_at(&self, rope: &Rope, range: Range<usize>) -> bool {
        if range.is_empty() || range.end > rope.len_chars() {
            return false;
        }
        let line = rope.char_to_line(range.start);
        if rope.char_to_line(range.end) != line {
            return false;
        }
        let start = rope.line_to_char(line);
        let col = range.start - start;
        let len = range.len();
        self.matches_in_line(&line_text(rope, line))
            .iter()
            .any(|m| m.start == col && m.len() == len)
    }
}

/// Result of a step of a resumable search.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Poll<T> {
    Ready(T),
    Pending,
}

/// Finds the next (or previous) match from a position, wrapping around the end of the text.
#[derive(Clone, Debug)]
pub struct FindTask {
    forward: bool,
    line: usize,
    col: usize,
    /// Lines visited so far (0 = the start line, after `col`; `n` = the start line again,
    /// before `col`).
    step: usize,
}

impl FindTask {
    /// Search from char position `from`: forward finds the first match starting at or after
    /// `from`, backward the last match ending at or before `from`.
    pub fn new(rope: &Rope, from: usize, forward: bool) -> Self {
        let from = from.min(rope.len_chars());
        let line = rope.char_to_line(from);
        Self {
            forward,
            line,
            col: from - rope.line_to_char(line),
            step: 0,
        }
    }

    /// Searches until `deadline`. `Ready(None)` = no match in the whole text.
    pub fn poll(
        &mut self,
        rope: &Rope,
        q: &SearchQuery,
        deadline: Instant,
    ) -> Poll<Option<Range<usize>>> {
        let n = rope.len_lines();
        while self.step <= n {
            let k = self.step;
            let line = if self.forward {
                (self.line + k) % n
            } else {
                (self.line + n * 2 - k) % n
            };
            let text = line_text(rope, line);
            let ms = q.matches_in_line(&text);
            let pick = if self.forward {
                ms.into_iter().find(|m| match k {
                    0 => m.start >= self.col,
                    _ if k == n => m.start < self.col,
                    _ => true,
                })
            } else {
                ms.into_iter().rev().find(|m| match k {
                    0 => m.end <= self.col,
                    _ if k == n => m.end > self.col,
                    _ => true,
                })
            };
            self.step += 1;
            if let Some(m) = pick {
                let start = rope.line_to_char(line);
                return Poll::Ready(Some(start + m.start..start + m.end));
            }
            if self.step.is_multiple_of(CHECK_EVERY) && Instant::now() >= deadline {
                return Poll::Pending;
            }
        }
        Poll::Ready(None)
    }
}

/// Counts all matches (up to `limit`), resumable.
#[derive(Clone, Debug)]
pub struct CountTask {
    line: usize,
    count: usize,
    limit: usize,
}

/// A finished count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MatchCount {
    pub count: usize,
    /// More matches exist than were counted.
    pub capped: bool,
}

impl CountTask {
    pub fn new(limit: usize) -> Self {
        Self {
            line: 0,
            count: 0,
            limit,
        }
    }

    pub fn poll(&mut self, rope: &Rope, q: &SearchQuery, deadline: Instant) -> Poll<MatchCount> {
        let n = rope.len_lines();
        while self.line < n {
            self.count += q.byte_matches(&line_text(rope, self.line)).count();
            self.line += 1;
            if self.count >= self.limit {
                return Poll::Ready(MatchCount {
                    count: self.limit,
                    capped: true,
                });
            }
            if self.line.is_multiple_of(CHECK_EVERY) && Instant::now() >= deadline {
                return Poll::Pending;
            }
        }
        Poll::Ready(MatchCount {
            count: self.count,
            capped: false,
        })
    }
}

/// Edits replacing every match with `replacement` (last match first, so each range is valid
/// after the previous edits).
pub fn replace_all_edits(
    rope: &Rope,
    q: &SearchQuery,
    replacement: &str,
) -> Vec<(Range<usize>, String)> {
    let mut edits = Vec::new();
    for line in 0..rope.len_lines() {
        let text = line_text(rope, line);
        let start = rope.line_to_char(line);
        let mut chars = 0;
        let mut at = 0;
        for r in q.byte_matches(&text) {
            chars += text[at..r.start].chars().count();
            let m = &text[r.clone()];
            let len = m.chars().count();
            edits.push((start + chars..start + chars + len, q.expand(m, replacement)));
            chars += len;
            at = r.end;
        }
    }
    edits.reverse();
    edits
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn q(p: &str, case: bool, re: bool) -> SearchQuery {
        SearchQuery::new(p, case, re).unwrap()
    }

    fn find(rope: &Rope, q: &SearchQuery, from: usize, forward: bool) -> Option<Range<usize>> {
        let mut t = FindTask::new(rope, from, forward);
        let far = Instant::now() + Duration::from_secs(10);
        match t.poll(rope, q, far) {
            Poll::Ready(r) => r,
            Poll::Pending => panic!("pending"),
        }
    }

    #[test]
    fn plain_case_insensitive_unicode() {
        let query = q("Straße", false, false);
        // Simple case folding: "ß" does not match "SS", but "ẞ" does.
        assert_eq!(
            query.matches_in_line("die STRASSE, die straße."),
            vec![17..23]
        );
        assert_eq!(query.matches_in_line("STRAẞE"), vec![0..6]);
        let query = q("ÄB", false, false);
        assert_eq!(query.matches_in_line("xäb ÄB"), vec![1..3, 4..6]);
        let query = q("a.b", true, false);
        assert_eq!(query.matches_in_line("axb a.b"), vec![4..7]);
    }

    #[test]
    fn case_sensitive() {
        let query = q("Foo", true, false);
        assert_eq!(query.matches_in_line("foo Foo FOO"), vec![4..7]);
    }

    #[test]
    fn regex_and_errors() {
        let query = q(r"\d+", true, true);
        assert_eq!(
            query.matches_in_line("a1 b22 c333"),
            vec![1..2, 4..6, 8..11]
        );
        // Empty matches are skipped.
        let query = q("x*", true, true);
        assert_eq!(query.matches_in_line("axxb"), vec![1..3]);
        assert!(SearchQuery::new("(", true, true).is_err());
        assert!(SearchQuery::new("(", true, false).is_ok());
    }

    #[test]
    fn find_forward_backward_and_wrap() {
        let r = Rope::from_str("one two\nthree two\nfour\n");
        let query = q("two", true, false);
        assert_eq!(find(&r, &query, 0, true), Some(4..7));
        assert_eq!(find(&r, &query, 4, true), Some(4..7));
        assert_eq!(find(&r, &query, 5, true), Some(14..17));
        // Wraps around.
        assert_eq!(find(&r, &query, 17, true), Some(4..7));
        assert_eq!(find(&r, &query, 17, false), Some(14..17));
        assert_eq!(find(&r, &query, 14, false), Some(4..7));
        assert_eq!(find(&r, &query, 4, false), Some(14..17));
        assert_eq!(find(&r, &q("zzz", true, false), 3, true), None);
    }

    #[test]
    fn single_match_found_from_anywhere() {
        let r = Rope::from_str("abc\nxyz target xyz\nend");
        let query = q("target", true, false);
        for from in 0..r.len_chars() {
            assert_eq!(find(&r, &query, from, true), Some(8..14), "fwd {from}");
            assert_eq!(find(&r, &query, from, false), Some(8..14), "back {from}");
        }
    }

    #[test]
    fn search_is_resumable() {
        let text = "x\n".repeat(10_000) + "needle\n";
        let r = Rope::from_str(&text);
        let query = q("needle", true, false);
        let mut t = FindTask::new(&r, 0, true);
        // An expired deadline still makes progress (one check interval per poll).
        let mut polls = 0;
        let found = loop {
            polls += 1;
            if let Poll::Ready(f) = t.poll(&r, &query, Instant::now()) {
                break f;
            }
        };
        assert!(polls > 1);
        assert_eq!(found, Some(20_000..20_006));
    }

    #[test]
    fn count_with_limit() {
        let r = Rope::from_str("aa a\na\n");
        let query = q("a", true, false);
        let far = Instant::now() + Duration::from_secs(10);
        assert_eq!(
            CountTask::new(100).poll(&r, &query, far),
            Poll::Ready(MatchCount {
                count: 4,
                capped: false
            })
        );
        assert_eq!(
            CountTask::new(2).poll(&r, &query, far),
            Poll::Ready(MatchCount {
                count: 2,
                capped: true
            })
        );
    }

    #[test]
    fn replace_all_with_captures() {
        let mut r = Rope::from_str("a=1, b=22\nc=3\n");
        let query = q(r"(\w)=(\d+)", true, true);
        let edits = replace_all_edits(&r, &query, "$2:$1");
        assert_eq!(edits.len(), 3);
        for (range, t) in &edits {
            r.remove(range.clone());
            r.insert(range.start, t);
        }
        assert_eq!(r.to_string(), "1:a, 22:b\n3:c\n");
        // Plain replacement does not expand `$`.
        let query = q("x", true, false);
        assert_eq!(query.expand("x", "$1"), "$1");
    }

    #[test]
    fn match_at_selection() {
        let r = Rope::from_str("foo bar\nbar");
        let query = q("bar", true, false);
        assert!(query.is_match_at(&r, 4..7));
        assert!(query.is_match_at(&r, 8..11));
        assert!(!query.is_match_at(&r, 3..7));
        assert!(!query.is_match_at(&r, 4..4));
    }
}
