//! Unix side of `tt` in remote shells: the socket server inside the helper, the `tt` client, the
//! `bin/tt` link and the shell launcher that puts `~/.tangram/bin` on `PATH`.

use super::stream::{StreamRequest, Streams, offer_stream};
use super::{
    Accepts, Cli, IO_TIMEOUT, Limiter, PanelRequest, Reply, Request, TtError, UsageText,
    decode_reply, encode_reply, handle_request, help_text, parse_args_piped, read_message, resolve,
    version_text, write_message,
};
use std::ffi::{OsStr, OsString};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;
use tangram_fs::{FileSystem, LocalFs};
use tangram_i18n::{Text, t};
use tangram_proto::frame::{Kind, Outbox};
use tangram_proto::shell::{OpenMode, PanelKind};

/// Longest socket path we bind (`sun_path` holds 108 bytes including the NUL; keep some distance).
const SUN_PATH_MAX: usize = 100;
/// Requests per [`RATE_WINDOW`] the helper passes on to the program.
const RATE_MAX: usize = 20;
const RATE_WINDOW: Duration = Duration::from_secs(10);
/// Name of the helper and of the link to it, inside `~/.tangram/bin`.
const HELPER_NAME: &str = "tangram-helper";
const LINK_NAME: &str = "tt";

pub(super) fn euid() -> u32 {
    // SAFETY: geteuid has no preconditions and cannot fail.
    unsafe { libc::geteuid() }
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|h| h.is_absolute())
}

/// The socket of `tt` for this user: one fixed name, independent of the SSH connection. The **newest** helper owns
/// it (it takes the name over when it starts and binds again if the name disappears), so a shell that outlives its
/// connection (a durable session) finds the helper of the connection that is up now. `None` when the path would be
/// too long for a socket.
pub fn socket_path(home: &Path) -> Option<PathBuf> {
    let p = home.join(".tangram").join("run").join("tt-v1.sock");
    (p.as_os_str().len() <= SUN_PATH_MAX).then_some(p)
}

/// The directory must be ours, a real directory (no link) and closed to others; created with 0700 if missing.
fn secure_dir(path: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            match std::fs::DirBuilder::new().mode(0o700).create(path) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
        Err(e) => return Err(e),
    }
    let m = std::fs::symlink_metadata(path)?;
    let bad = |why: &str| {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{}: {why}", path.display()),
        ))
    };
    if !m.is_dir() {
        return bad("not a real directory");
    }
    if m.uid() != euid() {
        return bad("belongs to another user");
    }
    if m.mode() & 0o077 != 0 {
        return bad("accessible by others");
    }
    Ok(())
}

/// uid and pid of the peer (for the client: of the process that listens). pid 0: this system does not tell.
pub(super) fn peer_cred(s: &UnixStream) -> io::Result<(u32, u32)> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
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
        Ok((cred.uid, u32::try_from(cred.pid).unwrap_or(0)))
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        let mut uid = u32::MAX;
        let mut gid = u32::MAX;
        // SAFETY: valid fd and out-parameters.
        if unsafe { libc::getpeereid(s.as_raw_fd(), &mut uid, &mut gid) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((uid, 0))
    }
}

/// Both ends check that the other one runs as the same user.
pub(crate) fn check_peer(s: &UnixStream) -> io::Result<()> {
    let (uid, _) = peer_cred(s)?;
    if uid == euid() {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("peer runs as uid {uid}"),
        ))
    }
}

// ----- the server in the helper ----------------------------------------------------------------------------

/// How often the server thread looks at its stop flag and at the socket name.
const TICK_MS: i32 = 500;

/// The listening socket of one helper session. Dropping it stops the thread and removes the socket (if it is
/// still ours).
pub struct Listener {
    path: PathBuf,
    stop: Arc<AtomicBool>,
    /// Inode of the socket file this helper made (0: none right now).
    ino: Arc<AtomicU64>,
    /// Closing it wakes the server thread at once (its end becomes readable), so the helper ends right after its
    /// connection and not up to a tick later.
    wake: Option<UnixStream>,
    thread: Option<std::thread::JoinHandle<()>>,
    /// Output streams of `tt view` offered to or taken by the program.
    streams: Arc<Streams>,
}

impl Listener {
    /// Starts listening if `$HOME` and the folder are fine; any problem is reported on stderr (diagnostics only)
    /// and means "no `tt`", never an error of the helper session. `emit` hands a checked event to the program
    /// (`false`: the program is gone).
    pub fn start(
        fs: Arc<dyn FileSystem>,
        emit: impl Fn(Vec<u8>) -> bool + Send + 'static,
        accepts: Accepts,
        streams: Arc<Streams>,
    ) -> Option<Self> {
        let home = home_dir()?;
        let path = socket_path(&home)?;
        match Self::bind(&path) {
            Ok(listener) => {
                ensure_link();
                Some(Self::run(path, listener, fs, emit, accepts, streams))
            }
            Err(e) => {
                eprintln!("tangram-helper: tt socket not available: {e}");
                None
            }
        }
    }

