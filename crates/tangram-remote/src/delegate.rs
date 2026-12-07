//! File system and system data of a connection's target that stay valid across helper starts: every call takes
//! the current helper connection of its [`HelperKey`] (the login user's or one as another user; starting
//! it if needed) and forwards to `tangram_proto::RemoteFs` / `RemoteSystem`.

use std::sync::mpsc::Sender;
use std::time::SystemTime;

use tangram_fs::{
    Appended, Chunk, Entry, ErrorKind, FileContent, FileInfo, FileReader, FileSystem, FileWriter,
    FollowEvent, FollowHandle, FollowOptions, FsError, FsEvent, PathStyle, TextFormat, WatchHandle,
    WriteOptions,
};
use tangram_proto::{RemoteFs, RemoteSystem};
use tangram_sys::{
    DiskUsage, ProcessInfo, Signal, SysError, SystemSample, SystemSource, TreeReport,
};

use crate::hub::{Blocked, HelperKey, Helpers};
use crate::state::HelperState;

/// Error kinds for a state that keeps the helper from working: waiting may help (`Disconnected`), or not
/// without the user (`Unsupported`).
pub(crate) fn waiting_helps(state: &HelperState) -> bool {
    !matches!(
        state,
        HelperState::Off | HelperState::Unsupported(_) | HelperState::NeedsInstall { .. }
    )
}

fn fs_error(b: Blocked, path: &str) -> FsError {
    let kind = if b.waiting_helps {
        ErrorKind::Disconnected
    } else {
        ErrorKind::Unsupported
    };
    FsError::new(kind, path, b.text)
}

fn sys_error(b: Blocked) -> SysError {
    let kind = if b.waiting_helps {
        tangram_sys::ErrorKind::Disconnected
    } else {
        tangram_sys::ErrorKind::Unsupported
    };
    SysError::new(kind, b.text)
}

/// `tangram_fs::FileSystem` of a connection's target (see [`Helpers::file_system`]).
pub(crate) struct HelperFs {
    helpers: Helpers,
    key: HelperKey,
}

impl HelperFs {
    pub fn new(helpers: Helpers, key: HelperKey) -> Self {
        Self { helpers, key }
    }

    fn remote(&self, path: &str) -> tangram_fs::Result<RemoteFs> {
        self.helpers
            .connection_of(&self.key, self.helpers.start_wait())
            .map(RemoteFs::new)
            .map_err(|b| fs_error(b, path))
    }
}

impl FileSystem for HelperFs {
    fn normalize(&self, input: &str, base: Option<&str>) -> tangram_fs::Result<String> {
        let home = self.helpers.home_of(&self.key);
        PathStyle::Posix.normalize(input, base, home.as_deref())
    }

    fn home_dir(&self) -> Option<String> {
        self.helpers.home_of(&self.key)
    }

    fn path_style(&self) -> PathStyle {
        // Only Linux targets get a helper.
        PathStyle::Posix
    }

    fn is_local(&self) -> bool {
        false
    }

    fn list_dir(&self, path: &str) -> tangram_fs::Result<Vec<Entry>> {
        self.remote(path)?.list_dir(path)
    }

    fn stat(&self, path: &str) -> tangram_fs::Result<Entry> {
        self.remote(path)?.stat(path)
    }

    fn create_dir(&self, path: &str) -> tangram_fs::Result<()> {
        self.remote(path)?.create_dir(path)
    }

    fn create_file(&self, path: &str) -> tangram_fs::Result<()> {
        self.remote(path)?.create_file(path)
    }

    fn rename(&self, from: &str, to: &str) -> tangram_fs::Result<()> {
        self.remote(from)?.rename(from, to)
    }

    fn trash(&self, path: &str) -> tangram_fs::Result<()> {
        self.remote(path)?.trash(path)
    }

    fn remove(&self, path: &str) -> tangram_fs::Result<()> {
        self.remote(path)?.remove(path)
    }

