//! The `--run-as` mode: files and system data only, nothing under `$HOME`.
//! The helper is started with `HOME`/`USERPROFILE` on a fresh folder; afterwards the folder must still be empty.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use tangram_fs::FileSystem;
use tangram_proto::{ClientOptions, Connection, RemoteError, RemoteFs, Request, caps};

fn helper_exe() -> PathBuf {
    if let Some(p) = std::env::var_os("TANGRAM_HELPER_EXE") {
        return PathBuf::from(p);
    }
    PathBuf::from(env!("CARGO_BIN_EXE_tangram-helper"))
}

struct Scratch(tangram_testutil::TestDir);

impl Scratch {
    fn new(tag: &str) -> Self {
        Scratch(tangram_testutil::TestDir::new(&format!("runas-{tag}")))
    }
}

struct Helper {
    child: Child,
    conn: Connection,
}

impl Helper {
    fn start(home: &Path, args: &[&str]) -> Self {
        let mut child = Command::new(helper_exe())
            .args(args)
            .env("HOME", home)
            .env("USERPROFILE", home)
            .env_remove("TANGRAM_HOME")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("start tangram-helper");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = child.stdout.take().expect("stdout");
        let conn = Connection::connect(stdout, stdin, ClientOptions::default()).expect("handshake");
        Self { child, conn }
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn entries(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .expect("read home")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect()
}

#[test]
fn offers_only_files_and_system_data() {
    let home = Scratch::new("caps");
    let h = Helper::start(&home.0, &["--run-as"]);
    let w = h.conn.welcome();
    assert!(w.has(caps::FS) && w.has(caps::SYS));
    assert!(!w.has(caps::SESSION));
    assert!(!w.has(caps::SHELL_COMMANDS));
    assert!(w.session_daemon_version.is_none() && w.session_warning.is_none());
    // The home in WELCOME stays the real one of the process (here: the scratch folder).
    assert_eq!(
        w.home.as_deref().map(Path::new),
        Some(home.0.as_path()),
        "home of WELCOME"
    );
}

#[test]
fn serves_fs_and_sys_rejects_sessions_and_leaves_home_empty() {
    let home = Scratch::new("serve");
    let work = Scratch::new("work");
    std::fs::write(work.0.join("a.txt"), "hello").unwrap();
    let h = Helper::start(&home.0, &["--run-as"]);
    let fs = RemoteFs::new(h.conn.clone());
    let list = fs.list_dir(work.0.to_str().unwrap()).expect("list_dir");
    assert!(list.iter().any(|e| e.name == "a.txt"));
    let sample = h.conn.request(&Request::Sample);
    assert!(sample.is_ok(), "sys.sample: {sample:?}");
    for req in [Request::SessionList, Request::SessionStatus] {
        assert!(
            matches!(h.conn.request(&req), Err(RemoteError::Unsupported(_))),
            "{req:?}"
        );
    }
    drop(fs);
    drop(h);
    assert_eq!(entries(&home.0), Vec::<String>::new(), "nothing under HOME");
}

#[test]
fn extra_arguments_are_refused() {
    let home = Scratch::new("args");
    let out = Command::new(helper_exe())
        .args(["--run-as", "--sessions"])
        .env("HOME", &home.0)
        .env("USERPROFILE", &home.0)
        .stdin(Stdio::null())
        .output()
        .expect("run helper");
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    assert_eq!(entries(&home.0), Vec::<String>::new());
}
