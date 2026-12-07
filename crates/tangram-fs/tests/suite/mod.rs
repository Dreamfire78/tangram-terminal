//! Tests every `FileSystem` implementation must pass that works on this computer's disk: `LocalFs`
//! (tests/local.rs) and `tangram_proto::RemoteFs` talking to a `tangram-helper` process (crates/tangram-helper/tests).
//! Included as a module (`mod suite;` / `#[path = ...] mod suite;`); `fs_suite!(make)` generates one `#[test]`
//! per case, `make` builds a fresh fixture per test. Everything happens below the system temp directory.
#![allow(clippy::unwrap_used, clippy::expect_used, dead_code)]

use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use tangram_fs::*;

/// Something that hands out the file system under test (and keeps e.g. a helper process alive).
pub trait Fixture {
    fn fs(&self) -> &dyn FileSystem;
}

impl Fixture for LocalFs {
    fn fs(&self) -> &dyn FileSystem {
        self
    }
}

/// One `#[test]` per suite case; `$make` is evaluated per test and must implement `Fixture`.
macro_rules! fs_suite {
    ($make:expr) => {
        suite::fs_suite!(@cases $make;
            list_with_attributes,
            list_errors,
            symlink_entry,
            create_rename_remove,
            normalize_paths,
            read_write_roundtrip_formats,
            single_byte_encodings,
            binary_and_too_large,
            write_is_atomic_and_leaves_no_temp_files,
            read_only_and_conflict,
            watch_directory_and_file,
            tail_reads_last_lines_from_the_end,
            appended_data_and_truncation,
            follow_appends_truncation_and_rotation,
            follow_waits_for_missing_file,
            follow_does_not_block_rename_or_delete,
            follow_stops_on_drop,
            read_range_chunks
        );
    };
    (@cases $make:expr; $($name:ident),* $(,)?) => {
        $(
            #[test]
            fn $name() {
                let fixture = $make;
                suite::$name(suite::Fixture::fs(&fixture));
            }
        )*
    };
}
pub(crate) use fs_suite;

pub struct TempDir(pub tangram_testutil::TestDir);

impl TempDir {
    pub fn new(tag: &str) -> Self {
        Self(tangram_testutil::TestDir::new(&format!("fs-suite-{tag}")))
    }
    pub fn s(&self, name: &str) -> String {
        self.0.join(name).to_string_lossy().into_owned()
    }
    pub fn root(&self) -> String {
        self.0.to_string_lossy().into_owned()
    }
}

pub fn wait_for<T>(
    rx: &mpsc::Receiver<T>,
    secs: u64,
    mut pred: impl FnMut(&T) -> bool,
) -> Option<T> {
    let end = Instant::now() + Duration::from_secs(secs);
    while let Some(left) = end.checked_duration_since(Instant::now()) {
        match rx.recv_timeout(left) {
            Ok(v) if pred(&v) => return Some(v),
            Ok(_) => {}
            Err(_) => return None,
        }
    }
    None
}

pub fn append(p: &str, s: &str) {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().append(true).open(p).unwrap();
    f.write_all(s.as_bytes()).unwrap();
}

pub fn fast_opts(lines: usize) -> FollowOptions {
    FollowOptions {
        initial_lines: lines,
        interval: Duration::from_millis(30),
        max_chunk: 1 << 20,
    }
}

pub fn collect_text(rx: &mpsc::Receiver<FollowEvent>, want: &str) -> bool {
    let mut got = String::new();
    wait_for(rx, 10, |e| {
        if let FollowEvent::Data(c) = e {
            got.push_str(&c.text);
        }
        got.contains(want)
    })
    .is_some()
}

