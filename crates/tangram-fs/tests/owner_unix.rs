//! `write_file` keeps owner and group of an existing file. Unix only.
//!
//! The tests that need root are `#[ignore]`d. Run them as root (e.g. a Linux test binary in WSL):
//! `cargo test -p tangram-fs --test owner_unix -- --ignored`.
//! The non-root cases start the test binary itself as uid/gid 4242 (so root is enough for everything).
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::os::unix::fs::{MetadataExt, PermissionsExt, chown};
use std::os::unix::process::CommandExt;
use std::process::Command;
use tangram_fs::*;

struct TempDir(tangram_testutil::TestDir);

impl TempDir {
    fn new(tag: &str) -> Self {
        Self(tangram_testutil::TestDir::new(&format!("fs-own-{tag}")))
    }
    fn s(&self, name: &str) -> String {
        self.0.join(name).to_string_lossy().into_owned()
    }
}

const OTHER_UID: u32 = 4242;
const OTHER_GID: u32 = 4343;
const CHILD_ENV: &str = "TANGRAM_FS_OWNER_CHILD";

fn is_root() -> bool {
    // SAFETY: geteuid cannot fail.
    unsafe { libc::geteuid() == 0 }
}

fn leftovers(t: &TempDir) -> Vec<String> {
    std::fs::read_dir(&t.0)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains("tangram-tmp") || n.contains("tangram-part"))
        .collect()
}

#[test]
fn own_file_keeps_owner_mode_and_is_replaced_atomically() {
    let t = TempDir::new("own");
    let p = t.s("f.txt");
    std::fs::write(&p, "old").unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o640)).unwrap();
    let before = std::fs::metadata(&p).unwrap();
    LocalFs::new()
        .write_file(&p, "new", TextFormat::default(), None)
        .unwrap();
    let after = std::fs::metadata(&p).unwrap();
    assert_eq!(std::fs::read_to_string(&p).unwrap(), "new");
    assert_eq!((after.uid(), after.gid()), (before.uid(), before.gid()));
    assert_eq!(after.mode() & 0o7777, 0o640);
    // Renamed over the old file: the inode changed (the previous behaviour stays for own files).
    assert_ne!(after.ino(), before.ino());
    assert!(leftovers(&t).is_empty());
}

#[test]
#[ignore = "needs root"]
fn root_keeps_foreign_owner_group_and_mode() {
    assert!(is_root(), "run as root");
    let t = TempDir::new("root-foreign");
    let p = t.s("f.txt");
    std::fs::write(&p, "old").unwrap();
    chown(&p, Some(OTHER_UID), Some(OTHER_GID)).unwrap();
    // setgid bit is cleared by chown; the saved mode must come back.
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o2640)).unwrap();
    let fs = LocalFs::new();
    let info = fs
        .write_file(&p, "new\n", TextFormat::default(), None)
        .unwrap();
    let after = std::fs::metadata(&p).unwrap();
    assert_eq!(std::fs::read_to_string(&p).unwrap(), "new\n");
    assert_eq!((after.uid(), after.gid()), (OTHER_UID, OTHER_GID));
    assert_eq!(after.mode() & 0o7777, 0o2640);
    assert_eq!(info.size, 4);
    assert!(leftovers(&t).is_empty());
}

#[test]
#[ignore = "needs root"]
fn root_new_file_belongs_to_root_and_conflict_is_still_detected() {
    assert!(is_root(), "run as root");
    let t = TempDir::new("root-new");
    let fs = LocalFs::new();
    let p = t.s("new.txt");
    fs.write_file(&p, "x", TextFormat::default(), None).unwrap();
    assert_eq!(std::fs::metadata(&p).unwrap().uid(), 0);
    chown(&p, Some(OTHER_UID), Some(OTHER_GID)).unwrap();
    let stale = std::time::SystemTime::UNIX_EPOCH;
    let e = fs
        .write_file(&p, "y", TextFormat::default(), Some(stale))
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Conflict);
    assert_eq!(std::fs::read_to_string(&p).unwrap(), "x");
    assert_eq!(std::fs::metadata(&p).unwrap().uid(), OTHER_UID);
}

