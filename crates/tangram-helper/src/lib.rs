//! Server side of the remote helper protocol: reads requests from a byte stream (stdin of the helper
//! process) and answers them with any `tangram_fs::FileSystem` and `tangram_sys::SystemSource` (in the binary: the local
//! implementations). The read loop only decodes and dispatches; every request runs on its own thread, so
//! `CANCEL` and `CREDIT` are processed while long operations block. All output goes through one writer thread.

pub mod durable;
pub mod tt;

use std::collections::HashMap;
use std::fmt;
use std::io::{self, BufReader, Read, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use tangram_fs::{
    CommitOptions, ErrorKind, FileSystem, FileWriter, FollowOptions, FsError, WriteOptions,
};
use tangram_proto::frame::{
    self, CLIENT_MAGIC, DEFAULT_FRAGMENT, FrameError, HELPER_MAGIC, Kind, MAX_FRAME, Message,
    MessageReader, Outbox,
};
use tangram_proto::keepalive::{self, Activity, Counting, Watch};
use tangram_proto::msg::{decode_credit, encode_response};
use tangram_proto::wire::{DecodeError, Wire};
use tangram_proto::{
    Hello, Item, MIN_PROTOCOL_VERSION, PROTOCOL_VERSION, Reject, RemoteError, Reply, Request,
    Response, Welcome, caps,
};
use tangram_sys::SystemSource;

/// Durable sessions of a helper: how it reaches the session daemon, and what it tells the program.
#[derive(Clone)]
pub struct SessionSupport {
    pub connector: Arc<dyn durable::router::DaemonConnector>,
    /// Version of a daemon already running (announced in `WELCOME`).
    pub daemon_version: Option<String>,
    /// Why sessions may not survive a logout (`WELCOME.session_warning`).
    pub warning: Option<String>,
    /// Environment of this helper (the SSH login), put under the program's entries of a `CREATE`.
    pub base_env: Vec<(String, String)>,
}

impl fmt::Debug for SessionSupport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionSupport")
            .field("daemon_version", &self.daemon_version)
            .field("warning", &self.warning)
            .finish_non_exhaustive()
    }
}

/// Settings of a helper session.
#[derive(Debug, Clone)]
pub struct ServeOptions {
    /// Version string announced in the handshake.
    pub helper_version: String,
    /// Largest request accepted (reassembled).
    pub max_message: usize,
    /// Payload size of the fragments the helper writes.
    pub fragment: usize,
    /// Requests and streams running at the same time; more are answered with `Busy`.
    pub max_inflight: usize,
    /// How often stream threads look for a cancellation while waiting for events.
    pub poll: Duration,
    /// Durable sessions; `None`: the capability `session` is not offered.
    pub sessions: Option<SessionSupport>,
    /// Offer `tt` to the shells of the connection (Unix only): listen on a socket in `~/.tangram/run` and
    /// pass `tt view|edit` as `EVENT` messages. The binary turns this on; tests with fake file systems keep it off.
    pub shell_commands: bool,
}

impl Default for ServeOptions {
    fn default() -> Self {
        Self {
            helper_version: env!("CARGO_PKG_VERSION").to_owned(),
            max_message: 64 << 20,
            fragment: DEFAULT_FRAGMENT,
            max_inflight: 256,
            poll: Duration::from_millis(50),
            sessions: None,
            shell_commands: false,
        }
    }
}

impl ServeOptions {
    /// Options of the elevated `--run-as` mode: files and system data only. No sessions (so
    /// no daemon lookup and nothing under `$HOME`), no `tt` socket, no shell commands.
    pub fn run_as() -> Self {
        Self::default()
    }
}

/// Why a session ended abnormally.
#[derive(Debug)]
pub enum ServeError {
    /// Transport error or corrupt stream.
    Frame(FrameError),
    /// The client speaks no common protocol version (a `REJECT` was sent).
    Rejected { client_min: u16, client_max: u16 },
    /// The first message was not a valid `HELLO`.
    Handshake(String),
    /// Nothing arrived from the client for this long although it promised a keepalive: the connection
    /// was dropped silently. Ended like at the end of input.
    Idle(Duration),
}

