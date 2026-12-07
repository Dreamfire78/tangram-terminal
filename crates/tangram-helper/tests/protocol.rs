//! Protocol behaviour of the helper session (in-process over `std::io::pipe`): handshake and versions, foreign
//! output, unknown operations, malformed and oversized messages, cancellation, credit flow control, limits.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{PipeReader, PipeWriter, Write};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tangram_fs::{FileSystem, LocalFs};
use tangram_helper::{ServeError, ServeOptions, serve};
use tangram_proto::frame::{
    self, CLIENT_MAGIC, FrameError, HELPER_MAGIC, Kind, MAX_FRAME, Message, MessageReader,
};
use tangram_proto::msg::{decode_response, encode_credit};
use tangram_proto::wire::{Encoder, Wire};
use tangram_proto::{
    ClientOptions, ConnectError, Connection, Hello, HelloKeepalive, Item, KeepaliveOptions,
    PROTOCOL_VERSION, Reject, RemoteError, RemoteFs, Reply, Request, Welcome, caps,
};
use tangram_sys::LocalSystem;

struct TempDir(tangram_testutil::TestDir);

impl TempDir {
    fn new(tag: &str) -> Self {
        Self(tangram_testutil::TestDir::new(&format!("helper-{tag}")))
    }
    fn s(&self, name: &str) -> String {
        self.0.join(name).to_string_lossy().into_owned()
    }
}

/// Server on pipes; returns the client ends and the server thread.
fn server(opts: ServeOptions) -> (PipeReader, PipeWriter, JoinHandle<Result<(), ServeError>>) {
    let (c_read, s_write) = std::io::pipe().unwrap();
    let (s_read, c_write) = std::io::pipe().unwrap();
    let t = std::thread::spawn(move || {
        serve(
            s_read,
            s_write,
            Arc::new(LocalFs::new()),
            Arc::new(LocalSystem::new()),
            opts,
        )
    });
    (c_read, c_write, t)
}

/// A hand-driven client that speaks raw frames.
struct Raw {
    r: MessageReader<PipeReader>,
    w: PipeWriter,
}

impl Raw {
    fn start(opts: ServeOptions) -> (Self, Welcome, JoinHandle<Result<(), ServeError>>) {
        Self::start_with(opts, None)
    }

    fn start_with(
        opts: ServeOptions,
        keepalive: Option<HelloKeepalive>,
    ) -> (Self, Welcome, JoinHandle<Result<(), ServeError>>) {
        let (r, mut w, t) = server(opts);
        w.write_all(&CLIENT_MAGIC).unwrap();
        let hello = Hello {
            min_version: 1,
            max_version: PROTOCOL_VERSION,
            client_version: "raw".into(),
            max_message: 1 << 24,
            keepalive,
            accepts: Vec::new(),
        };
        frame::write_message(&mut w, Kind::Hello, 0, &hello.to_bytes(), 1 << 16).unwrap();
        let mut r = r;
        frame::read_magic(&mut r, &HELPER_MAGIC, 0).unwrap();
        let mut raw = Raw {
            r: MessageReader::new(r, 1 << 24),
            w,
        };
        let m = raw.recv();
        assert_eq!(m.kind, Kind::Welcome);
        (raw, Welcome::from_bytes(&m.payload).unwrap(), t)
    }

    fn send(&mut self, kind: Kind, id: u64, payload: &[u8]) {
        frame::write_message(&mut self.w, kind, id, payload, 1 << 16).unwrap();
    }

    fn request(&mut self, id: u64, req: &Request) {
        self.send(Kind::Request, id, &req.to_bytes());
    }

    fn recv(&mut self) -> Message {
        self.r.read().unwrap()
    }

    fn response(&mut self, id: u64) -> tangram_proto::Response {
        loop {
            let m = self.recv();
            if m.kind == Kind::Response && m.id == id {
                return decode_response(&m.payload).unwrap();
            }
        }
    }

    fn item(&mut self) -> (u64, Item) {
        let m = self.recv();
        assert_eq!(m.kind, Kind::Item, "expected an item, got {:?}", m.kind);
        (m.id, Item::from_bytes(&m.payload).unwrap())
    }
}