#[test]
#[ignore = "needs root"]
fn root_keeps_extended_attributes() {
    use std::ffi::CString;
    assert!(is_root(), "run as root");
    let t = TempDir::new("root-xattr");
    let p = t.s("f.txt");
    std::fs::write(&p, "old").unwrap();
    let c = CString::new(p.clone()).unwrap();
    let name = CString::new("user.tangram.test").unwrap();
    // SAFETY: valid C strings, 3-byte value.
    let rc = unsafe { libc::setxattr(c.as_ptr(), name.as_ptr(), b"abc".as_ptr().cast(), 3, 0) };
    if rc != 0 {
        eprintln!("file system has no user xattrs; skipped");
        return;
    }
    chown(&p, Some(OTHER_UID), Some(OTHER_GID)).unwrap();
    LocalFs::new()
        .write_file(&p, "new", TextFormat::default(), None)
        .unwrap();
    let mut buf = [0u8; 8];
    // SAFETY: buffer of 8 bytes.
    let n = unsafe { libc::getxattr(c.as_ptr(), name.as_ptr(), buf.as_mut_ptr().cast(), 8) };
    assert_eq!(n, 3);
    assert_eq!(&buf[..3], b"abc");
}

/// As root: files of another user written by a normal user (group `OTHER_GID`, group-writable) keep their owner.
#[test]
#[ignore = "needs root"]
fn non_root_writes_into_foreign_file_and_keeps_owner() {
    assert!(is_root(), "run as root");
    for (dir_mode, label) in [(0o777, "writable-dir"), (0o755, "readonly-dir")] {
        let t = TempDir::new(label);
        std::fs::set_permissions(&t.0, std::fs::Permissions::from_mode(dir_mode)).unwrap();
        let p = t.s("f.txt");
        std::fs::write(&p, "old content").unwrap();
        chown(&p, Some(0), Some(OTHER_GID)).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o664)).unwrap();
        let before = std::fs::metadata(&p).unwrap();
        run_child(&p, "write");
        let after = std::fs::metadata(&p).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "from child\n");
        assert_eq!((after.uid(), after.gid()), (0, OTHER_GID), "{label}");
        assert_eq!(after.mode() & 0o7777, 0o664, "{label}");
        assert_eq!(after.ino(), before.ino(), "{label}: written in place");
        assert!(leftovers(&t).is_empty(), "{label}");
        // Conflict detection works in the in-place path as well and leaves the content alone.
        run_child(&p, "conflict");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "from child\n");
    }
}

/// A foreign file (0644, no write access for the group) in a directory the user may write to: earlier the save
/// replaced it and the user became the owner; now it is refused and nothing changes.
#[test]
#[ignore = "needs root"]
fn non_root_cannot_overwrite_foreign_read_only_file() {
    assert!(is_root(), "run as root");
    let t = TempDir::new("denied");
    std::fs::set_permissions(&t.0, std::fs::Permissions::from_mode(0o777)).unwrap();
    let p = t.s("f.txt");
    std::fs::write(&p, "keep me").unwrap();
    chown(&p, Some(0), Some(0)).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
    run_child(&p, "denied");
    assert_eq!(std::fs::read_to_string(&p).unwrap(), "keep me");
    assert_eq!(std::fs::metadata(&p).unwrap().uid(), 0);
    assert!(leftovers(&t).is_empty());
}

/// Replace `path` with `data` through `open_write` + commit (transfers).
fn stream_replace(path: &str, data: &[u8]) -> Result<()> {
    let fs = LocalFs::new();
    let w = fs.open_write(path, &WriteOptions::default())?;
    w.write_at(0, data)?;
    w.commit(&CommitOptions {
        size: data.len() as u64,
        replace: true,
        modified: None,
    })
}

