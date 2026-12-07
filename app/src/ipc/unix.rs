//! Unix transport: a Unix socket `tangram-<key>.sock` in a private folder of this user, one request and one
//! answer per connection.
//!
//! - Folder: `$XDG_RUNTIME_DIR/tangram` when `$XDG_RUNTIME_DIR` is an absolute path to a real directory of this
//!   user that others cannot write to, else `<state folder>/run`. The folder is created with 0700 and checked with
//!   `lstat`: a real directory (no link), owned by this user, no group/other bits. Nothing that exists is ever
//!   chmod-ed; a folder that fails the check turns `tt` off (with a notice) instead of being used.
//! - The socket is bound inside that folder, so no other user can reach it, not even in the moment before its
//!   chmod to 0600. No `umask`: it is process-wide, and the program creates files and starts shells on other
//!   threads at the same time.
//! - Both ends check the uid of the other end (`SO_PEERCRED` / `getpeereid`); the server closes connections of
//!   other users and notes them on stderr.
//! - A stale socket is removed only when it is a socket of this user in the checked folder and nobody answers on
//!   it. A link or any other kind of file there is never followed, never removed, and stops the server.
//!
//! An output stream (`tt view`) ends its request with a line break instead of closing its
//! sending side, gets its answer with a line break too and keeps the connection for the frames
//! ([`UnixConn`]). An older instance waits for the end of the request in vain and gives no
//! answer: `tt` then says the instance is too old.
//!
//! The same pattern as the helper's sockets (`tangram-helper`: session daemon and `tt`), mirrored here because the
//! app does not link the helper and its messages go through the catalog.

use std::fs::{DirBuilder, Metadata};
use std::io::{self, ErrorKind, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use super::{
    Handled, IpcError, MAX_MESSAGE, Reply, Request, decode_reply, decode_request, encode,
    instance_key,
};
use crate::view::log::stream::StreamConn;

/// How long a stream reader waits for data before it looks whether its block was closed.
const STREAM_TICK: Duration = Duration::from_millis(250);

const IO_LIMIT: Duration = Duration::from_secs(2);
/// The socket folder below `$XDG_RUNTIME_DIR`.
const RUNTIME_SUBDIR: &str = "tangram";
/// The socket folder below the state folder (when `$XDG_RUNTIME_DIR` is missing or unfit).
const STATE_SUBDIR: &str = "run";
/// Refused connections noted on stderr per run; a flood would otherwise fill the log.
const REFUSALS_NOTED: u32 = 20;

fn euid() -> u32 {
    // SAFETY: geteuid has no preconditions and cannot fail.
    unsafe { libc::geteuid() }
}

// ----- folder ------------------------------------------------------------------------------

/// `$XDG_RUNTIME_DIR`, when set.
fn runtime_env() -> Option<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// Whether `dir` may hold the socket folder: an absolute path to a real directory (`lstat`) of this user that
/// neither group nor others can write to.
fn runtime_fit(dir: &Path) -> bool {
    dir.is_absolute()
        && std::fs::symlink_metadata(dir)
            .is_ok_and(|m| m.file_type().is_dir() && m.uid() == euid() && m.mode() & 0o022 == 0)
}

/// The socket folder of the instance with `state_dir`; `runtime` is `$XDG_RUNTIME_DIR`. Server and client use the
/// same choice.
fn socket_dir(state_dir: &Path, runtime: Option<&Path>) -> PathBuf {
    match runtime.filter(|r| runtime_fit(r)) {
        Some(r) => r.join(RUNTIME_SUBDIR),
        None => state_dir.join(STATE_SUBDIR),
    }
}

fn socket_name(state_dir: &Path) -> String {
    format!("tangram-{}.sock", instance_key(state_dir))
}

/// What makes a folder unfit to hold the socket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DirProblem {
    Link,
    NotFolder,
    /// Owned by this uid.
    Owner(u32),
    /// Group or other bits set (the permission bits).
    Mode(u32),
}