#[test]
fn handshake_rejects_unknown_versions() {
    let (mut r, mut w, t) = server(ServeOptions::default());
    w.write_all(&CLIENT_MAGIC).unwrap();
    let hello = Hello {
        min_version: PROTOCOL_VERSION + 1,
        max_version: PROTOCOL_VERSION + 5,
        client_version: "future".into(),
        max_message: 1 << 20,
        keepalive: None,
        accepts: Vec::new(),
    };
    frame::write_message(&mut w, Kind::Hello, 0, &hello.to_bytes(), 1 << 16).unwrap();
    frame::read_magic(&mut r, &HELPER_MAGIC, 0).unwrap();
    let m = MessageReader::new(r, MAX_FRAME).read().unwrap();
    assert_eq!(m.kind, Kind::Reject);
    let rej = Reject::from_bytes(&m.payload).unwrap();
    assert_eq!(rej.max_version, PROTOCOL_VERSION);
    assert!(matches!(
        t.join().unwrap(),
        Err(ServeError::Rejected { client_min, .. }) if client_min == PROTOCOL_VERSION + 1
    ));
}

/// A fake helper that answers the handshake with `REJECT`: the client reports the helper's versions.
#[test]
fn client_reports_rejection() {
    let (c_read, mut s_write) = std::io::pipe().unwrap();
    let (s_read, c_write) = std::io::pipe().unwrap();
    let fake = std::thread::spawn(move || {
        let _keep = s_read;
        s_write.write_all(&HELPER_MAGIC).unwrap();
        let rej = Reject {
            min_version: 7,
            max_version: 9,
            helper_version: "9.0".into(),
            message: "too old".into(),
        };
        frame::write_message(&mut s_write, Kind::Reject, 0, &rej.to_bytes(), 1 << 16).unwrap();
    });
    match Connection::connect(c_read, c_write, ClientOptions::default()) {
        Err(ConnectError::Rejected(r)) => assert_eq!((r.min_version, r.max_version), (7, 9)),
        other => panic!("expected rejection, got {other:?}"),
    }
    fake.join().unwrap();
}

#[test]
fn client_skips_foreign_output_before_the_magic() {
    let (c_read, mut s_write) = std::io::pipe().unwrap();
    let (s_read, c_write) = std::io::pipe().unwrap();
    let t = std::thread::spawn(move || {
        // e.g. a login script that prints to stdout before the helper starts
        s_write
            .write_all(b"Last login: today\r\nwelcome!\n")
            .unwrap();
        serve(
            s_read,
            s_write,
            Arc::new(LocalFs::new()),
            Arc::new(LocalSystem::new()),
            ServeOptions::default(),
        )
    });
    let conn = Connection::connect(c_read, c_write, ClientOptions::default()).unwrap();
    assert_eq!(conn.request(&Request::Ping), Ok(Reply::Unit));
    drop(conn);
    t.join().unwrap().unwrap();
}

#[test]
fn client_gives_up_on_endless_foreign_output() {
    let (c_read, mut s_write) = std::io::pipe().unwrap();
    let (_s_read, c_write) = std::io::pipe().unwrap();
    let t = std::thread::spawn(move || {
        let junk = vec![b'x'; 80 * 1024];
        let _ = s_write.write_all(&junk);
    });
    // More than 64 KiB without the helper's magic: an unexpected answer, shown shortened.
    match Connection::connect(c_read, c_write, ClientOptions::default()) {
        Err(ConnectError::Unexpected { output }) => {
            assert!(
                output.starts_with("xxx") && output.ends_with('…'),
                "{output}"
            );
        }
        other => panic!("{other:?}"),
    }
    t.join().unwrap();
}

#[test]
fn helper_requires_the_client_magic() {
    let (_r, mut w, t) = server(ServeOptions::default());
    w.write_all(b"GET / HTTP/1.1\r\n").unwrap();
    assert!(matches!(
        t.join().unwrap(),
        Err(ServeError::Frame(FrameError::BadMagic))
    ));
}