    fn file_info(&self, path: &str) -> tangram_fs::Result<FileInfo> {
        self.remote(path)?.file_info(path)
    }

    fn read_file(&self, path: &str, max_bytes: u64) -> tangram_fs::Result<FileContent> {
        self.remote(path)?.read_file(path, max_bytes)
    }

    fn read_file_as(
        &self,
        path: &str,
        max_bytes: u64,
        encoding: tangram_fs::Encoding,
        raw: bool,
    ) -> tangram_fs::Result<FileContent> {
        self.remote(path)?
            .read_file_as(path, max_bytes, encoding, raw)
    }

    fn read_bytes(&self, path: &str, max_bytes: u64) -> tangram_fs::Result<Vec<u8>> {
        self.remote(path)?.read_bytes(path, max_bytes)
    }

    fn read_range(&self, path: &str, offset: u64, max_len: u64) -> tangram_fs::Result<Vec<u8>> {
        self.remote(path)?.read_range(path, offset, max_len)
    }

    // A reader or writer keeps the connection it was opened on: a new helper (reconnect) has no stream or
    // temporary file of the old one, so the transfer fails with `Disconnected` instead of mixing them.
    fn open_read(&self, path: &str) -> tangram_fs::Result<Box<dyn FileReader>> {
        self.remote(path)?.open_read(path)
    }

    fn open_write(
        &self,
        path: &str,
        opts: &WriteOptions,
    ) -> tangram_fs::Result<Box<dyn FileWriter>> {
        self.remote(path)?.open_write(path, opts)
    }

    fn write_file(
        &self,
        path: &str,
        text: &str,
        format: TextFormat,
        expected_modified: Option<SystemTime>,
    ) -> tangram_fs::Result<FileInfo> {
        self.remote(path)?
            .write_file(path, text, format, expected_modified)
    }

    fn watch(&self, path: &str, tx: Sender<FsEvent>) -> tangram_fs::Result<WatchHandle> {
        self.remote(path)?.watch(path, tx)
    }

    fn read_tail(&self, path: &str, max_lines: usize, max_bytes: u64) -> tangram_fs::Result<Chunk> {
        self.remote(path)?.read_tail(path, max_lines, max_bytes)
    }

    fn read_appended(
        &self,
        path: &str,
        offset: u64,
        max_bytes: u64,
    ) -> tangram_fs::Result<Appended> {
        self.remote(path)?.read_appended(path, offset, max_bytes)
    }

    fn follow(
        &self,
        path: &str,
        opts: FollowOptions,
        tx: Sender<FollowEvent>,
    ) -> tangram_fs::Result<FollowHandle> {
        self.remote(path)?.follow(path, opts, tx)
    }
}

/// `tangram_sys::SystemSource` of a connection's target (see [`Helpers::system`]).
pub(crate) struct HelperSys {
    helpers: Helpers,
    key: HelperKey,
}

impl HelperSys {
    pub fn new(helpers: Helpers, key: HelperKey) -> Self {
        Self { helpers, key }
    }

    fn remote(&self) -> tangram_sys::Result<RemoteSystem> {
        let conn = self
            .helpers
            .connection_of(&self.key, self.helpers.start_wait())
            .map_err(sys_error)?;
        RemoteSystem::new(conn)
    }
}

impl SystemSource for HelperSys {
    fn sample(&self) -> tangram_sys::Result<SystemSample> {
        self.remote()?.sample()
    }

    fn processes(&self) -> tangram_sys::Result<Vec<ProcessInfo>> {
        self.remote()?.processes()
    }

    fn terminate(&self, pid: u32, signal: Signal) -> tangram_sys::Result<()> {
        self.remote()?.terminate(pid, signal)
    }

    fn terminate_tree(&self, pid: u32, signal: Signal) -> tangram_sys::Result<TreeReport> {
        self.remote()?.terminate_tree(pid, signal)
    }

    fn disks(&self) -> tangram_sys::Result<Vec<DiskUsage>> {
        self.remote()?.disks()
    }
}
