//! The Unix socket of `tangram view`: private folder, rights without a window, stale sockets, peer check.

use super::*;
use crate::ipc::{Op, VERSION};
use std::os::unix::fs::symlink;
use std::sync::Mutex;
use std::time::Duration;
use tangram_testutil::TestDir;

/// The umask is process-wide: the tests that set it run one after the other.
static UMASK: Mutex<()> = Mutex::new(());

/// Runs `f` with the umask `mask` (restored afterwards).
fn with_umask<T>(mask: libc::mode_t, f: impl FnOnce() -> T) -> T {
    let _g = UMASK.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: umask has no preconditions; the old value is put back below.
    let old = unsafe { libc::umask(mask) };
    let r = f();
    // SAFETY: as above.
    unsafe { libc::umask(old) };
    r
}

fn mode(p: &Path) -> u32 {
    std::fs::symlink_metadata(p).unwrap().mode() & 0o7777
}

fn chmod(p: &Path, mode: u32) {
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).unwrap();
}

fn is_root() -> bool {
    euid() == 0
}

fn req(path: &str) -> Request {
    Request {
        v: VERSION,
        ..Request::new(Op::View, path.into())
    }
}

/// A fresh runtime folder like the one systemd makes (0700, ours).
fn runtime() -> TestDir {
    let d = TestDir::new("ipc-rt");
    chmod(&d, 0o700);
    d
}

#[test]
fn folder_and_socket_are_private_even_with_umask_022() {
    let state = TestDir::new("ipc-state");
    let rt = runtime();
    with_umask(0o022, || {
        // Fallback below the state folder.
        let l = bind(&state, None).unwrap();
        let dir = state.join(STATE_SUBDIR);
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&dir.join(socket_name(&state))), 0o600);
        drop(l);
        // Below the runtime folder.
        let l = bind(&state, Some(&rt)).unwrap();
        let dir = rt.join(RUNTIME_SUBDIR);
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&dir.join(socket_name(&state))), 0o600);
        drop(l);
    });
}

#[test]
fn runtime_folder_is_used_only_when_fit() {
    let state = TestDir::new("ipc-state");
    let rt = runtime();
    let fallback = state.join(STATE_SUBDIR);
    assert_eq!(socket_dir(&state, Some(&rt)), rt.join(RUNTIME_SUBDIR));
    assert_eq!(socket_dir(&state, None), fallback);
    // Readable for others is fine (the socket folder below is 0700), writable is not.
    chmod(&rt, 0o755);
    assert_eq!(socket_dir(&state, Some(&rt)), rt.join(RUNTIME_SUBDIR));
    chmod(&rt, 0o775);
    assert_eq!(socket_dir(&state, Some(&rt)), fallback);
    chmod(&rt, 0o700);
    // A link to a fit folder, a relative path, a missing folder.
    let link = state.join("rt-link");
    symlink(rt.path(), &link).unwrap();
    assert_eq!(socket_dir(&state, Some(&link)), fallback);
    assert_eq!(socket_dir(&state, Some(Path::new("rel/run"))), fallback);
    assert_eq!(socket_dir(&state, Some(&rt.join("missing"))), fallback);
    // A folder of another user.
    if !is_root() {
        assert_eq!(socket_dir(&state, Some(Path::new("/"))), fallback);
    }
}