/// Checks `lstat` data `m` of a folder that must be private to the user `own`: a real directory, owned by `own`,
/// no group/other bits.
fn dir_problem(m: &Metadata, own: u32) -> Option<DirProblem> {
    let ft = m.file_type();
    if ft.is_symlink() {
        Some(DirProblem::Link)
    } else if !ft.is_dir() {
        Some(DirProblem::NotFolder)
    } else if m.uid() != own {
        Some(DirProblem::Owner(m.uid()))
    } else if m.mode() & 0o077 != 0 {
        Some(DirProblem::Mode(m.mode() & 0o7777))
    } else {
        None
    }
}

fn problem_error(dir: &Path, p: DirProblem) -> IpcError {
    let path = dir.display().to_string();
    match p {
        DirProblem::Link => IpcError::FolderLink(path),
        DirProblem::NotFolder => IpcError::FolderNotFolder(path),
        DirProblem::Owner(uid) => IpcError::FolderOwner { path, uid },
        DirProblem::Mode(mode) => IpcError::FolderMode { path, mode },
    }
}

/// Checks the socket folder (`lstat`: never follows a link, never repairs anything).
fn check_private_dir(dir: &Path) -> Result<(), IpcError> {
    let m = std::fs::symlink_metadata(dir).map_err(|e| path_error(dir, &e))?;
    match dir_problem(&m, euid()) {
        None => Ok(()),
        Some(p) => Err(problem_error(dir, p)),
    }
}

/// Creates the socket folder with 0700 when it is missing (its parent with the usual rights), then checks it.
fn ensure_private_dir(dir: &Path) -> Result<(), IpcError> {
    if let Some(parent) = dir.parent() {
        std::fs::create_dir_all(parent).map_err(|e| path_error(parent, &e))?;
    }
    match DirBuilder::new().mode(0o700).create(dir) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
        Err(e) => return Err(path_error(dir, &e)),
    }
    check_private_dir(dir)
}

// ----- peer --------------------------------------------------------------------------------

/// User id of the process at the other end of `s`.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn peer_uid(s: &UnixStream) -> io::Result<u32> {
    let mut cred = libc::ucred {
        pid: 0,
        uid: u32::MAX,
        gid: u32::MAX,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: `cred` and `len` are valid out-parameters of the size given.
    let rc = unsafe {
        libc::getsockopt(
            s.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut cred).cast(),
            &mut len,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(cred.uid)
}

/// User id of the process at the other end of `s`.
#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn peer_uid(s: &UnixStream) -> io::Result<u32> {
    let mut uid = u32::MAX;
    let mut gid = u32::MAX;
    // SAFETY: valid fd and out-parameters.
    if unsafe { libc::getpeereid(s.as_raw_fd(), &mut uid, &mut gid) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(uid)
}

/// Only processes of the user `own` may talk to us (root, too, is refused when we are not root).
fn check_peer_uid(peer: u32, own: u32) -> io::Result<()> {
    if peer == own {
        Ok(())
    } else {
        Err(io::Error::new(
            ErrorKind::PermissionDenied,
            format!("peer runs as uid {peer}, not as uid {own}"),
        ))
    }
}

/// Both ends check that the other end runs as this user.
fn check_peer(s: &UnixStream) -> io::Result<()> {
    check_peer_uid(peer_uid(s)?, euid())
}

static REFUSALS: AtomicU32 = AtomicU32::new(0);

/// Notes a refused connection on stderr (the first [`REFUSALS_NOTED`] of a run).
fn note_refused(e: &io::Error) {
    let n = REFUSALS.fetch_add(1, Ordering::Relaxed);
    if n < REFUSALS_NOTED {
        eprintln!("tangram: tt socket: connection refused: {e}");
    } else if n == REFUSALS_NOTED {
        eprintln!("tangram: tt socket: further refused connections are not noted");
    }
}

// ----- server ------------------------------------------------------------------------------

/// No network drives are detected on Unix.
pub(super) fn is_remote_drive(_path: &str) -> bool {
    false
}

fn path_error(path: &Path, e: &std::io::Error) -> IpcError {
    IpcError::PathDetail {
        path: path.display().to_string(),
        detail: e.to_string(),
    }
}

fn read_limited(s: &mut UnixStream) -> std::io::Result<Vec<u8>> {
    let mut buf = Vec::new();
    s.take(MAX_MESSAGE as u64 + 1).read_to_end(&mut buf)?;
    Ok(buf)
}

/// A message up to the end of the sending side or a line break (a stream request, which keeps
/// its connection); returns the message and what came after the line break.
fn read_message(s: &mut UnixStream) -> std::io::Result<(Vec<u8>, Vec<u8>)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        if let Some(i) = buf.iter().position(|&b| b == b'\n') {
            let rest = buf.split_off(i + 1);
            buf.pop();
            return Ok((buf, rest));
        }
        if buf.len() > MAX_MESSAGE {
            return Ok((buf, Vec::new()));
        }
        match s.read(&mut chunk)? {
            0 => return Ok((buf, Vec::new())),
            n => buf.extend_from_slice(&chunk[..n]),
        }
    }
}