impl fmt::Display for ServeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ServeError::Frame(e) => write!(f, "{e}"),
            ServeError::Rejected {
                client_min,
                client_max,
            } => write!(
                f,
                "client speaks protocol {client_min}..={client_max}, helper {MIN_PROTOCOL_VERSION}..={PROTOCOL_VERSION}"
            ),
            ServeError::Handshake(m) => write!(f, "handshake failed: {m}"),
            ServeError::Idle(d) => write!(
                f,
                "no data from the program for {} s (connection lost?), ending",
                d.as_secs()
            ),
        }
    }
}

impl std::error::Error for ServeError {}

impl From<FrameError> for ServeError {
    fn from(e: FrameError) -> Self {
        ServeError::Frame(e)
    }
}

impl From<io::Error> for ServeError {
    fn from(e: io::Error) -> Self {
        ServeError::Frame(FrameError::Io(e))
    }
}

/// Capabilities this helper offers.
pub fn capabilities() -> Vec<String> {
    [
        caps::FS,
        caps::FS_WATCH,
        caps::FS_FOLLOW,
        caps::FS_READ_STREAM,
        caps::FS_WRITE_STREAM,
        caps::FS_ENCODINGS,
        caps::SYS,
        caps::SYS_SUBSCRIBE,
        caps::SYS_DISKS,
    ]
    .iter()
    .map(|c| (*c).to_owned())
    .collect()
}

/// Capabilities of a session with these options (`shell.commands` and `shell.stream` only where `tt` is
/// offered).
pub fn capabilities_for(opts: &ServeOptions) -> Vec<String> {
    let mut caps = capabilities();
    if opts.shell_commands && cfg!(unix) {
        caps.push(caps::SHELL_COMMANDS.to_owned());
        caps.push(caps::SHELL_STREAM.to_owned());
    }
    caps
}

/// Cancellation flag and credits of one running request.
#[derive(Default)]
struct Ctl {
    state: Mutex<CtlState>,
    cv: Condvar,
}

#[derive(Default)]
struct CtlState {
    cancelled: bool,
    credits: u64,
}

impl Ctl {
    fn lock(&self) -> std::sync::MutexGuard<'_, CtlState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn cancel(&self) {
        self.lock().cancelled = true;
        self.cv.notify_all();
    }

    fn is_cancelled(&self) -> bool {
        self.lock().cancelled
    }

    fn add_credit(&self, n: u32) {
        let mut s = self.lock();
        s.credits = s.credits.saturating_add(u64::from(n));
        drop(s);
        self.cv.notify_all();
    }

    /// Block until one credit is available and take it; `false` if cancelled.
    fn take_credit(&self) -> bool {
        let mut s = self.lock();
        loop {
            if s.cancelled {
                return false;
            }
            if s.credits > 0 {
                s.credits -= 1;
                return true;
            }
            s = self.cv.wait(s).unwrap_or_else(|p| p.into_inner());
        }
    }

    /// Sleep up to `d`; `true` if cancelled meanwhile.
    fn sleep(&self, d: Duration) -> bool {
        let s = self.lock();
        if s.cancelled {
            return true;
        }
        let (s, _) = self
            .cv
            .wait_timeout_while(s, d, |s| !s.cancelled)
            .unwrap_or_else(|p| p.into_inner());
        s.cancelled
    }
}

/// Files being written in pieces at the same time; more are answered with `Busy`.
const MAX_WRITERS: usize = 64;
/// Largest piece of a file being written.
const MAX_WRITE_CHUNK: usize = 16 << 20;

struct Session {
    outbox: Outbox,
    fs: Arc<dyn FileSystem>,
    sys: Arc<dyn SystemSource>,
    running: Mutex<HashMap<u64, Arc<Ctl>>>,
    /// Files being written (`WRITE_OPEN` .. `WRITE_COMMIT`) by the client's token.
    writers: Mutex<HashMap<u64, Arc<dyn FileWriter>>>,
    inflight: AtomicUsize,
    /// Largest message the client accepts.
    client_max: usize,
    poll: Duration,
    /// Output streams of `tt view` waiting for the client (`SHELL_STREAM`).
    streams: Arc<tt::stream::Streams>,
}

