//! Error / warning type shared by all loaders, plus helpers to locate lines in TOML sources.

use std::fmt;
use std::path::{Path, PathBuf};

use tangram_i18n::{Lang, Text, t};

/// A problem found while loading or changing a configuration file.
///
/// Used both for errors (the file is rejected) and warnings (the file is used, but something was
/// ignored). The UI shows [`ConfigIssue::text`] (resolved when drawn, so it follows a language switch);
/// `Display` is the English text, for log files.
#[derive(Debug, Clone)]
pub struct ConfigIssue {
    /// File the problem belongs to (empty for problems without a file).
    pub file: PathBuf,
    /// 1-based line, if known.
    pub line: Option<usize>,
    /// 1-based column, if known.
    pub column: Option<usize>,
    /// Understandable description, without file and position.
    pub message: Text,
}

impl ConfigIssue {
    /// Creates an issue without position.
    pub fn new(file: impl Into<PathBuf>, message: Text) -> Self {
        Self {
            file: file.into(),
            line: None,
            column: None,
            message,
        }
    }

    /// Creates an issue at a line.
    pub fn at_line(file: impl Into<PathBuf>, line: Option<usize>, message: Text) -> Self {
        Self {
            file: file.into(),
            line,
            column: None,
            message,
        }
    }

    /// The message with file and position (`file, line 3, column 7: …`), for the UI.
    pub fn text(&self) -> Text {
        let file = Text::data(self.file.display().to_string());
        let message = self.message.clone();
        match (self.line, self.column) {
            (Some(line), Some(column)) => {
                t::config_issue::at_line_column(column, file, line, message)
            }
            (Some(line), None) => t::config_issue::at_line(file, line, message),
            _ if self.file.as_os_str().is_empty() => message,
            _ => t::config_issue::in_file(file, message),
        }
    }
}

/// English, for log files; the UI uses [`ConfigIssue::text`].
impl fmt::Display for ConfigIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text().resolve_in(Lang::En))
    }
}

impl std::error::Error for ConfigIssue {}

/// Converts a byte offset into a 1-based (line, column) pair.
pub(crate) fn line_col(src: &str, offset: usize) -> (usize, usize) {
    let mut end = offset.min(src.len());
    while !src.is_char_boundary(end) {
        end -= 1;
    }
    let before = &src[..end];
    let line = before.matches('\n').count() + 1;
    let col = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
    (line, col)
}

fn split_dotted(header: &str) -> Vec<String> {
    header
        .split('.')
        .map(|p| p.trim().trim_matches('"').trim_matches('\'').to_string())
        .collect()
}

/// Finds the 1-based line of `path` (sections followed by the key) in a TOML source.
///
/// Falls back to the line of the section header if the key itself is not found. This is a
/// line-based heuristic that works for normal, hand-written settings files.
pub(crate) fn find_key_line(src: &str, path: &[&str]) -> Option<usize> {
    let (key, section) = path.split_last()?;
    let mut current: Vec<String> = Vec::new();
    let mut header_line = None;
    let same = |cur: &[String], want: &[&str]| {
        cur.len() == want.len() && cur.iter().zip(want).all(|(a, b)| a == b)
    };
    for (i, line) in src.lines().enumerate() {
        let t = line.trim();
        if t.starts_with('#') || t.is_empty() {
            continue;
        }
        if t.starts_with('[') {
            let inner = t
                .trim_start_matches('[')
                .split(']')
                .next()
                .unwrap_or_default();
            current = split_dotted(inner);
            if same(&current, path) && header_line.is_none() {
                header_line = Some(i + 1);
            }
            continue;
        }
        if same(&current, section)
            && let Some(k) = t.split('=').next()
            && k.trim().trim_matches('"').trim_matches('\'') == *key
        {
            return Some(i + 1);
        }
    }
    header_line
}

/// Reads a file, mapping I/O errors to an issue.
pub(crate) fn read_file(path: &Path) -> Result<String, ConfigIssue> {
    std::fs::read_to_string(path)
        .map(|s| match s.strip_prefix('\u{feff}') {
            Some(rest) => rest.to_owned(),
            None => s,
        })
        .map_err(|e| read_error(path, &e))
}

/// The issue "file cannot be read".
pub(crate) fn read_error(path: &Path, e: &std::io::Error) -> ConfigIssue {
    ConfigIssue::new(path, t::config_issue::cannot_read(e))
}

/// The issue "syntax error" at a byte offset of `src` (TOML parse errors; `detail` is the English text of the
/// parser).
pub(crate) fn syntax_error(
    file: &Path,
    src: &str,
    offset: Option<usize>,
    detail: impl fmt::Display,
) -> ConfigIssue {
    let (line, column) = offset.map_or((None, None), |o| {
        let (l, c) = line_col(src, o);
        (Some(l), Some(c))
    });
    ConfigIssue {
        file: file.to_path_buf(),
        line,
        column,
        message: t::config_issue::syntax_error(detail),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_and_column() {
        assert_eq!(line_col("ab\ncd", 4), (2, 2));
        assert_eq!(line_col("ab", 99), (1, 3));
    }

    #[test]
    fn finds_keys_and_headers() {
        let src = "# c\n[terminal]\nfont_size = 1\n\n[shell]\n[[shell.profiles]]\nid = \"x\"\n[keybindings]\n\"tab:new\" = []\n";
        assert_eq!(find_key_line(src, &["terminal", "font_size"]), Some(3));
        assert_eq!(find_key_line(src, &["shell", "profiles", "id"]), Some(7));
        assert_eq!(find_key_line(src, &["keybindings", "tab:new"]), Some(9));
        assert_eq!(find_key_line(src, &["terminal", "missing"]), None);
        assert_eq!(find_key_line(src, &["shell"]), Some(5));
    }
}
