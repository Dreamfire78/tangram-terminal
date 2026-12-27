//! Unix side of durable sessions: the session daemon (`tangram-helper session-daemon`), its socket and
//! folder checks, starting it from the helper, and shells on pseudo-terminals.
//!
//! - Folder `~/.tangram/run/<host>/`, every level created 0700 and checked with `lstat` (directory, ours, no
//!   group/other bits); nothing existing is ever chmod-ed or chown-ed. Socket created under `umask 077` (0600 from
//!   the start), both ends check the peer's uid (`SO_PEERCRED` / `getpeereid`).
//! - One daemon per user, host and protocol generation: `flock` on its lock (`paths::lock_name`); only the holder
//!   removes a stale socket.
//! - Started on demand by the helper (`setsid`, stdio on `/dev/null`, then a second fork, so no zombie is left
//!   while the helper lives), ends 60 s after its last session and connection.
//! - Each shell gets its own session with the PTY as controlling terminal; SIGHUP back to default before `exec`
//!   (the daemon ignores it, and an ignored signal survives `exec`). One thread per session owns the PTY master:
//!   it polls output (only as much as [`Output::room`] allows), writes queued input, applies resizes and does the
//!   hangup, so no other thread ever touches the descriptor.

use super::core::{Output, Pty, Reader, SpawnSpec, Spawner, Table, lock};
use super::paths::{LOG_NAME, MAX_SOCKET_PATH, lock_name, sanitize_host, socket_name};
use super::router::{DaemonConnector, DaemonIo};
use super::switch_prompt::{self, NO_PROMPT, Offer, Proc, ProcessKey, Refusal};
use crate::tt::bridge::user_id;
use crate::tt::line::Line;
use std::collections::VecDeque;
use std::ffi::{CStr, OsString};
use std::fs::{DirBuilder, File, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tangram_proto::session::{SessionError, SessionErrorKind, WARN_KILL_USER_PROCESSES};
use tangram_proto::switch::SwitchVia;

/// The daemon ends this long after its last session and connection.
pub const IDLE_EXIT: Duration = Duration::from_secs(60);
/// How long the helper waits for a daemon it started.
const START_WAIT: Duration = Duration::from_secs(3);
/// Handshake on the socket.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const THREAD_STACK: usize = 256 * 1024;
const READ_CHUNK: usize = 64 * 1024;
/// Log file is cut when it grows beyond this.
const MAX_LOG: u64 = 256 * 1024;

fn euid() -> u32 {
    // SAFETY: geteuid has no preconditions and cannot fail.
    unsafe { libc::geteuid() }
}

fn unsafe_err(text: String) -> SessionError {
    SessionError::new(SessionErrorKind::Unsafe, text)
}

fn daemon_err(text: impl Into<String>) -> SessionError {
    SessionError::new(SessionErrorKind::Daemon, text)
}

// ---------------------------------------------------------------------------------------------------------
// Folders, socket, peer
// ---------------------------------------------------------------------------------------------------------

fn home() -> Result<PathBuf, SessionError> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| unsafe_err("HOME is not set".into()))
}

/// Creates `p` with 0700 if missing, then checks it (lstat): a directory, owned by us, no group/other bits.
/// Never chmods or chowns something that exists already.
pub fn ensure_private_dir(p: &Path) -> Result<(), SessionError> {
    match DirBuilder::new().mode(0o700).create(p) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
        Err(e) => return Err(unsafe_err(format!("{}: {e}", p.display()))),
    }
    let m =
        std::fs::symlink_metadata(p).map_err(|e| unsafe_err(format!("{}: {e}", p.display())))?;
    if !m.file_type().is_dir() || m.uid() != euid() || m.mode() & 0o077 != 0 {
        return Err(unsafe_err(format!(
            "{} must be a directory of this user with mode 0700 (it is {:o}, owner {})",
            p.display(),
            m.mode() & 0o7777,
            m.uid()
        )));
    }
    Ok(())
}

/// Host name of this machine as a folder name (see [`super::paths::sanitize_host`]); `localhost` if it is unknown.
pub fn hostname() -> String {
    let mut buf = [0u8; 256];
    // SAFETY: `buf` is valid for `buf.len()` bytes.
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
    let raw: &[u8] = if rc == 0 {
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        &buf[..end]
    } else {
        b""
    };
    sanitize_host(raw)
}

/// The daemon's folder, checked (and created where missing).
pub fn run_dir() -> Result<PathBuf, SessionError> {
    let base = home()?.join(".tangram");
    let host = hostname();
    let dir = base.join("run").join(&host);
    if dir.join(socket_name()).as_os_str().len() <= MAX_SOCKET_PATH {
        ensure_private_dir(&base)?;
        ensure_private_dir(&base.join("run"))?;
        ensure_private_dir(&dir)?;
        Ok(dir)
    } else {
        let top = PathBuf::from(format!("/tmp/tangram-{}", euid()));
        ensure_private_dir(&top)?;
        let dir = top.join(host);
        ensure_private_dir(&dir)?;
        Ok(dir)
    }
}

/// User id of the process on the other end of a Unix socket.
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

/// Both ends check that the other one runs as the same user (also root is refused).
pub fn check_peer(s: &UnixStream) -> io::Result<()> {
    let uid = peer_uid(s)?;
    if uid != euid() {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            format!("peer runs as uid {uid}, not as this user"),
        ));
    }
    Ok(())
}