impl Session {
    fn running(&self) -> std::sync::MutexGuard<'_, HashMap<u64, Arc<Ctl>>> {
        self.running.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn respond(&self, id: u64, resp: &Response) {
        let mut payload = encode_response(resp);
        if payload.len() > self.client_max {
            let err = Err(RemoteError::TooLarge(format!(
                "response of {} bytes exceeds the client limit of {}",
                payload.len(),
                self.client_max
            )));
            payload = encode_response(&err);
        }
        self.outbox.send(Kind::Response, id, payload);
    }

    /// Send a stream item; `false` if it cannot be delivered (too large or connection gone).
    fn item(&self, id: u64, item: &Item) -> bool {
        let payload = item.to_bytes();
        payload.len() <= self.client_max && self.outbox.send(Kind::Item, id, payload)
    }

    fn cancel_all(&self) {
        for ctl in self.running().values() {
            ctl.cancel();
        }
    }

    fn writers(&self) -> std::sync::MutexGuard<'_, HashMap<u64, Arc<dyn FileWriter>>> {
        self.writers.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn writer(&self, token: u64) -> Result<Arc<dyn FileWriter>, RemoteError> {
        self.writers()
            .get(&token)
            .cloned()
            .ok_or_else(|| RemoteError::BadRequest(format!("unknown write token {token}")))
    }

    /// The session ends: remove the temporary files of all files still being written (the process exits right
    /// after `serve`, so this must not wait for drops on request threads).
    fn abort_writers(&self) {
        let all: Vec<_> = self.writers().drain().map(|(_, w)| w).collect();
        for w in all {
            w.abort();
        }
    }
}