    /// Binds the name. A socket that is already there must be ours; the newest helper takes the name over (the
    /// older one keeps running without it, and binds again if the name goes away).
    fn bind(path: &Path) -> io::Result<UnixListener> {
        let run = path
            .parent()
            .ok_or_else(|| io::Error::other("socket path without folder"))?;
        let base = run
            .parent()
            .ok_or_else(|| io::Error::other("socket path without folder"))?;
        secure_dir(base)?;
        secure_dir(run)?;
        if let Ok(m) = std::fs::symlink_metadata(path) {
            if !m.file_type().is_socket() || m.uid() != euid() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("{} is not our socket", path.display()),
                ));
            }
            std::fs::remove_file(path)?;
        }
        // The folder is 0700, so the short time before the chmod is not reachable by others. (No `umask`: it is
        // process-wide and the file system workers create files at the same time.)
        let listener = UnixListener::bind(path)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        Ok(listener)
    }

    pub(super) fn run(
        path: PathBuf,
        listener: UnixListener,
        fs: Arc<dyn FileSystem>,
        emit: impl Fn(Vec<u8>) -> bool + Send + 'static,
        accepts: Accepts,
        streams: Arc<Streams>,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let my_streams = Arc::clone(&streams);
        let ino = Arc::new(AtomicU64::new(
            std::fs::symlink_metadata(&path).map_or(0, |m| m.ino()),
        ));
        let (flag, my_ino, p) = (Arc::clone(&stop), Arc::clone(&ino), path.clone());
        // Without the pair the thread still stops, only up to a tick later.
        let (wake, woken) = UnixStream::pair().map_or((None, None), |(a, b)| (Some(a), Some(b)));
        let mut limiter = Limiter::new(RATE_MAX, RATE_WINDOW);
        let thread = std::thread::Builder::new()
            .name("tangram-helper-tt".into())
            .spawn(move || {
                let mut listener = listener;
                while !flag.load(Ordering::Acquire) {
                    if readable(&listener, woken.as_ref(), TICK_MS) {
                        while let Ok((conn, _)) = listener.accept() {
                            let _ = serve_one(
                                conn,
                                &*fs,
                                &mut limiter,
                                &emit,
                                &my_streams,
                                accepts,
                            );
                        }
                    }
                    // Offers the program did not take in time end (their `tt` says so).
                    my_streams.expire(std::time::Instant::now());
                    // Stopping: never bind the name again that `drop` is about to remove.
                    if flag.load(Ordering::Acquire) {
                        break;
                    }
                    // The name was removed (a newer helper ended that had taken it over): take it again. If
                    // another socket is there, a newer helper owns the name: leave it alone.
                    if matches!(std::fs::symlink_metadata(&p), Err(e) if e.kind() == io::ErrorKind::NotFound)
                        && let Ok(l) = Self::bind(&p)
                    {
                        listener = l;
                        my_ino.store(
                            std::fs::symlink_metadata(&p).map_or(0, |m| m.ino()),
                            Ordering::Release,
                        );
                    }
                }
            })
            .ok();
        Self {
            path,
            stop,
            ino,
            wake,
            thread,
            streams,
        }
    }

    /// The output streams of this session (the program takes them with `SHELL_STREAM`).
    pub fn streams(&self) -> Arc<Streams> {
        Arc::clone(&self.streams)
    }

    /// Where the socket is.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // After the flag: the thread wakes, sees it and ends without waiting for its tick. `shutdown`, not just
        // closing: it works even if a forked child still holds a copy of this end.
        if let Some(w) = self.wake.take() {
            let _ = w.shutdown(std::net::Shutdown::Both);
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        // Only our own socket file: a newer helper may own the name now.
        let mine = self.ino.load(Ordering::Acquire);
        if mine != 0 && std::fs::symlink_metadata(&self.path).is_ok_and(|m| m.ino() == mine) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// Waits up to `ms` for a connection to accept, or until `wake` becomes readable (its other end was closed: the
/// listener is being dropped). `true`: a connection may be waiting.
fn readable(l: &UnixListener, wake: Option<&UnixStream>, ms: i32) -> bool {
    let mut pfds = [
        libc::pollfd {
            fd: l.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        },
        libc::pollfd {
            // A negative descriptor is ignored by `poll`.
            fd: wake.map_or(-1, AsRawFd::as_raw_fd),
            events: libc::POLLIN,
            revents: 0,
        },
    ];
    // SAFETY: `pfds` is a valid array of `pfds.len()` pollfds.
    let n = unsafe { libc::poll(pfds.as_mut_ptr(), pfds.len() as libc::nfds_t, ms) };
    n > 0 && pfds[0].revents != 0
}

/// One client: check the peer, read one request (with a time limit), answer once. A stream request keeps the
/// connection: it waits in `streams` for the program.
fn serve_one(
    mut conn: UnixStream,
    fs: &dyn FileSystem,
    limiter: &mut Limiter,
    emit: &dyn Fn(Vec<u8>) -> bool,
    streams: &Streams,
    accepts: Accepts,
) -> io::Result<()> {
    check_peer(&conn)?;
    conn.set_read_timeout(Some(Duration::from_secs(2)))?;
    conn.set_write_timeout(Some(Duration::from_secs(2)))?;
    let reply: Reply = match read_message(&mut conn) {
        Ok(bytes) => match StreamRequest::from_bytes(&bytes) {
            Some(Ok(req)) => {
                if limiter.allow(std::time::Instant::now()) {
                    // The answer goes out on a second handle: the offered connection may already be read.
                    let answer = conn.try_clone()?;
                    let offered = super::stream::unix::conn(conn)?;
                    let r = offer_stream(streams, accepts.streams, &req, offered, emit);
                    conn = answer;
                    r
                } else {
                    Err(TtError::TooMany)
                }
            }
            Some(Err(e)) => Err(TtError::BadRequest {
                detail: e.to_string(),
            }),
            None => handle_request(fs, limiter, &bytes, emit, accepts),
        },
        Err(e) => Err(TtError::RequestUnreadable {
            detail: e.to_string(),
        }),
    };
    write_message(&mut conn, &encode_reply(&reply))
}

/// The helper's side in `serve`: listen and pass events as `EVENT` messages (ID 0) into the session's outbox.
pub fn listen(
    fs: Arc<dyn FileSystem>,
    outbox: Outbox,
    accepts: Accepts,
    streams: Arc<Streams>,
) -> Option<Listener> {
    Listener::start(
        fs,
        move |payload| outbox.send(Kind::Event, 0, payload),
        accepts,
        streams,
    )
}

// ----- the link `~/.tangram/bin/tt` ------------------------------------------------------------------------

/// Creates `tt` next to the helper (a relative link to `tangram-helper`) if the helper runs from its folder and `tt`
/// does not exist. Nothing outside the folder of the helper is touched, an existing file is never replaced.
pub fn ensure_link() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let exe = exe
        .to_str()
        .map(|s| s.trim_end_matches(" (deleted)").to_owned())
        .map(PathBuf::from)
        .unwrap_or(exe);
    if exe.file_name() != Some(OsStr::new(HELPER_NAME)) {
        return;
    }
    let Some(bin) = exe.parent() else { return };
    // Only inside `<home>/.tangram/bin`.
    if bin.file_name() != Some(OsStr::new("bin"))
        || bin.parent().and_then(Path::file_name) != Some(OsStr::new(".tangram"))
    {
        return;
    }
    let link = bin.join(LINK_NAME);
    if std::fs::symlink_metadata(&link).is_err() {
        let _ = std::os::unix::fs::symlink(HELPER_NAME, &link);
    }
}