/// The instance's end of an accepted stream; dropping it closes the socket (`tt` sees the end).
struct UnixConn {
    s: UnixStream,
    /// Bytes that came with the request.
    pending: Vec<u8>,
}

impl StreamConn for UnixConn {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if !self.pending.is_empty() {
            let n = buf.len().min(self.pending.len());
            buf[..n].copy_from_slice(&self.pending[..n]);
            self.pending.drain(..n);
            return Ok(n);
        }
        Read::read(&mut self.s, buf)
    }

    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        Write::write_all(&mut self.s, data)
    }
}

/// Makes room for the socket at `path` in the checked folder. `Err(PipeTaken)`: an instance answers there. A
/// stale socket of this user is removed; anything else (a link, a file, a socket of another user) is left alone
/// and stops the server.
fn clear_stale(path: &Path) -> Result<(), IpcError> {
    let m = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(path_error(path, &e)),
    };
    if !m.file_type().is_socket() || m.uid() != euid() {
        return Err(IpcError::NotOurSocket(path.display().to_string()));
    }
    if UnixStream::connect(path).is_ok() {
        return Err(IpcError::PipeTaken);
    }
    // Left by an ended instance.
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(path_error(path, &e)),
    }
}

/// Prepares the folder and binds the socket of the instance with `state_dir`.
fn bind(state_dir: &Path, runtime: Option<&Path>) -> Result<UnixListener, IpcError> {
    let dir = socket_dir(state_dir, runtime);
    ensure_private_dir(&dir)?;
    let path = dir.join(socket_name(state_dir));
    clear_stale(&path)?;
    // The folder is private (checked above), so nobody else can reach the socket before the chmod.
    let listener = UnixListener::bind(&path).map_err(|e| path_error(&path, &e))?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
        .map_err(|e| path_error(&path, &e))?;
    Ok(listener)
}

/// Answers each connection of this user with `handler` (on the calling thread, until the listener fails).
fn serve_listener(listener: &UnixListener, handler: &impl Fn(Request) -> Handled) {
    for stream in listener.incoming() {
        let Ok(mut s) = stream else { continue };
        if let Err(e) = check_peer(&s) {
            note_refused(&e);
            continue;
        }
        let _ = s.set_read_timeout(Some(IO_LIMIT));
        let _ = s.set_write_timeout(Some(IO_LIMIT));
        let (handled, rest) = match read_message(&mut s) {
            Ok((b, _)) if b.len() > MAX_MESSAGE => {
                (Reply::error(&IpcError::RequestTooLarge).into(), Vec::new())
            }
            Ok((b, rest)) => match decode_request(&b) {
                Ok(req) => (handler(req), rest),
                Err(e) => (Reply::error(&e).into(), Vec::new()),
            },
            Err(_) => continue,
        };
        let Handled { reply, take } = handled;
        let mut data = encode(&reply);
        if take.is_some() {
            data.push(b'\n');
        }
        if s.write_all(&data).is_err() {
            continue;
        }
        if let Some(take) = take
            && s.set_read_timeout(Some(STREAM_TICK)).is_ok()
        {
            take(Box::new(UnixConn { s, pending: rest }));
        }
    }
}