/// Run one session: handshake, then requests until the input ends. Returns `Ok` on a clean end of input. With a
/// keepalive in the client's `HELLO` it also ends after the announced silence ([`ServeError::Idle`]).
pub fn serve<R, W>(
    input: R,
    mut output: W,
    fs: Arc<dyn FileSystem>,
    sys: Arc<dyn SystemSource>,
    opts: ServeOptions,
) -> Result<(), ServeError>
where
    R: Read + Send + 'static,
    W: Write + Send + 'static,
{
    // Magic first, so the client can find the start of the protocol behind any foreign output.
    output.write_all(&HELPER_MAGIC)?;
    output.flush()?;
    // Every byte from the client is a sign of life.
    let activity = Activity::new();
    let input = Counting::new(input, Arc::clone(&activity));
    let mut input = BufReader::with_capacity(64 * 1024, input);
    frame::read_magic(&mut input, &CLIENT_MAGIC, 0)?;
    let mut messages = MessageReader::new(input, MAX_FRAME);
    let first = messages.read()?;
    if first.kind != Kind::Hello {
        return Err(ServeError::Handshake(format!(
            "expected HELLO, got {:?}",
            first.kind
        )));
    }
    let hello =
        Hello::from_bytes(&first.payload).map_err(|e| ServeError::Handshake(e.to_string()))?;
    let Some(version) = tangram_proto::msg::negotiate(
        hello.min_version,
        hello.max_version,
        MIN_PROTOCOL_VERSION,
        PROTOCOL_VERSION,
    ) else {
        let reject = Reject {
            min_version: MIN_PROTOCOL_VERSION,
            max_version: PROTOCOL_VERSION,
            helper_version: opts.helper_version.clone(),
            message: "no common protocol version".into(),
        };
        frame::write_message(
            &mut output,
            Kind::Reject,
            0,
            &reject.to_bytes(),
            opts.fragment,
        )?;
        output.flush()?;
        return Err(ServeError::Rejected {
            client_min: hello.min_version,
            client_max: hello.max_version,
        });
    };
    // The client promised a `PING` at least every interval: silence for the limit means it is gone.
    let idle_limit = hello
        .keepalive
        .map(|k| keepalive::helper_limit(k.interval, k.idle_limit));
    let welcome = Welcome {
        version,
        helper_version: opts.helper_version.clone(),
        os: std::env::consts::OS.to_owned(),
        arch: std::env::consts::ARCH.to_owned(),
        // The rules of the file system served (the host's for `LocalFs`; a POSIX fake in tests).
        path_style: fs.path_style(),
        home: fs.home_dir(),
        pid: std::process::id(),
        capabilities: {
            let mut c = capabilities_for(&opts);
            if opts.sessions.is_some() {
                c.push(caps::SESSION.to_owned());
            }
            if idle_limit.is_some() {
                c.push(caps::KEEPALIVE.to_owned());
            }
            c
        },
        max_message: opts.max_message as u64,
        session_daemon_version: opts
            .sessions
            .as_ref()
            .and_then(|s| s.daemon_version.clone()),
        session_warning: opts.sessions.as_ref().and_then(|s| s.warning.clone()),
    };
    frame::write_message(
        &mut output,
        Kind::Welcome,
        0,
        &welcome.to_bytes(),
        opts.fragment,
    )?;
    output.flush()?;
    messages.set_max_message(opts.max_message);

    #[cfg(unix)]
    let tt_fs = Arc::clone(&fs);
    let outbox = Outbox::spawn(output, opts.fragment, "tangram-helper-write")?;
    let router = match &opts.sessions {
        Some(s) => Some(durable::router::SessionRouter::start(
            Arc::clone(&s.connector),
            outbox.clone(),
            s.base_env.clone(),
            opts.helper_version.clone(),
        )?),
        None => None,
    };
    let streams = Arc::new(tt::stream::Streams::new());
    let session = Arc::new(Session {
        outbox,
        fs,
        sys,
        running: Mutex::new(HashMap::new()),
        writers: Mutex::new(HashMap::new()),
        inflight: AtomicUsize::new(0),
        client_max: usize::try_from(hello.max_message).unwrap_or(usize::MAX),
        poll: opts.poll,
        streams: Arc::clone(&streams),
    });
    // `tt` of the shells of this connection; the socket goes away when the session ends. Output streams only
    // for a client that takes them (an older program would drop their announcement).
    #[cfg(unix)]
    let _tt = if opts.shell_commands {
        let accepts = hello.accepts.iter().any(|a| a == caps::SHELL_STREAM);
        let panels = hello.accepts.iter().any(|a| a == caps::SHELL_PANELS);
        tt::unix::listen(tt_fs, session.outbox.clone(), accepts, panels, streams)
    } else {
        None
    };
    #[cfg(not(unix))]
    drop(streams);

    // The input is read on its own thread so this loop can notice silence: a blocking read of stdin cannot be
    // interrupted. The small queue keeps the backpressure of reading in place.
    let (msg_tx, msg_rx) = mpsc::sync_channel::<Result<Message, FrameError>>(16);
    std::thread::Builder::new()
        .name("tangram-helper-read".into())
        .stack_size(256 * 1024)
        .spawn(move || {
            loop {
                let r = messages.read();
                let end = r.is_err();
                if msg_tx.send(r).is_err() || end {
                    return;
                }
            }
        })?;
    let tick =
        idle_limit.map(|l| (l / 4).clamp(Duration::from_millis(100), Duration::from_secs(5)));
    let mut watch = match (tick, idle_limit) {
        (Some(t), Some(l)) => Some(Watch::new(t, l, Instant::now())),
        _ => None,
    };
    let result = loop {
        let next = match tick {
            Some(t) => msg_rx.recv_timeout(t),
            None => msg_rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        if let Some(w) = &mut watch
            && let keepalive::Verdict::Dead(quiet) = w.look(Instant::now(), activity.last())
        {
            break Err(ServeError::Idle(quiet));
        }
        let m = match next {
            Ok(Ok(m)) => m,
            Ok(Err(FrameError::Eof)) | Err(RecvTimeoutError::Disconnected) => break Ok(()),
            Ok(Err(e)) => break Err(ServeError::Frame(e)),
            Err(RecvTimeoutError::Timeout) => continue,
        };
        match m.kind {
            Kind::Request => start_request(
                &session,
                router.as_ref(),
                m.id,
                &m.payload,
                opts.max_inflight,
            ),
            Kind::Cancel if router.as_ref().is_some_and(|r| r.owns(m.id)) => {
                if let Some(r) = &router {
                    r.cancel(m.id);
                }
            }
            Kind::Credit if router.as_ref().is_some_and(|r| r.owns(m.id)) => {
                if let Some(r) = &router {
                    r.credit(m.id, m.payload);
                }
            }
            Kind::Cancel => {
                if let Some(ctl) = session.running().get(&m.id) {
                    ctl.cancel();
                }
            }
            Kind::Credit => {
                if let (Ok(n), Some(ctl)) =
                    (decode_credit(&m.payload), session.running().get(&m.id))
                {
                    ctl.add_credit(n);
                }
            }
            // Anything else from the client is ignored (forward compatibility).
            _ => {}
        }
    };
    session.cancel_all();
    session.abort_writers();
    result
}

fn start_request(
    session: &Arc<Session>,
    router: Option<&durable::router::SessionRouter>,
    id: u64,
    payload: &[u8],
    max_inflight: usize,
) {
    let req = match Request::from_bytes(payload) {
        Ok(r) => r,
        Err(DecodeError::UnknownTag { what: "op", tag }) => {
            session.respond(
                id,
                &Err(RemoteError::Unsupported(format!("operation {tag:#x}"))),
            );
            return;
        }
        Err(e) => {
            session.respond(id, &Err(RemoteError::BadRequest(e.to_string())));
            return;
        }
    };
    if id == 0 {
        session.respond(id, &Err(RemoteError::BadRequest("request ID 0".into())));
        return;
    }
    // Durable sessions go to the daemon in arrival order (no thread per request).
    if req.is_session() {
        match router {
            Some(r) if !session.running().contains_key(&id) && !r.owns(id) => r.request(id, req),
            Some(_) => session.respond(
                id,
                &Err(RemoteError::BadRequest("duplicate request ID".into())),
            ),
            None => session.respond(
                id,
                &Err(RemoteError::Unsupported(
                    "durable sessions (not offered by this helper)".into(),
                )),
            ),
        }
        return;
    }
    let ctl = Arc::new(Ctl::default());
    {
        let mut running = session.running();
        if running.contains_key(&id) {
            drop(running);
            session.respond(
                id,
                &Err(RemoteError::BadRequest("duplicate request ID".into())),
            );
            return;
        }
        if session.inflight.load(Ordering::Relaxed) >= max_inflight {
            drop(running);
            session.respond(id, &Err(RemoteError::Busy));
            return;
        }
        session.inflight.fetch_add(1, Ordering::Relaxed);
        running.insert(id, ctl.clone());
    }
    let s = session.clone();
    let spawned = std::thread::Builder::new()
        .name("tangram-helper-req".into())
        .spawn(move || {
            // A panic in a file-system or system implementation must still answer the request, otherwise the
            // client would wait for the life of the connection.
            let resp = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                handle(&s, id, req, &ctl)
            }))
            .unwrap_or_else(|_| Err(RemoteError::Internal("request handler panicked".into())));
            s.running().remove(&id);
            s.inflight.fetch_sub(1, Ordering::Relaxed);
            s.respond(id, &resp);
        });
    if let Err(e) = spawned {
        session.running().remove(&id);
        session.inflight.fetch_sub(1, Ordering::Relaxed);
        session.respond(id, &Err(RemoteError::Internal(format!("thread: {e}"))));
    }
}