#[test]
fn single_byte_text_only_for_clients_that_ask_for_it() {
    use tangram_fs::{Encoding, FileContent};
    let dir = TempDir::new("enc");
    let p = dir.s("latin1.txt");
    std::fs::write(&p, b"hinzugef\xFCgt\n").unwrap();
    let (mut raw, welcome, t) = Raw::start(ServeOptions::default());
    assert!(welcome.has(caps::FS_ENCODINGS));
    // An older client sends READ_FILE: Windows-1252 text comes back as binary, never with an encoding code it
    // could not decode.
    raw.request(
        1,
        &Request::ReadFile {
            path: p.clone(),
            max_bytes: 1 << 20,
        },
    );
    assert!(matches!(
        raw.response(1),
        Ok(Reply::Content(FileContent::Binary { .. }))
    ));
    // A newer client sends READ_TEXT.
    raw.request(
        2,
        &Request::ReadText {
            path: p.clone(),
            max_bytes: 1 << 20,
            encoding: None,
            raw: false,
        },
    );
    match raw.response(2) {
        Ok(Reply::Content(FileContent::Text { text, format, .. })) => {
            assert_eq!(text, "hinzugefügt\n");
            assert_eq!(format.encoding, Encoding::Windows1252);
        }
        r => panic!("unexpected {r:?}"),
    }
    raw.request(
        3,
        &Request::ReadText {
            path: p.clone(),
            max_bytes: 1 << 20,
            encoding: Some(Encoding::Utf8),
            raw: false,
        },
    );
    assert!(matches!(raw.response(3), Err(RemoteError::Fs(_))));
    // A future encoding code is a bad request of this message only; the session stays.
    let mut e = Encoder::new();
    e.u16(tangram_proto::op::READ_TEXT);
    e.str(&p);
    e.u64(1 << 20);
    e.u8(1);
    e.u8(200);
    raw.send(Kind::Request, 4, &e.into_bytes());
    assert!(matches!(raw.response(4), Err(RemoteError::BadRequest(_))));
    raw.request(5, &Request::Ping);
    assert_eq!(raw.response(5), Ok(Reply::Unit));
    drop(raw);
    t.join().unwrap().unwrap();
}

#[test]
fn unknown_and_malformed_requests_keep_the_session() {
    let (mut raw, welcome, t) = Raw::start(ServeOptions::default());
    assert_eq!(welcome.version, PROTOCOL_VERSION);
    // Unknown operation code (reserved range for commands from the remote shell).
    let mut e = Encoder::new();
    e.u16(0xBE);
    e.str("future field");
    raw.send(Kind::Request, 1, &e.into_bytes());
    assert!(matches!(raw.response(1), Err(RemoteError::Unsupported(_))));
    // Truncated payload of a known operation.
    let mut e = Encoder::new();
    e.u16(tangram_proto::op::RENAME);
    e.str("only-one-path");
    raw.send(Kind::Request, 2, &e.into_bytes());
    assert!(matches!(raw.response(2), Err(RemoteError::BadRequest(_))));
    // ID 0 is reserved.
    raw.request(0, &Request::Ping);
    assert!(matches!(raw.response(0), Err(RemoteError::BadRequest(_))));
    // Unknown frames from the client are ignored; credits/cancels for unknown IDs too.
    raw.send(Kind::Event, 0, b"?");
    raw.send(Kind::Cancel, 99, &[]);
    raw.send(Kind::Credit, 98, &encode_credit(5));
    // Still alive.
    raw.request(3, &Request::Ping);
    assert_eq!(raw.response(3), Ok(Reply::Unit));
    drop(raw);
    t.join().unwrap().unwrap();
}

#[test]
fn corrupt_stream_ends_the_session() {
    let (mut raw, _, t) = Raw::start(ServeOptions::default());
    raw.w
        .write_all(&((MAX_FRAME + 1) as u32).to_le_bytes())
        .unwrap();
    raw.w.write_all(&[0u8; 10]).unwrap();
    assert!(matches!(
        t.join().unwrap(),
        Err(ServeError::Frame(FrameError::BadLength(_)))
    ));
}

#[test]
fn oversized_request_ends_the_session() {
    let opts = ServeOptions {
        max_message: 1000,
        ..ServeOptions::default()
    };
    let (mut raw, welcome, t) = Raw::start(opts);
    assert_eq!(welcome.max_message, 1000);
    raw.send(Kind::Request, 1, &[0u8; 5000]);
    assert!(matches!(
        t.join().unwrap(),
        Err(ServeError::Frame(FrameError::MessageTooLarge { id: 1, .. }))
    ));
}