fn set_cloexec(fd: RawFd) -> io::Result<()> {
    // SAFETY: valid fd; F_SETFD only changes the descriptor flags.
    if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn set_nonblock(fd: RawFd) -> io::Result<()> {
    // SAFETY: valid fd; only the status flags change.
    unsafe {
        let fl = libc::fcntl(fd, libc::F_GETFL);
        if fl < 0 || libc::fcntl(fd, libc::F_SETFL, fl | libc::O_NONBLOCK) != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------
// Helper side: reach (and start) the daemon
// ---------------------------------------------------------------------------------------------------------

/// Whether this system can give a session a PTY (else the helper does not offer `session`).
pub fn pty_available() -> bool {
    Path::new("/dev/ptmx").exists()
}

/// `KillUserProcesses=yes` without lingering for this user ([`WARN_KILL_USER_PROCESSES`]).
pub fn logind_warning() -> Option<String> {
    if !Path::new("/run/systemd/system").exists() {
        return None;
    }
    let user = passwd().map(|p| p.name).unwrap_or_default();
    if user.is_empty() || Path::new("/var/lib/systemd/linger").join(&user).exists() {
        return None;
    }
    let mut files = Vec::new();
    if let Ok(t) = std::fs::read_to_string("/etc/systemd/logind.conf") {
        files.push(t);
    }
    let mut dropins: Vec<(OsString, PathBuf)> = Vec::new();
    for dir in [
        "/usr/lib/systemd/logind.conf.d",
        "/usr/local/lib/systemd/logind.conf.d",
        "/run/systemd/logind.conf.d",
        "/etc/systemd/logind.conf.d",
    ] {
        if let Ok(rd) = std::fs::read_dir(dir) {
            for e in rd.flatten() {
                let name = e.file_name();
                if name.to_string_lossy().ends_with(".conf") {
                    // Same name in a later folder overrides an earlier one.
                    dropins.retain(|(n, _)| *n != name);
                    dropins.push((name, e.path()));
                }
            }
        }
    }
    dropins.sort_by(|a, b| a.0.cmp(&b.0));
    for (_, p) in dropins {
        if let Ok(t) = std::fs::read_to_string(p) {
            files.push(t);
        }
    }
    super::logind::kills_user_processes(&files, &user).then(|| WARN_KILL_USER_PROCESSES.to_owned())
}

/// Connects to the daemon of this user and host; starts it when asked to.
pub struct UnixConnector;

fn try_connect(sock: &Path) -> io::Result<UnixStream> {
    let s = UnixStream::connect(sock)?;
    check_peer(&s)?;
    Ok(s)
}

fn daemon_io(s: UnixStream) -> Result<DaemonIo, SessionError> {
    let e = |e: io::Error| daemon_err(format!("session socket: {e}"));
    s.set_read_timeout(Some(HANDSHAKE_TIMEOUT)).map_err(e)?;
    let reader = s.try_clone().map_err(e)?;
    let ctl = s.try_clone().map_err(e)?;
    let closer = s.try_clone().map_err(e)?;
    Ok(DaemonIo {
        reader: Box::new(reader),
        writer: Box::new(s),
        handshake_done: Box::new(move || {
            let _ = ctl.set_read_timeout(None);
        }),
        close: Box::new(move || {
            let _ = closer.shutdown(std::net::Shutdown::Both);
        }),
    })
}

/// Starts `tangram-helper session-daemon` detached (own session, stdio on /dev/null). The daemon forks once more
/// and its first process exits at once, which is waited for here: no zombie while the helper lives.
fn spawn_daemon() -> Result<(), SessionError> {
    // The running binary even if it was replaced on disk (update): /proc/self/exe on Linux.
    let exe = if Path::new("/proc/self/exe").exists() {
        PathBuf::from("/proc/self/exe")
    } else {
        std::env::current_exe().map_err(|e| daemon_err(format!("own path: {e}")))?
    };
    let mut cmd = Command::new(exe);
    cmd.arg0("tangram-helper")
        .arg("session-daemon")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .current_dir("/");
    // SAFETY: setsid is async-signal-safe.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| daemon_err(format!("starting the session daemon: {e}")))?;
    let _ = child.wait();
    Ok(())
}

impl DaemonConnector for UnixConnector {
    fn connect(&self, start: bool) -> Result<DaemonIo, SessionError> {
        let sock = run_dir()?.join(socket_name());
        match try_connect(&sock) {
            Ok(s) => return daemon_io(s),
            Err(e) if e.kind() == ErrorKind::PermissionDenied => {
                return Err(unsafe_err(format!("{}: {e}", sock.display())));
            }
            Err(e) if !start => return Err(daemon_err(format!("no session daemon: {e}"))),
            Err(_) => {}
        }
        spawn_daemon()?;
        let t0 = Instant::now();
        loop {
            std::thread::sleep(Duration::from_millis(5));
            match try_connect(&sock) {
                Ok(s) => return daemon_io(s),
                Err(e) if e.kind() == ErrorKind::PermissionDenied => {
                    return Err(unsafe_err(format!("{}: {e}", sock.display())));
                }
                Err(e) if t0.elapsed() > START_WAIT => {
                    return Err(daemon_err(format!("the session daemon did not start: {e}")));
                }
                Err(_) => {}
            }
        }
    }
}

/// Version of a daemon that already runs (for `WELCOME`), without starting one.
pub fn running_daemon_version(helper_version: &str) -> Option<String> {
    let io = UnixConnector.connect(false).ok()?;
    super::router::handshake(io, helper_version)
        .ok()
        .map(|l| l.welcome.daemon_version)
}

// ---------------------------------------------------------------------------------------------------------
// The daemon
// ---------------------------------------------------------------------------------------------------------

static LOG: Mutex<Option<File>> = Mutex::new(None);

/// Diagnostics only: never input or output of a session.
fn log(msg: &str) {
    if let Some(f) = lock(&LOG).as_mut() {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let _ = writeln!(f, "{secs} [{}] {msg}", std::process::id());
    }
}

fn open_log() {
    let Ok(home) = home() else { return };
    let base = home.join(".tangram");
    let dir = base.join("log");
    if ensure_private_dir(&base).is_err() || ensure_private_dir(&dir).is_err() {
        return;
    }
    let path = dir.join(LOG_NAME);
    let too_big = std::fs::symlink_metadata(&path).is_ok_and(|m| m.len() > MAX_LOG);
    let f = OpenOptions::new()
        .create(true)
        .append(!too_big)
        .write(true)
        .truncate(too_big)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&path);
    if let Ok(f) = f {
        *lock(&LOG) = Some(f);
    }
}

/// `tangram-helper session-daemon`.
pub fn daemon_main() -> ExitCode {
    // SAFETY: still single-threaded. The parent returns at once (the helper waits for it); the child is no
    // session leader, so it can never get a controlling terminal by accident.
    match unsafe { libc::fork() } {
        -1 => return ExitCode::FAILURE,
        0 => {}
        _ => return ExitCode::SUCCESS,
    }
    // SAFETY: process-wide settings of this single-purpose process, set before any thread exists. umask 077: the
    // socket is created 0600 without a window. SIGHUP: tied to no terminal.
    unsafe {
        libc::umask(0o077);
        libc::signal(libc::SIGHUP, libc::SIG_IGN);
    }
    // Started through /proc/self/exe, the kernel names the process "exe" (`ps`, process lists): give it the
    // helper's name. Threads started later inherit it.
    #[cfg(target_os = "linux")]
    // SAFETY: a valid NUL-terminated name of at most 16 bytes; renames only this (the main) thread.
    unsafe {
        libc::prctl(
            libc::PR_SET_NAME,
            c"tangram-helper".as_ptr() as libc::c_ulong,
            0,
            0,
            0,
        );
    }
    open_log();
    match run_daemon() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            log(&format!("daemon stopped: {e}"));
            ExitCode::FAILURE
        }
    }
}

