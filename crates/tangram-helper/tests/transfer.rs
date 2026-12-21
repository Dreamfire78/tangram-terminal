//! Transfers through a real `tangram-helper` process on pipes: files written in pieces (`fs.write_stream`),
//! read as a stream, whole trees both ways, no temporary file left after an abort or the end of the session, and a
//! helper without the capability. Files only below the system temp directory.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tangram_fs::transfer::{Phase, Summary, Transfer, TransferSpec};
use tangram_fs::{CommitOptions, ErrorKind, FileSystem, LocalFs, WriteOptions};
use tangram_proto::frame::{self, CLIENT_MAGIC, HELPER_MAGIC, Kind, MAX_FRAME, MessageReader};
use tangram_proto::msg::decode_response;
use tangram_proto::wire::Wire;
use tangram_proto::{
    ClientOptions, Connection, Hello, PROTOCOL_VERSION, PathStyle, RemoteFs, Request, Welcome, caps,
};

fn helper_exe() -> PathBuf {
    if let Some(p) = std::env::var_os("TANGRAM_HELPER_EXE") {
        return PathBuf::from(p);
    }
    PathBuf::from(env!("CARGO_BIN_EXE_tangram-helper"))
}

struct HelperProcess {
    child: Child,
    fs: RemoteFs,
}

impl HelperProcess {
    fn start() -> Self {
        let mut child = Command::new(helper_exe())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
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

    fn fs(&self) -> Arc<dyn FileSystem> {
        Arc::new(self.fs.clone())
    }
}

impl Drop for HelperProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn temp(tag: &str) -> tangram_testutil::TestDir {
    tangram_testutil::TestDir::new(&format!("helper-transfer-{tag}"))
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn names(d: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(d)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

fn run(spec: TransferSpec) -> Summary {
    let t = Transfer::start(spec, None).unwrap();
    let end = Instant::now() + Duration::from_secs(120);
    while t.snapshot().phase != Phase::Done {
        assert!(t.snapshot().question.is_none(), "no conflicts expected");
        assert!(Instant::now() < end, "transfer hangs");
        std::thread::sleep(Duration::from_millis(5));
    }
    t.join().unwrap()
}

fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 31 % 251) as u8).collect()
}

#[test]
fn trees_go_up_and_down_through_the_helper() {
    let h = HelperProcess::start();
    let src = temp("src");
    let mid = temp("mid");
    let back = temp("back");
    std::fs::create_dir_all(src.join("tree/sub")).unwrap();
    let big = pattern(9 * 1024 * 1024 + 123);
    std::fs::write(src.join("tree/big.bin"), &big).unwrap();
    std::fs::write(src.join("tree/sub/small.txt"), "small").unwrap();
    std::fs::write(src.join("tree/empty.txt"), "").unwrap();

    // Upload: local -> helper.
    let up = run(TransferSpec {
        src: Arc::new(LocalFs::new()),
        items: vec![s(&src.join("tree"))],
        dst: h.fs(),
        dst_dir: s(&mid),
        rename: None,
        replace_without_asking: false,
        same_fs: false,
    });
    assert_eq!(up.copied, 3, "{up:?}");
    assert!(up.errors.is_empty() && up.fatal.is_none());
    assert_eq!(std::fs::read(mid.join("tree/big.bin")).unwrap(), big);
    assert_eq!(names(&mid.join("tree")), ["big.bin", "empty.txt", "sub"]);

    // Download: helper -> local.
    let down = run(TransferSpec {
        src: h.fs(),
        items: vec![s(&mid.join("tree"))],
        dst: Arc::new(LocalFs::new()),
        dst_dir: s(&back),
        rename: None,
        replace_without_asking: false,
        same_fs: false,
    });
    assert_eq!(down.copied, 3, "{down:?}");
    assert_eq!(std::fs::read(back.join("tree/big.bin")).unwrap(), big);
    assert_eq!(
        std::fs::read_to_string(back.join("tree/sub/small.txt")).unwrap(),
        "small"
    );
    for d in [src, mid, back] {
        let _ = std::fs::remove_dir_all(d);
    }
}