fn serve_in(
    state_dir: &Path,
    runtime: Option<&Path>,
    handler: impl Fn(Request) -> Handled + Send + 'static,
) -> Result<(), IpcError> {
    let listener = bind(state_dir, runtime).inspect_err(|e| {
        eprintln!("tangram: tt socket not available: {e:?}");
    })?;
    std::thread::Builder::new()
        .name("tangram-view".to_owned())
        .spawn(move || serve_listener(&listener, &handler))
        .map_err(|e| IpcError::Thread(e.to_string()))?;
    Ok(())
}

pub(super) fn serve(
    state_dir: &Path,
    handler: impl Fn(Request) -> Handled + Send + 'static,
) -> Result<(), IpcError> {
    serve_in(state_dir, runtime_env().as_deref(), handler)
}

// ----- client ------------------------------------------------------------------------------

pub(super) enum SendError {
    NoInstance,
    Failed(IpcError),
}

fn send_in(state_dir: &Path, runtime: Option<&Path>, req: &Request) -> Result<Reply, SendError> {
    let mut s = connect_in(state_dir, runtime)?;
    let failed = |e: std::io::Error| SendError::Failed(IpcError::NoAnswerDetail(e.to_string()));
    s.write_all(&encode(req)).map_err(failed)?;
    s.shutdown(std::net::Shutdown::Write).map_err(failed)?;
    let b = read_limited(&mut s).map_err(failed)?;
    decode_reply(&b).map_err(SendError::Failed)
}

/// Sends a `stream` request (ended by a line break, the socket stays open both ways); on an
/// accepted one the socket carries the frames afterwards (no time limits from then on).
fn send_stream_in(
    state_dir: &Path,
    runtime: Option<&Path>,
    req: &Request,
) -> Result<(Reply, UnixStream), SendError> {
    let mut s = connect_in(state_dir, runtime)?;
    let failed = |e: std::io::Error| SendError::Failed(IpcError::NoAnswerDetail(e.to_string()));
    let mut data = encode(req);
    data.push(b'\n');
    s.write_all(&data).map_err(failed)?;
    let (b, _) = read_message(&mut s).map_err(failed)?;
    let reply = decode_reply(&b).map_err(SendError::Failed)?;
    s.set_read_timeout(None).map_err(failed)?;
    s.set_write_timeout(None).map_err(failed)?;
    Ok((reply, s))
}

pub(super) fn send_stream(
    state_dir: &Path,
    req: &Request,
) -> Result<(Reply, UnixStream), SendError> {
    send_stream_in(state_dir, runtime_env().as_deref(), req)
}

/// Connects to the running instance of `state_dir` and checks the other end.
fn connect_in(state_dir: &Path, runtime: Option<&Path>) -> Result<UnixStream, SendError> {
    let dir = socket_dir(state_dir, runtime);
    match std::fs::symlink_metadata(&dir) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Err(SendError::NoInstance),
        _ => check_private_dir(&dir).map_err(SendError::Failed)?,
    }
    let path = dir.join(socket_name(state_dir));
    let s = match UnixStream::connect(&path) {
        Ok(s) => s,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) => {
            return Err(SendError::NoInstance);
        }
        Err(e) => {
            return Err(SendError::Failed(IpcError::ConnectFailedDetail(
                e.to_string(),
            )));
        }
    };
    check_peer(&s).map_err(|e| SendError::Failed(IpcError::SocketOtherUser(e.to_string())))?;
    let _ = s.set_read_timeout(Some(IO_LIMIT * 2));
    let _ = s.set_write_timeout(Some(IO_LIMIT * 2));
    Ok(s)
}

pub(super) fn send(state_dir: &Path, req: &Request) -> Result<Reply, SendError> {
    send_in(state_dir, runtime_env().as_deref(), req)
}

#[cfg(test)]
#[path = "unix_tests.rs"]
mod tests;
