//! Durable sessions through the helper, in process: program ↔ helper (`serve` over pipes) ↔ session
//! daemon (`FakeDaemon`, the real daemon protocol and session table with echoing "shells"). Covers the capability,
//! create/attach/input/resize/close, reattach from an offset over a new helper connection, takeover, the order of
//! input, the environment of `CREATE`, lost sessions and a daemon that does not start.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;
use tangram_fs::LocalFs;
use tangram_helper::durable::fake::FakeDaemon;
use tangram_helper::{ServeOptions, SessionSupport, serve};
use tangram_proto::session::{
    AttachSession, CreateSession, DEFAULT_RING, EndReason, SessionErrorKind, SessionState,
};
use tangram_proto::{
    ClientOptions, Connection, Item, RemoteError, Reply, Request, StreamHandle, StreamMsg, caps,
};
use tangram_sys::LocalSystem;

fn helper(daemon: Option<Arc<FakeDaemon>>) -> Connection {
    let (c_read, s_write) = std::io::pipe().unwrap();
    let (s_read, c_write) = std::io::pipe().unwrap();
    let sessions = daemon.map(|d| SessionSupport {
        connector: d,
        daemon_version: Some("fake".into()),
        warning: None,
        base_env: vec![
            ("SSH_CONNECTION".into(), "10.0.0.1 1 10.0.0.2 22".into()),
            ("TERM".into(), "dumb".into()),
        ],
    });
    std::thread::spawn(move || {
        serve(
            s_read,
            s_write,
            Arc::new(LocalFs::new()),
            Arc::new(LocalSystem::new()),
            ServeOptions {
                sessions,
                ..ServeOptions::default()
            },
        )
    });
    Connection::connect(c_read, c_write, ClientOptions::default()).unwrap()
}

fn sid(n: u8) -> String {
    format!("{n:x}").repeat(32)
}

fn create(c: &Connection, n: u8) -> Result<Reply, RemoteError> {
    c.request(&Request::SessionCreate(CreateSession {
        id: sid(n),
        command: None,
        cwd: None,
        env: vec![("TERM".into(), "xterm-256color".into())],
        cols: 80,
        rows: 24,
        ring_limit: DEFAULT_RING,
        orphan_timeout_s: Some(86_400),
    }))
}

fn attach(c: &Connection, n: u8, from: Option<u64>) -> (StreamHandle, mpsc::Receiver<StreamMsg>) {
    c.stream_channel(&Request::SessionAttach(AttachSession {
        id: sid(n),
        from,
        cols: 80,
        rows: 24,
        window: 8,
        orphan_timeout_s: Some(86_400),
    }))
    .unwrap()
}

fn next(rx: &mpsc::Receiver<StreamMsg>) -> StreamMsg {
    rx.recv_timeout(Duration::from_secs(5))
        .expect("stream message")
}

