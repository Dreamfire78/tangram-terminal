//! File access behind a trait. `LocalFs` is the local implementation; the remote helper client
//! (`tangram-proto`) implements the same `FileSystem` trait. All trait methods block; `FsWorker` runs them on worker threads so the UI never waits.
//!
//! Paths are plain `&str`/`String` (not `Path`) so that a remote implementation can use the paths of another
//! operating system.

#![warn(missing_docs)]

mod error;
mod legacy;
mod local;
pub mod localtime;
#[cfg(unix)]
mod owner;
mod path;
mod sort;
mod stream;
mod style;
mod sys;
mod tail;
mod text;
pub mod transfer;
#[cfg(unix)]
mod trash_unix;
#[cfg(windows)]
mod trash_win;
mod types;
mod watch;
mod worker;

pub use error::{Cause, ErrorKind, FsError, Result};
pub use local::LocalFs;
pub use path::{join, normalize, parent};
pub use sort::{SortKey, SortOptions, compare_entries, natural_cmp, sort_entries};
pub use stream::{CHUNK, CommitOptions, FileReader, FileWriter, WriteOptions};
pub use style::{NameProblem, PathCrumb, PathStyle};
pub use sys::FileId;
pub use tail::{
    Appended, Chunk, FollowEvent, FollowHandle, FollowOptions, decode_narrow as decode_log_text,
};
pub use text::{
    Decoded, RAW_CR, RAW_NUL, Unencodable, decode, decode_as, decode_raw, encode,
    first_unencodable, looks_like_single_byte_text, unencodable,
};
#[cfg(unix)]
pub use trash_unix::trash_available;
pub use types::{
    ChangeKind, Encoding, Entry, EntryKind, FileContent, FileInfo, FsEvent, LineEnding, TextFormat,
    UnixPermissions,
};
pub use watch::WatchHandle;
pub use worker::{FsWorker, Pending};

use std::sync::mpsc::Sender;
use std::time::SystemTime;

/// File operations needed by the directory view and the editor.
pub trait FileSystem: Send + Sync {
    /// Absolute, normalized path for user input (`~`, relative to `base`, `.`/`..`, UNC). Lexical, no disk access.
    fn normalize(&self, input: &str, base: Option<&str>) -> Result<String>;
    /// The user's home directory.
    fn home_dir(&self) -> Option<String>;
    /// Path rules of this file system (`join`, `parent`, ... for its paths). Default: the host's rules; a remote
    /// file system answers with the rules of the target. Lexical, may be called on the UI thread.
    fn path_style(&self) -> PathStyle {
        PathStyle::host()
    }
    /// Whether this file system is the machine the program runs on. Host-bound actions (Explorer, default
    /// program, local trash messages) are only offered when this is `true`.
    fn is_local(&self) -> bool {
        true
    }

    /// Entries of a directory (unsorted; see `sort_entries`). Entries that vanish during listing are skipped.
    fn list_dir(&self, path: &str) -> Result<Vec<Entry>>;
    /// Metadata of one path (does not follow a final symlink).
    fn stat(&self, path: &str) -> Result<Entry>;

    /// Creates a directory; the parent must exist, fails with `AlreadyExists` if present.
    fn create_dir(&self, path: &str) -> Result<()>;
    /// Creates an empty file; fails with `AlreadyExists` if present.
    fn create_file(&self, path: &str) -> Result<()>;
    /// Rename or move within a volume; fails with `AlreadyExists` if `to` exists.
    fn rename(&self, from: &str, to: &str) -> Result<()>;
    /// Move to the trash (Windows: recycle bin with undo; Unix: freedesktop trash). **Never deletes
    /// permanently**: where no trash can take the item (network or removable drive, bin disabled or too
    /// small, other filesystem, no trash on the platform) it fails with `Unsupported` and changes nothing;
    /// the caller may then offer `remove` after its own confirmation.
    fn trash(&self, path: &str) -> Result<()>;
    /// Delete permanently (directories recursively). A symlink is removed, not its target.
    fn remove(&self, path: &str) -> Result<()>;