#[test]
fn cancel_ends_a_stream() {
    let dir = TempDir::new("cancel");
    let (mut raw, _, t) = Raw::start(ServeOptions::default());
    raw.request(
        5,
        &Request::Watch {
            path: dir.0.to_string_lossy().into_owned(),
        },
    );
    assert_eq!(raw.item(), (5, Item::Started));
    raw.send(Kind::Cancel, 5, &[]);
    assert_eq!(raw.response(5), Err(RemoteError::Cancelled));
    // A stream that cannot start answers with the error instead of `Started`.
    raw.request(
        6,
        &Request::Watch {
            path: dir.s("missing"),
        },
    );
    match raw.response(6) {
        Err(RemoteError::Fs(e)) => assert_eq!(e.kind(), tangram_fs::ErrorKind::NotFound),
        other => panic!("{other:?}"),
    }
    drop(raw);
    t.join().unwrap().unwrap();
}

#[test]
fn read_stream_respects_credits() {
    let dir = TempDir::new("credit");
    let p = dir.s("data.bin");
    let data: Vec<u8> = (0..10_000u32).map(|i| (i % 253) as u8).collect();
    std::fs::write(&p, &data).unwrap();
    let (mut raw, _, t) = Raw::start(ServeOptions::default());
    raw.request(
        1,
        &Request::ReadStream {
            path: p.clone(),
            max_bytes: 1 << 20,
            chunk: 1000,
            window: 2,
        },
    );
    assert_eq!(raw.item(), (1, Item::Started));
    let mut got = Vec::new();
    for _ in 0..2 {
        let (_, Item::Bytes(b)) = raw.item() else {
            panic!("bytes expected")
        };
        got.extend(b);
    }
    // Window exhausted: the helper must wait. Prove it with a ping that overtakes the stream.
    std::thread::sleep(Duration::from_millis(200));
    raw.request(2, &Request::Ping);
    let m = raw.recv();
    assert_eq!(
        (m.kind, m.id),
        (Kind::Response, 2),
        "no chunk without credit"
    );
    raw.send(Kind::Credit, 1, &encode_credit(1));
    let (_, Item::Bytes(b)) = raw.item() else {
        panic!("bytes expected")
    };
    got.extend(b);
    raw.send(Kind::Credit, 1, &encode_credit(100));
    loop {
        let m = raw.recv();
        match m.kind {
            Kind::Item => {
                let Item::Bytes(b) = Item::from_bytes(&m.payload).unwrap() else {
                    panic!()
                };
                got.extend(b);
            }
            Kind::Response => {
                assert_eq!(
                    decode_response(&m.payload).unwrap(),
                    Ok(Reply::Done { bytes: 10_000 })
                );
                break;
            }
            k => panic!("{k:?}"),
        }
    }
    assert_eq!(got, data);
    drop(raw);
    t.join().unwrap().unwrap();
}

#[test]
fn busy_when_too_many_requests_run() {
    let dir = TempDir::new("busy");
    let opts = ServeOptions {
        max_inflight: 1,
        ..ServeOptions::default()
    };
    let (mut raw, _, t) = Raw::start(opts);
    raw.request(
        1,
        &Request::Watch {
            path: dir.0.to_string_lossy().into_owned(),
        },
    );
    assert_eq!(raw.item(), (1, Item::Started));
    raw.request(2, &Request::Ping);
    assert_eq!(raw.response(2), Err(RemoteError::Busy));
    raw.request(1, &Request::Ping);
    raw.send(Kind::Cancel, 1, &[]);
    // The duplicate ID 1 is refused, then the stream ends with `Cancelled`.
    let mut seen = Vec::new();
    while seen.len() < 2 {
        let m = raw.recv();
        if m.kind == Kind::Response {
            seen.push(decode_response(&m.payload).unwrap());
        }
    }
    assert!(seen.contains(&Err(RemoteError::Cancelled)), "{seen:?}");
    assert!(
        seen.iter()
            .any(|r| matches!(r, Err(RemoteError::BadRequest(_)) | Err(RemoteError::Busy))),
        "{seen:?}"
    );
    drop(raw);
    t.join().unwrap().unwrap();
}