/// Output until `want` was seen; returns (first offset, bytes, items received). Credits every item.
fn read_until(
    h: &StreamHandle,
    rx: &mpsc::Receiver<StreamMsg>,
    want: &[u8],
) -> (u64, Vec<u8>, usize) {
    let mut got = Vec::new();
    let mut first = None;
    let mut items = 0;
    while !got.ends_with(want) {
        match next(rx) {
            StreamMsg::Item(Item::SessionOutput { offset, bytes }) => {
                first.get_or_insert(offset);
                assert_eq!(offset, first.unwrap() + got.len() as u64, "contiguous");
                got.extend_from_slice(&bytes);
                items += 1;
                h.credit(1);
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    (first.unwrap_or(0), got, items)
}

#[test]
fn capability_only_with_sessions() {
    let c = helper(None);
    assert!(!c.has(caps::SESSION));
    assert!(matches!(
        c.request(&Request::SessionList),
        Err(RemoteError::Unsupported(_))
    ));
    let d = Arc::new(FakeDaemon::new());
    let c = helper(Some(d));
    assert!(c.has(caps::SESSION));
    assert_eq!(c.welcome().session_daemon_version.as_deref(), Some("fake"));
}

#[test]
fn shell_survives_the_helper_connection_and_resumes_from_offset() {
    let d = Arc::new(FakeDaemon::new());
    let c = helper(Some(d.clone()));
    assert_eq!(create(&c, 1).unwrap(), Reply::Pid(1000));
    let (h, rx) = attach(&c, 1, None);
    let StreamMsg::Item(Item::SessionStarted(s)) = next(&rx) else {
        panic!()
    };
    assert_eq!((s.start, s.gap), (0, false));
    c.request(&Request::SessionInput {
        id: sid(1),
        bytes: b"hello ".to_vec(),
    })
    .unwrap();
    let (off, got, _) = read_until(&h, &rx, b"hello ");
    assert_eq!((off, got.as_slice()), (0, &b"hello "[..]));
    let seen = 6;
    // The connection goes away (SSH dropped): helper ends, the daemon keeps the session.
    drop(h);
    drop(c);
    std::thread::sleep(Duration::from_millis(100));
    let pty = d.spawner().made()[0].1.clone();
    pty.write_output(b"while away ");
    // New SSH connection, new helper: resume from what we had.
    let c = helper(Some(d.clone()));
    let list = match c.request(&Request::SessionList).unwrap() {
        Reply::Sessions(l) => l,
        r => panic!("{r:?}"),
    };
    assert_eq!(list.len(), 1);
    assert!(!list[0].attached);
    assert_eq!(list[0].state, SessionState::Running);
    assert_eq!(list[0].written, seen + 11);
    let (h, rx) = attach(&c, 1, Some(seen));
    let StreamMsg::Item(Item::SessionStarted(s)) = next(&rx) else {
        panic!()
    };
    assert_eq!((s.start, s.gap), (seen, false));
    let (off, got, _) = read_until(&h, &rx, b"while away ");
    assert_eq!((off, got.as_slice()), (seen, &b"while away "[..]));
    // A repeated CREATE (its answer got lost) does not start a second shell.
    let again = create(&c, 1).unwrap_err();
    assert!(matches!(again, RemoteError::Session(e) if e.kind == SessionErrorKind::AlreadyExists));
    assert_eq!(d.spawner().made().len(), 1);
    // Close: the stream ends with `Closed`, the shell is hung up.
    c.request(&Request::SessionClose { id: sid(1) }).unwrap();
    match next(&rx) {
        StreamMsg::End(Ok(Reply::SessionEnd(EndReason::Closed))) => {}
        other => panic!("{other:?}"),
    }
    assert!(pty.log().contains(&"hangup".to_owned()));
    drop(h);
}

#[test]
fn input_keeps_its_order_and_create_gets_the_login_environment() {
    let d = Arc::new(FakeDaemon::new());
    let c = helper(Some(d.clone()));
    create(&c, 2).unwrap();
    let (h, rx) = attach(&c, 2, None);
    assert!(matches!(
        next(&rx),
        StreamMsg::Item(Item::SessionStarted(_))
    ));
    let mut want = Vec::new();
    for i in 0..300 {
        let key = format!("{i},");
        want.extend_from_slice(key.as_bytes());
        // Not waiting for the answers, as the program does.
        c.request_async(
            &Request::SessionInput {
                id: sid(2),
                bytes: key.into_bytes(),
            },
            |_| {},
        )
        .unwrap();
    }
    let (_, got, _) = read_until(&h, &rx, b"299,");
    assert_eq!(got, want);
    let (spec, _) = d.spawner().made()[0].clone();
    assert!(
        spec.env
            .contains(&("SSH_CONNECTION".into(), "10.0.0.1 1 10.0.0.2 22".into()))
    );
    assert!(spec.env.contains(&("TERM".into(), "xterm-256color".into())));
    assert!(!spec.env.contains(&("TERM".into(), "dumb".into())));
}

#[test]
fn second_attach_takes_over_and_resize_and_exit_arrive() {
    let d = Arc::new(FakeDaemon::new());
    let c1 = helper(Some(d.clone()));
    let c2 = helper(Some(d.clone()));
    create(&c1, 3).unwrap();
    let (_h1, rx1) = attach(&c1, 3, None);
    assert!(matches!(
        next(&rx1),
        StreamMsg::Item(Item::SessionStarted(_))
    ));
    let (h2, rx2) = attach(&c2, 3, None);
    assert!(matches!(
        next(&rx2),
        StreamMsg::Item(Item::SessionStarted(_))
    ));
    match next(&rx1) {
        StreamMsg::End(Ok(Reply::SessionEnd(EndReason::TakenOver))) => {}
        other => panic!("{other:?}"),
    }
    c2.request(&Request::SessionResize {
        id: sid(3),
        cols: 120,
        rows: 40,
    })
    .unwrap();
    let pty = d.spawner().made()[0].1.clone();
    assert!(pty.log().contains(&"resize 120x40".to_owned()));
    c2.request(&Request::SessionInput {
        id: sid(3),
        bytes: b"exit 3\n".to_vec(),
    })
    .unwrap();
    match next(&rx2) {
        StreamMsg::Item(Item::SessionExited { code, .. }) => assert_eq!(code, Some(3)),
        other => panic!("{other:?}"),
    }
    match next(&rx2) {
        StreamMsg::End(Ok(Reply::SessionEnd(EndReason::Exited))) => {}
        other => panic!("{other:?}"),
    }
    drop(h2);
}

#[test]
fn lost_session_and_a_daemon_that_does_not_start() {
    let d = Arc::new(FakeDaemon::new());
    let c = helper(Some(d.clone()));
    create(&c, 4).unwrap();
    d.restart();
    drop(c);
    let c = helper(Some(d.clone()));
    let (_h, rx) = attach(&c, 4, Some(0));
    match next(&rx) {
        StreamMsg::End(Err(RemoteError::Session(e))) => {
            assert_eq!(e.kind, SessionErrorKind::NotFound)
        }
        other => panic!("{other:?}"),
    }
    let broken = Arc::new(FakeDaemon::new());
    broken
        .broken
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let c = helper(Some(broken));
    match create(&c, 5) {
        Err(RemoteError::Session(e)) => assert_eq!(e.kind, SessionErrorKind::Daemon),
        other => panic!("{other:?}"),
    }
}

/// `SESSION_STATUS` never starts a daemon: `None` before, the daemon's PID and session count once one runs,
/// over the open link or a connection of its own.
#[test]
fn status_reports_a_running_daemon_without_starting_one() {
    let d = Arc::new(FakeDaemon::new());
    let c = helper(Some(d.clone()));
    assert_eq!(
        c.request(&Request::SessionStatus).unwrap(),
        Reply::SessionStatus(None)
    );
    assert!(!d.is_running(), "a status query must not start the daemon");
    create(&c, 1).unwrap();
    create(&c, 2).unwrap();
    let Reply::SessionStatus(Some(s)) = c.request(&Request::SessionStatus).unwrap() else {
        panic!("expected a status")
    };
    assert_eq!((s.pid, s.sessions), (std::process::id(), 2));
    assert_eq!(s.version, tangram_proto::session::SESSION_PROTOCOL);
    // A new helper without a link asks over a connection of its own.
    drop(c);
    let c = helper(Some(d.clone()));
    let Reply::SessionStatus(Some(s)) = c.request(&Request::SessionStatus).unwrap() else {
        panic!("expected a status")
    };
    assert_eq!(s.sessions, 2);
}

/// `SESSION_LIST` never starts a daemon either (a look at the sessions must leave nothing behind on the
/// target): empty before, the sessions once one runs, over a connection of its own.
#[test]
fn list_never_starts_a_daemon() {
    let d = Arc::new(FakeDaemon::new());
    let c = helper(Some(d.clone()));
    assert_eq!(
        c.request(&Request::SessionList).unwrap(),
        Reply::Sessions(Vec::new())
    );
    assert!(!d.is_running(), "a list query must not start the daemon");
    create(&c, 1).unwrap();
    drop(c);
    let c = helper(Some(d.clone()));
    let Reply::Sessions(l) = c.request(&Request::SessionList).unwrap() else {
        panic!("expected a list")
    };
    assert_eq!(
        l.iter().map(|s| s.id.clone()).collect::<Vec<_>>(),
        vec![sid(1)]
    );
    // The short connection is closed again (it would keep an idle daemon alive).
    wait_connections(&d, 0);
}

fn wait_connections(d: &FakeDaemon, want: usize) {
    let end = std::time::Instant::now() + Duration::from_secs(5);
    while d.open_connections() != want && std::time::Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(d.open_connections(), want);
}

/// The helper holds its connection to the daemon only while a request (an attached session) is running, so
/// an old daemon can end for idleness although the SSH connection stays; the next request connects again.
#[test]
fn link_to_the_daemon_is_released_without_attached_sessions() {
    let d = Arc::new(FakeDaemon::new());
    let c = helper(Some(d.clone()));
    assert_eq!(create(&c, 1).unwrap(), Reply::Pid(1000));
    // Nothing attached: the link is gone, the session lives on in the daemon.
    wait_connections(&d, 0);
    let (h, rx) = attach(&c, 1, None);
    let StreamMsg::Item(Item::SessionStarted(_)) = next(&rx) else {
        panic!()
    };
    c.request(&Request::SessionInput {
        id: sid(1),
        bytes: b"one".to_vec(),
    })
    .unwrap();
    read_until(&h, &rx, b"one");
    // Attached: the link stays, also while other short requests come and go.
    c.request(&Request::SessionList).unwrap();
    assert_eq!(d.open_connections(), 1);
    // The stream ends (session closed): the link is released again.
    c.request(&Request::SessionClose { id: sid(1) }).unwrap();
    match next(&rx) {
        StreamMsg::End(Ok(Reply::SessionEnd(EndReason::Closed))) => {}
        other => panic!("{other:?}"),
    }
    drop(h);
    wait_connections(&d, 0);
    // A new request connects again.
    assert_eq!(create(&c, 2).unwrap(), Reply::Pid(1001));
    let Reply::SessionStatus(Some(s)) = c.request(&Request::SessionStatus).unwrap() else {
        panic!("expected a status")
    };
    assert_eq!(s.sessions, 1);
    wait_connections(&d, 0);
}
