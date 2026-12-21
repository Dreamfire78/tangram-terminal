//! Text as data: line ending and encoding of a document, preparing loaded text for the editor
//! and snapshots for saving. Reading and writing bytes is done by the caller (`tangram-fs`); the
//! editor only keeps the encoding as a property of the document.
//!
//! Internally the editor uses `\n` only. `\r\n` is turned into `\n` when text is loaded and put
//! back when a snapshot is written out. A lone `\r` is kept as a normal character.

use std::borrow::Cow;

use ropey::Rope;
use tangram_i18n::{Text, t};

/// Line ending used when the document is written out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LineEnding {
    /// Unix line break (`\n`).
    Lf,
    /// Windows line break (`\r\n`).
    CrLf,
}

impl LineEnding {
    /// The default for new documents and for text without any line break.
    pub const fn platform() -> Self {
        if cfg!(windows) { Self::CrLf } else { Self::Lf }
    }

    /// The characters of the line break.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lf => "\n",
            Self::CrLf => "\r\n",
        }
    }

    /// Short name for the status bar.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Lf => "LF",
            Self::CrLf => "CRLF",
        }
    }

    /// Both line endings, for choice lists.
    pub const ALL: [Self; 2] = [Self::Lf, Self::CrLf];
}

/// Character encoding of the file. The editor does not convert bytes; it only keeps the value so
/// the caller can write the file back the same way (or in the encoding the user picked).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Encoding {
    /// UTF-8 without a byte order mark.
    Utf8,
    /// UTF-8 with a byte order mark.
    Utf8Bom,
    /// UTF-16 little endian, with a byte order mark.
    Utf16Le,
    /// UTF-16 big endian, with a byte order mark.
    Utf16Be,
    /// UTF-16 LE without a BOM (detected by heuristic when loading).
    Utf16LeNoBom,
    /// UTF-16 BE without a BOM (detected by heuristic when loading).
    Utf16BeNoBom,
    /// Windows-1252 (Western European); the guess for text that is neither UTF-8 nor UTF-16.
    Windows1252,
    /// ISO-8859-1 (Latin-1).
    Iso8859_1,
    /// ISO-8859-15 (Latin-9, with the euro sign).
    Iso8859_15,
}

impl Encoding {
    /// Name for the status bar and menus.
    pub fn label(self) -> Text {
        match self {
            Self::Utf8 => t::editor::enc_utf8(),
            Self::Utf8Bom => t::editor::enc_utf8_bom(),
            Self::Utf16Le => t::editor::enc_utf16_le(),
            Self::Utf16Be => t::editor::enc_utf16_be(),
            Self::Utf16LeNoBom => t::editor::enc_utf16_le_nobom(),
            Self::Utf16BeNoBom => t::editor::enc_utf16_be_nobom(),
            Self::Windows1252 => t::editor::enc_windows_1252(),
            Self::Iso8859_1 => t::editor::enc_iso_8859_1(),
            Self::Iso8859_15 => t::editor::enc_iso_8859_15(),
        }
    }

    /// Encodings to save in (menu of the status bar).
    pub const ALL: [Self; 9] = [
        Self::Utf8,
        Self::Utf8Bom,
        Self::Utf16Le,
        Self::Utf16Be,
        Self::Utf16LeNoBom,
        Self::Utf16BeNoBom,
        Self::Windows1252,
        Self::Iso8859_1,
        Self::Iso8859_15,
    ];

    /// Encodings to read the file again in ("Reopen with encoding"): a BOM in the file stays with UTF-8/UTF-16.
    pub const REOPEN: [Self; 6] = [
        Self::Utf8,
        Self::Windows1252,
        Self::Iso8859_1,
        Self::Iso8859_15,
        Self::Utf16Le,
        Self::Utf16Be,
    ];
}

/// How many line breaks of each kind a text has.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LineEndingCount {
    /// Number of `\n` line breaks that are not part of a `\r\n`.
    pub lf: usize,
    /// Number of `\r\n` line breaks.
    pub crlf: usize,
}

