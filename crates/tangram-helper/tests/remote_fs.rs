//! `RemoteFs` against a real `tangram-helper` process over its stdin/stdout pipes must pass the same suite as
//! `LocalFs` (crates/tangram-fs/tests/suite). Files only below the system temp directory.
#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "../../tangram-fs/tests/suite/mod.rs"]
mod suite;

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;
use tangram_fs::FileSystem;
use tangram_proto::{ClientOptions, Connection, RemoteFs, RemoteSystem};
use tangram_sys::SystemSource;

/// The helper binary under test. Cargo bakes in the path at build time; when the test binary runs elsewhere
/// (a cross-built Linux test started in WSL sees a `C:\...` path), `TANGRAM_HELPER_EXE` or the binary next to
/// the nearest `tangram-helper` file above the test binary (the profile directory) is used instead.
fn helper_exe() -> PathBuf {
    if let Some(p) = std::env::var_os("TANGRAM_HELPER_EXE") {
        return PathBuf::from(p);
    }
    let built = PathBuf::from(env!("CARGO_BIN_EXE_tangram-helper"));
    if built.exists() {
        return built;
    }
    let name = format!("tangram-helper{}", std::env::consts::EXE_SUFFIX);
    std::env::current_exe()
        .ok()
        .and_then(|t| {
            t.ancestors()
                .skip(1)
                .map(|d| d.join(&name))
                .find(|p| p.is_file())
        })
        .unwrap_or(built)
}

/// A helper child process and the client on its pipes; killed and reaped on drop.
struct HelperProcess {
    child: Child,
    fs: RemoteFs,
}

impl HelperProcess {
    fn start() -> Self {
        let mut child = Command::new(helper_exe())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // Diagnostics are not read by the test: discard so a full pipe cannot block the helper.
            .stderr(Stdio::null())
            .spawn()
            .expect("start tangram-helper");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = child.stdout.take().expect("stdout");
        let conn = Connection::connect(stdout, stdin, ClientOptions::default()).expect("handshake");
        Self {
            child,
            fs: RemoteFs::new(conn),
        }
    }
}

impl Drop for HelperProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl suite::Fixture for HelperProcess {
    fn fs(&self) -> &dyn FileSystem {
        &self.fs
    }
}

suite::fs_suite!(HelperProcess::start());

#[test]
fn handshake_reports_helper_facts() {
    let h = HelperProcess::start();
    let w = h.fs.connection().welcome();
    assert_eq!(w.version, tangram_proto::PROTOCOL_VERSION);
    assert_eq!(w.os, std::env::consts::OS);
    assert_eq!(w.pid, h.child.id());
    assert_eq!(w.path_style, tangram_proto::PathStyle::host());
    assert_eq!(h.fs.home_dir(), tangram_fs::LocalFs::new().home_dir());
    for cap in tangram_helper::capabilities() {
        assert!(w.has(&cap));
    }
}