/// A transfer that replaces a foreign file as root keeps owner, group and mode (like saving).
#[test]
#[ignore = "needs root"]
fn root_transfer_keeps_foreign_owner_group_and_mode() {
    assert!(is_root(), "run as root");
    let t = TempDir::new("root-stream");
    let p = t.s("f.bin");
    std::fs::write(&p, "old").unwrap();
    chown(&p, Some(OTHER_UID), Some(OTHER_GID)).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o2640)).unwrap();
    stream_replace(&p, b"uploaded").unwrap();
    let after = std::fs::metadata(&p).unwrap();
    assert_eq!(std::fs::read(&p).unwrap(), b"uploaded");
    assert_eq!((after.uid(), after.gid()), (OTHER_UID, OTHER_GID));
    assert_eq!(after.mode() & 0o7777, 0o2640);
    assert!(leftovers(&t).is_empty());
}

/// A normal user replacing a group-writable file of root writes into it (owner kept); a file without write
/// access is refused and stays.
#[test]
#[ignore = "needs root"]
fn non_root_transfer_keeps_foreign_owner_or_is_refused() {
    assert!(is_root(), "run as root");
    let t = TempDir::new("stream-child");
    std::fs::set_permissions(&t.0, std::fs::Permissions::from_mode(0o777)).unwrap();
    let p = t.s("g.bin");
    std::fs::write(&p, "old content").unwrap();
    chown(&p, Some(0), Some(OTHER_GID)).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o664)).unwrap();
    let before = std::fs::metadata(&p).unwrap();
    run_child(&p, "stream-write");
    let after = std::fs::metadata(&p).unwrap();
    assert_eq!(std::fs::read_to_string(&p).unwrap(), "from child stream");
    assert_eq!((after.uid(), after.gid()), (0, OTHER_GID));
    assert_eq!(after.mode() & 0o7777, 0o664);
    assert_eq!(after.ino(), before.ino(), "written in place");
    assert!(leftovers(&t).is_empty());
    let q = t.s("h.bin");
    std::fs::write(&q, "keep me").unwrap();
    chown(&q, Some(0), Some(0)).unwrap();
    std::fs::set_permissions(&q, std::fs::Permissions::from_mode(0o644)).unwrap();
    run_child(&q, "stream-denied");
    assert_eq!(std::fs::read_to_string(&q).unwrap(), "keep me");
    assert_eq!(std::fs::metadata(&q).unwrap().uid(), 0);
    assert!(leftovers(&t).is_empty(), "{:?}", leftovers(&t));
}

fn run_child(path: &str, mode: &str) {
    let exe = std::env::current_exe().unwrap();
    let out = Command::new(exe)
        .args(["--exact", "child_helper", "--nocapture"])
        .env(CHILD_ENV, format!("{mode}:{path}"))
        .uid(OTHER_UID)
        .gid(OTHER_GID)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "child failed: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Runs in the child process as a normal user (no-op in normal test runs: the environment variable is unset).
#[test]
fn child_helper() {
    let Ok(spec) = std::env::var(CHILD_ENV) else {
        return;
    };
    let (mode, path) = spec.split_once(':').unwrap();
    assert!(!is_root());
    let fs = LocalFs::new();
    match mode {
        "write" => {
            fs.write_file(path, "from child\n", TextFormat::default(), None)
                .unwrap();
        }
        "conflict" => {
            let e = fs
                .write_file(
                    path,
                    "must not land",
                    TextFormat::default(),
                    Some(std::time::SystemTime::UNIX_EPOCH),
                )
                .unwrap_err();
            assert_eq!(e.kind(), ErrorKind::Conflict);
        }
        "denied" => {
            let e = fs
                .write_file(path, "no", TextFormat::default(), None)
                .unwrap_err();
            assert_eq!(e.kind(), ErrorKind::PermissionDenied);
        }
        "stream-write" => stream_replace(path, b"from child stream").unwrap(),
        "stream-denied" => {
            let e = stream_replace(path, b"no").unwrap_err();
            assert_eq!(e.kind(), ErrorKind::PermissionDenied);
        }
        other => panic!("unknown mode {other}"),
    }
}