/// Text in a single-byte encoding as binary (for `READ_FILE` of a client without `fs.encodings`, which could not
/// decode the encoding's code).
fn unicode_only(c: tangram_fs::FileContent) -> tangram_fs::FileContent {
    match c {
        tangram_fs::FileContent::Text { format, info, .. } if format.encoding.is_single_byte() => {
            tangram_fs::FileContent::Binary { info }
        }
        c => c,
    }
}

fn fs_err(e: FsError) -> RemoteError {
    RemoteError::Fs(e)
}

fn sys_err(e: tangram_sys::SysError) -> RemoteError {
    RemoteError::Sys(e)
}

fn handle(s: &Session, id: u64, req: Request, ctl: &Ctl) -> Response {
    let fs = &*s.fs;
    match req {
        Request::Ping => Ok(Reply::Unit),
        Request::ListDir { path } => fs.list_dir(&path).map(Reply::Entries).map_err(fs_err),
        Request::Stat { path } => fs.stat(&path).map(Reply::Entry).map_err(fs_err),
        Request::CreateDir { path } => fs.create_dir(&path).map(|()| Reply::Unit).map_err(fs_err),
        Request::CreateFile { path } => fs.create_file(&path).map(|()| Reply::Unit).map_err(fs_err),
        Request::Rename { from, to } => fs.rename(&from, &to).map(|()| Reply::Unit).map_err(fs_err),
        Request::Trash { path } => fs.trash(&path).map(|()| Reply::Unit).map_err(fs_err),
        Request::Remove { path } => fs.remove(&path).map(|()| Reply::Unit).map_err(fs_err),
        Request::FileInfo { path } => fs.file_info(&path).map(Reply::FileInfo).map_err(fs_err),
        // The request of older clients: they know no single-byte encoding, so such text stays binary for them.
        Request::ReadFile { path, max_bytes } => fs
            .read_file(&path, max_bytes)
            .map(unicode_only)
            .map(Reply::Content)
            .map_err(fs_err),
        Request::ReadText {
            path,
            max_bytes,
            encoding,
            raw,
        } => match encoding {
            None => fs.read_file(&path, max_bytes),
            Some(enc) => fs.read_file_as(&path, max_bytes, enc, raw),
        }
        .map(Reply::Content)
        .map_err(fs_err),
        Request::ReadBytes { path, max_bytes } => fs
            .read_bytes(&path, max_bytes)
            .map(Reply::Bytes)
            .map_err(fs_err),
        Request::WriteFile {
            path,
            text,
            format,
            expected_modified,
        } => fs
            .write_file(&path, &text, format, expected_modified)
            .map(Reply::FileInfo)
            .map_err(fs_err),
        Request::ReadTail {
            path,
            max_lines,
            max_bytes,
        } => fs
            .read_tail(
                &path,
                usize::try_from(max_lines).unwrap_or(usize::MAX),
                max_bytes,
            )
            .map(Reply::Chunk)
            .map_err(fs_err),
        Request::ReadAppended {
            path,
            offset,
            max_bytes,
        } => fs
            .read_appended(&path, offset, max_bytes)
            .map(Reply::Appended)
            .map_err(fs_err),
        Request::ReadRange {
            path,
            offset,
            max_len,
        } => {
            // One response must fit into the client's limit; larger ranges are a client error.
            if max_len > s.client_max as u64 {
                return Err(RemoteError::TooLarge(format!("range of {max_len} bytes")));
            }
            fs.read_range(&path, offset, max_len)
                .map(Reply::Bytes)
                .map_err(fs_err)
        }
        Request::Watch { path } => {
            let (tx, rx) = mpsc::channel();
            let handle = fs.watch(&path, tx).map_err(fs_err)?;
            forward(s, id, ctl, &rx, Item::FsEvent, handle)
        }
        Request::Follow {
            path,
            initial_lines,
            interval,
            max_chunk,
        } => {
            let opts = FollowOptions {
                initial_lines: usize::try_from(initial_lines).unwrap_or(usize::MAX),
                interval: interval.max(Duration::from_millis(10)),
                max_chunk: max_chunk.clamp(1, (s.client_max as u64 / 2).max(1)),
            };
            let (tx, rx) = mpsc::channel();
            let handle = fs.follow(&path, opts, tx).map_err(fs_err)?;
            forward(s, id, ctl, &rx, Item::Follow, handle)
        }
        Request::ReadStream {
            path,
            max_bytes,
            chunk,
            window,
        } => read_stream(s, id, ctl, &path, max_bytes, chunk, window),
        Request::ShellStream { stream, window } => shell_stream(s, id, ctl, stream, window),
        Request::WriteOpen { token, path, mode } => {
            if s.writers().contains_key(&token) {
                return Err(RemoteError::BadRequest(format!(
                    "write token {token} in use"
                )));
            }
            if s.writers().len() >= MAX_WRITERS {
                return Err(RemoteError::Busy);
            }
            let w: Arc<dyn FileWriter> = Arc::from(
                fs.open_write(&path, &WriteOptions { mode })
                    .map_err(fs_err)?,
            );
            let mut ws = s.writers();
            if ws.contains_key(&token) || ws.len() >= MAX_WRITERS {
                drop(ws);
                w.abort();
                return Err(RemoteError::Busy);
            }
            ws.insert(token, w);
            Ok(Reply::Unit)
        }
        Request::WriteChunk {
            token,
            offset,
            data,
        } => {
            if data.len() > MAX_WRITE_CHUNK {
                return Err(RemoteError::TooLarge(format!(
                    "piece of {} bytes",
                    data.len()
                )));
            }
            s.writer(token)?
                .write_at(offset, &data)
                .map(|()| Reply::Unit)
                .map_err(fs_err)
        }
        Request::WriteCommit {
            token,
            size,
            replace,
            modified,
        } => {
            let w = s
                .writers()
                .remove(&token)
                .ok_or_else(|| RemoteError::BadRequest(format!("unknown write token {token}")))?;
            let r = w.commit(&CommitOptions {
                size,
                replace,
                modified,
            });
            if r.is_err() {
                w.abort();
            }
            r.map(|()| Reply::Unit).map_err(fs_err)
        }
        Request::WriteAbort { token } => {
            let w = s.writers().remove(&token);
            if let Some(w) = w {
                w.abort();
            }
            Ok(Reply::Unit)
        }
        Request::Sample => s.sys.sample().map(Reply::Sample).map_err(sys_err),
        Request::Processes => s.sys.processes().map(Reply::Processes).map_err(sys_err),
        // Probes hanging mounts with a time limit; repeated requests start no second probe for them (tangram-sys).
        Request::Disks => s.sys.disks().map(Reply::Disks).map_err(sys_err),
        Request::Terminate { pid, signal } => s
            .sys
            .terminate(pid, signal)
            .map(|()| Reply::Unit)
            .map_err(sys_err),
        Request::TerminateTree { pid, signal } => s
            .sys
            .terminate_tree(pid, signal)
            .map(Reply::TreeReport)
            .map_err(sys_err),
        // Routed to the daemon before a thread is started (`start_request`).
        Request::SessionList
        | Request::SessionCreate(_)
        | Request::SessionAttach(_)
        | Request::SessionInput { .. }
        | Request::SessionResize { .. }
        | Request::SessionClose { .. }
        | Request::SessionStatus
        | Request::SessionSecret { .. } => Err(RemoteError::Unsupported("session request".into())),
        Request::Subscribe { interval } => {
            let interval = interval.max(tangram_sys::MIN_INTERVAL);
            if !s.item(id, &Item::Started) {
                return Err(RemoteError::Cancelled);
            }
            loop {
                let sample = s.sys.sample().map_err(sys_err)?;
                if !s.item(id, &Item::Sample(sample)) || ctl.sleep(interval) {
                    return Err(RemoteError::Cancelled);
                }
            }
        }
    }
}