impl LineEndingCount {
    /// The line ending most lines use; the platform default without any line break.
    pub fn majority(self) -> LineEnding {
        if self.crlf == 0 && self.lf == 0 {
            LineEnding::platform()
        } else if self.crlf > self.lf {
            LineEnding::CrLf
        } else {
            LineEnding::Lf
        }
    }

    /// Whether both kinds occur.
    pub fn is_mixed(self) -> bool {
        self.lf > 0 && self.crlf > 0
    }
}

/// Text ready to be shown in the editor. Building it costs time proportional to the text size,
/// so callers may do it on a worker thread (`PreparedText` is `Send`) and hand it to
/// [`crate::Editor::load`] afterwards.
#[derive(Clone, Debug)]
pub struct PreparedText {
    pub(crate) rope: Rope,
    pub(crate) line_ending: LineEnding,
    pub(crate) mixed: bool,
    pub(crate) encoding: Encoding,
}

impl PreparedText {
    /// Prepares `text`; the line ending is detected (majority, see [`LineEndingCount`]).
    pub fn new(text: &str, encoding: Encoding) -> Self {
        let (normal, count) = normalize(text);
        Self {
            rope: Rope::from_str(&normal),
            line_ending: count.majority(),
            mixed: count.is_mixed(),
            encoding,
        }
    }

    /// Prepares `text` with a line ending the caller already knows (e.g. detected by `tangram-fs`).
    pub fn with_line_ending(text: &str, encoding: Encoding, line_ending: LineEnding) -> Self {
        let (normal, count) = normalize(text);
        Self {
            rope: Rope::from_str(&normal),
            line_ending,
            mixed: count.is_mixed(),
            encoding,
        }
    }

    /// Line ending the text will be written with.
    pub fn line_ending(&self) -> LineEnding {
        self.line_ending
    }

    /// The text used both `\n` and `\r\n`; it is written out with [`Self::line_ending`] only.
    pub fn has_mixed_line_endings(&self) -> bool {
        self.mixed
    }

    /// Encoding the text will be written with.
    pub fn encoding(&self) -> Encoding {
        self.encoding
    }

    /// Number of lines; a trailing line break counts one more, empty line.
    pub fn len_lines(&self) -> usize {
        self.rope.len_lines()
    }
}

/// Replaces `\r\n` with `\n` and counts both kinds of line breaks. Text without `\r` is not
/// copied.
pub fn normalize(text: &str) -> (Cow<'_, str>, LineEndingCount) {
    let bytes = text.as_bytes();
    let newlines = bytes.iter().filter(|&&b| b == b'\n').count();
    if !bytes.contains(&b'\r') {
        return (
            Cow::Borrowed(text),
            LineEndingCount {
                lf: newlines,
                crlf: 0,
            },
        );
    }
    let mut out = String::with_capacity(text.len());
    let mut crlf = 0;
    let mut rest = text;
    while let Some(i) = rest.find("\r\n") {
        out.push_str(&rest[..i]);
        out.push('\n');
        rest = &rest[i + 2..];
        crlf += 1;
    }
    out.push_str(rest);
    (
        Cow::Owned(out),
        LineEndingCount {
            lf: newlines - crlf,
            crlf,
        },
    )
}

/// The document at one point in time, for saving. Cheap to create (the rope is shared) and
/// `Send`, so it can be written out on a worker thread while the user keeps typing.
#[derive(Clone, Debug)]
pub struct TextSnapshot {
    pub(crate) rope: Rope,
    pub(crate) line_ending: LineEnding,
    pub(crate) encoding: Encoding,
    /// Identifies the text state; see [`crate::Editor::mark_saved`].
    pub(crate) state: u64,
}

impl TextSnapshot {
    /// Line ending the snapshot will be written with.
    pub fn line_ending(&self) -> LineEnding {
        self.line_ending
    }

    /// Encoding the snapshot will be written with.
    pub fn encoding(&self) -> Encoding {
        self.encoding
    }

    /// The text with `\n` line breaks (as edited).
    pub fn rope(&self) -> &Rope {
        &self.rope
    }