#[test]
fn link_or_foreign_folder_is_refused_and_left_alone() {
    // The socket folder is a link to a private folder of ours.
    let state = TestDir::new("ipc-state");
    let target = runtime();
    symlink(target.path(), state.join(STATE_SUBDIR)).unwrap();
    assert!(matches!(bind(&state, None), Err(IpcError::FolderLink(_))));
    assert_eq!(std::fs::read_dir(target.path()).unwrap().count(), 0);

    // Ours, but open to others: refused and not chmod-ed.
    let state = TestDir::new("ipc-state");
    let dir = state.join(STATE_SUBDIR);
    std::fs::create_dir(&dir).unwrap();
    chmod(&dir, 0o755);
    assert_eq!(
        bind(&state, None).err(),
        Some(IpcError::FolderMode {
            path: dir.display().to_string(),
            mode: 0o755
        })
    );
    assert_eq!(mode(&dir), 0o755);
    // The client refuses it too (it never says "no instance", which would start one).
    assert!(matches!(
        send_in(&state, None, &req("/")),
        Err(SendError::Failed(IpcError::FolderMode { .. }))
    ));

    // A file where the folder belongs.
    let state = TestDir::new("ipc-state");
    std::fs::write(state.join(STATE_SUBDIR), b"x").unwrap();
    assert!(matches!(
        bind(&state, None),
        Err(IpcError::FolderNotFolder(_))
    ));

    // A folder of another user (root's `/`).
    if !is_root() {
        assert_eq!(
            check_private_dir(Path::new("/")),
            Err(IpcError::FolderOwner {
                path: "/".into(),
                uid: 0
            })
        );
    }
}

#[test]
fn folder_problems_from_lstat() {
    let d = runtime();
    let m = |p: &Path| std::fs::symlink_metadata(p).unwrap();
    let own = euid();
    assert_eq!(dir_problem(&m(&d), own), None);
    assert_eq!(
        dir_problem(&m(&d), own.wrapping_add(1)),
        Some(DirProblem::Owner(own))
    );
    chmod(&d, 0o710);
    assert_eq!(dir_problem(&m(&d), own), Some(DirProblem::Mode(0o710)));
    chmod(&d, 0o701);
    assert_eq!(dir_problem(&m(&d), own), Some(DirProblem::Mode(0o701)));
    chmod(&d, 0o700);
    let f = d.join("f");
    std::fs::write(&f, b"").unwrap();
    assert_eq!(dir_problem(&m(&f), own), Some(DirProblem::NotFolder));
    let l = d.join("l");
    symlink(d.path(), &l).unwrap();
    assert_eq!(dir_problem(&m(&l), own), Some(DirProblem::Link));
}

#[test]
fn stale_socket_is_replaced_and_live_one_kept() {
    let state = TestDir::new("ipc-state");
    let rt = runtime();
    // An ended instance leaves its socket file behind (dropping the listener does not remove it).
    drop(bind(&state, Some(&rt)).unwrap());
    let sock = rt.join(RUNTIME_SUBDIR).join(socket_name(&state));
    assert!(
        std::fs::symlink_metadata(&sock)
            .unwrap()
            .file_type()
            .is_socket()
    );
    assert!(matches!(
        send_in(&state, Some(&rt), &req("/")),
        Err(SendError::NoInstance)
    ));
    serve_in(&state, Some(&rt), |_| Reply::ok().into()).unwrap();
    // A second server finds the live one and keeps its socket.
    assert_eq!(
        serve_in(&state, Some(&rt), |_| Reply::ok().into()).err(),
        Some(IpcError::PipeTaken)
    );
    assert!(send_in(&state, Some(&rt), &req("/")).ok().unwrap().ok);
}