/// Forward events of a local stream (watch, follow) until cancelled; `guard` keeps the local stream alive.
fn forward<T, G>(
    s: &Session,
    id: u64,
    ctl: &Ctl,
    rx: &mpsc::Receiver<T>,
    wrap: fn(T) -> Item,
    guard: G,
) -> Response {
    let _guard = guard;
    if !s.item(id, &Item::Started) {
        return Err(RemoteError::Cancelled);
    }
    loop {
        if ctl.is_cancelled() {
            return Err(RemoteError::Cancelled);
        }
        match rx.recv_timeout(s.poll) {
            Ok(ev) => {
                if !s.item(id, &wrap(ev)) {
                    return Err(RemoteError::Cancelled);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            // The local stream ended by itself.
            Err(RecvTimeoutError::Disconnected) => return Ok(Reply::Done { bytes: 0 }),
        }
    }
}

/// An output stream of `tt view` the client takes: one chunk per credit (initially `window`); `CANCEL` closes the
/// `tt` connection (its command ends).
fn shell_stream(s: &Session, id: u64, ctl: &Ctl, stream: u64, window: u32) -> Response {
    let Some(mut conn) = s.streams.take(stream) else {
        return Err(RemoteError::BadRequest(format!("unknown stream {stream}")));
    };
    struct Running<'a>(&'a tt::stream::Streams);
    impl Drop for Running<'_> {
        fn drop(&mut self) {
            self.0.done();
        }
    }
    let _running = Running(&s.streams);
    ctl.add_credit(window.max(1));
    if !s.item(id, &Item::Started) {
        conn.close();
        return Err(RemoteError::Cancelled);
    }
    tt::stream::pump(
        &mut *conn,
        &|| ctl.is_cancelled(),
        &|| ctl.take_credit(),
        &|channel, bytes| s.item(id, &Item::ShellData { channel, bytes }),
    )
    .map(Reply::ShellEnd)
    .map_err(|_| RemoteError::Cancelled)
}