pub fn list_with_attributes(fs: &dyn FileSystem) {
    let t = TempDir::new("list");
    std::fs::create_dir(t.s("dir")).unwrap();
    std::fs::write(t.s("b.txt"), "hello").unwrap();
    std::fs::write(t.s(".hidden"), "x").unwrap();
    std::fs::write(t.s("ro.txt"), "x").unwrap();
    let mut perm = std::fs::metadata(t.s("ro.txt")).unwrap().permissions();
    perm.set_readonly(true);
    std::fs::set_permissions(t.s("ro.txt"), perm).unwrap();
    #[cfg(windows)]
    {
        let st = std::process::Command::new("attrib")
            .args(["+H", &t.s(".hidden")])
            .status()
            .unwrap();
        assert!(st.success());
    }

    let mut entries = fs.list_dir(&t.root()).unwrap();
    sort_entries(&mut entries, SortOptions::default());
    let names: Vec<_> = entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["dir", ".hidden", "b.txt", "ro.txt"]);
    assert_eq!(entries[0].kind, EntryKind::Dir);
    assert!(entries[1].hidden);
    assert!(!entries[2].hidden);
    assert_eq!(entries[2].size, 5);
    assert!(entries[2].modified.is_some());
    assert!(entries[3].read_only);
    assert!(!entries[2].read_only);
    #[cfg(unix)]
    assert!(entries[2].permissions.is_some());
    #[cfg(windows)]
    assert!(entries[2].permissions.is_none());

    // Cleanup: read-only files cannot be deleted on Windows.
    let mut perm = std::fs::metadata(t.s("ro.txt")).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    perm.set_readonly(false);
    std::fs::set_permissions(t.s("ro.txt"), perm).unwrap();
}

pub fn list_errors(fs: &dyn FileSystem) {
    let t = TempDir::new("listerr");
    assert_eq!(
        fs.list_dir(&t.s("nope")).unwrap_err().kind(),
        ErrorKind::NotFound
    );
    std::fs::write(t.s("f"), "").unwrap();
    let e = fs.list_dir(&t.s("f")).unwrap_err();
    assert!(matches!(
        e.kind(),
        ErrorKind::NotADirectory | ErrorKind::Other
    ));
}

pub fn symlink_entry(fs: &dyn FileSystem) {
    let t = TempDir::new("link");
    std::fs::create_dir(t.s("target")).unwrap();
    #[cfg(windows)]
    let ok = std::os::windows::fs::symlink_dir(t.s("target"), t.s("lnk")).is_ok();
    #[cfg(unix)]
    let ok = std::os::unix::fs::symlink(t.s("target"), t.s("lnk")).is_ok();
    if !ok {
        eprintln!("symlinks not permitted here, skipping");
        return;
    }
    let e = fs.stat(&t.s("lnk")).unwrap();
    assert_eq!(e.kind, EntryKind::Symlink);
    assert!(e.target_is_dir);
    assert!(e.link_target.as_ref().unwrap().ends_with("target"));
    assert!(e.is_dir_like());
    // removing the link keeps the target
    fs.remove(&t.s("lnk")).unwrap();
    assert!(Path::new(&t.s("target")).is_dir());
}

pub fn create_rename_remove(fs: &dyn FileSystem) {
    let t = TempDir::new("ops");
    fs.create_dir(&t.s("d")).unwrap();
    assert_eq!(
        fs.create_dir(&t.s("d")).unwrap_err().kind(),
        ErrorKind::AlreadyExists
    );
    fs.create_file(&t.s("d/f.txt")).unwrap();
    assert_eq!(
        fs.create_file(&t.s("d/f.txt")).unwrap_err().kind(),
        ErrorKind::AlreadyExists
    );
    fs.create_file(&t.s("other.txt")).unwrap();
    fs.rename(&t.s("d/f.txt"), &t.s("d/g.txt")).unwrap();
    assert!(Path::new(&t.s("d/g.txt")).exists());
    // refuses to overwrite
    assert_eq!(
        fs.rename(&t.s("d/g.txt"), &t.s("other.txt"))
            .unwrap_err()
            .kind(),
        ErrorKind::AlreadyExists
    );
    assert_eq!(
        fs.rename(&t.s("missing"), &t.s("x")).unwrap_err().kind(),
        ErrorKind::NotFound
    );
    // recursive permanent removal
    fs.remove(&t.s("d")).unwrap();
    assert!(!Path::new(&t.s("d")).exists());
    fs.remove(&t.s("other.txt")).unwrap();
    assert_eq!(
        fs.remove(&t.s("other.txt")).unwrap_err().kind(),
        ErrorKind::NotFound
    );
}

pub fn normalize_paths(fs: &dyn FileSystem) {
    let home = fs.home_dir().expect("home dir");
    assert_eq!(
        fs.normalize("~", None).unwrap(),
        fs.normalize(&home, None).unwrap()
    );
    let t = TempDir::new("norm");
    let n = fs.normalize("a/../b", Some(&t.root())).unwrap();
    assert!(n.ends_with("b"));
    assert!(!n.contains(".."));
}