// ----- the client `tt` -------------------------------------------------------------------------------------

/// `tt` and the shell launcher print in the language of the shell they run in (`LC_ALL` / `LC_MESSAGES` /
/// `LANG`; `TANGRAM_LANG` overrides it for tests), not in that of the program.
pub(super) fn use_shell_language() {
    tangram_i18n::set_language(tangram_i18n::resolve(tangram_i18n::LangPref::Auto));
}

fn hostname() -> Option<String> {
    let mut buf = [0u8; 256];
    // SAFETY: `buf` is valid for `buf.len()` bytes.
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
    if rc != 0 {
        return None;
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    let name = String::from_utf8_lossy(&buf[..end]).into_owned();
    (!name.is_empty()).then_some(name)
}

/// Where `tt` in a shell of `tt sudo` / `tt su` finds the helper of that shell (set by [`super::target`]).
pub(super) const SOCKET_VAR: &str = "TANGRAM_TT_SOCKET";

/// The socket of a shell of another user, else the one of this user.
fn client_socket() -> Option<PathBuf> {
    std::env::var_os(SOCKET_VAR)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| socket_path(&home_dir()?))
}

/// How long `tt` waits for the answer: the helper of another user's shell may have to ask the program for a new
/// bridge first.
pub(super) fn reply_limit() -> Duration {
    if std::env::var_os(SOCKET_VAR).is_some() {
        super::target::ANSWER_LIMIT
    } else {
        IO_TIMEOUT
    }
}

/// `tangram-helper tt …` / `tt …`: exit code 0 opened or help, 1 error, 2 wrong use.
pub fn run_tt(args: &[String]) -> ExitCode {
    use_shell_language();
    let piped = !super::stream::unix::stdin_is_terminal();
    match parse_args_piped(args, piped) {
        Cli::Help => {
            println!("{}", help_text(hostname().as_deref()));
            ExitCode::SUCCESS
        }
        Cli::Version => {
            println!("{}", version_text());
            ExitCode::SUCCESS
        }
        Cli::Usage(usage) => {
            eprintln!("{}", usage.text());
            ExitCode::from(2)
        }
        Cli::Stream { command } => match client_socket() {
            Some(socket) => super::stream::unix::run(&socket, command),
            None => {
                eprintln!("tt: {}", TtError::NoHome.text().resolve());
                ExitCode::FAILURE
            }
        },
        Cli::Switch { via, target } => super::switch::run(via, &target),
        Cli::Panel(kind) => match send_panel(kind) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("tt: {}", e.text().resolve());
                ExitCode::FAILURE
            }
        },
        Cli::Open { mode, path } => match open(mode, &path) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("tt: {}", e.text().resolve());
                ExitCode::FAILURE
            }
        },
    }
}

fn open(mode: OpenMode, arg: &str) -> Result<(), TtError> {
    let cwd = std::env::current_dir().map_err(|e| TtError::NoCwd {
        detail: e.to_string(),
    })?;
    let cwd = cwd.to_string_lossy().into_owned();
    let home = std::env::var("HOME").ok();
    let path = resolve(arg, &cwd, home.as_deref())?;
    // Fast, local answer for typos; the helper looks again. A file `edit` may create is fine.
    if mode == OpenMode::Edit {
        super::check_edit_target(&LocalFs::new(), &path)?;
    } else {
        super::check_target(&LocalFs::new(), mode, &path)?;
    }
    let socket = client_socket().ok_or(TtError::NoHome)?;
    roundtrip(&socket, &Request { mode, path })?
}

/// `tt monitor|mon|procs|ps`.
fn send_panel(kind: PanelKind) -> Result<(), TtError> {
    let socket = client_socket().ok_or(TtError::NoHome)?;
    match roundtrip_bytes(&socket, &PanelRequest { kind }.to_bytes())? {
        // An older helper does not know the mode byte.
        Err(TtError::BadRequest { .. } | TtError::Legacy(_)) => Err(TtError::HelperLacksCommand),
        other => other,
    }
}

/// Asks the helper whether the program follows a switch (`tt sudo` / `tt su`).
pub(super) fn ask_switch() -> Result<(), TtError> {
    let socket = client_socket().ok_or(TtError::NoHome)?;
    match roundtrip_bytes(&socket, &super::switch_question())? {
        // An older helper does not know the mode byte.
        Err(TtError::BadRequest { .. } | TtError::Legacy(_)) => Err(TtError::HelperLacksCommand),
        other => other,
    }
}

fn roundtrip(socket: &Path, req: &Request) -> Result<Reply, TtError> {
    use tangram_proto::wire::Wire;
    roundtrip_bytes(socket, &req.to_bytes())
}