#[test]
fn an_aborted_or_short_remote_file_leaves_nothing() {
    let h = HelperProcess::start();
    let d = temp("abort");
    let fs = h.fs();
    let w = fs
        .open_write(&s(&d.join("x.bin")), &WriteOptions::default())
        .unwrap();
    w.write_at(0, &[1u8; 1000]).unwrap();
    drop(w);
    // The abort is sent without waiting; a request after it is handled after it on the helper's reader.
    let end = Instant::now() + Duration::from_secs(10);
    while !names(&d).is_empty() {
        assert!(
            Instant::now() < end,
            "temporary file stays: {:?}",
            names(&d)
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let w = fs
        .open_write(&s(&d.join("y.bin")), &WriteOptions::default())
        .unwrap();
    w.write_at(0, &[1u8; 10]).unwrap();
    let e = w
        .commit(&CommitOptions {
            size: 11,
            replace: false,
            modified: None,
        })
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Other, "{e}");
    assert!(names(&d).is_empty(), "{:?}", names(&d));
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn the_end_of_the_session_removes_files_being_written() {
    use std::io::Write;
    let d = temp("session-end");
    let (c_read, s_write) = std::io::pipe().unwrap();
    let (s_read, mut c_write) = std::io::pipe().unwrap();
    let server = std::thread::spawn(move || {
        tangram_helper::serve(
            s_read,
            s_write,
            Arc::new(LocalFs::new()),
            Arc::new(tangram_sys::LocalSystem::new()),
            tangram_helper::ServeOptions::default(),
        )
    });
    // A bare client: HELLO, open a file, write a piece, then the input ends.
    let mut input = c_read;
    frame::read_magic(&mut input, &HELPER_MAGIC, 0).unwrap();
    let mut replies = MessageReader::new(input, 64 << 20);
    c_write.write_all(&CLIENT_MAGIC).unwrap();
    let hello = Hello {
        min_version: PROTOCOL_VERSION,
        max_version: PROTOCOL_VERSION,
        client_version: "test".into(),
        max_message: 64 << 20,
        keepalive: None,
        accepts: Vec::new(),
    };
    frame::write_message(&mut c_write, Kind::Hello, 0, &hello.to_bytes(), 1 << 16).unwrap();
    assert_eq!(replies.read().unwrap().kind, Kind::Welcome);
    let target = s(&d.join("z.bin"));
    let reqs = [
        Request::WriteOpen {
            token: 7,
            path: target,
            mode: None,
        },
        Request::WriteChunk {
            token: 7,
            offset: 0,
            data: vec![2u8; 4096],
        },
    ];
    for (i, r) in reqs.iter().enumerate() {
        let id = i as u64 + 1;
        frame::write_message(&mut c_write, Kind::Request, id, &r.to_bytes(), 1 << 16).unwrap();
        c_write.flush().unwrap();
        let m = replies.read().unwrap();
        assert_eq!((m.kind, m.id), (Kind::Response, id));
        assert!(decode_response(&m.payload).unwrap().is_ok());
    }
    assert_eq!(
        names(&d).len(),
        1,
        "the temporary file exists while writing"
    );
    drop(c_write);
    server.join().unwrap().unwrap();
    assert!(names(&d).is_empty(), "{:?}", names(&d));
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn a_helper_without_write_stream_says_it_is_too_old() {
    let (c_read, mut s_write) = std::io::pipe().unwrap();
    let (mut s_read, c_write) = std::io::pipe().unwrap();
    // An old helper: the handshake without `fs.write_stream`, then silence.
    std::thread::spawn(move || {
        use std::io::Write;
        s_write.write_all(&HELPER_MAGIC).unwrap();
        frame::read_magic(&mut s_read, &CLIENT_MAGIC, 0).unwrap();
        let mut messages = MessageReader::new(s_read, MAX_FRAME);
        let _hello = messages.read().unwrap();
        let welcome = Welcome {
            version: PROTOCOL_VERSION,
            helper_version: "old".into(),
            os: "linux".into(),
            arch: "x86_64".into(),
            path_style: PathStyle::Posix,
            home: Some("/home/u".into()),
            pid: 1,
            capabilities: vec![caps::FS.into(), caps::FS_READ_STREAM.into()],
            max_message: 64 << 20,
            session_daemon_version: None,
            session_warning: None,
        };
        frame::write_message(&mut s_write, Kind::Welcome, 0, &welcome.to_bytes(), 1 << 16).unwrap();
        s_write.flush().unwrap();
        while messages.read().is_ok() {}
    });
    let conn = Connection::connect(c_read, c_write, ClientOptions::default()).unwrap();
    let fs = RemoteFs::new(conn);
    let e = fs
        .open_write("/tmp/x", &WriteOptions::default())
        .err()
        .expect("unsupported");
    assert_eq!(e.kind(), ErrorKind::Unsupported);
    assert_eq!(
        e.cause(),
        Some(tangram_fs::Cause::HelperTooOld {
            capability: "fs.write_stream"
        })
    );
}

/// Throughput of a download from the helper process: `cargo test -p tangram-helper --release --test transfer
/// -- --ignored --nocapture download_speed`.
#[test]
#[ignore = "benchmark"]
fn download_speed() {
    use std::io::Write;
    let h = HelperProcess::start();
    let src = temp("speed-src");
    let dst = temp("speed-dst");
    let mb = 200usize;
    let block = pattern(1 << 20);
    {
        let mut f = std::fs::File::create(src.join("big.bin")).unwrap();
        for _ in 0..mb {
            f.write_all(&block).unwrap();
        }
    }
    let t = Instant::now();
    let down = run(TransferSpec {
        src: h.fs(),
        items: vec![s(&src.join("big.bin"))],
        dst: Arc::new(LocalFs::new()),
        dst_dir: s(&dst),
        rename: None,
        replace_without_asking: false,
        same_fs: false,
    });
    let el = t.elapsed();
    assert_eq!(down.copied, 1, "{down:?}");
    eprintln!(
        "download {mb} MiB: {el:?} ({:.1} MiB/s)",
        mb as f64 / el.as_secs_f64()
    );
    for d in [src, dst] {
        let _ = std::fs::remove_dir_all(d);
    }
}