fn run_daemon() -> Result<(), SessionError> {
    let dir = run_dir()?;
    let Some(mut name) = DaemonName::take(&dir)? else {
        // Another daemon runs and serves the socket.
        return Ok(());
    };
    log(&format!(
        "started, generation {} protocol v{}",
        tangram_proto::session::SESSION_GENERATION,
        tangram_proto::session::SESSION_PROTOCOL
    ));
    let table = Arc::new(Table::new(Arc::new(UnixSpawner)));
    let mut rebind_failed = false;
    let mut last_tick = Instant::now();
    let mut touched = Instant::now();
    loop {
        // One thread accepts and ticks: the tick may replace the listener.
        let wait = TICK.saturating_sub(last_tick.elapsed());
        if wait_readable(&name.listener, wait) {
            while let Ok((conn, _)) = name.listener.accept() {
                serve(&table, conn);
            }
        }
        if last_tick.elapsed() < TICK {
            continue;
        }
        last_tick = Instant::now();
        // Orphan timeouts, the idle end, the socket name and keeping the socket fresh.
        let reachable = look_at_name(&mut name, !table.is_empty(), run_dir, &mut rebind_failed);
        table.exit_if_unreachable(reachable, || {
            // The socket is not ours (any more): leave it alone.
            log("socket gone, no sessions: exiting");
            std::process::exit(0);
        });
        let n = table.reap_orphans(Instant::now());
        if n > 0 {
            log(&format!("{n} orphaned session(s) ended"));
        }
        table.exit_if_idle(IDLE_EXIT, || {
            // Under the table lock: no connection is counted in between; late helpers find no socket and start a
            // new daemon (which waits for our lock). Only our own socket: another daemon may own the name.
            if name.state() == NameState::Ours {
                let _ = std::fs::remove_file(&name.sock);
            }
            log("idle, exiting");
            std::process::exit(0);
        });
        if touched.elapsed() > Duration::from_secs(3600) {
            // A cleaner of `/tmp` must not take it.
            touched = Instant::now();
            if let Ok(c) = std::ffi::CString::new(name.sock.as_os_str().as_encoded_bytes()) {
                // SAFETY: valid C string; NULL times = now.
                unsafe { libc::utimes(c.as_ptr(), std::ptr::null()) };
            }
        }
    }
}

/// How often the daemon looks at its sessions and its socket name.
const TICK: Duration = Duration::from_secs(1);

/// One accepted connection: checked, then served on its own thread.
fn serve(table: &Arc<Table>, conn: UnixStream) {
    // Accepted sockets do not inherit the listener's non-blocking mode on Linux; make sure anyway.
    if conn.set_nonblocking(false).is_err() {
        return;
    }
    if let Err(e) = check_peer(&conn) {
        // Dropped without a word.
        log(&format!("refused a connection: {e}"));
        return;
    }
    let Ok(reader) = conn.try_clone() else {
        return;
    };
    table.connection_opened();
    let t = Arc::clone(table);
    let spawned = std::thread::Builder::new()
        .name("tangram-daemon-conn".into())
        .stack_size(THREAD_STACK)
        .spawn(move || {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                super::server::serve_connection(&t, reader, conn, env!("CARGO_PKG_VERSION"))
            }));
            if let Ok(Err(e)) = r {
                log(&format!("connection ended: {e}"));
            }
            t.connection_closed();
        });
    if spawned.is_err() {
        table.connection_closed();
    }
}

/// Waits up to `wait` for a connection to accept. `true`: one may be waiting.
fn wait_readable(l: &UnixListener, wait: Duration) -> bool {
    let mut pfd = libc::pollfd {
        fd: l.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let ms = i32::try_from(wait.as_millis()).unwrap_or(i32::MAX);
    // SAFETY: one valid pollfd.
    let n = unsafe { libc::poll(&mut pfd, 1, ms) };
    n > 0 && pfd.revents != 0
}

/// What is at the daemon's socket name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NameState {
    /// The socket this daemon bound.
    Ours,
    /// Nothing: the file or its folder was deleted (a cleaner of `/tmp`, `rm -rf ~/.tangram/run`).
    Gone,
    /// Something else: a newer daemon's socket, or the name cannot be looked at.
    Taken,
}

/// The daemon's name: its lock (held) and its socket. When the name is deleted under a daemon
/// that holds sessions, [`DaemonName::rebind`] takes it again the way a starting daemon would: the folder through
/// its checks, the lock first, the socket only where none is. A name another daemon took is left alone.
struct DaemonName {
    sock: PathBuf,
    /// The single-instance lock, held as long as the daemon has the name.
    lock: File,
    listener: UnixListener,
    /// Device and inode of the socket file this daemon bound.
    bound: (u64, u64),
}

fn file_id(m: &std::fs::Metadata) -> (u64, u64) {
    (m.dev(), m.ino())
}

fn open_lock(dir: &Path) -> Result<File, SessionError> {
    OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(dir.join(lock_name()))
        .map_err(|e| unsafe_err(format!("{}: {e}", lock_name())))
}

fn try_lock(f: &File) -> bool {
    // SAFETY: valid fd. The lock lives as long as the file stays open.
    unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) == 0 }
}

/// Binds the socket name (non-blocking listener) and tells which file is ours.
fn bind_socket(sock: &Path) -> Result<(UnixListener, (u64, u64)), SessionError> {
    let listener = UnixListener::bind(sock)
        .map_err(|e| daemon_err(format!("bind {}: {e}", sock.display())))?;
    listener
        .set_nonblocking(true)
        .map_err(|e| daemon_err(format!("{}: {e}", sock.display())))?;
    // Which file is ours: a deleted folder or a newer daemon's socket in its place makes us unreachable.
    let bound = std::fs::symlink_metadata(sock)
        .map(|m| file_id(&m))
        .map_err(|e| daemon_err(format!("stat {}: {e}", sock.display())))?;
    Ok((listener, bound))
}

