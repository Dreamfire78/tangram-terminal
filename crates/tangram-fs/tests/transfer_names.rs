//! Names from another system in transfers: a name a server sends must never write outside the target folder
//! (security review 0.4.5, SB-01), and an endlessly deep tree ends with an error, not a crash (SB-04).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::sync::Arc;
use std::sync::atomic::Ordering;

use support::{Server, listing, run, s};
use tangram_fs::transfer::{Problem, TransferSpec, problem};
use tangram_fs::{FsError, LocalFs};

#[cfg(windows)]
use std::fs;
#[cfg(windows)]
use support::download;
#[cfg(windows)]
use tangram_fs::ErrorKind;

/// A POSIX target with the folder `/home/u` (dragging between two remote blocks).
fn posix_target() -> Arc<Server> {
    let mut dst = Server::default();
    dst.dir("/home/u", &[]);
    Arc::new(dst)
}

/// Names a Linux server may send that are not a single valid name on Windows. Only names that stay on the
/// local disk if the check were missing: drive (`C:x`), rooted (`\x`) and UNC (`\\h\s\x`) names are tested on
/// `PathStyle::join_name` only, so that a regression can never write elsewhere or reach the network.
#[cfg(windows)]
const BAD_ON_WINDOWS: &[&str] = &[
    r"..\..\..\evil.txt",
    r"sub\evil.txt",
    "x:stream",
    "trail.",
    "trail ",
    "nul.txt",
    "CON",
    "a*b",
    "line\nbreak",
];

#[cfg(windows)]
#[test]
fn names_from_a_posix_server_never_leave_the_target_folder() {
    let root = tangram_testutil::TestDir::new("fs-transfer-names");
    let dst = root.join("a").join("b").join("dst");
    fs::create_dir_all(&dst).unwrap();
    let mut src = Server::default();
    let mut children: Vec<&str> = vec!["good ä ö.txt", "x.y.z", " lead", "sub", "..", r"evil\dir"];
    children.extend_from_slice(BAD_ON_WINDOWS);
    src.dir("/srv/d", &children);
    src.file("/srv/d/good ä ö.txt", "good");
    src.file("/srv/d/x.y.z", "dots");
    src.file("/srv/d/ lead", "lead");
    src.dir("/srv/d/sub", &["inner.txt"]);
    src.file("/srv/d/sub/inner.txt", "inner");
    // A folder `..` and a folder `evil\dir`: skipped with everything in them.
    src.dir("/srv/d/..", &["up.txt", "deeper"]);
    src.file("/srv/d/../up.txt", "up");
    src.dir("/srv/d/../deeper", &["more.txt"]);
    src.file("/srv/d/../deeper/more.txt", "more");
    src.dir(r"/srv/d/evil\dir", &["in.txt"]);
    src.file(r"/srv/d/evil\dir/in.txt", "in");
    for bad in BAD_ON_WINDOWS {
        src.file(&format!("/srv/d/{bad}"), "evil");
    }

    let sum = download(src, &["/srv/d"], &dst);

    assert_eq!(sum.copied, 4, "{sum:?}");
    assert!(sum.fatal.is_none() && !sum.cancelled, "{sum:?}");
    let mut skipped: Vec<&str> = sum.errors.iter().map(FsError::path).collect();
    skipped.sort_unstable();
    let mut expected: Vec<&str> = BAD_ON_WINDOWS.to_vec();
    expected.extend(["..", r"evil\dir"]);
    expected.sort_unstable();
    // Control characters are shown escaped.
    let expected: Vec<String> = expected.iter().map(|n| n.replace('\n', "\\n")).collect();
    assert_eq!(skipped, expected);
    for e in &sum.errors {
        assert_eq!(problem(e), Some(Problem::InvalidName), "{e}");
        assert_eq!(e.kind(), ErrorKind::InvalidPath);
    }
    // Nothing outside `dst`, nothing under a changed name inside it.
    assert_eq!(
        listing(&root),
        vec![
            "a/",
            "a/b/",
            "a/b/dst/",
            "a/b/dst/d/",
            "a/b/dst/d/ lead=lead",
            "a/b/dst/d/good ä ö.txt=good",
            "a/b/dst/d/sub/",
            "a/b/dst/d/sub/inner.txt=inner",
            "a/b/dst/d/x.y.z=dots",
        ]
    );
}

#[test]
fn names_between_two_posix_systems_never_leave_the_target_folder() {
    // A malicious server sends `..`, `.` and absolute names to a POSIX target (dragging between two blocks).
    let mut src = Server::default();
    src.dir("/srv/d", &["ok", "..", "."]);
    src.dir("/srv/d/ok", &[]);
    src.dir("/srv/d/..", &[]);
    src.dir("/srv/d/.", &[]);
    let sum = run(TransferSpec {
        src: Arc::new(src),
        items: vec!["/srv/d".into()],
        dst: posix_target(),
        dst_dir: "/home/u".into(),
        rename: None,
        replace_without_asking: false,
        same_fs: false,
    });
    let mut skipped: Vec<&str> = sum.errors.iter().map(FsError::path).collect();
    skipped.sort_unstable();
    assert_eq!(skipped, [".", ".."], "{sum:?}");
}

#[test]
fn an_invalid_new_name_is_reported() {
    // "Speichern unter" with a name that is not valid at the target (the rename is a name too).
    let root = tangram_testutil::TestDir::new("fs-transfer-badrename");
    let mut src = Server::default();
    src.file("/srv/f.txt", "f");
    let sum = run(TransferSpec {
        src: Arc::new(src),
        items: vec!["/srv/f.txt".into()],
        dst: Arc::new(LocalFs::new()),
        dst_dir: s(&root),
        rename: Some("..".into()),
        replace_without_asking: true,
        same_fs: false,
    });
    assert_eq!(sum.copied, 0);
    assert_eq!(sum.errors.len(), 1);
    assert_eq!(problem(&sum.errors[0]), Some(Problem::InvalidName));
    assert!(listing(&root).is_empty());
}

#[test]
fn an_endless_tree_ends_with_an_error() {
    let src = Server {
        endless: true,
        ..Server::default()
    };
    let dst = posix_target();
    let sum = run(TransferSpec {
        src: Arc::new(src),
        items: vec!["/srv/d".into()],
        dst: dst.clone(),
        dst_dir: "/home/u".into(),
        rename: None,
        replace_without_asking: false,
        same_fs: false,
    });
    assert!(sum.fatal.is_none(), "{sum:?}");
    assert_eq!(sum.errors.len(), 1, "{sum:?}");
    assert_eq!(problem(&sum.errors[0]), Some(Problem::TooDeep));
    let created = dst.created.load(Ordering::Relaxed);
    assert_eq!(created, tangram_fs::transfer::MAX_DEPTH);
}