fn roundtrip_bytes(socket: &Path, request: &[u8]) -> Result<Reply, TtError> {
    let mut conn = UnixStream::connect(socket).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => TtError::NotConnected,
        _ => TtError::NoSocket {
            detail: e.to_string(),
        },
    })?;
    check_peer(&conn).map_err(|e| TtError::ForeignSocket {
        detail: e.to_string(),
    })?;
    conn.set_read_timeout(Some(reply_limit()))
        .and_then(|()| conn.set_write_timeout(Some(IO_TIMEOUT)))
        .map_err(|e| TtError::NoSocket {
            detail: e.to_string(),
        })?;
    write_message(&mut conn, request).map_err(|e| TtError::SendFailed {
        detail: e.to_string(),
    })?;
    let bytes = read_message(&mut conn).map_err(|e| match e.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => TtError::NoAnswer,
        _ => TtError::NoReply {
            detail: e.to_string(),
        },
    })?;
    decode_reply(&bytes)
}

/// The launcher could not start `shell` (stderr, in the terminal of the new shell).
pub(super) fn report_not_started(shell: &Path, err: &io::Error) {
    use_shell_language();
    let text = t::tt::shell_not_started(
        Text::data(err.to_string()),
        Text::data(shell.display().to_string()),
    );
    eprintln!("{}", text.resolve());
}

// ----- the shell launcher ----------------------------------------------------------------------------------

/// The user's shell: `$SHELL` if it is an absolute path to an existing file, else `/bin/sh`.
pub(super) fn login_shell() -> PathBuf {
    std::env::var_os("SHELL")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute() && p.is_file())
        .unwrap_or_else(|| PathBuf::from("/bin/sh"))
}

fn is_csh(shell: &Path) -> bool {
    matches!(
        shell.file_name().and_then(OsStr::to_str),
        Some("csh" | "tcsh")
    )
}

/// `PATH` with `dir` appended (unchanged if it is in there).
pub fn path_with(path: Option<OsString>, dir: &Path) -> OsString {
    let path = path.unwrap_or_default();
    if path.is_empty() {
        return dir.as_os_str().to_owned();
    }
    if std::env::split_paths(&path).any(|p| p == dir) {
        return path;
    }
    let mut parts: Vec<PathBuf> = std::env::split_paths(&path).collect();
    parts.push(dir.to_path_buf());
    std::env::join_paths(parts).unwrap_or(path)
}

// ----- message of the day and last login (an exec request gets neither from sshd) -----------------------------

/// Longest message of the day we show.
const MOTD_MAX: u64 = 16 * 1024;
/// Size of one `struct utmp` record of glibc (x86_64 and aarch64).
const UTMP_SIZE: usize = 384;
/// How much of the end of `wtmp` is searched.
const WTMP_TAIL: u64 = 1 << 20;
const USER_PROCESS: i16 = 7;

/// Text from a file for the terminal: control characters (also ESC and C1) are dropped except line breaks and
/// tabs, `\r\n` becomes `\n`. Like the SSH banner (nothing in it can steer the terminal).
pub fn sanitize_banner(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .chars()
        .filter(|c| matches!(c, '\n' | '\t') || !c.is_control())
        .collect()
}

fn read_limited(path: &Path, max: u64) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut buf = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(max)
        .read_to_end(&mut buf)
        .ok()?;
    Some(buf)
}

fn cstr_field(rec: &[u8]) -> &[u8] {
    let end = rec.iter().position(|&b| b == 0).unwrap_or(rec.len());
    &rec[..end]
}

fn i32_at(rec: &[u8], at: usize) -> i32 {
    rec.get(at..at + 4)
        .and_then(|b| b.try_into().ok())
        .map_or(0, i32::from_le_bytes)
}

/// The previous login of `user` in the records of a `wtmp` file (oldest first): the newest `USER_PROCESS` record,
/// or the one before it when that is the current session (`tty` = `pts/2`). `(seconds, host)`.
pub fn last_login_in(wtmp: &[u8], user: &str, tty: &str) -> Option<(i64, String)> {
    let mut found = wtmp.as_chunks::<UTMP_SIZE>().0.iter().rev().filter(|r| {
        i16::from_le_bytes([r[0], r[1]]) == USER_PROCESS
            && cstr_field(&r[44..76]) == user.as_bytes()
    });
    let first = found.next()?;
    let rec = if cstr_field(&first[8..40]) == tty.as_bytes() {
        found.next()?
    } else {
        first
    };
    let host = String::from_utf8_lossy(cstr_field(&rec[76..332])).into_owned();
    Some((
        i64::from(i32_at(rec, 340)),
        sanitize_banner(host.as_bytes()),
    ))
}

/// `Mon Nov 30 06:21:54 2026` in local time, like sshd.
#[allow(deprecated)]
fn format_time(secs: i64) -> Option<String> {
    let t = secs as libc::time_t;
    // SAFETY: `tm` is written by localtime_r; `buf` is valid for its length.
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&raw const t, &raw mut tm).is_null() {
            return None;
        }
        let mut buf = [0u8; 64];
        let n = libc::strftime(
            buf.as_mut_ptr().cast(),
            buf.len(),
            c"%a %b %e %H:%M:%S %Y".as_ptr(),
            &raw const tm,
        );
        (n > 0).then(|| String::from_utf8_lossy(&buf[..n]).into_owned())
    }
}

fn tty_line() -> Option<String> {
    // SAFETY: ttyname returns a pointer to static storage or null.
    let p = unsafe { libc::ttyname(0) };
    if p.is_null() {
        return None;
    }
    // SAFETY: non-null, NUL-terminated.
    let s = unsafe { std::ffi::CStr::from_ptr(p) }
        .to_string_lossy()
        .into_owned();
    s.strip_prefix("/dev/").map(str::to_owned)
}