impl DaemonName {
    /// Takes the name at start in `dir`: waits a little for the lock (a daemon that is just ending for idleness
    /// still holds it), then replaces a stale socket. `None`: another daemon runs and serves the socket.
    fn take(dir: &Path) -> Result<Option<Self>, SessionError> {
        let lock = open_lock(dir)?;
        let t0 = Instant::now();
        while !try_lock(&lock) {
            if t0.elapsed() > Duration::from_secs(2) {
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let sock = dir.join(socket_name());
        match std::fs::remove_file(&sock) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(daemon_err(format!("stale socket: {e}"))),
        }
        let (listener, bound) = bind_socket(&sock)?;
        Ok(Some(Self {
            sock,
            lock,
            listener,
            bound,
        }))
    }

    fn state(&self) -> NameState {
        match std::fs::symlink_metadata(&self.sock) {
            Ok(m) if file_id(&m) == self.bound => NameState::Ours,
            Ok(_) => NameState::Taken,
            Err(e) if e.kind() == ErrorKind::NotFound => NameState::Gone,
            Err(_) => NameState::Taken,
        }
    }

    /// The name is gone: takes it again in `dir` (from [`run_dir`], which re-creates and checks the folders),
    /// unless another daemon holds the lock by now or a socket is there. Never removes anything.
    fn rebind(&mut self, dir: &Path) -> Result<(), SessionError> {
        let sock = dir.join(socket_name());
        if sock != self.sock {
            return Err(daemon_err(format!("the folder is now {}", dir.display())));
        }
        // Still the lock file we hold (only the socket was deleted)? Else a new one, if nobody has it yet.
        let there = std::fs::symlink_metadata(dir.join(lock_name()))
            .ok()
            .map(|m| file_id(&m));
        let held = self.lock.metadata().ok().map(|m| file_id(&m));
        if there.is_none() || there != held {
            let lock = open_lock(dir)?;
            if !try_lock(&lock) {
                return Err(daemon_err("another daemon holds the lock"));
            }
            self.lock = lock;
        }
        let (listener, bound) = bind_socket(&sock)?;
        self.listener = listener;
        self.bound = bound;
        Ok(())
    }
}

/// One look at the socket name (each tick): whether helpers can reach this daemon. A daemon with sessions whose
/// name was deleted binds it again (before, its sessions were out of reach until they ended); one without
/// sessions ends instead (`exit_if_unreachable`). A name another daemon took is never touched. `failed`: the last
/// attempt failed (logged once).
fn look_at_name(
    name: &mut DaemonName,
    has_sessions: bool,
    dir: impl FnOnce() -> Result<PathBuf, SessionError>,
    failed: &mut bool,
) -> bool {
    match name.state() {
        NameState::Ours => true,
        NameState::Taken => false,
        NameState::Gone if !has_sessions => false,
        NameState::Gone => match dir().and_then(|d| name.rebind(&d)) {
            Ok(()) => {
                log("socket was gone: bound again");
                *failed = false;
                true
            }
            Err(e) => {
                if !*failed {
                    log(&format!("socket gone, binding again failed: {e}"));
                }
                *failed = true;
                false
            }
        },
    }
}

// ---------------------------------------------------------------------------------------------------------
// Shells on PTYs
// ---------------------------------------------------------------------------------------------------------

struct Passwd {
    name: String,
    dir: String,
    shell: String,
}

fn passwd() -> Option<Passwd> {
    let mut buf = vec![0u8; 16 * 1024];
    // SAFETY: zeroed passwd is a valid out-parameter; `buf` outlives the use of the pointers in it.
    unsafe {
        let mut pw: libc::passwd = std::mem::zeroed();
        let mut out: *mut libc::passwd = std::ptr::null_mut();
        let rc = libc::getpwuid_r(
            libc::getuid(),
            &mut pw,
            buf.as_mut_ptr().cast(),
            buf.len(),
            &mut out,
        );
        if rc != 0 || out.is_null() {
            return None;
        }
        let s = |p: *const libc::c_char| {
            if p.is_null() {
                String::new()
            } else {
                CStr::from_ptr(p).to_string_lossy().into_owned()
            }
        };
        Some(Passwd {
            name: s(pw.pw_name),
            dir: s(pw.pw_dir),
            shell: s(pw.pw_shell),
        })
    }
}

fn open_pty(cols: u16, rows: u16) -> io::Result<(OwnedFd, OwnedFd)> {
    let mut master: libc::c_int = -1;
    let mut slave: libc::c_int = -1;
    let ws = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: valid out-pointers; no name buffer, default termios, our window size.
    let rc = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null(),
            &ws,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openpty returned two new descriptors that nothing else owns.
    let (master, slave) = unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
    // Neither may leak into the shell (only its stdio copies of the slave) or into later sessions.
    set_cloexec(master.as_raw_fd())?;
    set_cloexec(slave.as_raw_fd())?;
    set_nonblock(master.as_raw_fd())?;
    Ok((master, slave))
}

fn pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [-1; 2];
    // SAFETY: `fds` holds two ints.
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: two new descriptors owned by nobody else.
    let (r, w) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
    for fd in [r.as_raw_fd(), w.as_raw_fd()] {
        set_cloexec(fd)?;
        set_nonblock(fd)?;
    }
    Ok((r, w))
}

/// Starts shells on PTYs.
struct UnixSpawner;

#[derive(Default)]
struct Ctl {
    input: VecDeque<Vec<u8>>,
    resize: Option<(u16, u16)>,
    redraw: bool,
    hangup: bool,
    /// A password waiting for its prompt; at most one.
    secret: Option<PendingSecret>,
}

/// [`Reader`] with the users looked up.
enum Wanted {
    OwnProcess,
    Switch {
        via: SwitchVia,
        target: String,
        /// See [`Offer`].
        asker: u32,
        to_login: bool,
    },
}

impl Wanted {
    /// May take a while (users of the network): not for the pump.
    fn of(reader: Reader) -> Result<Self, Refusal> {
        let Reader::Switch { via, target, asker } = reader else {
            return Ok(Self::OwnProcess);
        };
        // SAFETY: geteuid has no preconditions and cannot fail.
        let login = unsafe { libc::geteuid() };
        let asker = if via == SwitchVia::Su || asker.is_empty() {
            login
        } else {
            user_id(&asker).ok_or(Refusal::OtherAsker)?
        };
        Ok(Self::Switch {
            to_login: via == SwitchVia::Su && user_id(&target) == Some(login),
            via,
            target,
            asker,
        })
    }
}

/// A password on its way: written by the pump only while `reader` waits for it, or dropped at `deadline`.
struct PendingSecret {
    bytes: tangram_proto::SecretBytes,
    reader: Wanted,
    deadline: Instant,
    done: std::sync::mpsc::Sender<Result<(), SessionError>>,
}

impl PendingSecret {
    /// One look at the terminal `fd` of the session process `pid`: writes the password, gives up, or keeps it for the
    /// next look. `served`: the switch that got the last password.
    fn try_write(
        self,
        fd: RawFd,
        pid: u32,
        eof: bool,
        served: &mut Option<ProcessKey>,
    ) -> Option<Self> {
        let answer = match self.reader.waits(fd, pid, *served) {
            Ok(switch) => {
                // Also when the write fails: a part of it may have arrived.
                *served = switch.or(*served);
                if write_all_fd(fd, self.bytes.expose()) {
                    Ok(())
                } else {
                    Err(daemon_err("writing to the terminal failed"))
                }
            }
            Err(r) if r.may_change() && !eof && Instant::now() < self.deadline => {
                return Some(self);
            }
            Err(r) => Err(r.error()),
        };
        let _ = self.done.send(answer);
        None
    }
}

/// How often the pump looks at the terminal while a password waits for its prompt.
const SECRET_POLL: Duration = Duration::from_millis(20);

/// Whether the session's own process reads a password on the terminal `fd` right now:
/// its process group (`pid` leads it, `setsid`) is in the foreground, and the line discipline reads whole lines
/// without echo (`ICANON` on, `ECHO` off), as sudo and PAM do at a password prompt. A shell with line editing
/// (no `ICANON`), a shell without it (echo on) and every program a shell started in its own group (job control)
/// fail it; so does a prompt whose echo is not off yet (PAM prints the prompt before switching echo off).
fn at_password_prompt(fd: RawFd, pid: u32) -> bool {
    Line::of(fd) == Some(Line::Quiet) && front_of(fd) == Some(pid)
}

/// The foreground process group of the terminal `fd`.
fn front_of(fd: RawFd) -> Option<u32> {
    // SAFETY: plain call; a bad descriptor only fails.
    let front = unsafe { libc::tcgetpgrp(fd) };
    u32::try_from(front).ok().filter(|f| *f > 0)
}