#[test]
fn link_or_file_at_the_socket_name_is_left_alone() {
    let state = TestDir::new("ipc-state");
    let rt = runtime();
    let dir = rt.join(RUNTIME_SUBDIR);
    DirBuilder::new().mode(0o700).create(&dir).unwrap();
    let sock = dir.join(socket_name(&state));
    // A link to a socket of a live server elsewhere: never followed (connect, remove) nor replaced.
    let other = TestDir::new("ipc-state");
    let other_rt = runtime();
    serve_in(&other, Some(&other_rt), |_| Reply::ok().into()).unwrap();
    let target = other_rt.join(RUNTIME_SUBDIR).join(socket_name(&other));
    symlink(&target, &sock).unwrap();
    assert_eq!(
        bind(&state, Some(&rt)).err(),
        Some(IpcError::NotOurSocket(sock.display().to_string()))
    );
    assert!(
        std::fs::symlink_metadata(&sock)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(
        std::fs::symlink_metadata(&target)
            .unwrap()
            .file_type()
            .is_socket()
    );
    // A plain file.
    std::fs::remove_file(&sock).unwrap();
    std::fs::write(&sock, b"keep").unwrap();
    assert!(matches!(
        bind(&state, Some(&rt)),
        Err(IpcError::NotOurSocket(_))
    ));
    assert_eq!(std::fs::read(&sock).unwrap(), b"keep");
}

#[test]
fn round_trip_over_the_socket() {
    let state = TestDir::new("ipc-state");
    let rt = runtime();
    assert!(matches!(
        send_in(&state, Some(&rt), &req("/")),
        Err(SendError::NoInstance)
    ));
    serve_in(&state, Some(&rt), |r: Request| {
        if r.path.ends_with("bad") {
            Reply::error(&IpcError::Os("nein".into())).into()
        } else {
            Reply::ok().into()
        }
    })
    .unwrap();
    assert!(send_in(&state, Some(&rt), &req("/")).ok().unwrap().ok);
    let bad = send_in(&state, Some(&rt), &req("/bad")).ok().unwrap();
    assert_eq!(bad.error.as_deref(), Some("nein"));
    // Without the runtime folder the client looks below the state folder, where nobody listens.
    assert!(matches!(
        send_in(&state, None, &req("/")),
        Err(SendError::NoInstance)
    ));
}

#[test]
fn streams_over_the_socket() {
    use std::io::{Read, Write};
    use tangram_proto::pipe::{Channel, Frame, FrameReader, read_frame};
    let state = TestDir::new("ipc-state");
    let rt = runtime();
    let (tx, rx) = std::sync::mpsc::channel();
    serve_in(&state, Some(&rt), move |r: Request| {
        if r.op != Op::Stream {
            return Reply::ok().into();
        }
        let tx = tx.clone();
        Handled {
            reply: Reply::ok().for_stream(),
            take: Some(Box::new(move |c| {
                let _ = tx.send(c);
            })),
        }
    })
    .unwrap();
    let mut s = Request::new(Op::Stream, String::new());
    s.stream = Some(crate::ipc::StreamInfo {
        command: false,
        title: String::new(),
    });
    let (reply, mut sock) = send_stream_in(&state, Some(&rt), &s).ok().unwrap();
    assert!(reply.ok && reply.stream);
    let mut conn = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    // The server listens on meanwhile.
    assert!(send_in(&state, Some(&rt), &req("/")).ok().unwrap().ok);
    sock.write_all(
        &Frame::Data {
            channel: Channel::Out,
            bytes: b"hello\n".to_vec(),
        }
        .to_bytes(),
    )
    .unwrap();
    let mut fr = FrameReader::new();
    let mut buf = vec![0u8; 4096];
    let frame = loop {
        let n = conn.read(&mut buf).unwrap();
        fr.push(&buf[..n]);
        if let Some(f) = fr.next_frame().unwrap() {
            break f;
        }
    };
    assert!(
        matches!(frame, Frame::Data { channel: Channel::Out, ref bytes } if bytes == b"hello\n")
    );
    // Silence: the reader sees a tick.
    let e = conn.read(&mut buf).unwrap_err();
    assert!(matches!(
        e.kind(),
        ErrorKind::WouldBlock | ErrorKind::TimedOut
    ));
    conn.write_all(&Frame::Ack.to_bytes()).unwrap();
    let mut back = FrameReader::new();
    assert_eq!(read_frame(&mut sock, &mut back).unwrap(), Some(Frame::Ack));
    // Closing the block: `tt` sees the end.
    drop(conn);
    assert_eq!(read_frame(&mut sock, &mut back).unwrap(), None);
    let _ = sock.read(&mut buf);
}

#[test]
fn peer_must_be_the_same_user() {
    assert!(check_peer_uid(1000, 1000).is_ok());
    for (peer, own) in [(0, 1000), (1001, 1000), (1000, 0), (u32::MAX, 1000)] {
        let e = check_peer_uid(peer, own).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::PermissionDenied, "{peer} {own}");
    }
    // The real query on both ends of a socket pair of this process.
    let (a, b) = UnixStream::pair().unwrap();
    assert_eq!(peer_uid(&a).unwrap(), euid());
    assert!(check_peer(&a).is_ok());
    assert!(check_peer(&b).is_ok());
}