/// Raw bytes in chunks; one chunk per credit (initially `window`).
fn read_stream(
    s: &Session,
    id: u64,
    ctl: &Ctl,
    path: &str,
    max_bytes: u64,
    chunk: u64,
    window: u32,
) -> Response {
    let info = s.fs.file_info(path).map_err(fs_err)?;
    if info.size > max_bytes {
        return Err(fs_err(FsError::new(
            ErrorKind::TooLarge,
            path,
            format!("{} bytes > limit {max_bytes}", info.size),
        )));
    }
    // Chunks stay well below the frame and message limits.
    let chunk = chunk.clamp(1, (MAX_FRAME as u64).min(s.client_max as u64 / 2).max(1));
    ctl.add_credit(window.max(1));
    if !s.item(id, &Item::Started) {
        return Err(RemoteError::Cancelled);
    }
    // Open the file once for the whole stream; only a filesystem without sequential reads falls back to
    // one `read_range` (open + seek) per chunk.
    let mut source = ChunkSource::new(s, path, chunk)?;
    let mut offset = 0u64;
    loop {
        if !ctl.take_credit() {
            return Err(RemoteError::Cancelled);
        }
        let data = source.next(offset)?;
        let n = data.len() as u64;
        if n == 0 {
            return Ok(Reply::Done { bytes: offset });
        }
        offset += n;
        if offset > max_bytes {
            return Err(fs_err(FsError::new(
                ErrorKind::TooLarge,
                path,
                format!("file grew beyond limit {max_bytes}"),
            )));
        }
        if !s.item(id, &Item::Bytes(data)) {
            return Err(RemoteError::Cancelled);
        }
        if n < chunk {
            return Ok(Reply::Done { bytes: offset });
        }
    }
}