impl Wanted {
    /// Whether this reader waits for a password on the terminal `fd` of the session process `pid` right now. For a
    /// switch: which one.
    fn waits(
        &self,
        fd: RawFd,
        pid: u32,
        served: Option<ProcessKey>,
    ) -> Result<Option<ProcessKey>, Refusal> {
        match self {
            Self::OwnProcess if at_password_prompt(fd, pid) => Ok(None),
            Self::OwnProcess => Err(NO_PROMPT),
            Self::Switch {
                via,
                target,
                asker,
                to_login,
            } => {
                let procs = Proc {
                    on_disk: launcher(),
                };
                let reader = || {
                    let line = Line::of(fd).ok_or(NO_PROMPT)?;
                    let front = front_of(fd).ok_or(NO_PROMPT)?;
                    switch_prompt::reader(&procs, line, front)
                };
                let front = reader()?;
                let offer = Offer {
                    via: *via,
                    target,
                    asker: *asker,
                    to_login: *to_login,
                };
                let switch = switch_prompt::check(&procs, pid, front, offer, served)?;
                // The look at the processes took a moment.
                if reader()? != front {
                    return Err(NO_PROMPT);
                }
                Ok(Some(switch))
            }
        }
    }
}

/// Writes all of `bytes` to the master (it is non-blocking: waits for room up to a second).
fn write_all_fd(fd: RawFd, bytes: &[u8]) -> bool {
    let mut at = 0;
    let until = Instant::now() + Duration::from_secs(1);
    while at < bytes.len() {
        // SAFETY: valid fd; the slice is valid for its length.
        let w = unsafe { libc::write(fd, bytes[at..].as_ptr().cast(), bytes.len() - at) };
        if w > 0 {
            at += w as usize;
            continue;
        }
        let e = io::Error::last_os_error();
        if !matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted)
            || Instant::now() > until
        {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    true
}

struct UnixPty {
    pid: u32,
    desc: String,
    ctl: Mutex<Ctl>,
    wake_w: OwnedFd,
}

/// Name of the program in the foreground of the session of `pid`: its terminal's foreground process
/// group from `/proc/<pid>/stat`, named by the `comm` of the group leader. `None` where `/proc` does not tell
/// or the session's own process is in the foreground (then the start command is the better text).
fn foreground_program(pid: u32) -> Option<String> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let fg = parse_foreground_group(&stat, pid)?;
    let comm = std::fs::read_to_string(format!("/proc/{fg}/comm")).ok()?;
    let name = comm.trim();
    (!name.is_empty()).then(|| name.chars().take(64).collect())
}

/// The foreground process group of the terminal in a `/proc/<pid>/stat` line, unless it is the process's own.
fn parse_foreground_group(stat: &str, pid: u32) -> Option<u32> {
    // `pid (comm) state ppid pgrp session tty_nr tpgid …`: `comm` may hold spaces and parentheses.
    let rest = stat.get(stat.rfind(')')? + 1..)?;
    let f: Vec<&str> = rest.split_whitespace().take(6).collect();
    let pgrp: i64 = f.get(2)?.parse().ok()?;
    let tpgid: i64 = f.get(5)?.parse().ok()?;
    (tpgid > 0 && tpgid != pgrp && tpgid != i64::from(pid)).then_some(tpgid as u32)
}

impl UnixPty {
    fn poke(&self) {
        let b = [1u8];
        // SAFETY: valid fd and buffer; a full pipe (EAGAIN) means a wakeup is pending anyway.
        unsafe { libc::write(self.wake_w.as_raw_fd(), b.as_ptr().cast(), 1) };
    }
}

impl Pty for UnixPty {
    fn pid(&self) -> u32 {
        self.pid
    }
    fn describe(&self) -> String {
        // What runs in the foreground right now (`top` in a shell); the start command otherwise.
        foreground_program(self.pid).unwrap_or_else(|| self.desc.clone())
    }
    fn input(&self, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        lock(&self.ctl).input.push_back(bytes);
        self.poke();
    }
    fn resize(&self, cols: u16, rows: u16) {
        lock(&self.ctl).resize = Some((cols, rows));
        self.poke();
    }
    fn redraw(&self) {
        lock(&self.ctl).redraw = true;
        self.poke();
    }
    fn hangup(&self) {
        lock(&self.ctl).hangup = true;
        self.poke();
    }
    fn wake(&self) {
        self.poke();
    }
    fn secret(
        &self,
        secret: tangram_proto::SecretBytes,
        reader: Reader,
        wait: Duration,
    ) -> Result<(), SessionError> {
        let none = |why: &str| SessionError::new(SessionErrorKind::NoPrompt, why);
        let deadline = Instant::now() + wait;
        let reader = Wanted::of(reader).map_err(Refusal::error)?;
        if Instant::now() > deadline + Duration::from_secs(2) {
            // The caller may have given up, and the user types.
            return Err(none("looking up the user took too long"));
        }
        let (tx, rx) = std::sync::mpsc::channel();
        {
            let mut c = lock(&self.ctl);
            if c.secret.is_some() || c.hangup {
                return Err(none("another password waits, or the session ends"));
            }
            c.secret = Some(PendingSecret {
                bytes: secret,
                reader,
                deadline,
                done: tx,
            });
        }
        self.poke();
        // The pump answers by the deadline; a pump that ended drops the sender (nothing written).
        rx.recv_timeout(wait + Duration::from_secs(2))
            .unwrap_or_else(|_| Err(none("the session has ended")))
    }
}

/// This binary on disk, for `tangram-helper shell`. After an update the running daemon's file is replaced: the path
/// then ends in " (deleted)" and names the new helper, whose launcher is used.
fn launcher() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let text = exe.to_string_lossy();
    let path = PathBuf::from(text.strip_suffix(" (deleted)").unwrap_or(&text));
    path.is_file().then_some(path)
}

fn shell_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map_or_else(|| "sh".to_owned(), |n| n.to_string_lossy().into_owned())
}