/// Large messages in both directions are fragmented; limits are enforced with `TooLarge` without ending the
/// session.
#[test]
fn large_messages_and_limits_through_the_client() {
    let dir = TempDir::new("large");
    let (c_read, c_write, t) = server(ServeOptions {
        max_message: 4 << 20,
        ..ServeOptions::default()
    });
    let opts = ClientOptions {
        max_message: 2 << 20,
        ..ClientOptions::default()
    };
    let fs = RemoteFs::new(Connection::connect(c_read, c_write, opts).unwrap());
    let p = dir.s("big.txt");
    // 1.5 MiB: more than one fragment and more than one frame in both directions.
    let text: String = (0..120_000)
        .map(|i| format!("line {i:07}\n"))
        .collect::<String>();
    assert!(text.len() > 1 << 20);
    let info = fs
        .write_file(&p, &text, tangram_fs::TextFormat::default(), None)
        .unwrap();
    assert_eq!(info.size, text.len() as u64);
    let tangram_fs::FileContent::Text { text: back, .. } = fs.read_file(&p, 8 << 20).unwrap()
    else {
        panic!("text expected")
    };
    assert_eq!(back, text);

    // Request above the helper's limit: refused locally, nothing sent.
    let huge = "x".repeat(5 << 20);
    let e = fs
        .write_file(
            &dir.s("huge.txt"),
            &huge,
            tangram_fs::TextFormat::default(),
            None,
        )
        .unwrap_err();
    assert_eq!(e.kind(), tangram_fs::ErrorKind::TooLarge);
    assert!(!std::path::Path::new(&dir.s("huge.txt")).exists());

    // Response above the client's limit: the helper answers TooLarge instead.
    std::fs::write(dir.s("three.txt"), "y".repeat(3 << 20)).unwrap();
    let e = fs.read_file(&dir.s("three.txt"), 8 << 20).unwrap_err();
    assert_eq!(e.kind(), tangram_fs::ErrorKind::TooLarge);
    // Raw bytes go in chunks and are not bound by the message limit.
    assert_eq!(
        fs.read_bytes(&dir.s("three.txt"), 8 << 20).unwrap().len(),
        3 << 20
    );
    // The session is still usable.
    assert!(fs.stat(&p).is_ok());
    drop(fs);
    t.join().unwrap().unwrap();
}

#[test]
fn timeout_and_concurrent_requests() {
    let (c_read, c_write, t) = server(ServeOptions::default());
    let conn = Connection::connect(c_read, c_write, ClientOptions::default()).unwrap();
    let fs = RemoteFs::new(conn.clone());
    // Many threads share one connection (as FsWorker does).
    let dir = TempDir::new("concurrent");
    std::thread::scope(|s| {
        for i in 0..16 {
            let fs = fs.clone();
            let p = dir.s(&format!("f{i}.txt"));
            s.spawn(move || {
                for _ in 0..20 {
                    fs.write_file(&p, "abc", tangram_fs::TextFormat::default(), None)
                        .unwrap();
                    assert_eq!(fs.stat(&p).unwrap().size, 3);
                }
            });
        }
    });
    assert_eq!(
        conn.request_timeout(&Request::Ping, Duration::from_secs(5)),
        Ok(Reply::Unit)
    );
    drop((fs, conn));
    t.join().unwrap().unwrap();
}

/// A system source with a bug: the panic is answered as `Internal`, the session goes on.
struct PanickingSystem;

impl tangram_sys::SystemSource for PanickingSystem {
    fn sample(&self) -> tangram_sys::Result<tangram_sys::SystemSample> {
        Err(tangram_sys::SysError::new(
            tangram_sys::ErrorKind::Other,
            "no",
        ))
    }
    fn processes(&self) -> tangram_sys::Result<Vec<tangram_sys::ProcessInfo>> {
        panic!("bug in a source (expected in this test)")
    }
    fn terminate(&self, _: u32, _: tangram_sys::Signal) -> tangram_sys::Result<()> {
        Ok(())
    }
    fn terminate_tree(
        &self,
        _: u32,
        _: tangram_sys::Signal,
    ) -> tangram_sys::Result<tangram_sys::TreeReport> {
        Ok(tangram_sys::TreeReport::default())
    }
}