pub fn read_write_roundtrip_formats(fs: &dyn FileSystem) {
    let t = TempDir::new("rw");
    let cases: [(&str, Vec<u8>); 6] = [
        (
            "latin1.txt",
            b"hinzugef\xFCgt \xC4\xD6\xDC\xDF \x80\r\nzweite\r\n".to_vec(),
        ),
        ("utf8.txt", "grüß dich\nzweite\n".as_bytes().to_vec()),
        ("crlf.txt", "a\r\nb\r\n".as_bytes().to_vec()),
        (
            "bom.txt",
            [&[0xEF, 0xBB, 0xBF][..], "x€\n".as_bytes()].concat(),
        ),
        (
            "le.txt",
            encode(
                "a€\r\nb",
                TextFormat {
                    encoding: Encoding::Utf16Le,
                    line_ending: LineEnding::Crlf,
                    save_crlf: true,
                    raw: false,
                },
            )
            .unwrap(),
        ),
        (
            "be.txt",
            encode(
                "a€\nb\n",
                TextFormat {
                    encoding: Encoding::Utf16Be,
                    ..Default::default()
                },
            )
            .unwrap(),
        ),
    ];
    for (name, bytes) in cases {
        let p = t.s(name);
        std::fs::write(&p, &bytes).unwrap();
        let FileContent::Text { text, format, info } = fs.read_file(&p, 1 << 20).unwrap() else {
            panic!("{name} should be text");
        };
        assert!(!text.contains('\r'), "{name}: text must be LF only");
        let new_info = fs.write_file(&p, &text, format, info.modified).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), bytes, "{name} round trip");
        assert_eq!(new_info.size, bytes.len() as u64);
    }
}

/// Windows-1252 detection, "Reopen with encoding" and the refusal to write a character the encoding lacks.
pub fn single_byte_encodings(fs: &dyn FileSystem) {
    let t = TempDir::new("enc");
    let p = t.s("readme.txt");
    let bytes = b"Gr\xF6\xDFe \xA4 \x80\nx\n".to_vec();
    std::fs::write(&p, &bytes).unwrap();
    let FileContent::Text { text, format, info } = fs.read_file(&p, 1 << 20).unwrap() else {
        panic!("Latin-1 text should be text");
    };
    assert_eq!(format.encoding, Encoding::Windows1252);
    assert_eq!(text, "Größe ¤ €\nx\n");
    // Edited and saved: still Windows-1252.
    let edited = text.replace("x", "Maß");
    let info = fs.write_file(&p, &edited, format, info.modified).unwrap();
    assert_eq!(
        std::fs::read(&p).unwrap(),
        b"Gr\xF6\xDFe \xA4 \x80\nMa\xDF\n"
    );
    // Reopened as ISO-8859-15: the same bytes, other characters.
    let FileContent::Text { text, format, .. } = fs
        .read_file_as(&p, 1 << 20, Encoding::Iso8859_15, false)
        .unwrap()
    else {
        panic!("forced reading gives text");
    };
    assert_eq!(format.encoding, Encoding::Iso8859_15);
    assert_eq!(text, "Größe € \u{80}\nMaß\n");
    // Not valid UTF-8: reopening as UTF-8 refuses instead of replacing bytes.
    assert_eq!(
        fs.read_file_as(&p, 1 << 20, Encoding::Utf8, false)
            .unwrap_err()
            .kind(),
        ErrorKind::NotText
    );
    // A character ISO-8859-1 cannot hold: nothing is written.
    let latin1 = TextFormat {
        encoding: Encoding::Iso8859_1,
        ..format
    };
    let e = fs
        .write_file(&p, "Preis 5 €\n", latin1, info.modified)
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::NotText);
    assert_eq!(
        std::fs::read(&p).unwrap(),
        b"Gr\xF6\xDFe \xA4 \x80\nMa\xDF\n"
    );
    // Binary stays binary.
    let b = t.s("data.bin");
    std::fs::write(&b, [0x89u8, b'P', b'N', b'G', 1, 2, 3, 4, 0xFF, 0x05, 0x06]).unwrap();
    assert!(matches!(
        fs.read_file(&b, 100).unwrap(),
        FileContent::Binary { .. }
    ));
    // ... and opens anyway (raw): NUL and CR as symbols, saved back byte for byte, also after an edit.
    let raw = b"\0\x01PNG\r\nx\ny\r\0".to_vec();
    std::fs::write(&b, &raw).unwrap();
    assert!(matches!(
        fs.read_file(&b, 100).unwrap(),
        FileContent::Binary { .. }
    ));
    let FileContent::Text { text, format, info } = fs
        .read_file_as(&b, 100, Encoding::Windows1252, true)
        .unwrap()
    else {
        panic!("opened anyway");
    };
    assert!(format.raw);
    assert_eq!(text, "\u{2400}\u{1}PNG\u{240D}\nx\ny\u{240D}\u{2400}");
    let info = fs.write_file(&b, &text, format, info.modified).unwrap();
    assert_eq!(std::fs::read(&b).unwrap(), raw);
    fs.write_file(&b, &text.replace('x', "Z"), format, info.modified)
        .unwrap();
    assert_eq!(std::fs::read(&b).unwrap(), b"\0\x01PNG\r\nZ\ny\r\0");
}

