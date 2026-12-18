//! Output streams of `tt view` in a remote shell, in-process (Unix): a helper session on pipes with its `tt`
//! socket under an own `HOME`, the real `tt` client (this crate's binary) in a child process, and a program side
//! that takes the stream with `SHELL_STREAM`.
//!
//! `befehl | tt view` and `tt view -- befehl` arrive whole with their channels and end; closing the view
//! (dropping the stream) ends `tt` and its command at once; a program that does not take streams and an older
//! helper give a message instead of a protocol error.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use tangram_fs::LocalFs;
use tangram_helper::{ServeOptions, serve};
use tangram_proto::pipe::{Channel, StreamEnd, StreamKind};
use tangram_proto::shell::ShellEvent;
use tangram_proto::wire::Wire;
use tangram_proto::{
    ClientOptions, Connection, EventSink, Item, Reply, Request, StreamHandle, StreamMsg, caps,
};
use tangram_sys::LocalSystem;

struct Home(tangram_testutil::TestDir);

impl Home {
    fn path(&self) -> &Path {
        self.0.path()
    }
}

/// A helper session for a program that takes streams (`accepts`) or not; the events arrive on the receiver.
fn session(home: &Path, accepts: bool) -> (Connection, mpsc::Receiver<ShellEvent>) {
    let (c_read, s_write) = std::io::pipe().unwrap();
    let (s_read, c_write) = std::io::pipe().unwrap();
    let opts = ServeOptions {
        shell_commands: true,
        ..ServeOptions::default()
    };
    // The listener finds its socket through `HOME` (this test binary changes nothing else in its environment).
    // SAFETY: set before any thread of this test reads the environment; all tests set the same value.
    unsafe { std::env::set_var("HOME", home) };
    std::thread::spawn(move || {
        serve(
            s_read,
            s_write,
            Arc::new(LocalFs::new()),
            Arc::new(LocalSystem::new()),
            opts,
        )
    });
    let (tx, rx) = mpsc::channel();
    let client = ClientOptions {
        on_event: Some(EventSink::new(move |p| {
            if let Ok(ev) = ShellEvent::from_bytes(p) {
                let _ = tx.send(ev);
            }
        })),
        accepts: if accepts {
            vec![caps::SHELL_STREAM.to_owned()]
        } else {
            Vec::new()
        },
        ..ClientOptions::default()
    };
    let conn = Connection::connect(c_read, c_write, client).unwrap();
    wait_for_socket(home);
    (conn, rx)
}