#[test]
fn helper_exits_when_the_client_goes_away() {
    let mut h = HelperProcess::start();
    // Dropping the last client handle stops the writer thread, which closes the helper's stdin.
    let fs = std::mem::replace(&mut h.fs, RemoteFs::new(in_process_connection()));
    drop(fs);
    let end = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(status) = h.child.try_wait().unwrap() {
            assert!(status.success(), "{status:?}");
            break;
        }
        assert!(std::time::Instant::now() < end, "helper did not exit");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A connection to an in-process server on pipes (placeholder; the server thread ends with the connection).
fn in_process_connection() -> Connection {
    let (c_read, s_write) = std::io::pipe().unwrap();
    let (s_read, c_write) = std::io::pipe().unwrap();
    std::thread::spawn(move || {
        let _ = tangram_helper::serve(
            s_read,
            s_write,
            std::sync::Arc::new(tangram_fs::LocalFs::new()),
            std::sync::Arc::new(tangram_sys::LocalSystem::new()),
            tangram_helper::ServeOptions::default(),
        );
    });
    Connection::connect(c_read, c_write, ClientOptions::default()).unwrap()
}

#[test]
fn killed_helper_fails_pending_and_new_requests() {
    let mut h = HelperProcess::start();
    let t = suite::TempDir::new("killed");
    std::fs::write(t.s("f.log"), "a\n").unwrap();
    let (tx, rx) = mpsc::channel();
    let _follow =
        h.fs.follow(
            &t.s("f.log"),
            tangram_fs::FollowOptions {
                initial_lines: 1,
                interval: Duration::from_millis(30),
                max_chunk: 1 << 16,
            },
            tx,
        )
        .unwrap();
    h.child.kill().unwrap();
    h.child.wait().unwrap();
    // The follower reports the lost connection as an error event.
    let got = suite::wait_for(&rx, 10, |e| matches!(e, tangram_fs::FollowEvent::Error(_)));
    let Some(tangram_fs::FollowEvent::Error(e)) = got else {
        panic!("no error event")
    };
    assert_eq!(e.kind(), tangram_fs::ErrorKind::Disconnected, "{e}");
    let err = h.fs.stat(&t.root()).unwrap_err();
    assert_eq!(err.kind(), tangram_fs::ErrorKind::Disconnected);
    assert!(h.fs.connection().is_closed());
}

#[test]
fn remote_system_over_the_helper() {
    let h = HelperProcess::start();
    let sys = RemoteSystem::new(h.fs.connection().clone()).unwrap();
    let s = sys.sample().unwrap();
    assert!(s.mem_total > 0);
    assert!(!s.cpu_cores.is_empty());
    let procs = sys.processes().unwrap();
    assert!(
        procs.iter().any(|p| p.pid == h.child.id()),
        "helper itself is listed"
    );
    // Boot time (`sys.boot`): in every sample, before the sample itself.
    assert!(h.fs.connection().has(tangram_proto::caps::SYS_BOOT));
    assert!(
        s.boot_time > 0 && s.uptime_secs().is_some(),
        "{}",
        s.boot_time
    );
    // Disk usage (`sys.disks`) and disk I/O at the end of every sample.
    assert!(h.fs.connection().has(tangram_proto::caps::SYS_DISKS));
    let disks = sys.disks().unwrap();
    assert!(
        disks
            .iter()
            .any(|d| d.state == tangram_sys::DiskState::Ok && d.total > 0),
        "{disks:?}"
    );
    #[cfg(any(windows, target_os = "linux"))]
    assert!(
        !sys.sample().unwrap().disk_io.is_empty(),
        "disk I/O arrives"
    );
    // The helper refuses to terminate itself (tangram-sys protection), with the error kind intact.
    let err = sys
        .terminate(h.child.id(), tangram_sys::Signal::Kill)
        .unwrap_err();
    assert_eq!(err.kind, tangram_sys::ErrorKind::InvalidArgument);
    let err = sys.terminate(0, tangram_sys::Signal::Term).unwrap_err();
    assert_eq!(err.kind, tangram_sys::ErrorKind::InvalidArgument);

    // Subscription: samples pushed at the interval, stopped by dropping the handle.
    let (tx, rx) = mpsc::channel();
    let sub = sys.subscribe(Duration::from_millis(60), tx).unwrap();
    for _ in 0..3 {
        let s = rx.recv_timeout(Duration::from_secs(5)).expect("sample");
        assert!(s.mem_total > 0);
    }
    drop(sub);
    let end = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            _ => assert!(std::time::Instant::now() < end, "subscription did not stop"),
        }
    }
}

#[test]
fn terminate_a_child_process_through_the_helper() {
    let h = HelperProcess::start();
    let sys = RemoteSystem::new(h.fs.connection().clone()).unwrap();
    // A harmless process of our own that waits forever: another helper whose stdin stays open.
    let mut victim = Command::new(helper_exe())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    sys.terminate(victim.id(), tangram_sys::Signal::Kill)
        .unwrap();
    let status = victim.wait().unwrap();
    assert!(!status.success());
}