    /// Size and flags without reading the content (to decide before loading).
    fn file_info(&self, path: &str) -> Result<FileInfo>;
    /// Read a file for the editor, detecting the encoding ([`decode`]). `TooLarge` if bigger than `max_bytes`.
    fn read_file(&self, path: &str, max_bytes: u64) -> Result<FileContent>;
    /// Read a file for the editor in a given encoding ("Reopen with encoding", [`decode_as`]; with `raw` a file
    /// that is not text, opened anyway: [`decode_raw`]). `NotText` if the bytes are not valid in it (UTF-8/UTF-16
    /// only), `TooLarge` as `read_file`. The default answers `Unsupported` (implementations without it, e.g. an
    /// older remote helper).
    fn read_file_as(
        &self,
        path: &str,
        max_bytes: u64,
        encoding: Encoding,
        raw: bool,
    ) -> Result<FileContent> {
        let _ = (max_bytes, encoding, raw);
        Err(FsError::new(ErrorKind::Unsupported, path, "read_file_as"))
    }
    /// The raw bytes of a file (pictures). `TooLarge` if bigger than `max_bytes`. The default
    /// answers `Unsupported` (implementations without it).
    fn read_bytes(&self, path: &str, max_bytes: u64) -> Result<Vec<u8>> {
        let _ = max_bytes;
        Err(FsError::new(ErrorKind::Unsupported, path, "read_bytes"))
    }
    /// Up to `max_len` raw bytes starting at byte `offset`; fewer only at the end of the file (empty at or
    /// after the end). Used for transfers in chunks (remote helper). The default answers `Unsupported`.
    fn read_range(&self, path: &str, offset: u64, max_len: u64) -> Result<Vec<u8>> {
        let _ = (offset, max_len);
        Err(FsError::new(ErrorKind::Unsupported, path, "read_range"))
    }
    /// Read a whole file in pieces (transfers). The default answers `Unsupported`.
    fn open_read(&self, path: &str) -> Result<Box<dyn FileReader>> {
        Err(FsError::new(ErrorKind::Unsupported, path, "open_read"))
    }
    /// Start writing `path` in pieces through a temporary file next to it; nothing appears under `path` before
    /// [`FileWriter::commit`]. The parent folder must exist. The default answers `Unsupported`.
    fn open_write(&self, path: &str, opts: &WriteOptions) -> Result<Box<dyn FileWriter>> {
        let _ = opts;
        Err(FsError::new(ErrorKind::Unsupported, path, "open_write"))
    }
    /// Atomically replace/create a file (temporary file + rename), keeping encoding and line ending of `format`.
    /// `expected_modified`: the modification time seen at read time; if the file changed since, `Conflict`.
    /// `ReadOnly` for read-only files. Returns the new metadata.
    fn write_file(
        &self,
        path: &str,
        text: &str,
        format: TextFormat,
        expected_modified: Option<SystemTime>,
    ) -> Result<FileInfo>;

    /// Watch a directory or a file; dropping the handle stops it.
    fn watch(&self, path: &str, tx: Sender<FsEvent>) -> Result<WatchHandle>;

    /// Last `max_lines` lines (at most `max_bytes`) from the end of the file, without reading all of it.
    fn read_tail(&self, path: &str, max_lines: usize, max_bytes: u64) -> Result<Chunk>;
    /// Data appended after byte `offset` (at most `max_bytes`), or `Truncated` if the file got shorter.
    fn read_appended(&self, path: &str, offset: u64, max_bytes: u64) -> Result<Appended>;
    /// Follow a growing file like `tail -F` (truncation and rotation detection); see `FollowEvent`.
    fn follow(
        &self,
        path: &str,
        opts: FollowOptions,
        tx: Sender<FollowEvent>,
    ) -> Result<FollowHandle>;
}