/// Waits until the `tt` socket under `home` takes connections. The file alone is not enough: it is there from
/// `bind` on, and a `tt` that connects before `listen` is refused ("not connected").
fn wait_for_socket(home: &Path) {
    let sock = home.join(".tangram/run/tt-v1.sock");
    let deadline = Instant::now() + Duration::from_secs(5);
    // The probe closes at once: the helper reads its end and goes on.
    while std::os::unix::net::UnixStream::connect(&sock).is_err() {
        assert!(Instant::now() < deadline, "no tt socket");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn tt(home: &Path, args: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_tangram-helper"));
    c.arg("tt")
        .args(args)
        .env("HOME", home)
        .env("TANGRAM_LANG", "en")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    c
}

/// Takes the announced stream; all items until the end.
fn take(conn: &Connection, ev: &ShellEvent) -> (StreamHandle, mpsc::Receiver<StreamMsg>) {
    let ShellEvent::Stream { stream, .. } = ev else {
        panic!("{ev:?}")
    };
    conn.stream_channel(&Request::ShellStream {
        stream: *stream,
        window: 4,
    })
    .unwrap()
}

/// Everything of a stream: bytes per channel and the end. When it stalls, the message names the section (`what`),
/// what came so far and where the threads of `tt` wait.
fn collect(
    h: &StreamHandle,
    rx: &mpsc::Receiver<StreamMsg>,
    tt: &Child,
    what: &str,
) -> (Vec<u8>, Vec<u8>, StreamEnd) {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    loop {
        let Ok(msg) = rx.recv_timeout(Duration::from_secs(10)) else {
            panic!(
                "stream stalled: {what}; {} + {} bytes so far; tt threads: {}",
                out.len(),
                err.len(),
                threads_of(tt.id())
            );
        };
        match msg {
            StreamMsg::Item(Item::Started) => {}
            StreamMsg::Item(Item::ShellData { channel, bytes }) => {
                match channel {
                    Channel::Out => out.extend(bytes),
                    Channel::Err => err.extend(bytes),
                }
                assert!(h.credit(1));
            }
            StreamMsg::Item(other) => panic!("{other:?}"),
            StreamMsg::End(Ok(Reply::ShellEnd(end))) => return (out, err, end),
            StreamMsg::End(other) => panic!("{other:?}"),
        }
    }
}

/// Waits for `tt` to end; when it does not, the message names the section (`what`) and where the threads of `tt`
/// wait, and `tt` is killed.
fn wait(child: &mut Child, limit: Duration, what: &str) -> std::process::ExitStatus {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(s) = child.try_wait().unwrap() {
            return s;
        }
        if Instant::now() >= deadline {
            let threads = threads_of(child.id());
            let _ = child.kill();
            let _ = child.wait();
            panic!("tt did not end: {what}; threads: {threads}");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Name, state and kernel wait channel of each thread of process `pid` (Linux; empty elsewhere).
fn threads_of(pid: u32) -> String {
    let Ok(tasks) = std::fs::read_dir(format!("/proc/{pid}/task")) else {
        return String::new();
    };
    let mut out = Vec::new();
    for t in tasks.flatten() {
        let p = t.path();
        let read = |f: &str| {
            std::fs::read_to_string(p.join(f))
                .unwrap_or_default()
                .trim()
                .to_owned()
        };
        let state = read("status")
            .lines()
            .find(|l| l.starts_with("State:"))
            .unwrap_or_default()
            .to_owned();
        out.push(format!("{} [{state}] {}", read("comm"), read("wchan")));
    }
    out.join("; ")
}

fn stderr_of(child: Child) -> String {
    String::from_utf8_lossy(&child.wait_with_output().unwrap().stderr).into_owned()
}

/// One test function: the environment (`HOME`) is process-wide.
#[test]
fn output_streams_of_tt_view() {
    let home = Home(tangram_testutil::TestDir::new("tt-stream"));
    let (conn, events) = session(home.path(), true);
    assert!(conn.has(caps::SHELL_STREAM));

    // ----- `befehl | tt view`: standard input, live, 100 000 lines through a small window.
    let mut child = tt(home.path(), &["view"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let ev = events.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(
        matches!(&ev, ShellEvent::Stream { kind: StreamKind::Pipe, title, .. } if title.is_empty())
    );
    let (h, rx) = take(&conn, &ev);
    let mut input = child.stdin.take().unwrap();
    let writer = std::thread::spawn(move || {
        for i in 0..100_000 {
            writeln!(input, "line {i} ä").unwrap();
        }
    });
    let (out, err, end) = collect(&h, &rx, &child, "pipe");
    writer.join().unwrap();
    assert_eq!(end, StreamEnd::Eof);
    assert!(err.is_empty());
    let text = String::from_utf8(out).unwrap();
    assert_eq!(text.lines().count(), 100_000);
    assert!(text.ends_with("line 99999 ä\n"));
    assert!(wait(&mut child, Duration::from_secs(5), "pipe").success());

    // ----- `tt view -- befehl`: both channels apart, the exit code of the command.
    let mut child = tt(
        home.path(),
        &["view", "--", "sh", "-c", "echo a; echo b >&2; exit 3"],
    )
    .stdin(Stdio::null())
    .spawn()
    .unwrap();
    let ev = events.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(
        matches!(&ev, ShellEvent::Stream { kind: StreamKind::Command, title, .. } if title == "sh -c \"echo a; echo b >&2; exit 3\""),
        "{ev:?}"
    );
    let (h, rx) = take(&conn, &ev);
    let (out, err, end) = collect(&h, &rx, &child, "command");
    assert_eq!((out.as_slice(), err.as_slice()), (&b"a\n"[..], &b"b\n"[..]));
    assert_eq!(end, StreamEnd::Exit(3));
    assert_eq!(
        wait(&mut child, Duration::from_secs(5), "command").code(),
        Some(3)
    );

    // ----- Closing the view while the command is silent: `tt` and the command end at once.
    let mut child = tt(home.path(), &["view", "--", "sleep", "30"])
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    let ev = events.recv_timeout(Duration::from_secs(5)).unwrap();
    let (h, rx) = take(&conn, &ev);
    assert!(matches!(
        rx.recv_timeout(Duration::from_secs(5)).unwrap(),
        StreamMsg::Item(Item::Started)
    ));
    std::thread::sleep(Duration::from_millis(300));
    let closed = Instant::now();
    drop(h);
    let status = wait(
        &mut child,
        Duration::from_secs(5),
        "closed view, silent command",
    );
    assert!(
        closed.elapsed() < Duration::from_secs(3),
        "{:?}",
        closed.elapsed()
    );
    assert_eq!(status.code(), Some(1));
    let said = stderr_of(child);
    assert!(said.contains("the view was closed"), "{said}");

    // ----- A pipe whose producer is silent: closing ends `tt` too (it does not wait for more input).
    let mut child = tt(home.path(), &["view"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let keep_open = child.stdin.take().unwrap();
    let ev = events.recv_timeout(Duration::from_secs(5)).unwrap();
    let (h, _rx) = take(&conn, &ev);
    std::thread::sleep(Duration::from_millis(300));
    drop(h);
    assert_eq!(
        wait(
            &mut child,
            Duration::from_secs(5),
            "closed view, silent pipe"
        )
        .code(),
        Some(1)
    );
    drop(keep_open);

    // ----- Without a pipe or a command: usage (exit code 2), nothing offered.
    let mut child = tt(home.path(), &["view", "--"])
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    assert_eq!(
        wait(&mut child, Duration::from_secs(5), "usage").code(),
        Some(2)
    );
    assert!(events.try_recv().is_err());
    drop(conn);
}

/// A program that does not take streams: `tt` says so at once, nothing is announced.
#[test]
fn a_program_without_streams_gets_no_offer() {
    // A helper process of its own (with its own `HOME`), for a program side without `shell.stream`.
    let home = Home(tangram_testutil::TestDir::new("tt-stream-old"));
    let helper: PathBuf = env!("CARGO_BIN_EXE_tangram-helper").into();
    assert!(helper.exists());
    // The helper process serves on its stdin/stdout; the program side does not name `shell.stream`.
    let mut h = Command::new(&helper)
        .env("HOME", home.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let (stdin, stdout) = (h.stdin.take().unwrap(), h.stdout.take().unwrap());
    let (tx, rx) = mpsc::channel::<()>();
    let conn = Connection::connect(
        stdout,
        stdin,
        ClientOptions {
            on_event: Some(EventSink::new(move |_| {
                let _ = tx.send(());
            })),
            ..ClientOptions::default()
        },
    )
    .unwrap();
    wait_for_socket(home.path());
    let mut child = tt(home.path(), &["view", "--", "echo", "x"])
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    assert_eq!(
        wait(&mut child, Duration::from_secs(5), "no streams").code(),
        Some(1)
    );
    let said = stderr_of(child);
    assert!(said.contains("does not take output streams"), "{said}");
    assert!(rx.try_recv().is_err(), "nothing announced");
    drop(conn);
    let _ = h.kill();
    let _ = h.wait();
}