/// What sshd shows to a login shell: the message of the day and "Last login" (nothing if `~/.hushlogin` exists).
/// Everything that cannot be read is left out. Control characters are removed.
pub fn login_banner() -> String {
    if home_dir().is_some_and(|h| h.join(".hushlogin").exists()) {
        return String::new();
    }
    let mut out = String::new();
    for f in ["/run/motd.dynamic", "/etc/motd"] {
        if let Some(b) = read_limited(Path::new(f), MOTD_MAX) {
            out.push_str(&sanitize_banner(&b));
        }
    }
    let user = std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .ok();
    if let (Some(user), Some(tty)) = (user, tty_line())
        && let Ok(mut f) = std::fs::File::open("/var/log/wtmp")
    {
        use std::io::{Read, Seek, SeekFrom};
        let len = f.metadata().map_or(0, |m| m.len());
        let take = (len.min(WTMP_TAIL) / UTMP_SIZE as u64) * UTMP_SIZE as u64;
        let mut buf = Vec::new();
        if f.seek(SeekFrom::Start(len - take)).is_ok()
            && f.take(take).read_to_end(&mut buf).is_ok()
            && let Some((secs, host)) = last_login_in(&buf, &user, &tty)
            && let Some(when) = format_time(secs)
        {
            let from = if host.is_empty() {
                String::new()
            } else {
                format!(" from {host}")
            };
            out.push_str(&format!("Last login: {when}{from}\n"));
        }
    }
    out
}

/// `tangram-helper shell`, stage 1: the program starts the shell channel with this instead of the plain login
/// shell. The user's login shell runs once (`-l -c`) so that the profile files have set up `PATH`; then stage 2
/// appends `~/.tangram/bin` and starts the interactive shell. (A login shell started with the right `PATH` would
/// lose it again in `/etc/profile` of Debian and its relatives.) Returns only on failure.
pub fn launch_shell() -> ExitCode {
    ensure_link();
    {
        use std::io::Write;
        let banner = login_banner();
        let mut out = io::stdout();
        let _ = out.write_all(banner.as_bytes());
        let _ = out.flush();
    }
    let shell = login_shell();
    let exe = std::env::current_exe().unwrap_or_default();
    let mut cmd = Command::new(&shell);
    let err = if is_csh(&shell) {
        // `csh -l` must be the only argument; its start files do not rewrite `PATH` as a rule.
        cmd.arg("-l").env("PATH", path_for(&exe)).exec()
    } else {
        // `exec "$VAR" …` is valid in POSIX shells and in fish.
        cmd.arg("-l")
            .arg("-c")
            .arg(format!("exec \"${EXE_VAR}\" shell-env"))
            .env(EXE_VAR, &exe)
            .exec()
    };
    report_not_started(&shell, &err);
    ExitCode::FAILURE
}

/// Where stage 1 tells stage 2 which helper to run (removed again before the user's shell starts).
const EXE_VAR: &str = "TANGRAM_HELPER_EXE";

/// The current `PATH` with the folder of `exe` appended.
fn path_for(exe: &Path) -> OsString {
    match exe.parent() {
        Some(dir) => path_with(std::env::var_os("PATH"), dir),
        None => std::env::var_os("PATH").unwrap_or_default(),
    }
}

/// `tangram-helper shell-env`, stage 2 (inside the login shell): append the folder, start the interactive shell.
/// The interactive start files (`~/.bashrc`, `~/.zshrc`, `$ENV`) may set `PATH` again (measured with a
/// `PATH=â€¦` line in them); for bash, zsh and the POSIX shells a start file of the helper runs the user's file and
/// then appends the folder ([`RcHook`]). The user's files stay untouched; ours live in `~/.tangram/shell`.
pub fn launch_shell_env() -> ExitCode {
    let exe = std::env::var_os(EXE_VAR)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::current_exe().ok())
        .unwrap_or_default();
    let shell = login_shell();
    let bin = exe.parent().unwrap_or(Path::new(""));
    let mut cmd = interactive_shell(&shell, bin, own_dir(&exe).as_deref());
    let err = cmd.env_remove(EXE_VAR).exec();
    report_not_started(&shell, &err);
    ExitCode::FAILURE
}

/// The interactive `shell` with the folder `bin` at the end of `PATH`, also after its start files. The start files
/// of the helper go to `<own>/shell` (`None`: none, `PATH` only from here).
pub(super) fn interactive_shell(shell: &Path, bin: &Path, own: Option<&Path>) -> Command {
    let mut cmd = Command::new(shell);
    if !bin.as_os_str().is_empty() {
        cmd.env("PATH", path_with(std::env::var_os("PATH"), bin));
    }
    let hook = rc_hook(shell);
    match (hook, own.and_then(|d| prepare_rc(d, hook).ok())) {
        (RcHook::None, _) | (_, None) => {}
        (_, Some(rc)) => {
            cmd.env(BIN_VAR, bin);
            match hook {
                RcHook::Bash => {
                    cmd.arg("--rcfile").arg(rc.join(BASH_RC));
                }
                RcHook::Zsh => {
                    let own = rc.join(ZSH_DIR);
                    match std::env::var_os("ZDOTDIR") {
                        Some(z) => cmd.env(ZDOTDIR_VAR, z),
                        None => cmd.env_remove(ZDOTDIR_VAR),
                    };
                    cmd.env("ZDOTDIR", &own).env(OWN_ZDOTDIR_VAR, &own);
                }
                RcHook::Posix => {
                    match std::env::var_os("ENV") {
                        Some(e) => cmd.env(ENV_VAR, e),
                        None => cmd.env_remove(ENV_VAR),
                    };
                    cmd.env("ENV", rc.join(POSIX_RC));
                }
                RcHook::None => {}
            }
        }
    }
    cmd.arg("-i");
    cmd
}