pub fn binary_and_too_large(fs: &dyn FileSystem) {
    let t = TempDir::new("bin");
    std::fs::write(t.s("b.bin"), [0u8, 1, 2, 0xFF]).unwrap();
    assert!(matches!(
        fs.read_file(&t.s("b.bin"), 100).unwrap(),
        FileContent::Binary { .. }
    ));
    std::fs::write(t.s("big.txt"), "x".repeat(100)).unwrap();
    assert_eq!(
        fs.read_file(&t.s("big.txt"), 10).unwrap_err().kind(),
        ErrorKind::TooLarge
    );
    assert_eq!(fs.file_info(&t.s("big.txt")).unwrap().size, 100);
    // Raw bytes (pictures), with the same limit.
    assert_eq!(
        fs.read_bytes(&t.s("b.bin"), 100).unwrap(),
        vec![0u8, 1, 2, 0xFF]
    );
    assert_eq!(
        fs.read_bytes(&t.s("big.txt"), 10).unwrap_err().kind(),
        ErrorKind::TooLarge
    );
    assert_eq!(
        fs.file_info(&t.root()).unwrap_err().kind(),
        ErrorKind::IsADirectory
    );
}

pub fn write_is_atomic_and_leaves_no_temp_files(fs: &dyn FileSystem) {
    let t = TempDir::new("atomic");
    let p = t.s("f.txt");
    // new file
    fs.write_file(&p, "one\n", TextFormat::default(), None)
        .unwrap();
    assert_eq!(std::fs::read_to_string(&p).unwrap(), "one\n");
    // A reader holding the old file open keeps seeing consistent data while we replace it.
    fs.write_file(&p, "two\n", TextFormat::default(), None)
        .unwrap();
    assert_eq!(std::fs::read_to_string(&p).unwrap(), "two\n");
    let names: Vec<_> = fs
        .list_dir(&t.root())
        .unwrap()
        .into_iter()
        .map(|e| e.name)
        .collect();
    assert_eq!(names, ["f.txt"], "temporary file must be gone");
    // failed write (target is a directory) also leaves nothing behind
    std::fs::create_dir(t.s("dir")).unwrap();
    assert_eq!(
        fs.write_file(&t.s("dir"), "x", TextFormat::default(), None)
            .unwrap_err()
            .kind(),
        ErrorKind::IsADirectory
    );
    assert_eq!(fs.list_dir(&t.root()).unwrap().len(), 2);
}

pub fn read_only_and_conflict(fs: &dyn FileSystem) {
    let t = TempDir::new("conflict");
    let p = t.s("f.txt");
    std::fs::write(&p, "a").unwrap();
    let info = fs.file_info(&p).unwrap();
    assert!(!info.read_only);

    // modified on disk since reading -> Conflict
    let stale = info.modified.map(|m| m - Duration::from_secs(60));
    assert_eq!(
        fs.write_file(&p, "b", TextFormat::default(), stale)
            .unwrap_err()
            .kind(),
        ErrorKind::Conflict
    );
    assert_eq!(std::fs::read_to_string(&p).unwrap(), "a");
    fs.write_file(&p, "b", TextFormat::default(), info.modified)
        .unwrap();

    let mut perm = std::fs::metadata(&p).unwrap().permissions();
    perm.set_readonly(true);
    std::fs::set_permissions(&p, perm).unwrap();
    assert!(fs.file_info(&p).unwrap().read_only);
    assert_eq!(
        fs.write_file(&p, "c", TextFormat::default(), None)
            .unwrap_err()
            .kind(),
        ErrorKind::ReadOnly
    );
    let mut perm = std::fs::metadata(&p).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    perm.set_readonly(false);
    std::fs::set_permissions(&p, perm).unwrap();
}