impl Spawner for UnixSpawner {
    fn spawn(&self, spec: &SpawnSpec, out: Arc<Output>) -> Result<Arc<dyn Pty>, SessionError> {
        let spawn_err = |e: io::Error| SessionError::new(SessionErrorKind::Spawn, e.to_string());
        let pw = passwd();
        let home = pw
            .as_ref()
            .map(|p| p.dir.clone())
            .filter(|d| !d.is_empty())
            .or_else(|| std::env::var("HOME").ok())
            .unwrap_or_else(|| "/".to_owned());
        let (mut cmd, desc) = match &spec.command {
            None => {
                // The login shell from the password database, never from the request.
                let shell = pw
                    .as_ref()
                    .map(|p| p.shell.clone())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "/bin/sh".to_owned());
                let arg0 = format!("-{}", shell_name(&shell));
                // The helper's launcher (only durable sessions use it, so only they have
                // `tt`): it runs the login shell (profiles, MOTD and "Last login" from the helper), then appends
                // `~/.tangram/bin` to `PATH` after the interactive start files and starts the interactive shell.
                // Without the launcher (no own path): the login shell directly.
                let c = match launcher() {
                    Some(exe) => {
                        let mut c = Command::new(exe);
                        c.arg0("tangram-helper").arg("shell");
                        c
                    }
                    None => {
                        let mut c = Command::new(&shell);
                        c.arg0(&arg0);
                        c
                    }
                };
                (c, arg0)
            }
            Some(argv) => {
                let mut c = Command::new(&argv[0]);
                c.args(&argv[1..]);
                let mut desc = argv.join(" ");
                if desc.len() > 200 {
                    let cut = (0..=200)
                        .rev()
                        .find(|i| desc.is_char_boundary(*i))
                        .unwrap_or(0);
                    desc.truncate(cut);
                }
                (c, desc)
            }
        };
        let cwd = spec
            .cwd
            .as_deref()
            .filter(|d| d.starts_with('/') && Path::new(d).is_dir())
            .unwrap_or(&home);
        cmd.env_clear();
        cmd.envs(spec.env.iter().map(|(k, v)| (k, v)));
        let has = |k: &str| spec.env.iter().any(|(key, _)| key == k);
        if !has("HOME") {
            cmd.env("HOME", &home);
        }
        if let Some(p) = &pw {
            if !has("USER") {
                cmd.env("USER", &p.name);
            }
            if !has("LOGNAME") {
                cmd.env("LOGNAME", &p.name);
            }
            if !has("SHELL") && !p.shell.is_empty() {
                cmd.env("SHELL", &p.shell);
            }
        }
        if !has("PATH") {
            cmd.env("PATH", "/usr/local/bin:/usr/bin:/bin");
        }
        cmd.current_dir(cwd);
        let (master, slave) = open_pty(spec.cols, spec.rows).map_err(spawn_err)?;
        cmd.stdin(Stdio::from(slave.try_clone().map_err(spawn_err)?))
            .stdout(Stdio::from(slave.try_clone().map_err(spawn_err)?))
            .stderr(Stdio::from(slave));
        // SAFETY: only async-signal-safe calls between fork and exec. stdio is already the slave here, so the new
        // session gets it as controlling terminal.
        unsafe {
            cmd.pre_exec(|| {
                // The daemon ignores SIGHUP, and an ignored signal survives exec: without this the shell and its
                // jobs would ignore the hangup of `close`. std only resets SIGPIPE.
                if libc::signal(libc::SIGHUP, libc::SIG_DFL) == libc::SIG_ERR {
                    return Err(io::Error::last_os_error());
                }
                if libc::setsid() < 0 {
                    return Err(io::Error::last_os_error());
                }
                if libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = cmd.spawn().map_err(spawn_err)?;
        // `cmd` keeps copies of the slave until it is dropped: drop it now, so EOF on the master means the end.
        drop(cmd);
        let pid = child.id();
        // The pump reaps the child itself (waitpid), so it alone decides when the pid is no longer ours.
        drop(child);
        let (wake_r, wake_w) = pipe().map_err(spawn_err)?;
        let pty = Arc::new(UnixPty {
            pid,
            desc,
            ctl: Mutex::new(Ctl::default()),
            wake_w,
        });
        let p = Arc::clone(&pty);
        std::thread::Builder::new()
            .name("tangram-daemon-pty".into())
            .stack_size(THREAD_STACK)
            .spawn(move || pump(&p, master, &wake_r, &out))
            .map_err(spawn_err)?;
        Ok(pty)
    }
}

fn signal_name(sig: i32) -> String {
    match sig {
        libc::SIGHUP => "HUP".into(),
        libc::SIGINT => "INT".into(),
        libc::SIGQUIT => "QUIT".into(),
        libc::SIGKILL => "KILL".into(),
        libc::SIGTERM => "TERM".into(),
        libc::SIGSEGV => "SEGV".into(),
        libc::SIGABRT => "ABRT".into(),
        libc::SIGPIPE => "PIPE".into(),
        n => n.to_string(),
    }
}

/// `waitpid` without blocking: the exit status once the child ended (and is reaped).
fn reap(pid: u32) -> Option<(Option<i32>, Option<String>)> {
    let mut status: libc::c_int = 0;
    let pid = libc::pid_t::try_from(pid).ok()?;
    // SAFETY: plain syscall with a valid out-parameter.
    let rc = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
    if rc != pid {
        return None;
    }
    if libc::WIFEXITED(status) {
        Some((Some(libc::WEXITSTATUS(status)), None))
    } else if libc::WIFSIGNALED(status) {
        Some((None, Some(signal_name(libc::WTERMSIG(status)))))
    } else {
        None
    }
}

/// Owns the master: output into the ring (as much as there is room for), queued input, resizes, the hangup.
fn pump(pty: &UnixPty, master: OwnedFd, wake_r: &OwnedFd, out: &Output) {
    let fd = master.as_raw_fd();
    let mut buf = vec![0u8; READ_CHUNK];
    let mut pending: VecDeque<Vec<u8>> = VecDeque::new();
    let mut eof = false;
    let mut status: Option<(Option<i32>, Option<String>)> = None;
    let mut last_reap = Instant::now();
    let mut secret: Option<PendingSecret> = None;
    let mut served: Option<ProcessKey> = None;
    loop {
        let (resize, redraw, hangup) = {
            let mut c = lock(&pty.ctl);
            pending.extend(c.input.drain(..));
            if secret.is_none() {
                secret = c.secret.take();
            }
            (c.resize.take(), std::mem::take(&mut c.redraw), c.hangup)
        };
        if hangup {
            break;
        }
        // A password: only at the prompt it is for, never echoed.
        secret = secret.and_then(|s| s.try_write(fd, pty.pid, eof, &mut served));
        if let Some((cols, rows)) = resize {
            let ws = libc::winsize {
                ws_row: rows,
                ws_col: cols,
                ws_xpixel: 0,
                ws_ypixel: 0,
            };
            // SAFETY: valid fd and winsize; the kernel sends SIGWINCH to the foreground group.
            unsafe { libc::ioctl(fd, libc::TIOCSWINSZ as _, &ws) };
        } else if redraw {
            // Same size: the kernel sends nothing, so ask the foreground program ourselves.
            // SAFETY: plain syscalls on a valid fd; a group id > 0 is a live group on this terminal.
            unsafe {
                let pgrp = libc::tcgetpgrp(fd);
                if pgrp > 0 {
                    libc::kill(-pgrp, libc::SIGWINCH);
                }
            }
        }
        if eof {
            break;
        }
        let room = out.room();
        let events = (if room > 0 { libc::POLLIN } else { 0 })
            | (if pending.is_empty() { 0 } else { libc::POLLOUT });
        let mut fds = [
            libc::pollfd {
                // Without interest the master is left out: a hung-up master would wake poll at once.
                fd: if events == 0 { -1 } else { fd },
                events,
                revents: 0,
            },
            libc::pollfd {
                fd: wake_r.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        let timeout = if secret.is_some() {
            SECRET_POLL.as_millis() as i32
        } else {
            500
        };
        // SAFETY: `fds` is a valid array of two pollfd.
        let n = unsafe { libc::poll(fds.as_mut_ptr(), 2, timeout) };
        if n < 0 {
            let e = io::Error::last_os_error();
            if e.kind() != ErrorKind::Interrupted {
                break;
            }
            continue;
        }
        if fds[1].revents != 0 {
            let mut sink = [0u8; 64];
            // SAFETY: non-blocking read of the wake pipe into a local buffer.
            while unsafe { libc::read(wake_r.as_raw_fd(), sink.as_mut_ptr().cast(), sink.len()) }
                > 0
            {}
        }
        let rev = fds[0].revents;
        let mut got = false;
        if room > 0 && rev & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
            let want = room.min(buf.len());
            // SAFETY: `buf` is valid for `want` bytes.
            let r = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), want) };
            match r {
                n if n > 0 => {
                    got = true;
                    out.push(&buf[..n as usize]);
                }
                0 => eof = true,
                _ => {
                    let e = io::Error::last_os_error();
                    // EIO: every copy of the slave is closed (the shell and all it started ended).
                    if !matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) {
                        eof = true;
                    }
                }
            }
        }
        if rev & libc::POLLOUT != 0 {
            while let Some(front) = pending.front_mut() {
                // SAFETY: `front` is valid for its length.
                let w = unsafe { libc::write(fd, front.as_ptr().cast(), front.len()) };
                if w < 0 {
                    let e = io::Error::last_os_error();
                    if !matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) {
                        // The terminal is gone (EIO): nobody reads input any more.
                        pending.clear();
                    }
                    break;
                }
                let w = w as usize;
                if w >= front.len() {
                    pending.pop_front();
                } else {
                    front.drain(..w);
                    break;
                }
            }
        }
        if status.is_none() && (last_reap.elapsed() > Duration::from_millis(250) || eof) {
            last_reap = Instant::now();
            status = reap(pty.pid);
        }
        // The shell ended and its last output is read (jobs may still hold the terminal: closing it hangs them
        // up, as sshd does).
        if status.is_some() && !got && room > 0 {
            break;
        }
    }
    // A password still waiting is dropped with its sender: `UnixPty::secret` reports the end.
    drop(secret);
    if status.is_none() && !eof {
        // Hangup ("Diese Sitzung beenden", orphan timeout): the shell leads its own group (setsid). Not reaped yet,
        // so the pid is still ours.
        if let Ok(pid) = libc::pid_t::try_from(pty.pid) {
            // SAFETY: plain syscall.
            unsafe { libc::kill(-pid, libc::SIGHUP) };
        }
    }
    // Closing the master hangs up the rest (also `disown`-ed jobs that still use the terminal).
    drop(master);
    let t0 = Instant::now();
    while status.is_none() && t0.elapsed() < Duration::from_secs(10) {
        status = reap(pty.pid);
        if status.is_none() {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    let (code, signal) = status.unwrap_or((None, None));
    out.exited(code, signal);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    /// Output of a session until `want` shows up (or 10 s pass).
    fn read_output_until(out: &Output, want: &[u8]) -> Vec<u8> {
        let t0 = Instant::now();
        loop {
            let got = out.snapshot();
            if got.windows(want.len()).any(|w| w == want) || t0.elapsed() > Duration::from_secs(10)
            {
                return got;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn spawn_sh(script: &str) -> (Arc<dyn Pty>, Arc<Output>) {
        let out = Arc::new(Output::new_for_test());
        let spec = SpawnSpec {
            command: Some(vec!["/bin/sh".into(), "-c".into(), script.into()]),
            cwd: None,
            env: vec![("PATH".into(), "/usr/bin:/bin".into())],
            cols: 80,
            rows: 24,
        };
        let pty = UnixSpawner.spawn(&spec, Arc::clone(&out)).expect("spawn");
        (pty, out)
    }

    /// A password reaches only a line read without echo by the session's own process, and never shows in
    /// the output; a reader with echo on gets nothing.
    #[test]
    fn a_secret_waits_for_a_quiet_line_of_the_own_process() {
        use tangram_proto::SecretBytes;
        let no_prompt = |r: &Result<(), SessionError>| matches!(r, Err(e) if e.kind == SessionErrorKind::NoPrompt);
        // Echo off, line input (what sudo/PAM do at a prompt): written, not echoed.
        let (pty, out) = spawn_sh("stty -echo; printf 'P:'; read x; printf 'len=%s\\n' ${#x}");
        read_output_until(&out, b"P:");
        assert_eq!(
            Ok(()),
            pty.secret(
                SecretBytes::new(b"s3cr3t-x\n".to_vec()),
                Reader::OwnProcess,
                Duration::from_secs(5)
            )
        );
        let got = read_output_until(&out, b"len=8");
        assert!(got.windows(5).any(|w| w == b"len=8"), "{got:?}");
        assert!(!got.windows(6).any(|w| w == b"s3cr3t"), "echoed: {got:?}");
        // Echo on: nothing is written within the wait.
        let (pty, out) = spawn_sh("printf 'Q:'; read x; printf 'got=%s\\n' \"$x\"");
        read_output_until(&out, b"Q:");
        assert!(no_prompt(&pty.secret(
            SecretBytes::new(b"s3cr3t-y\n".to_vec()),
            Reader::OwnProcess,
            Duration::from_millis(300)
        )));
        pty.input(b"plain\n".to_vec());
        let got = read_output_until(&out, b"got=plain");
        assert!(!got.windows(6).any(|w| w == b"s3cr3t"), "{got:?}");
        // A program of another process group (job control) at a quiet line: not the session's own.
        let (pty, out) =
            spawn_sh("set -m; (stty -echo; printf 'R:'; read x; printf 'len=%s\\n' ${#x}); true");
        read_output_until(&out, b"R:");
        assert!(no_prompt(&pty.secret(
            SecretBytes::new(b"s3cr3t-z\n".to_vec()),
            Reader::OwnProcess,
            Duration::from_millis(300)
        )));
        // Nor does a quiet line alone do for a switch, whoever reads it.
        for script in [
            "stty -echo; printf 'S:'; read x; printf 'len=%s\\n' ${#x}",
            "set -m; (stty -echo; printf 'S:'; read x; printf 'len=%s\\n' ${#x}); true",
        ] {
            let (pty, out) = spawn_sh(script);
            read_output_until(&out, b"S:");
            let reader = Reader::Switch {
                via: tangram_proto::switch::SwitchVia::Sudo,
                target: "root".into(),
                asker: String::new(),
            };
            let secret = SecretBytes::new(b"s3cr3t-s\n".to_vec());
            assert!(no_prompt(&pty.secret(
                secret,
                reader,
                Duration::from_millis(300)
            )));
            pty.input(b"abc\n".to_vec());
            let got = read_output_until(&out, b"len=3");
            assert!(got.windows(5).any(|w| w == b"len=3"), "{got:?}");
        }
        pty.hangup();
    }

    /// The program in the foreground comes from the terminal's foreground group, not the shell itself.
    #[test]
    fn foreground_group_of_a_stat_line() {
        // bash (pid 100, own group 100) runs top (group 250) on its terminal.
        let top = "100 (bash) S 99 100 100 34816 250 4194304 1 0 0";
        assert_eq!(parse_foreground_group(top, 100), Some(250));
        // The shell itself is in the foreground.
        let idle = "100 (bash) S 99 100 100 34816 100 4194304 1 0 0";
        assert_eq!(parse_foreground_group(idle, 100), None);
        // No terminal (tpgid -1); a name with spaces and parentheses.
        let none = "100 (my (odd) name) S 99 100 100 0 -1 4194304";
        assert_eq!(parse_foreground_group(none, 100), None);
        let odd = "100 (my (odd) name) S 99 100 100 34816 300 4194304";
        assert_eq!(parse_foreground_group(odd, 100), Some(300));
        assert_eq!(parse_foreground_group("garbage", 100), None);
    }

    /// Letting go of a daemon link must end the connection for the peer although the reading thread still
    /// holds a clone of the socket (otherwise the daemon would never see the helper leave).
    #[test]
    fn closing_a_daemon_link_ends_it_for_the_peer_and_the_reader() {
        let (ours, mut daemon) = UnixStream::pair().unwrap();
        let io = daemon_io(ours).unwrap();
        let DaemonIo {
            mut reader,
            writer,
            close,
            ..
        } = io;
        close();
        let mut buf = [0u8; 1];
        // The reader (a clone) gets EOF, the peer gets EOF although the writer was not dropped yet.
        assert_eq!(reader.read(&mut buf).unwrap(), 0);
        assert_eq!(daemon.read(&mut buf).unwrap(), 0);
        drop(writer);
    }

    /// A fresh private folder for one test (removed at the end).
    struct TempRun(tangram_testutil::TestDir);

    impl TempRun {
        fn new(tag: &str) -> Self {
            let p = tangram_testutil::TestDir::new(&format!("helper-run-{tag}"));
            // The test folder is created with the umask's mode (often 0755); the check never repairs it.
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o700)).unwrap();
            ensure_private_dir(&p).unwrap();
            Self(p)
        }
        /// What `run_dir` does after a cleaner: the folder again, checked.
        fn make(&self) -> Result<PathBuf, SessionError> {
            ensure_private_dir(&self.0)?;
            Ok(self.0.to_path_buf())
        }
    }

    /// A helper reaches the daemon at its name: the connection is accepted on the daemon's current listener.
    fn reaches(name: &DaemonName) -> bool {
        if UnixStream::connect(&name.sock).is_err() {
            return false;
        }
        assert!(wait_readable(&name.listener, Duration::from_secs(2)));
        name.listener.accept().is_ok()
    }

    /// Another daemon trying the lock (an own open file: `flock` locks per open file, also in one process).
    fn lock_is_free(dir: &Path) -> bool {
        try_lock(&open_lock(dir).unwrap())
    }

    /// The socket name deleted under a daemon with sessions (only the socket, or the whole folder with the
    /// lock): it binds the name again and is reachable at it; it holds the lock again, so a starting daemon gives
    /// up. Without sessions it does not bind (it ends instead).
    #[test]
    fn a_deleted_socket_name_is_bound_again() {
        let run = TempRun::new("rebind");
        let mut name = DaemonName::take(&run.0).unwrap().expect("free");
        let mut failed = false;
        assert_eq!(name.state(), NameState::Ours);
        assert!(reaches(&name));
        assert!(!lock_is_free(&run.0));

        // Only the socket.
        std::fs::remove_file(&name.sock).unwrap();
        assert_eq!(name.state(), NameState::Gone);
        assert!(!reaches(&name));
        assert!(!look_at_name(&mut name, false, || run.make(), &mut failed));
        assert_eq!(
            name.state(),
            NameState::Gone,
            "no sessions: not bound again"
        );
        assert!(look_at_name(&mut name, true, || run.make(), &mut failed));
        assert_eq!(name.state(), NameState::Ours);
        assert!(reaches(&name));
        assert!(!lock_is_free(&run.0), "still our lock");

        // The whole folder, the lock with it (a cleaner of /tmp).
        std::fs::remove_dir_all(&run.0).unwrap();
        assert_eq!(name.state(), NameState::Gone);
        assert!(look_at_name(&mut name, true, || run.make(), &mut failed));
        assert!(!failed);
        assert_eq!(name.state(), NameState::Ours);
        assert!(reaches(&name));
        assert!(!lock_is_free(&run.0), "the new lock file is ours");
        let m = std::fs::symlink_metadata(&name.sock).unwrap();
        assert!(std::os::unix::fs::FileTypeExt::is_socket(&m.file_type()));
        assert!(
            DaemonName::take(&run.0).unwrap().is_none(),
            "a new daemon gives up"
        );
    }

    /// A name another daemon took, or a lock another daemon holds, is left alone: no socket is bound,
    /// nothing is removed; the failure is reported once and a later attempt still works.
    #[test]
    fn a_name_of_another_daemon_is_left_alone() {
        let run = TempRun::new("foreign");
        let mut name = DaemonName::take(&run.0).unwrap().expect("free");
        let mut failed = false;
        // A newer daemon's socket in its place.
        std::fs::remove_file(&name.sock).unwrap();
        let other = UnixListener::bind(&name.sock).unwrap();
        assert_eq!(name.state(), NameState::Taken);
        assert!(!look_at_name(&mut name, true, || run.make(), &mut failed));
        assert!(!failed, "nothing tried");
        assert!(std::fs::symlink_metadata(&name.sock).is_ok(), "not removed");
        drop(other);
        std::fs::remove_file(&name.sock).unwrap();

        // The folder deleted and a new daemon came first: it has the (new) lock.
        std::fs::remove_dir_all(&run.0).unwrap();
        run.make().unwrap();
        let theirs = open_lock(&run.0).unwrap();
        assert!(try_lock(&theirs));
        assert!(!look_at_name(&mut name, true, || run.make(), &mut failed));
        assert!(failed);
        assert_eq!(name.state(), NameState::Gone, "no socket bound");
        assert!(!look_at_name(&mut name, true, || run.make(), &mut failed));
        // It ended before binding (e.g. idle): the name is free again, the old daemon takes it.
        drop(theirs);
        // A child another test is just starting may still hold the lock until its `exec`.
        let until = Instant::now() + Duration::from_secs(5);
        while !look_at_name(&mut name, true, || run.make(), &mut failed) {
            assert!(Instant::now() < until, "the name is not free");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!failed);
        assert!(reaches(&name));
        // A folder that fails its checks is never used.
        std::fs::remove_dir_all(&run.0).unwrap();
        assert!(!look_at_name(
            &mut name,
            true,
            || Err(unsafe_err("not private".into())),
            &mut failed
        ));
        assert!(failed);
        assert!(std::fs::symlink_metadata(&run.0).is_err());
    }
}