#[test]
fn panic_in_a_handler_answers_internal() {
    let (c_read, s_write) = std::io::pipe().unwrap();
    let (s_read, c_write) = std::io::pipe().unwrap();
    let t = std::thread::spawn(move || {
        serve(
            s_read,
            s_write,
            Arc::new(LocalFs::new()),
            Arc::new(PanickingSystem),
            ServeOptions {
                max_inflight: 1,
                ..ServeOptions::default()
            },
        )
    });
    let conn = Connection::connect(c_read, c_write, ClientOptions::default()).unwrap();
    assert!(matches!(
        conn.request(&Request::Processes),
        Err(RemoteError::Internal(_))
    ));
    // The slot was freed (max_inflight 1) and the session still answers.
    assert_eq!(conn.request(&Request::Ping), Ok(Reply::Unit));
    drop(conn);
    t.join().unwrap().unwrap();
}

#[test]
fn remote_paths_normalize_without_round_trip() {
    let (c_read, c_write, t) = server(ServeOptions::default());
    let fs = RemoteFs::new(Connection::connect(c_read, c_write, ClientOptions::default()).unwrap());
    let local = LocalFs::new();
    assert_eq!(fs.home_dir(), local.home_dir());
    assert_eq!(
        fs.normalize("~", None).unwrap(),
        local.normalize("~", None).unwrap()
    );
    drop(fs);
    t.join().unwrap().unwrap();
}

/// A client that promised a keepalive and then goes silent (connection dropped without an end) ends the
/// helper after the announced limit, cleaned up like at the end of input (open uploads removed).
#[test]
fn keepalive_silence_ends_the_helper_like_end_of_input() {
    let dir = TempDir::new("idle");
    let ka = HelloKeepalive {
        interval: Duration::from_millis(100),
        idle_limit: Duration::from_secs(2),
    };
    let (mut raw, welcome, t) = Raw::start_with(ServeOptions::default(), Some(ka));
    assert!(welcome.has(caps::KEEPALIVE));
    raw.request(
        1,
        &Request::WriteOpen {
            token: 7,
            path: dir.s("f.txt"),
            mode: None,
        },
    );
    assert_eq!(raw.response(1), Ok(Reply::Unit));
    assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 1);
    let t0 = Instant::now();
    let r = t.join().unwrap();
    let took = t0.elapsed();
    assert!(matches!(r, Err(ServeError::Idle(_))), "{r:?}");
    assert!(took >= Duration::from_millis(1500), "{took:?}");
    assert!(took < Duration::from_secs(10), "{took:?}");
    // The temporary file of the open upload is gone.
    assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 0);
    drop(raw);
}

/// Without a keepalive in `HELLO` (an older program) silence never ends the helper (as before the keepalive existed).
#[test]
fn without_keepalive_silence_is_no_end() {
    let (raw, welcome, t) = Raw::start(ServeOptions::default());
    assert!(!welcome.has(caps::KEEPALIVE));
    std::thread::sleep(Duration::from_millis(1500));
    assert!(!t.is_finished());
    drop(raw);
    assert!(t.join().unwrap().is_ok());
}

/// The pings of a client with keepalive keep the helper alive well past its idle limit.
#[test]
fn client_pings_keep_the_helper_alive() {
    let (c_read, c_write, t) = server(ServeOptions::default());
    let opts = ClientOptions {
        keepalive: Some(KeepaliveOptions {
            interval: Duration::from_millis(100),
            dead_after: Duration::from_secs(5),
            helper_idle: Duration::from_secs(2),
        }),
        ..ClientOptions::default()
    };
    let conn = Connection::connect(c_read, c_write, opts).unwrap();
    assert!(conn.has(caps::KEEPALIVE));
    std::thread::sleep(Duration::from_secs(3));
    assert!(!t.is_finished());
    assert_eq!(conn.request(&Request::Ping), Ok(Reply::Unit));
    drop(conn);
    assert!(t.join().unwrap().is_ok());
}
