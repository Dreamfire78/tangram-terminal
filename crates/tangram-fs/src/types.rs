//! Plain data types shared by all file-system implementations.

use std::time::SystemTime;

/// Kind of a directory entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EntryKind {
    File,
    Dir,
    /// Symbolic link (see `Entry::link_target` / `Entry::target_is_dir`).
    Symlink,
    /// Anything else (device, socket, ...).
    Other,
}

/// Unix permission details (`None` on Windows).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnixPermissions {
    /// Permission bits, e.g. `0o755`.
    pub mode: u32,
    /// Text form such as `rwxr-xr-x`.
    pub text: String,
    pub owner: String,
    pub group: String,
}

/// One directory entry or the result of `stat`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// File name without directory.
    pub name: String,
    /// Full path as passed in/normalized.
    pub path: String,
    pub kind: EntryKind,
    /// Size in bytes (0 for directories).
    pub size: u64,
    pub modified: Option<SystemTime>,
    /// Windows: Hidden or System attribute; Unix: name starts with a dot.
    pub hidden: bool,
    /// Windows read-only attribute / no write permission for the user.
    pub read_only: bool,
    /// Link target as stored in the link (only for `Symlink`).
    pub link_target: Option<String>,
    /// For links: the target is a directory (follows the link). For `Dir`: true.
    pub target_is_dir: bool,
    /// Unix only.
    pub permissions: Option<UnixPermissions>,
}

impl Entry {
    /// True for directories and links pointing to directories (what "open" navigates into).
    pub fn is_dir_like(&self) -> bool {
        self.kind == EntryKind::Dir || (self.kind == EntryKind::Symlink && self.target_is_dir)
    }

    /// Lower-case extension without dot, empty if none.
    pub fn extension(&self) -> String {
        match self.name.rfind('.') {
            Some(i) if i > 0 => self.name[i + 1..].to_lowercase(),
            _ => String::new(),
        }
    }
}

/// Text encoding of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Encoding {
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
    /// UTF-16 LE detected by heuristic (no BOM in the file); saved without a BOM again.
    Utf16LeNoBom,
    /// UTF-16 BE detected by heuristic (no BOM in the file); saved without a BOM again.
    Utf16BeNoBom,
    /// Windows-1252 (Western European): the guess for text that is neither UTF-8 nor UTF-16. A superset of the
    /// printable part of ISO-8859-1; its five undefined bytes map to U+0081/U+008D/U+008F/U+0090/U+009D.
    Windows1252,
    /// ISO-8859-1 (Latin-1): every byte is the code point of the same number.
    Iso8859_1,
    /// ISO-8859-15 (Latin-9): ISO-8859-1 with eight positions changed (e.g. the euro sign at 0xA4).
    Iso8859_15,
}

impl Encoding {
    pub fn label(self) -> &'static str {
        match self {
            Encoding::Utf8 => "UTF-8",
            Encoding::Utf8Bom => "UTF-8 with BOM",
            Encoding::Utf16Le => "UTF-16 LE",
            Encoding::Utf16Be => "UTF-16 BE",
            Encoding::Utf16LeNoBom => "UTF-16 LE without BOM",
            Encoding::Utf16BeNoBom => "UTF-16 BE without BOM",
            Encoding::Windows1252 => "Windows-1252",
            Encoding::Iso8859_1 => "ISO-8859-1",
            Encoding::Iso8859_15 => "ISO-8859-15",
        }
    }

    /// A single-byte encoding (not Unicode): not every character can be written in it.
    pub fn is_single_byte(self) -> bool {
        matches!(
            self,
            Encoding::Windows1252 | Encoding::Iso8859_1 | Encoding::Iso8859_15
        )
    }
}

/// Line ending style of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LineEnding {
    Lf,
    Crlf,
    /// Both styles occur; saving normalizes to the more frequent one.
    Mixed,
}

impl LineEnding {
    pub fn label(self) -> &'static str {
        match self {
            LineEnding::Lf => "LF",
            LineEnding::Crlf => "CRLF",
            LineEnding::Mixed => "mixed",
        }
    }
}

/// Encoding and line ending of a text file; passed back unchanged when saving.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextFormat {
    pub encoding: Encoding,
    pub line_ending: LineEnding,
    /// Style used when saving (CRLF or LF). For `Mixed`: the more frequent one.
    pub save_crlf: bool,
    /// A file that is not text, opened anyway ([`crate::decode_raw`]): NUL and CR bytes are the control pictures
    /// U+2400 (␀) and U+240D (␍) in the text and are written back as NUL and CR, so unchanged bytes stay the same.
    pub raw: bool,
}

impl Default for TextFormat {
    fn default() -> Self {
        Self {
            encoding: Encoding::Utf8,
            line_ending: LineEnding::Lf,
            save_crlf: false,
            raw: false,
        }
    }
}

/// Metadata captured at read time (for conflict detection and the read-only flag).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileInfo {
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub read_only: bool,
}

/// Result of reading a file for the editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileContent {
    /// Decoded text, line endings normalized to `\n`.
    Text {
        text: String,
        format: TextFormat,
        info: FileInfo,
    },
    /// Not text: contains NUL bytes, is not valid UTF-8/UTF-16 after a BOM, or does not look like text.
    Binary { info: FileInfo },
}

/// Kind of a change reported by the watcher.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    Created,
    Modified,
    Removed,
    Renamed,
    /// Unspecific change (rescan the directory).
    Other,
}

/// A change in a watched directory or file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FsEvent {
    pub kind: ChangeKind,
    pub paths: Vec<String>,
}