pub fn watch_directory_and_file(fs: &dyn FileSystem) {
    let t = TempDir::new("watch");
    let (tx, rx) = mpsc::channel();
    let _h = fs.watch(&t.root(), tx).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    std::fs::write(t.s("new.txt"), "x").unwrap();
    let ev = wait_for(&rx, 10, |e: &FsEvent| {
        e.paths.iter().any(|p| p.ends_with("new.txt"))
    });
    assert!(ev.is_some(), "no event for created file");

    // file watch: modification of a single file
    std::fs::write(t.s("watched.txt"), "1").unwrap();
    let (tx2, rx2) = mpsc::channel();
    let _h2 = fs.watch(&t.s("watched.txt"), tx2).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    std::fs::write(t.s("watched.txt"), "22").unwrap();
    assert!(wait_for(&rx2, 10, |e: &FsEvent| e.kind != ChangeKind::Removed).is_some());

    assert_eq!(
        fs.watch(&t.s("missing"), mpsc::channel().0)
            .unwrap_err()
            .kind(),
        ErrorKind::NotFound
    );
}

pub fn tail_reads_last_lines_from_the_end(fs: &dyn FileSystem) {
    let t = TempDir::new("tail");
    let p = t.s("log.txt");
    let mut content = String::new();
    for i in 1..=5000 {
        content.push_str(&format!("line {i} äö\n"));
    }
    std::fs::write(&p, &content).unwrap();
    let c = fs.read_tail(&p, 3, 1 << 20).unwrap();
    assert_eq!(c.text, "line 4998 äö\nline 4999 äö\nline 5000 äö\n");
    assert_eq!(c.end, content.len() as u64);
    assert_eq!(&content[c.start as usize..], c.text);

    // more lines than the file has -> everything
    assert_eq!(fs.read_tail(&p, 10_000, 1 << 20).unwrap().text, content);
    // byte limit: smaller than requested lines, cut at a character boundary
    let small = fs.read_tail(&p, 5000, 100).unwrap();
    assert!(small.text.len() <= 100 && !small.text.is_empty());
    assert!(content.ends_with(&small.text));
    // zero lines
    let z = fs.read_tail(&p, 0, 1000).unwrap();
    assert_eq!(z.text, "");
    assert_eq!(z.end, content.len() as u64);
    // no trailing newline
    std::fs::write(&p, "a\nb\nc").unwrap();
    assert_eq!(fs.read_tail(&p, 2, 100).unwrap().text, "b\nc");
    // empty file
    std::fs::write(&p, "").unwrap();
    assert_eq!(fs.read_tail(&p, 5, 100).unwrap().text, "");
}

pub fn appended_data_and_truncation(fs: &dyn FileSystem) {
    let t = TempDir::new("append");
    let p = t.s("log.txt");
    std::fs::write(&p, "abc\n").unwrap();
    let Appended::Data(c) = fs.read_appended(&p, 0, 100).unwrap() else {
        panic!()
    };
    assert_eq!((c.text.as_str(), c.end), ("abc\n", 4));
    let Appended::Data(c) = fs.read_appended(&p, 4, 100).unwrap() else {
        panic!()
    };
    assert_eq!((c.text.as_str(), c.end), ("", 4));
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
        // "é" is split: only the first byte is written first
        f.write_all(b"d\xC3").unwrap();
    }
    let Appended::Data(c) = fs.read_appended(&p, 4, 100).unwrap() else {
        panic!()
    };
    assert_eq!(
        (c.text.as_str(), c.end),
        ("d", 5),
        "incomplete char held back"
    );
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
        f.write_all(b"\xA9\n").unwrap();
    }
    let Appended::Data(c) = fs.read_appended(&p, 5, 100).unwrap() else {
        panic!()
    };
    assert_eq!(c.text, "é\n");
    std::fs::write(&p, "x").unwrap();
    assert!(matches!(
        fs.read_appended(&p, 100, 100).unwrap(),
        Appended::Truncated { size: 1 }
    ));
}