/// Where the start files of stage 2 tell the folder to append (removed by them).
const BIN_VAR: &str = "TANGRAM_BIN";
/// The user's `ZDOTDIR` (set only if the user had one) and the helper's, for its zsh files.
const ZDOTDIR_VAR: &str = "TANGRAM_ZDOTDIR";
const OWN_ZDOTDIR_VAR: &str = "TANGRAM_OWN_ZDOTDIR";
/// The user's `ENV` (set only if the user had one), for the POSIX shells.
const ENV_VAR: &str = "TANGRAM_ENV";
/// File names inside `~/.tangram/shell`.
const BASH_RC: &str = "bashrc";
const ZSH_DIR: &str = "zsh";
const POSIX_RC: &str = "env.sh";

/// How stage 2 appends the folder after the interactive start files of the user's shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RcHook {
    /// `bash --rcfile ~/.tangram/shell/bashrc -i`: it runs `~/.bashrc` (`/etc/bash.bashrc` still runs before).
    Bash,
    /// `ZDOTDIR=~/.tangram/shell/zsh`: its `.zshenv`/`.zshrc` run the user's (from the user's `ZDOTDIR`) and give
    /// `ZDOTDIR` back before the user's `.zshrc`.
    Zsh,
    /// `ENV=~/.tangram/shell/env.sh` (sh, dash, ash, ksh): it runs the user's `$ENV`.
    Posix,
    /// Other shells (fish, csh, â€¦): `PATH` from stage 1 only, as before.
    None,
}

/// The hook for the shell at `shell`.
pub fn rc_hook(shell: &Path) -> RcHook {
    match shell.file_name().and_then(OsStr::to_str) {
        Some("bash") => RcHook::Bash,
        Some("zsh") => RcHook::Zsh,
        Some("sh" | "dash" | "ash" | "ksh" | "ksh93" | "mksh" | "oksh" | "posh") => RcHook::Posix,
        _ => RcHook::None,
    }
}

/// The helper's own folder (`<home>/.tangram`) when `exe` is its `bin/tangram-helper`.
fn own_dir(exe: &Path) -> Option<PathBuf> {
    let bin = exe.parent()?;
    let dir = bin.parent()?;
    (exe.file_name() == Some(OsStr::new(HELPER_NAME))
        && bin.file_name() == Some(OsStr::new("bin"))
        && dir.file_name() == Some(OsStr::new(".tangram")))
    .then(|| dir.to_path_buf())
}

/// Appends `$TANGRAM_BIN` to `PATH` once (POSIX syntax, also zsh), then forgets it.
const HOOK: &str = "if [ -n \"${TANGRAM_BIN-}\" ]; then\n\
    \x20 case \":$PATH:\" in\n\
    \x20   *\":$TANGRAM_BIN:\"*) ;;\n\
    \x20   *) PATH=\"${PATH:+$PATH:}$TANGRAM_BIN\"; export PATH ;;\n\
    \x20 esac\n\
    fi\n\
    unset TANGRAM_BIN\n";

const HEADER: &str = "# Written by tangram-helper (Tangram Terminal) for durable sessions: runs your own start file, then puts \
                      ~/.tangram/bin (tt) on PATH.\n# Your files are not changed. Rewritten when it differs.\n";

/// The start files of the helper: (path inside `~/.tangram/shell`, content).
pub fn rc_files(hook: RcHook) -> Vec<(&'static str, String)> {
    match hook {
        RcHook::Bash => vec![(
            BASH_RC,
            format!("{HEADER}if [ -f \"$HOME/.bashrc\" ]; then . \"$HOME/.bashrc\"; fi\n{HOOK}"),
        )],
        RcHook::Zsh => vec![
            (
                "zsh/.zshenv",
                format!(
                    "{HEADER}if [ -n \"${{TANGRAM_ZDOTDIR+x}}\" ]; then ZDOTDIR=\"$TANGRAM_ZDOTDIR\"; else unset ZDOTDIR; fi\n\
                     if [ -f \"${{ZDOTDIR:-$HOME}}/.zshenv\" ]; then . \"${{ZDOTDIR:-$HOME}}/.zshenv\"; fi\n\
                     if [ -n \"${{ZDOTDIR+x}}\" ]; then TANGRAM_ZDOTDIR=\"$ZDOTDIR\"; else unset TANGRAM_ZDOTDIR; fi\n\
                     ZDOTDIR=\"$TANGRAM_OWN_ZDOTDIR\"\n"
                ),
            ),
            (
                "zsh/.zshrc",
                format!(
                    "{HEADER}if [ -n \"${{TANGRAM_ZDOTDIR+x}}\" ]; then ZDOTDIR=\"$TANGRAM_ZDOTDIR\"; else unset ZDOTDIR; fi\n\
                     unset TANGRAM_ZDOTDIR TANGRAM_OWN_ZDOTDIR\n\
                     if [ -f \"${{ZDOTDIR:-$HOME}}/.zshrc\" ]; then . \"${{ZDOTDIR:-$HOME}}/.zshrc\"; fi\n{HOOK}"
                ),
            ),
        ],
        RcHook::Posix => vec![(
            POSIX_RC,
            format!(
                "{HEADER}if [ -n \"${{TANGRAM_ENV+x}}\" ]; then\n\
                 \x20 ENV=\"$TANGRAM_ENV\"; unset TANGRAM_ENV\n\
                 \x20 if [ -n \"$ENV\" ] && [ -f \"$ENV\" ]; then . \"$ENV\"; fi\n\
                 else\n\
                 \x20 unset ENV\n\
                 fi\n{HOOK}"
            ),
        )],
        RcHook::None => Vec::new(),
    }
}

/// Writes the start files of `hook` into `<dir>/shell` (folders 0700, files 0600, replaced only when they
/// differ). Returns that folder.
fn prepare_rc(dir: &Path, hook: RcHook) -> io::Result<PathBuf> {
    let rc = dir.join("shell");
    private_dir(&rc)?;
    for (name, content) in rc_files(hook) {
        let path = rc.join(name);
        if let Some(parent) = path.parent().filter(|p| *p != rc) {
            private_dir(parent)?;
        }
        if std::fs::read(&path).is_ok_and(|old| old == content.as_bytes()) {
            continue;
        }
        // Private (0600), through an unpredictable temporary name; the folders were checked above.
        let opts = tangram_base::ReplaceOptions {
            create_parents: false,
            ..tangram_base::ReplaceOptions::private()
        };
        tangram_base::replace_file(&path, content.as_bytes(), opts)?;
    }
    Ok(rc)
}

