//! A fake POSIX server for transfer tests (names as a Linux helper sends them) and small helpers.
#![allow(clippy::unwrap_used, clippy::expect_used, dead_code)]

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant, SystemTime};

use tangram_fs::transfer::{Phase, Summary, Transfer, TransferSpec};
use tangram_fs::{
    Appended, Chunk, Entry, EntryKind, ErrorKind, FileContent, FileInfo, FileReader, FileSystem,
    FollowEvent, FollowHandle, FollowOptions, FsError, FsEvent, LocalFs, PathStyle, Result,
    TextFormat, WatchHandle,
};

pub fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// Every file and folder below `d` (relative, `/`-separated, files with their content).
pub fn listing(d: &Path) -> Vec<String> {
    fn walk(base: &Path, d: &Path, out: &mut Vec<String>) {
        let mut v: Vec<_> = fs::read_dir(d).unwrap().map(|e| e.unwrap()).collect();
        v.sort_by_key(|e| e.file_name());
        for e in v {
            let p = e.path();
            let rel = p
                .strip_prefix(base)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if p.is_dir() {
                out.push(format!("{rel}/"));
                walk(base, &p, out);
            } else {
                out.push(format!(
                    "{rel}={}",
                    fs::read_to_string(&p).unwrap_or_default()
                ));
            }
        }
    }
    let mut out = Vec::new();
    walk(d, d, &mut out);
    out
}

pub fn run(spec: TransferSpec) -> Summary {
    let t = Transfer::start(spec, None).expect("start");
    let end = Instant::now() + Duration::from_secs(60);
    while t.snapshot().phase != Phase::Done {
        assert!(Instant::now() < end, "transfer hangs");
        assert!(t.snapshot().question.is_none(), "no conflicts expected");
        std::thread::sleep(Duration::from_millis(2));
    }
    let snap = t.snapshot();
    assert_eq!(
        snap.files_done, snap.files_total,
        "every file is accounted for"
    );
    t.join().expect("summary")
}

pub fn entry(path: &str, kind: EntryKind, size: u64) -> Entry {
    Entry {
        name: path.rsplit('/').next().unwrap_or(path).to_owned(),
        path: path.to_owned(),
        kind,
        size,
        modified: None,
        hidden: false,
        read_only: false,
        link_target: None,
        target_is_dir: kind == EntryKind::Dir,
        permissions: None,
    }
}

pub fn nope<T>(path: &str) -> Result<T> {
    Err(FsError::new(ErrorKind::Unsupported, path, "test"))
}

/// A read-only POSIX source like a remote helper: folders and files given by path, names taken as they are
/// (with `\`, `:`, `..` and everything else a Linux name may hold). With `endless`, every folder has one
/// subfolder `d`, without end (a malicious server).
#[derive(Default)]
pub struct Server {
    pub dirs: HashMap<String, Vec<String>>,
    pub files: HashMap<String, String>,
    pub endless: bool,
    /// Folders created (when used as a target).
    pub created: AtomicUsize,
}

impl Server {
    pub fn dir(&mut self, path: &str, children: &[&str]) {
        self.dirs.insert(
            path.to_owned(),
            children.iter().map(|c| format!("{path}/{c}")).collect(),
        );
    }

    pub fn file(&mut self, path: &str, content: &str) {
        self.files.insert(path.to_owned(), content.to_owned());
    }
}

pub struct Once(Option<Vec<u8>>);

impl FileReader for Once {
    fn read_chunk(&mut self) -> Result<Vec<u8>> {
        Ok(self.0.take().unwrap_or_default())
    }
}

impl FileSystem for Server {
    fn normalize(&self, input: &str, _base: Option<&str>) -> Result<String> {
        Ok(input.to_owned())
    }
    fn home_dir(&self) -> Option<String> {
        None
    }
    fn path_style(&self) -> PathStyle {
        PathStyle::Posix
    }
    fn is_local(&self) -> bool {
        false
    }
    fn list_dir(&self, path: &str) -> Result<Vec<Entry>> {
        if self.endless {
            return Ok(vec![entry(&format!("{path}/d"), EntryKind::Dir, 0)]);
        }
        let children = self
            .dirs
            .get(path)
            .ok_or_else(|| FsError::new(ErrorKind::NotFound, path, "test"))?;
        children.iter().map(|c| self.stat(c)).collect()
    }
    fn stat(&self, path: &str) -> Result<Entry> {
        if self.endless || self.dirs.contains_key(path) {
            Ok(entry(path, EntryKind::Dir, 0))
        } else if let Some(c) = self.files.get(path) {
            Ok(entry(path, EntryKind::File, c.len() as u64))
        } else {
            Err(FsError::new(ErrorKind::NotFound, path, "test"))
        }
    }
    fn open_read(&self, path: &str) -> Result<Box<dyn FileReader>> {
        let c = self
            .files
            .get(path)
            .ok_or_else(|| FsError::new(ErrorKind::NotFound, path, "test"))?;
        Ok(Box::new(Once(Some(c.as_bytes().to_vec()))))
    }
    fn create_dir(&self, _path: &str) -> Result<()> {
        self.created.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
    fn create_file(&self, path: &str) -> Result<()> {
        nope(path)
    }
    fn rename(&self, from: &str, _to: &str) -> Result<()> {
        nope(from)
    }
    fn trash(&self, path: &str) -> Result<()> {
        nope(path)
    }
    fn remove(&self, path: &str) -> Result<()> {
        nope(path)
    }
    fn file_info(&self, path: &str) -> Result<FileInfo> {
        nope(path)
    }
    fn read_file(&self, path: &str, _max: u64) -> Result<FileContent> {
        nope(path)
    }
    fn write_file(
        &self,
        path: &str,
        _text: &str,
        _format: TextFormat,
        _expected: Option<SystemTime>,
    ) -> Result<FileInfo> {
        nope(path)
    }
    fn watch(&self, path: &str, _tx: Sender<FsEvent>) -> Result<WatchHandle> {
        nope(path)
    }
    fn read_tail(&self, path: &str, _lines: usize, _max: u64) -> Result<Chunk> {
        nope(path)
    }
    fn read_appended(&self, path: &str, _off: u64, _max: u64) -> Result<Appended> {
        nope(path)
    }
    fn follow(
        &self,
        path: &str,
        _opts: FollowOptions,
        _tx: Sender<FollowEvent>,
    ) -> Result<FollowHandle> {
        nope(path)
    }
}

pub fn download(src: Server, items: &[&str], dst: &Path) -> Summary {
    run(TransferSpec {
        src: Arc::new(src),
        items: items.iter().map(|i| (*i).to_owned()).collect(),
        dst: Arc::new(LocalFs::new()),
        dst_dir: s(dst),
        rename: None,
        replace_without_asking: false,
        same_fs: false,
    })
}