    /// Calls `f` with consecutive pieces of the text, line breaks converted to
    /// [`Self::line_ending`]. Joining all pieces gives [`Self::to_text`].
    pub fn for_each_chunk(&self, mut f: impl FnMut(&str)) {
        for chunk in self.rope.chunks() {
            match self.line_ending {
                LineEnding::Lf => f(chunk),
                LineEnding::CrLf => {
                    let mut rest = chunk;
                    while let Some(i) = rest.find('\n') {
                        f(&rest[..i]);
                        f("\r\n");
                        rest = &rest[i + 1..];
                    }
                    if !rest.is_empty() {
                        f(rest);
                    }
                }
            }
        }
    }

    /// The whole text with line breaks converted to [`Self::line_ending`].
    pub fn to_text(&self) -> String {
        let extra = match self.line_ending {
            LineEnding::Lf => 0,
            LineEnding::CrLf => self.rope.len_lines().saturating_sub(1),
        };
        let mut out = String::with_capacity(self.rope.len_bytes() + extra);
        self.for_each_chunk(|s| out.push_str(s));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lf_text_is_not_copied() {
        let (t, c) = normalize("a\nb\n");
        assert!(matches!(t, Cow::Borrowed(_)));
        assert_eq!(c, LineEndingCount { lf: 2, crlf: 0 });
        assert_eq!(c.majority(), LineEnding::Lf);
        assert!(!c.is_mixed());
    }

    #[test]
    fn crlf_is_normalised_and_counted() {
        let (t, c) = normalize("a\r\nb\r\nc");
        assert_eq!(t, "a\nb\nc");
        assert_eq!(c, LineEndingCount { lf: 0, crlf: 2 });
        assert_eq!(c.majority(), LineEnding::CrLf);
    }

    #[test]
    fn mixed_uses_majority_and_keeps_lone_cr() {
        let (t, c) = normalize("a\r\nb\nc\r\nd\re");
        assert_eq!(t, "a\nb\nc\nd\re");
        assert_eq!(c, LineEndingCount { lf: 1, crlf: 2 });
        assert!(c.is_mixed());
        assert_eq!(c.majority(), LineEnding::CrLf);
        let p = PreparedText::new("x\ny\r\nz\n", Encoding::Utf8);
        assert_eq!(p.line_ending(), LineEnding::Lf);
        assert!(p.has_mixed_line_endings());
    }

    #[test]
    fn no_line_break_uses_platform_default() {
        let p = PreparedText::new("single line", Encoding::Utf16Le);
        assert_eq!(p.line_ending(), LineEnding::platform());
        assert_eq!(p.encoding(), Encoding::Utf16Le);
        assert_eq!(p.len_lines(), 1);
    }

    #[test]
    fn explicit_line_ending_is_kept() {
        let p = PreparedText::with_line_ending("a\nb", Encoding::Utf8Bom, LineEnding::CrLf);
        assert_eq!(p.line_ending(), LineEnding::CrLf);
        assert_eq!(p.rope.to_string(), "a\nb");
    }

    fn snapshot(text: &str, le: LineEnding) -> TextSnapshot {
        TextSnapshot {
            rope: Rope::from_str(text),
            line_ending: le,
            encoding: Encoding::Utf8,
            state: 0,
        }
    }

    #[test]
    fn snapshot_restores_line_endings() {
        let (t, _) = normalize("one\r\ntwo ä\r\n\r\nthree\rx\r\n");
        let s = snapshot(&t, LineEnding::CrLf);
        assert_eq!(s.to_text(), "one\r\ntwo ä\r\n\r\nthree\rx\r\n");
        let s = snapshot(&t, LineEnding::Lf);
        assert_eq!(s.to_text(), "one\ntwo ä\n\nthree\rx\n");
    }

    #[test]
    fn snapshot_chunks_across_rope_chunks() {
        // Large enough for several rope chunks; line breaks at chunk borders must convert too.
        let line = "abcdefghij\n";
        let text = line.repeat(5000);
        let s = snapshot(&text, LineEnding::CrLf);
        assert!(s.rope.chunks().count() > 1);
        let mut pieces = 0;
        s.for_each_chunk(|_| pieces += 1);
        assert!(pieces > 1);
        assert_eq!(s.to_text(), "abcdefghij\r\n".repeat(5000));
    }
}
