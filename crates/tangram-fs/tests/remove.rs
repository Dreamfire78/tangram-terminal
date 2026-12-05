//! Deleting for good (`remove`): files, folders (recursive) and links; links never touch their target.
//! Everything happens below the system temp directory.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use tangram_fs::*;

struct TempDir(tangram_testutil::TestDir);

impl TempDir {
    fn new(tag: &str) -> Self {
        Self(tangram_testutil::TestDir::new(&format!("fs-rm-{tag}")))
    }
    fn s(&self, name: &str) -> String {
        self.0.join(name).to_string_lossy().into_owned()
    }
}

#[test]
fn removes_file_and_folder_recursively() {
    let t = TempDir::new("tree");
    let fs = LocalFs::new();
    std::fs::create_dir_all(t.s("d/sub/deeper")).unwrap();
    std::fs::write(t.s("d/sub/deeper/f.txt"), "x").unwrap();
    std::fs::write(t.s("d/a.txt"), "y").unwrap();
    std::fs::write(t.s("single.txt"), "z").unwrap();
    fs.remove(&t.s("single.txt")).unwrap();
    assert!(!std::path::Path::new(&t.s("single.txt")).exists());
    fs.remove(&t.s("d")).unwrap();
    assert!(!std::path::Path::new(&t.s("d")).exists());
    assert_eq!(
        fs.remove(&t.s("d")).unwrap_err().kind(),
        ErrorKind::NotFound
    );
}

#[cfg(windows)]
#[test]
fn removing_a_junction_keeps_its_target() {
    let t = TempDir::new("junction");
    let fs = LocalFs::new();
    std::fs::create_dir_all(t.s("target/inner")).unwrap();
    std::fs::write(t.s("target/inner/keep.txt"), "keep").unwrap();
    std::fs::write(t.s("target/top.txt"), "keep").unwrap();
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J", &t.s("jn"), &t.s("target")])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !made {
        eprintln!("junction could not be created here, skipping");
        return;
    }
    assert!(std::path::Path::new(&t.s("jn/top.txt")).exists());
    fs.remove(&t.s("jn")).unwrap();
    assert!(!std::path::Path::new(&t.s("jn")).exists());
    assert!(std::path::Path::new(&t.s("target/top.txt")).is_file());
    assert!(std::path::Path::new(&t.s("target/inner/keep.txt")).is_file());

    // A folder that contains a junction: the recursive delete must not walk into the target either.
    std::fs::create_dir_all(t.s("outer")).unwrap();
    let made = std::process::Command::new("cmd")
        .args([
            "/C",
            "mklink",
            "/J",
            &t.0.join("outer").join("jn2").to_string_lossy(),
            &t.s("target"),
        ])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    assert!(made);
    fs.remove(&t.s("outer")).unwrap();
    assert!(!std::path::Path::new(&t.s("outer")).exists());
    assert!(std::path::Path::new(&t.s("target/top.txt")).is_file());
    assert!(std::path::Path::new(&t.s("target/inner/keep.txt")).is_file());
}

#[cfg(windows)]
#[test]
fn removing_a_directory_symlink_keeps_its_target() {
    let t = TempDir::new("symlink");
    let fs = LocalFs::new();
    std::fs::create_dir_all(t.s("target")).unwrap();
    std::fs::write(t.s("target/top.txt"), "keep").unwrap();
    if std::os::windows::fs::symlink_dir(t.s("target"), t.s("lnk")).is_err() {
        eprintln!("symlinks not permitted here, skipping");
        return;
    }
    fs.remove(&t.s("lnk")).unwrap();
    assert!(!std::path::Path::new(&t.s("lnk")).exists());
    assert!(std::path::Path::new(&t.s("target/top.txt")).is_file());
}
