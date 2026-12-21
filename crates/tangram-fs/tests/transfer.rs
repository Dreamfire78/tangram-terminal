//! The transfer core between two local file systems: trees, conflicts, cancelling, errors.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant, SystemTime};

use tangram_fs::transfer::{
    Answer, INTO_ITSELF, Phase, Question, Summary, Transfer, TransferSpec, keep_both_name,
};
use tangram_fs::{
    Appended, Chunk, Entry, ErrorKind, FileContent, FileInfo, FileReader, FileSystem, FileWriter,
    FollowEvent, FollowHandle, FollowOptions, FsError, FsEvent, LocalFs, TextFormat, WatchHandle,
    WriteOptions,
};

fn temp(tag: &str) -> tangram_testutil::TestDir {
    tangram_testutil::TestDir::new(&format!("fs-transfer-{tag}"))
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn listing(d: &Path) -> Vec<String> {
    let mut out = Vec::new();
    fn walk(base: &Path, d: &Path, out: &mut Vec<String>) {
        let mut v: Vec<_> = fs::read_dir(d)
            .expect("read_dir")
            .map(|e| e.expect("entry"))
            .collect();
        v.sort_by_key(|e| e.file_name());
        for e in v {
            let p = e.path();
            let rel = p
                .strip_prefix(base)
                .expect("prefix")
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
    walk(d, d, &mut out);
    out
}

fn spec(src: Arc<dyn FileSystem>, items: Vec<String>, dst: &Path) -> TransferSpec {
    TransferSpec {
        src,
        items,
        dst: Arc::new(LocalFs::new()),
        dst_dir: s(dst),
        rename: None,
        replace_without_asking: false,
        same_fs: true,
    }
}

fn local() -> Arc<dyn FileSystem> {
    Arc::new(LocalFs::new())
}

/// Run to the end, answering each question with `answers` in order.
fn run(spec: TransferSpec, answers: &[(Answer, bool)]) -> (Summary, Vec<Question>) {
    let t = Transfer::start(spec, None).expect("start");
    let mut asked = Vec::new();
    let mut next = answers.iter();
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        assert!(Instant::now() < end, "transfer hangs");
        let snap = t.snapshot();
        if snap.phase == Phase::Done {
            break;
        }
        if let Some(q) = snap.question {
            let &(a, all) = next.next().expect("an answer for every question");
            asked.push(q.clone());
            t.answer(a, all);
            // Wait until the question is taken (the next one may follow at once).
            while t.snapshot().question.as_ref() == Some(&q) {
                assert!(Instant::now() < end, "answer not taken");
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    (t.join().expect("summary"), asked)
}

#[test]
fn part_files_are_recognised() {
    assert!(tangram_fs::transfer::is_part_name(
        ".big.bin.tangram-part-12-0"
    ));
    assert!(tangram_fs::transfer::is_part_name(
        ".big.bin.0123456789abcdef.tangram-part"
    ));
    assert!(!tangram_fs::transfer::is_part_name("big.bin"));
    assert!(!tangram_fs::transfer::is_part_name(".bashrc"));
}

#[test]
fn keep_both_names_go_before_the_extension() {
    assert_eq!(keep_both_name("a.txt", 1, false), "a (1).txt");
    assert_eq!(keep_both_name("a.tar.gz", 2, false), "a.tar (2).gz");
    assert_eq!(keep_both_name("README", 1, false), "README (1)");
    assert_eq!(keep_both_name(".bashrc", 3, false), ".bashrc (3)");
    assert_eq!(keep_both_name("dir.d", 1, true), "dir.d (1)");
}

#[test]
fn a_tree_is_copied_with_times() {
    let src = temp("tree-src");
    let dst = temp("tree-dst");
    fs::create_dir_all(src.join("top/sub/deeper")).expect("dirs");
    fs::create_dir_all(src.join("top/empty")).expect("dirs");
    fs::write(src.join("top/a.txt"), "A").expect("w");
    fs::write(src.join("top/sub/b.txt"), "B").expect("w");
    fs::write(src.join("top/sub/deeper/c.txt"), "C").expect("w");
    fs::write(src.join("single.txt"), "S").expect("w");
    let t = SystemTime::UNIX_EPOCH + Duration::from_secs(1_500_000_000);
    fs::File::options()
        .write(true)
        .open(src.join("single.txt"))
        .expect("open")
        .set_modified(t)
        .expect("mtime");
    let items = vec![s(&src.join("top")), s(&src.join("single.txt"))];
    let (sum, asked) = run(spec(local(), items, &dst), &[]);
    assert!(asked.is_empty());
    assert_eq!(sum.copied, 4, "{sum:?}");
    assert!(sum.errors.is_empty() && sum.fatal.is_none() && !sum.cancelled);
    assert_eq!(sum.created, vec!["top", "single.txt"]);
    assert_eq!(
        listing(&dst),
        vec![
            "single.txt=S",
            "top/",
            "top/a.txt=A",
            "top/empty/",
            "top/sub/",
            "top/sub/b.txt=B",
            "top/sub/deeper/",
            "top/sub/deeper/c.txt=C",
        ]
    );
    let md = fs::metadata(dst.join("single.txt")).expect("md");
    assert_eq!(md.modified().expect("mtime"), t);
    let _ = fs::remove_dir_all(&src);
    let _ = fs::remove_dir_all(&dst);
}

#[test]
fn conflicts_replace_skip_keep_both_and_for_all() {
    let src = temp("cf-src");
    let dst = temp("cf-dst");
    for n in ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"] {
        fs::write(src.join(n), format!("new {n}")).expect("w");
        fs::write(dst.join(n), "old").expect("w");
    }
    let items: Vec<String> = ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"]
        .iter()
        .map(|n| s(&src.join(n)))
        .collect();
    let (sum, asked) = run(
        spec(local(), items, &dst),
        &[
            (Answer::Replace, false),
            (Answer::Skip, false),
            (Answer::KeepBoth, false),
            (Answer::KeepBoth, true),
        ],
    );
    let names: Vec<&str> = asked.iter().map(|q| q.name.as_str()).collect();
    assert_eq!(
        names,
        ["a.txt", "b.txt", "c.txt", "d.txt"],
        "e.txt: for all"
    );
    assert_eq!(sum.copied, 4);
    assert_eq!(sum.skipped, 1);
    assert_eq!(
        listing(&dst),
        vec![
            "a.txt=new a.txt",
            "b.txt=old",
            "c (1).txt=new c.txt",
            "c.txt=old",
            "d (1).txt=new d.txt",
            "d.txt=old",
            "e (1).txt=new e.txt",
            "e.txt=old",
        ]
    );
    let _ = fs::remove_dir_all(&src);
    let _ = fs::remove_dir_all(&dst);
}

#[test]
fn replacing_a_folder_merges_and_keeps_other_files() {
    let src = temp("merge-src");
    let dst = temp("merge-dst");
    fs::create_dir_all(src.join("f/sub")).expect("d");
    fs::write(src.join("f/x.txt"), "new x").expect("w");
    fs::write(src.join("f/sub/y.txt"), "new y").expect("w");
    fs::create_dir_all(dst.join("f/sub")).expect("d");
    fs::write(dst.join("f/x.txt"), "old x").expect("w");
    fs::write(dst.join("f/keep.txt"), "keep").expect("w");
    let (sum, asked) = run(
        spec(local(), vec![s(&src.join("f"))], &dst),
        &[(Answer::Replace, false)],
    );
    assert_eq!(asked.len(), 1, "only the folder is asked about");
    assert_eq!(sum.copied, 2);
    assert_eq!(
        listing(&dst),
        vec![
            "f/",
            "f/keep.txt=keep",
            "f/sub/",
            "f/sub/y.txt=new y",
            "f/x.txt=new x",
        ]
    );
    // Keep both: a second folder.
    let (sum, _) = run(
        spec(local(), vec![s(&src.join("f"))], &dst),
        &[(Answer::KeepBoth, false)],
    );
    assert_eq!(sum.created, vec!["f (1)"]);
    assert!(dst.join("f (1)/sub/y.txt").is_file());
    let _ = fs::remove_dir_all(&src);
    let _ = fs::remove_dir_all(&dst);
}

#[test]
fn a_folder_is_not_copied_into_itself() {
    let src = temp("self");
    fs::create_dir_all(src.join("f/inner")).expect("d");
    fs::write(src.join("f/a.txt"), "a").expect("w");
    let (sum, _) = run(
        spec(local(), vec![s(&src.join("f"))], &src.join("f/inner")),
        &[],
    );
    assert_eq!(sum.copied, 0);
    assert_eq!(sum.errors.len(), 1);
    assert_eq!(sum.errors[0].detail(), INTO_ITSELF);
    assert_eq!(listing(&src.join("f/inner")), Vec::<String>::new());
    let _ = fs::remove_dir_all(&src);
}

#[test]
fn rename_and_replace_without_asking() {
    let src = temp("ren-src");
    let dst = temp("ren-dst");
    fs::write(src.join("a.txt"), "new").expect("w");
    fs::write(dst.join("b.txt"), "old").expect("w");
    let mut sp = spec(local(), vec![s(&src.join("a.txt"))], &dst);
    sp.rename = Some("b.txt".into());
    sp.replace_without_asking = true;
    let (sum, asked) = run(sp, &[]);
    assert!(asked.is_empty());
    assert_eq!(sum.copied, 1);
    assert_eq!(listing(&dst), vec!["b.txt=new"]);
    let _ = fs::remove_dir_all(&src);
    let _ = fs::remove_dir_all(&dst);
}

#[test]
fn cancelling_leaves_no_partial_file() {
    let src = temp("cancel-src");
    let dst = temp("cancel-dst");
    // Slow source: the cancel arrives while the file is being written.
    let data = vec![7u8; 8 << 20];
    fs::write(src.join("big.bin"), &data).expect("w");
    let slow: Arc<dyn FileSystem> = Arc::new(Slow {
        inner: LocalFs::new(),
        fail_name: None,
        disconnect: false,
    });
    let t = Transfer::start(spec(slow, vec![s(&src.join("big.bin"))], &dst), None).expect("start");
    let end = Instant::now() + Duration::from_secs(30);
    while t.snapshot().bytes_done < (1 << 20) {
        assert!(Instant::now() < end, "no progress");
        std::thread::sleep(Duration::from_millis(5));
    }
    t.cancel();
    let sum = t.join().expect("summary");
    assert!(sum.cancelled);
    assert_eq!(
        listing(&dst),
        Vec::<String>::new(),
        "no file and no temporary file"
    );
    let _ = fs::remove_dir_all(&src);
    let _ = fs::remove_dir_all(&dst);
}

#[test]
fn a_failing_file_is_reported_and_the_rest_copied() {
    let src = temp("fail-src");
    let dst = temp("fail-dst");
    for n in ["a.txt", "bad.txt", "c.txt"] {
        fs::write(src.join(n), n).expect("w");
    }
    let fsys: Arc<dyn FileSystem> = Arc::new(Slow {
        inner: LocalFs::new(),
        fail_name: Some("bad.txt"),
        disconnect: false,
    });
    let items = ["a.txt", "bad.txt", "c.txt"]
        .iter()
        .map(|n| s(&src.join(n)))
        .collect();
    let mut sp = spec(local(), items, &dst);
    sp.dst = fsys;
    let (sum, _) = run(sp, &[]);
    assert_eq!(sum.copied, 2);
    assert_eq!(sum.errors.len(), 1);
    assert_eq!(sum.errors[0].kind(), ErrorKind::PermissionDenied);
    assert_eq!(listing(&dst), vec!["a.txt=a.txt", "c.txt=c.txt"]);
    let _ = fs::remove_dir_all(&src);
    let _ = fs::remove_dir_all(&dst);
}

#[test]
fn a_lost_connection_stops_the_transfer() {
    let src = temp("lost-src");
    let dst = temp("lost-dst");
    for n in ["a.txt", "bad.txt", "c.txt"] {
        fs::write(src.join(n), n).expect("w");
    }
    let fsys: Arc<dyn FileSystem> = Arc::new(Slow {
        inner: LocalFs::new(),
        fail_name: Some("bad.txt"),
        disconnect: true,
    });
    let items = ["a.txt", "bad.txt", "c.txt"]
        .iter()
        .map(|n| s(&src.join(n)))
        .collect();
    let mut sp = spec(local(), items, &dst);
    sp.dst = fsys;
    let (sum, _) = run(sp, &[]);
    assert_eq!(sum.copied, 1);
    assert_eq!(
        sum.fatal.as_ref().map(FsError::kind),
        Some(ErrorKind::Disconnected)
    );
    assert_eq!(listing(&dst), vec!["a.txt=a.txt"]);
    let _ = fs::remove_dir_all(&src);
    let _ = fs::remove_dir_all(&dst);
}

/// `LocalFs` with slow reads, or a failure when writing one name.
struct Slow {
    inner: LocalFs,
    fail_name: Option<&'static str>,
    disconnect: bool,
}

struct SlowReader(Box<dyn FileReader>);

impl FileReader for SlowReader {
    fn read_chunk(&mut self) -> tangram_fs::Result<Vec<u8>> {
        std::thread::sleep(Duration::from_millis(20));
        self.0.read_chunk()
    }
}

impl FileSystem for Slow {
    fn normalize(&self, input: &str, base: Option<&str>) -> tangram_fs::Result<String> {
        self.inner.normalize(input, base)
    }
    fn home_dir(&self) -> Option<String> {
        self.inner.home_dir()
    }
    fn list_dir(&self, path: &str) -> tangram_fs::Result<Vec<Entry>> {
        self.inner.list_dir(path)
    }
    fn stat(&self, path: &str) -> tangram_fs::Result<Entry> {
        self.inner.stat(path)
    }
    fn create_dir(&self, path: &str) -> tangram_fs::Result<()> {
        self.inner.create_dir(path)
    }
    fn create_file(&self, path: &str) -> tangram_fs::Result<()> {
        self.inner.create_file(path)
    }
    fn rename(&self, from: &str, to: &str) -> tangram_fs::Result<()> {
        self.inner.rename(from, to)
    }
    fn trash(&self, path: &str) -> tangram_fs::Result<()> {
        self.inner.trash(path)
    }
    fn remove(&self, path: &str) -> tangram_fs::Result<()> {
        self.inner.remove(path)
    }
    fn file_info(&self, path: &str) -> tangram_fs::Result<FileInfo> {
        self.inner.file_info(path)
    }
    fn read_file(&self, path: &str, max: u64) -> tangram_fs::Result<FileContent> {
        self.inner.read_file(path, max)
    }
    fn read_file_as(
        &self,
        path: &str,
        max: u64,
        enc: tangram_fs::Encoding,
        raw: bool,
    ) -> tangram_fs::Result<FileContent> {
        self.inner.read_file_as(path, max, enc, raw)
    }
    fn open_read(&self, path: &str) -> tangram_fs::Result<Box<dyn FileReader>> {
        Ok(Box::new(SlowReader(self.inner.open_read(path)?)))
    }
    fn open_write(&self, path: &str, o: &WriteOptions) -> tangram_fs::Result<Box<dyn FileWriter>> {
        if let Some(n) = self.fail_name
            && path.ends_with(n)
        {
            let kind = if self.disconnect {
                ErrorKind::Disconnected
            } else {
                ErrorKind::PermissionDenied
            };
            return Err(FsError::new(kind, path, "test"));
        }
        self.inner.open_write(path, o)
    }
    fn write_file(
        &self,
        path: &str,
        text: &str,
        format: TextFormat,
        expected: Option<SystemTime>,
    ) -> tangram_fs::Result<FileInfo> {
        self.inner.write_file(path, text, format, expected)
    }
    fn watch(&self, path: &str, tx: Sender<FsEvent>) -> tangram_fs::Result<WatchHandle> {
        self.inner.watch(path, tx)
    }
    fn read_tail(&self, path: &str, lines: usize, max: u64) -> tangram_fs::Result<Chunk> {
        self.inner.read_tail(path, lines, max)
    }
    fn read_appended(&self, path: &str, off: u64, max: u64) -> tangram_fs::Result<Appended> {
        self.inner.read_appended(path, off, max)
    }
    fn follow(
        &self,
        path: &str,
        opts: FollowOptions,
        tx: Sender<FollowEvent>,
    ) -> tangram_fs::Result<FollowHandle> {
        self.inner.follow(path, opts, tx)
    }
}