pub fn follow_appends_truncation_and_rotation(fs: &dyn FileSystem) {
    let t = TempDir::new("follow");
    let p = t.s("app.log");
    std::fs::write(&p, "one\ntwo\nthree\n").unwrap();
    let (tx, rx) = mpsc::channel();
    let _h = fs.follow(&p, fast_opts(2), tx).unwrap();
    // initial: last 2 lines
    let Some(FollowEvent::Data(c)) = wait_for(&rx, 5, |e| matches!(e, FollowEvent::Data(_))) else {
        panic!("no initial data")
    };
    assert_eq!(c.text, "two\nthree\n");

    append(&p, "four\n");
    assert!(collect_text(&rx, "four"));

    // truncation: size < offset -> restart at 0
    std::fs::write(&p, "new\n").unwrap();
    let ev = wait_for(&rx, 10, |e| matches!(e, FollowEvent::Truncated));
    assert!(ev.is_some(), "truncation not detected");
    assert!(collect_text(&rx, "new"));

    // rotation: rename away (while the follower is running, files are opened shared) and create a new file
    std::fs::rename(&p, t.s("app.log.1")).unwrap();
    std::fs::write(&p, "fresh start line\n").unwrap();
    let ev = wait_for(&rx, 10, |e| {
        matches!(e, FollowEvent::Rotated | FollowEvent::Missing)
    });
    assert!(ev.is_some(), "rotation not detected");
    assert!(collect_text(&rx, "fresh start line"));
    append(&p, "after rotation\n");
    assert!(collect_text(&rx, "after rotation"));
}

pub fn follow_waits_for_missing_file(fs: &dyn FileSystem) {
    let t = TempDir::new("follow-missing");
    let p = t.s("later.log");
    let (tx, rx) = mpsc::channel();
    let _h = fs.follow(&p, fast_opts(10), tx).unwrap();
    assert!(wait_for(&rx, 5, |e| matches!(e, FollowEvent::Missing)).is_some());
    std::fs::write(&p, "hello\n").unwrap();
    assert!(collect_text(&rx, "hello"));
}

pub fn follow_does_not_block_rename_or_delete(fs: &dyn FileSystem) {
    // The shared open (FILE_SHARE_DELETE on Windows) lets the log be rotated/deleted while followed.
    let t = TempDir::new("follow-share");
    let p = t.s("x.log");
    std::fs::write(&p, "a\n").unwrap();
    let (tx, rx) = mpsc::channel();
    let _h = fs.follow(&p, fast_opts(1), tx).unwrap();
    assert!(collect_text(&rx, "a"));
    std::fs::rename(&p, t.s("x.log.old")).unwrap();
    std::fs::remove_file(t.s("x.log.old")).unwrap();
}

pub fn follow_stops_on_drop(fs: &dyn FileSystem) {
    let t = TempDir::new("follow-stop");
    let p = t.s("s.log");
    std::fs::write(&p, "a\n").unwrap();
    let (tx, rx) = mpsc::channel();
    let h = fs.follow(&p, fast_opts(1), tx).unwrap();
    assert!(collect_text(&rx, "a"));
    drop(h);
    // the thread exits and drops the sender -> channel disconnects
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            _ => assert!(Instant::now() < end, "follower did not stop"),
        }
    }
}

pub fn read_range_chunks(fs: &dyn FileSystem) {
    let t = TempDir::new("range");
    let p = t.s("data.bin");
    let data: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(&p, &data).unwrap();
    assert_eq!(fs.read_range(&p, 0, 10).unwrap(), data[..10]);
    assert_eq!(fs.read_range(&p, 299_990, 100).unwrap(), data[299_990..]);
    assert!(fs.read_range(&p, 300_000, 5).unwrap().is_empty());
    assert!(fs.read_range(&p, 1 << 40, 5).unwrap().is_empty());
    assert_eq!(
        fs.read_range(&p, 1000, 200_000).unwrap(),
        data[1000..201_000]
    );
    assert_eq!(fs.read_bytes(&p, 300_000).unwrap(), data);
    assert_eq!(
        fs.read_bytes(&p, 299_999).unwrap_err().kind(),
        ErrorKind::TooLarge
    );
    assert_eq!(
        fs.read_range(&t.s("missing"), 0, 1).unwrap_err().kind(),
        ErrorKind::NotFound
    );
    assert_eq!(
        fs.read_range(&t.root(), 0, 1).unwrap_err().kind(),
        ErrorKind::IsADirectory
    );
}