/// Delivers a file in pieces of exactly `chunk` bytes (the last one may be shorter; empty means the end).
struct ChunkSource<'a> {
    fs: &'a dyn FileSystem,
    path: &'a str,
    chunk: usize,
    /// `None`: no sequential reader, use `read_range`.
    reader: Option<Box<dyn tangram_fs::FileReader>>,
    pending: Vec<u8>,
    eof: bool,
}

impl<'a> ChunkSource<'a> {
    fn new(s: &'a Session, path: &'a str, chunk: u64) -> Result<Self, RemoteError> {
        let reader = match s.fs.open_read(path) {
            Ok(r) => Some(r),
            Err(e) if e.kind() == ErrorKind::Unsupported => None,
            Err(e) => return Err(fs_err(e)),
        };
        Ok(Self {
            fs: s.fs.as_ref(),
            path,
            chunk: usize::try_from(chunk).unwrap_or(usize::MAX).max(1),
            reader,
            pending: Vec::new(),
            eof: false,
        })
    }

    fn next(&mut self, offset: u64) -> Result<Vec<u8>, RemoteError> {
        let Some(reader) = self.reader.as_mut() else {
            return self
                .fs
                .read_range(self.path, offset, self.chunk as u64)
                .map_err(fs_err);
        };
        while self.pending.len() < self.chunk && !self.eof {
            let piece = reader.read_chunk().map_err(fs_err)?;
            if piece.is_empty() {
                self.eof = true;
            } else if self.pending.is_empty() {
                self.pending = piece;
            } else {
                self.pending.extend_from_slice(&piece);
            }
        }
        if self.pending.len() <= self.chunk {
            return Ok(std::mem::take(&mut self.pending));
        }
        let rest = self.pending.split_off(self.chunk);
        Ok(std::mem::replace(&mut self.pending, rest))
    }
}