/// Like the session folders: created with 0700, an existing one must be ours, a real folder, private.
fn private_dir(p: &Path) -> io::Result<()> {
    crate::durable::unix::ensure_private_dir(p)
        .map_err(|e| io::Error::new(io::ErrorKind::PermissionDenied, e.text))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use tangram_proto::shell::ShellEvent;
    use tangram_proto::wire::Wire;

    fn temp(tag: &str) -> tangram_testutil::TestDir {
        tangram_testutil::TestDir::new(&format!("tt-{tag}"))
    }

    #[test]
    fn the_socket_name_does_not_depend_on_the_connection() {
        let a = socket_path(Path::new("/home/u")).unwrap();
        assert_eq!(a, Path::new("/home/u/.tangram/run/tt-v1.sock"));
        assert!(socket_path(Path::new(&format!("/{}", "x".repeat(120)))).is_none());
    }

    fn utmp(kind: i16, line: &str, user: &str, host: &str, secs: i32) -> Vec<u8> {
        let mut r = vec![0u8; UTMP_SIZE];
        r[0..2].copy_from_slice(&kind.to_le_bytes());
        r[8..8 + line.len()].copy_from_slice(line.as_bytes());
        r[44..44 + user.len()].copy_from_slice(user.as_bytes());
        r[76..76 + host.len()].copy_from_slice(host.as_bytes());
        r[340..344].copy_from_slice(&secs.to_le_bytes());
        r
    }

    #[test]
    fn last_login_skips_the_current_session() {
        let mut w = Vec::new();
        w.extend(utmp(7, "pts/0", "tangramtest", "10.0.0.5", 1000));
        w.extend(utmp(7, "pts/1", "other", "x", 2000));
        w.extend(utmp(8, "pts/0", "tangramtest", "", 2500)); // a logout record
        w.extend(utmp(7, "pts/2", "tangramtest", "127.0.0.1", 3000)); // the current one
        assert_eq!(
            last_login_in(&w, "tangramtest", "pts/2"),
            Some((1000, "10.0.0.5".to_owned()))
        );
        // Not written yet: the newest is the previous login.
        assert_eq!(
            last_login_in(&w, "tangramtest", "pts/9"),
            Some((3000, "127.0.0.1".to_owned()))
        );
        assert_eq!(last_login_in(&w, "nobody", "pts/2"), None);
        assert_eq!(last_login_in(&w[..100], "tangramtest", "pts/2"), None);
        assert!(format_time(1000).is_some());
    }

    #[test]
    fn banners_lose_their_control_characters() {
        assert_eq!(
            sanitize_banner(b"a\x1b[31mred\x07\r\nb\tc\xc2\x9b\n"),
            "a[31mred\nb\tc\n"
        );
    }

    #[test]
    fn path_gets_the_folder_once() {
        let dir = Path::new("/h/.tangram/bin");
        let p = path_with(Some("/usr/bin:/bin".into()), dir);
        assert_eq!(p, OsString::from("/usr/bin:/bin:/h/.tangram/bin"));
        assert_eq!(path_with(Some(p.clone()), dir), p);
        assert_eq!(path_with(None, dir), OsString::from("/h/.tangram/bin"));
    }

    #[test]
    fn folders_must_be_ours_and_closed() {
        let base = temp("dirs");
        let ok = base.join("ok");
        secure_dir(&ok).unwrap();
        assert_eq!(std::fs::metadata(&ok).unwrap().mode() & 0o777, 0o700);
        secure_dir(&ok).unwrap();
        let open = base.join("open");
        std::fs::create_dir(&open).unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(secure_dir(&open).is_err(), "group/other access is refused");
        let link = base.join("link");
        std::os::unix::fs::symlink(&ok, &link).unwrap();
        assert!(secure_dir(&link).is_err(), "a link is refused");
        let file = base.join("file");
        std::fs::write(&file, b"x").unwrap();
        assert!(secure_dir(&file).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Server and client over a real socket: rights, one event per good request, errors, stale socket.
    #[test]
    fn socket_roundtrip_rights_and_cleanup() {
        let home = temp("sock");
        let work = home.join("work");
        std::fs::create_dir(&work).unwrap();
        std::fs::write(work.join("f.txt"), b"hello").unwrap();
        let path = socket_path(&home).unwrap();
        // A stale socket (nobody answers) is replaced.
        secure_dir(path.parent().unwrap().parent().unwrap()).unwrap();
        secure_dir(path.parent().unwrap()).unwrap();
        drop(UnixListener::bind(&path).unwrap());
        assert!(path.exists());

        let (tx, rx) = std::sync::mpsc::channel();
        let l = Listener::run(
            path.clone(),
            Listener::bind(&path).unwrap(),
            Arc::new(LocalFs::new()),
            move |b| tx.send(b).is_ok(),
            Accepts::ALL,
            Arc::new(Streams::new()),
        );
        let mode = std::fs::metadata(l.path()).unwrap().mode() & 0o777;
        assert_eq!(mode, 0o600, "socket is private");

        let file = work.join("f.txt").to_string_lossy().into_owned();
        roundtrip(
            &path,
            &Request {
                mode: OpenMode::View,
                path: file.clone(),
            },
        )
        .unwrap()
        .unwrap();
        let ev = ShellEvent::from_bytes(&rx.recv().unwrap()).unwrap();
        assert_eq!(
            ev,
            ShellEvent::Open {
                mode: OpenMode::View,
                path: file,
                is_dir: false,
                size: 5
            }
        );
        let e = roundtrip(
            &path,
            &Request {
                mode: OpenMode::View,
                path: "/nichtda/x".into(),
            },
        )
        .unwrap()
        .unwrap_err();
        assert_eq!(
            e,
            TtError::NotFound {
                path: "/nichtda/x".into()
            }
        );
        assert!(rx.try_recv().is_err(), "a refused request sends no event");

        // Garbage and a client that sends nothing do not hold the server up.
        {
            let mut c = UnixStream::connect(&path).unwrap();
            write_message(&mut c, b"\x01\x09junk").unwrap();
            let r = decode_reply(&read_message(&mut c).unwrap()).unwrap();
            assert!(r.is_err());
        }
        let silent = UnixStream::connect(&path).unwrap();
        let started = std::time::Instant::now();
        drop(silent);
        roundtrip(
            &path,
            &Request {
                mode: OpenMode::View,
                path: work.to_string_lossy().into_owned(),
            },
        )
        .unwrap()
        .unwrap();
        assert!(started.elapsed() < Duration::from_secs(5));

        // A newer helper takes the name over; when it ends, the older one binds again within a tick.
        let (tx2, rx2) = std::sync::mpsc::channel();
        let newer = Listener::run(
            path.clone(),
            Listener::bind(&path).unwrap(),
            Arc::new(LocalFs::new()),
            move |b| tx2.send(b).is_ok(),
            Accepts::ALL,
            Arc::new(Streams::new()),
        );
        let req = Request {
            mode: OpenMode::View,
            path: work.to_string_lossy().into_owned(),
        };
        while rx.try_recv().is_ok() {}
        roundtrip(&path, &req).unwrap().unwrap();
        assert!(rx2.try_recv().is_ok(), "the newest helper gets the request");
        assert!(rx.try_recv().is_err());
        drop(newer);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !path.exists() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        roundtrip(&path, &req).unwrap().unwrap();
        assert!(rx.try_recv().is_ok(), "the older helper has the name again");

        drop(l);
        assert!(
            !path.exists(),
            "the socket is removed when the session ends"
        );
        let e = roundtrip(
            &path,
            &Request {
                mode: OpenMode::View,
                path: "/".into(),
            },
        )
        .unwrap_err();
        assert_eq!(e, TtError::NotConnected);
        let _ = std::fs::remove_dir_all(&home);
    }

    /// `tt monitor` and `tt edit` of a new file over a real socket, with and without a program that knows them.
    #[test]
    fn panels_and_new_files_over_the_socket() {
        let home = temp("panel");
        let work = home.join("work");
        std::fs::create_dir(&work).unwrap();
        let path = socket_path(&home).unwrap();
        secure_dir(path.parent().unwrap().parent().unwrap()).unwrap();
        secure_dir(path.parent().unwrap()).unwrap();
        let new = work.join("neu.txt").to_string_lossy().into_owned();
        let edit = Request {
            mode: OpenMode::Edit,
            path: new.clone(),
        };
        let panel = PanelRequest {
            kind: PanelKind::Processes,
        }
        .to_bytes();
        for knows in [true, false] {
            let (tx, rx) = std::sync::mpsc::channel();
            let l = Listener::run(
                path.clone(),
                Listener::bind(&path).unwrap(),
                Arc::new(LocalFs::new()),
                move |b| tx.send(b).is_ok(),
                Accepts {
                    panels: knows,
                    ..Accepts::ALL
                },
                Arc::new(Streams::new()),
            );
            let r1 = roundtrip_bytes(&path, &panel).unwrap();
            let r2 = roundtrip(&path, &edit).unwrap();
            if knows {
                assert_eq!(r1, Ok(()));
                assert_eq!(r2, Ok(()));
                let a = ShellEvent::from_bytes(&rx.recv().unwrap()).unwrap();
                let b = ShellEvent::from_bytes(&rx.recv().unwrap()).unwrap();
                assert_eq!(
                    a,
                    ShellEvent::Panel {
                        kind: PanelKind::Processes
                    }
                );
                assert_eq!(b, ShellEvent::OpenNew { path: new.clone() });
            } else {
                assert_eq!(r1, Err(TtError::ProgramTooOld));
                assert_eq!(r2, Err(TtError::ProgramTooOld));
                assert!(
                    rx.try_recv().is_err(),
                    "nothing is sent to an older program"
                );
            }
            assert!(!work.join("neu.txt").exists(), "nothing is created");
            drop(l);
        }
        let _ = std::fs::remove_dir_all(&home);
    }

    /// The helper ends right after its connection; dropping the listener does not wait for the thread's
    /// tick (a helper still running blocks replacing its file in place, `ETXTBSY`).
    #[test]
    fn dropping_the_listener_does_not_wait_for_a_tick() {
        let home = temp("stop");
        let path = socket_path(&home).unwrap();
        secure_dir(path.parent().unwrap().parent().unwrap()).unwrap();
        secure_dir(path.parent().unwrap()).unwrap();
        for _ in 0..3 {
            let l = Listener::run(
                path.clone(),
                Listener::bind(&path).unwrap(),
                Arc::new(LocalFs::new()),
                |_| true,
                Accepts::ALL,
                Arc::new(Streams::new()),
            );
            // The thread is waiting in `poll` now.
            std::thread::sleep(Duration::from_millis(50));
            let started = std::time::Instant::now();
            drop(l);
            let took = started.elapsed();
            assert!(
                took < Duration::from_millis(u64::try_from(TICK_MS).unwrap() / 2),
                "{took:?}"
            );
            assert!(!path.exists(), "the socket is removed and not bound again");
        }
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn the_link_is_only_made_inside_the_helper_folder() {
        // Not inside `.tangram/bin` (the test binary): nothing happens, and nothing panics.
        ensure_link();
    }
}
