//! Client side: `Connection` (handshake, request IDs, one reader thread that demultiplexes, one writer thread)
//! and the trait implementations `RemoteFs` / `RemoteSystem` on top of it.

use crate::frame::{DEFAULT_FRAGMENT, FrameError, Kind, MessageReader, Outbox};
use crate::handshake::TransportControl;
use crate::keepalive::{Activity, Counting, KeepaliveOptions, Verdict, Watch};
use crate::msg::{
    Item, MIN_PROTOCOL_VERSION, PROTOCOL_VERSION, PathStyle, Reject, RemoteError, Reply, Request,
    Response, Welcome, caps, decode_response, encode_credit,
};
use crate::session::{MAX_SECRET_WAIT_MS, SecretBytes, SwitchSecret};
use crate::switch::SwitchVia;
use crate::wire::Wire;
use std::collections::HashMap;
use std::fmt;
use std::io::{self, Read, Write};
use std::sync::Condvar;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant, SystemTime};
use tangram_fs::{
    Appended, Chunk, CommitOptions, Encoding, Entry, ErrorKind, FileContent, FileInfo, FileReader,
    FileSystem, FileWriter, FollowEvent, FollowHandle, FollowOptions, FsError, FsEvent, TextFormat,
    WatchHandle, WriteOptions,
};
use tangram_sys::{
    DiskUsage, ProcessInfo, Signal, SysError, SystemSample, SystemSource, TreeReport,
};

/// Settings of a client connection.
#[derive(Debug, Clone)]
pub struct ClientOptions {
    /// Version string sent in the handshake (diagnostics only).
    pub client_version: String,
    /// Largest message accepted from the helper (reassembled).
    pub max_message: usize,
    /// Payload size of the fragments this side writes.
    pub fragment: usize,
    /// Time the helper has to complete the handshake (default `HANDSHAKE_TIMEOUT`, 10 s).
    pub handshake_timeout: Duration,
    /// Receives the payload of every `EVENT` message of the helper (commands from the remote shell). Runs
    /// on the reader thread: it must not block. Without it, events are dropped. An event with an ID (over a
    /// bridge, [`crate::switch`]) is acknowledged after the sink took it.
    pub on_event: Option<EventSink>,
    /// Notice a silently dropped connection ([`crate::keepalive`]); `None` waits for the end of the
    /// transport as before (and the helper does too).
    pub keepalive: Option<KeepaliveOptions>,
    /// What this client takes from the helper beyond requests (sent in `HELLO`), e.g.
    /// [`crate::caps::SHELL_STREAM`]: only a client that handles `ShellEvent::Stream` says so.
    pub accepts: Vec<String>,
}

type EventFn = Arc<dyn Fn(u64, &[u8]) -> bool + Send + Sync>;

/// Callback for `EVENT` payloads (see [`ClientOptions::on_event`]).
#[derive(Clone)]
pub struct EventSink(pub EventFn);

impl EventSink {
    /// A sink that calls `f` with the payload of every `EVENT`.
    pub fn new(f: impl Fn(&[u8]) + Send + Sync + 'static) -> Self {
        Self(Arc::new(move |_, payload| {
            f(payload);
            true
        }))
    }

    /// A sink that also gets the ID of the event (0: none) and says whether it took it. An event it did not take is
    /// not acknowledged; the helper sends it again with the same ID.
    pub fn numbered(f: impl Fn(u64, &[u8]) -> bool + Send + Sync + 'static) -> Self {
        Self(Arc::new(f))
    }
}

impl fmt::Debug for EventSink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("EventSink")
    }
}

impl Default for ClientOptions {
    fn default() -> Self {
        Self {
            client_version: env!("CARGO_PKG_VERSION").to_owned(),
            max_message: 256 << 20,
            fragment: DEFAULT_FRAGMENT,
            handshake_timeout: crate::handshake::HANDSHAKE_TIMEOUT,
            on_event: None,
            keepalive: Some(KeepaliveOptions::default()),
            accepts: Vec::new(),
        }
    }
}

/// The handshake failed.
#[derive(Debug)]
pub enum ConnectError {
    /// Reading or writing the transport failed, or the stream was corrupt / ended.
    Frame(FrameError),
    /// The helper speaks no common protocol version.
    Rejected(Reject),
    /// The helper answered with something other than `WELCOME`/`REJECT` or a malformed one.
    Protocol(String),
    /// Nothing answered within the handshake deadline (the transport was closed).
    Timeout(Duration),
    /// The helper is not installed (or not executable) on the target: the shell said so (exit code 127/126 or
    /// "not found" on stderr). `detail`: the shell's message, shortened.
    NotInstalled {
        /// The shell's message, shortened.
        detail: String,
    },
    /// Something other than the helper answered (shell text, an echo of our input, binary noise).
    /// `output`: the start of it, shortened and without control characters.
    Unexpected {
        /// The start of what answered, shortened and without control characters.
        output: String,
    },
    /// The program ended before answering, without output. `stderr`: its message, shortened.
    Exited {
        /// Exit code of the program; `None` if it ended without one.
        code: Option<u32>,
        /// Its message, shortened.
        stderr: String,
    },
}

impl ConnectError {
    /// The failure as plain data (clonable, comparable) for the program to word in the user's language.
    /// Free text in it (`detail`, `output`, `stderr`) comes from the transport, the remote
    /// shell or the helper and is shown as it is.
    pub fn fault(&self) -> HandshakeFault {
        match self {
            ConnectError::Frame(e) => HandshakeFault::Transport {
                detail: e.to_string(),
            },
            ConnectError::Rejected(r) => HandshakeFault::Rejected {
                helper_version: r.helper_version.clone(),
                min_version: r.min_version,
                max_version: r.max_version,
            },
            ConnectError::Protocol(m) => HandshakeFault::Protocol { detail: m.clone() },
            ConnectError::Timeout(t) => HandshakeFault::Timeout {
                secs: t.as_secs().max(1),
            },
            ConnectError::NotInstalled { detail } => HandshakeFault::NotInstalled {
                detail: detail.clone(),
            },
            ConnectError::Unexpected { output } => HandshakeFault::Unexpected {
                output: output.clone(),
            },
            ConnectError::Exited { code, stderr } => HandshakeFault::Exited {
                code: *code,
                stderr: stderr.clone(),
            },
        }
    }
}

/// Why a handshake failed, as data ([`ConnectError::fault`]): kept in states and compared, worded by the program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandshakeFault {
    /// Reading or writing the transport failed, or the stream was corrupt (English detail).
    Transport {
        /// English detail text.
        detail: String,
    },
    /// No common protocol version: the helper's version and protocol range.
    Rejected {
        /// Version of the helper.
        helper_version: String,
        /// Lowest protocol version the helper speaks.
        min_version: u16,
        /// Highest protocol version the helper speaks.
        max_version: u16,
    },
    /// The answer was no valid `WELCOME`/`REJECT` (English detail).
    Protocol {
        /// English detail text.
        detail: String,
    },
    /// No answer within `secs` seconds.
    Timeout {
        /// Seconds waited.
        secs: u64,
    },
    /// Not installed (the shell's message, shortened; may be empty).
    NotInstalled {
        /// The shell's message, shortened; may be empty.
        detail: String,
    },
    /// Something else answered (the start of it).
    Unexpected {
        /// The start of what answered.
        output: String,
    },
    /// Ended without answering (exit code, end of stderr).
    Exited {
        /// Exit code of the program; `None` if it ended without one.
        code: Option<u32>,
        /// The end of its stderr.
        stderr: String,
    },
}

/// English, for logs.
impl fmt::Display for HandshakeFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HandshakeFault::Transport { detail } => write!(f, "helper connection failed: {detail}"),
            HandshakeFault::Rejected {
                helper_version,
                min_version,
                max_version,
            } => write!(
                f,
                "helper {helper_version} speaks protocol {min_version}..={max_version}, not \
                 {MIN_PROTOCOL_VERSION}..={PROTOCOL_VERSION}"
            ),
            HandshakeFault::Protocol { detail } => write!(f, "helper protocol error: {detail}"),
            HandshakeFault::Timeout { secs } => write!(f, "helper did not answer within {secs} s"),
            HandshakeFault::NotInstalled { detail } => write!(f, "helper not installed: {detail}"),
            HandshakeFault::Unexpected { output } => {
                write!(f, "unexpected answer instead of the helper: {output}")
            }
            HandshakeFault::Exited { code, stderr } => {
                write!(
                    f,
                    "helper exited without answering (code {code:?}): {stderr}"
                )
            }
        }
    }
}

impl fmt::Display for ConnectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConnectError::Frame(e) => write!(f, "helper connection failed: {e}"),
            ConnectError::Rejected(r) => write!(
                f,
                "helper {} speaks protocol {}..={}, not {MIN_PROTOCOL_VERSION}..={PROTOCOL_VERSION}: {}",
                r.helper_version, r.min_version, r.max_version, r.message
            ),
            ConnectError::Protocol(m) => write!(f, "helper protocol error: {m}"),
            ConnectError::Timeout(t) => {
                write!(f, "helper did not answer within {} ms", t.as_millis())
            }
            ConnectError::NotInstalled { detail } => write!(f, "helper not installed: {detail}"),
            ConnectError::Unexpected { output } => {
                write!(f, "unexpected answer instead of the helper: {output}")
            }
            ConnectError::Exited { code, stderr } => {
                write!(
                    f,
                    "helper exited without answering (code {code:?}): {stderr}"
                )
            }
        }
    }
}

impl std::error::Error for ConnectError {}

impl From<FrameError> for ConnectError {
    fn from(e: FrameError) -> Self {
        ConnectError::Frame(e)
    }
}

impl From<io::Error> for ConnectError {
    fn from(e: io::Error) -> Self {
        ConnectError::Frame(FrameError::Io(e))
    }
}

/// What a stream callback receives.
#[derive(Debug, Clone, PartialEq)]
pub enum StreamMsg {
    /// One element of the stream.
    Item(Item),
    /// The stream ended (final response); no more messages follow.
    End(Response),
}

type StreamFn = Box<dyn FnMut(StreamMsg) + Send>;

/// Callback of a stream. It stays in the route map while it runs (so a concurrent `unregister` always finds it)
/// and carries a cancel mark that the reader checks before every call.
struct StreamCb {
    cancelled: AtomicBool,
    f: Mutex<StreamFn>,
}

impl StreamCb {
    fn new(f: StreamFn) -> Arc<Self> {
        Arc::new(Self {
            cancelled: AtomicBool::new(false),
            f: Mutex::new(f),
        })
    }

    /// Run the callback unless the stream was cancelled. Never runs under the route map lock. A panic
    /// propagates to the reader (which then closes the connection).
    fn call(&self, msg: StreamMsg) {
        if self.cancelled.load(Ordering::Acquire) {
            return;
        }
        let mut f = tangram_base::lock(&self.f);
        // Re-check: a cancel may have arrived while we waited for the callback lock.
        if self.cancelled.load(Ordering::Acquire) {
            return;
        }
        (*f)(msg);
    }
}

enum Route {
    Once(Sender<Response>),
    Stream(Arc<StreamCb>),
}

#[derive(Default)]
struct Routes {
    map: HashMap<u64, Route>,
    /// Set when the connection is gone; new requests fail immediately.
    closed: Option<String>,
}

struct Inner {
    outbox: Outbox,
    routes: Mutex<Routes>,
    next_id: AtomicU64,
    welcome: Welcome,
    on_event: Option<EventSink>,
    /// Dropped with the connection: ends the keepalive thread at once.
    _keepalive_stop: Option<mpsc::Sender<()>>,
}

impl Inner {
    fn lock(&self) -> std::sync::MutexGuard<'_, Routes> {
        // A panicking callback must not take the whole connection down.
        tangram_base::lock(&self.routes)
    }

    fn register(&self, route: Route) -> Result<u64, RemoteError> {
        let mut r = self.lock();
        if let Some(reason) = &r.closed {
            return Err(RemoteError::Disconnected(reason.clone()));
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        r.map.insert(id, route);
        Ok(id)
    }

    fn unregister(&self, id: u64) {
        let route = self.lock().map.remove(&id);
        if let Some(Route::Stream(cb)) = route {
            // An item that is being delivered right now was taken before this call; later ones are suppressed.
            cb.cancelled.store(true, Ordering::Release);
        }
    }

    fn send_request(&self, id: u64, req: &Request) -> Result<(), RemoteError> {
        let payload = req.to_bytes();
        let limit = usize::try_from(self.welcome.max_message).unwrap_or(usize::MAX);
        if payload.len() > limit {
            self.unregister(id);
            return Err(RemoteError::TooLarge(format!(
                "request of {} bytes exceeds the helper limit of {limit}",
                payload.len()
            )));
        }
        if self.outbox.send(Kind::Request, id, payload) {
            Ok(())
        } else {
            self.unregister(id);
            Err(RemoteError::Disconnected("writer stopped".into()))
        }
    }

    /// Fail everything that is still waiting (connection lost).
    fn close(&self, reason: String) {
        let routes = {
            let mut r = self.lock();
            r.closed = Some(reason.clone());
            std::mem::take(&mut r.map)
        };
        for (_, route) in routes {
            match route {
                Route::Once(tx) => {
                    let _ = tx.send(Err(RemoteError::Disconnected(reason.clone())));
                }
                Route::Stream(cb) => {
                    let end = StreamMsg::End(Err(RemoteError::Disconnected(reason.clone())));
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| cb.call(end)));
                }
            }
        }
    }

    /// Hand a message from the helper to whoever waits for its ID; unknown IDs are dropped silently.
    fn dispatch(&self, kind: Kind, id: u64, payload: &[u8]) {
        match kind {
            Kind::Response => {
                let resp = decode_response(payload).unwrap_or_else(|e| {
                    Err(RemoteError::Internal(format!("malformed response: {e}")))
                });
                let route = self.lock().map.remove(&id);
                match route {
                    Some(Route::Once(tx)) => {
                        let _ = tx.send(resp);
                    }
                    Some(Route::Stream(cb)) => cb.call(StreamMsg::End(resp)),
                    None => {}
                }
            }
            Kind::Item => {
                // The route stays in the map while the callback runs; a concurrent `unregister` (stream
                // handle dropped) removes it and sets the cancel mark, so no item is delivered after it.
                let cb = match self.lock().map.get(&id) {
                    Some(Route::Stream(cb)) => Some(cb.clone()),
                    // An item for a plain request is a protocol violation of the helper; keep waiting.
                    Some(Route::Once(_)) | None => None,
                };
                let Some(cb) = cb else {
                    return;
                };
                match Item::from_bytes(payload) {
                    Ok(item) => cb.call(StreamMsg::Item(item)),
                    Err(e) => {
                        // End the stream locally (unless a drop was faster), then tell the helper.
                        if self.lock().map.remove(&id).is_some() {
                            cb.call(StreamMsg::End(Err(RemoteError::Internal(format!(
                                "malformed item: {e}"
                            )))));
                        }
                        self.outbox.send(Kind::Cancel, id, Vec::new());
                    }
                }
            }
            // Helper-initiated messages (commands from the remote shell).
            Kind::Event => {
                if let Some(sink) = &self.on_event {
                    let taken = (sink.0)(id, payload);
                    // Only the helper behind a bridge numbers its events; it waits for this. No route: the
                    // empty answer is dropped.
                    if taken && id != 0 {
                        let ack = Request::ShellAck { event: id };
                        let next = self.next_id.fetch_add(1, Ordering::Relaxed);
                        self.outbox.send(Kind::Request, next, ack.to_bytes());
                    }
                }
            }
            _ => {}
        }
    }
}

/// A connection to a helper. Cheap to clone; all clones share one transport. Dropping the last clone (and all
/// stream handles) closes the writing side, which makes the helper exit.
#[derive(Clone)]
pub struct Connection {
    inner: Arc<Inner>,
}

impl fmt::Debug for Connection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Connection")
            .field("helper", &self.inner.welcome.helper_version)
            .field("version", &self.inner.welcome.version)
            .finish()
    }
}

impl Connection {
    /// Handshake over `reader`/`writer` (blocking; run it on a worker thread). Up to 64 KiB of foreign output before
    /// the helper's magic is skipped. Waits at most `opts.handshake_timeout`; then the writer is dropped (end of input
    /// for the peer) and `Timeout` returned. The reading side stays blocked until the transport ends; use
    /// `connect_with` to close it at once and to get a diagnosis from the exit status.
    pub fn connect<R, W>(reader: R, writer: W, opts: ClientOptions) -> Result<Self, ConnectError>
    where
        R: Read + Send + 'static,
        W: Write + Send + 'static,
    {
        Self::start(reader, writer, opts, None)
    }

    /// Like `connect`, with control over the transport: on a deadline or failure it is shut down, and its exit
    /// status / stderr tell "helper not installed" (`NotInstalled`) from other answers (`Unexpected`, `Exited`).
    pub fn connect_with<R, W>(
        reader: R,
        writer: W,
        opts: ClientOptions,
        ctl: &dyn TransportControl,
    ) -> Result<Self, ConnectError>
    where
        R: Read + Send + 'static,
        W: Write + Send + 'static,
    {
        Self::start(reader, writer, opts, Some(ctl))
    }

    fn start<R, W>(
        reader: R,
        writer: W,
        opts: ClientOptions,
        ctl: Option<&dyn TransportControl>,
    ) -> Result<Self, ConnectError>
    where
        R: Read + Send + 'static,
        W: Write + Send + 'static,
    {
        // Every byte from the helper counts as a sign of life, also inside a large message (slow links).
        let activity = Activity::new();
        let reader = Counting::new(reader, Arc::clone(&activity));
        let (mut messages, writer, welcome) = crate::handshake::run(reader, writer, &opts, ctl)?;
        if !(MIN_PROTOCOL_VERSION..=PROTOCOL_VERSION).contains(&welcome.version) {
            return Err(ConnectError::Protocol(format!(
                "helper chose unsupported version {}",
                welcome.version
            )));
        }
        messages.set_max_message(opts.max_message);

        let outbox = Outbox::spawn(writer, opts.fragment, "tangram-proto-write")?;
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let inner = Arc::new(Inner {
            outbox,
            routes: Mutex::new(Routes::default()),
            next_id: AtomicU64::new(1),
            welcome,
            on_event: opts.on_event.clone(),
            _keepalive_stop: opts.keepalive.map(|_| stop_tx),
        });
        let weak = Arc::downgrade(&inner);
        std::thread::Builder::new()
            .name("tangram-proto-read".into())
            .spawn(move || read_loop(messages, &weak))?;
        if let Some(k) = opts.keepalive {
            let weak = Arc::downgrade(&inner);
            std::thread::Builder::new()
                .name("tangram-proto-keepalive".into())
                .spawn(move || keepalive_loop(k, &activity, &stop_rx, &weak))?;
        }
        Ok(Self { inner })
    }

    /// What the helper announced in the handshake.
    pub fn welcome(&self) -> &Welcome {
        &self.inner.welcome
    }

    /// Whether the helper announced capability `cap`.
    pub fn has(&self, cap: &str) -> bool {
        self.inner.welcome.has(cap)
    }

    /// True once the transport has ended; every further request fails with `Disconnected`.
    pub fn is_closed(&self) -> bool {
        self.inner.lock().closed.is_some()
    }

    /// Send a request and block until its response arrives (or the connection ends).
    pub fn request(&self, req: &Request) -> Response {
        let (tx, rx) = mpsc::channel();
        let id = self.inner.register(Route::Once(tx))?;
        self.inner.send_request(id, req)?;
        rx.recv()
            .unwrap_or_else(|_| Err(RemoteError::Disconnected("connection dropped".into())))
    }

    /// Like `request`, but gives up after `timeout` (the late response is dropped).
    pub fn request_timeout(&self, req: &Request, timeout: Duration) -> Response {
        let (tx, rx) = mpsc::channel();
        let id = self.inner.register(Route::Once(tx))?;
        self.inner.send_request(id, req)?;
        match rx.recv_timeout(timeout) {
            Ok(r) => r,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                self.inner.unregister(id);
                self.inner.outbox.send(Kind::Cancel, id, Vec::new());
                Err(RemoteError::Cancelled)
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                Err(RemoteError::Disconnected("connection dropped".into()))
            }
        }
    }

    /// Hands the session daemon a password for the `tt sudo` / `tt su` (`via`, `target`) that waits for one in session
    /// `id`, waiting up to `wait` for the prompt. The daemon decides whether to write it. Any error means: nothing
    /// was typed, the user has to. `Unsupported`: helper or daemon is too old (without the capability the password is not even
    /// sent); `RemoteError::Session` has the daemon's reason. Send it once per switch.
    ///
    /// `asker`: for sudo in the shell of another user that user, whose password sudo asks for; `None`: the login user.
    /// The daemon compares. `password` has no line end.
    pub fn switch_password(
        &self,
        id: &str,
        password: &SecretBytes,
        wait: Duration,
        via: SwitchVia,
        target: &str,
        asker: Option<&str>,
    ) -> Result<(), RemoteError> {
        let too_old = || RemoteError::Unsupported("password for a switch".into());
        if !self.has(caps::SESSION_SWITCH_SECRET) {
            return Err(too_old());
        }
        // The whole room at once: growing would leave a copy behind.
        let mut line = Vec::with_capacity(password.len() + 1);
        line.extend_from_slice(password.expose());
        line.push(b'\n');
        let wait_ms = u32::try_from(wait.as_millis())
            .unwrap_or(u32::MAX)
            .min(MAX_SECRET_WAIT_MS);
        let request = Request::SessionSwitchSecret(SwitchSecret {
            id: id.to_owned(),
            secret: SecretBytes::new(line),
            wait_ms,
            via,
            target: target.to_owned(),
            asker: asker.unwrap_or_default().to_owned(),
        });
        let limit = Duration::from_millis(u64::from(wait_ms)) + Duration::from_secs(5);
        match self.request_timeout(&request, limit) {
            Ok(_) => Ok(()),
            // An older daemon behind a new helper does not know the operation.
            Err(RemoteError::BadRequest(_)) => Err(too_old()),
            Err(e) => Err(e),
        }
    }

    /// Start a stream request. `on_msg` runs on the reader thread for every item and once for the end; it must
    /// not block. The route is registered before the request is sent, so no item is lost. Dropping the handle
    /// cancels the stream.
    pub fn stream(
        &self,
        req: &Request,
        on_msg: impl FnMut(StreamMsg) + Send + 'static,
    ) -> Result<StreamHandle, RemoteError> {
        let id = self
            .inner
            .register(Route::Stream(StreamCb::new(Box::new(on_msg))))?;
        self.inner.send_request(id, req)?;
        Ok(StreamHandle {
            inner: self.inner.clone(),
            id,
        })
    }

    /// Start a stream and wait for `Item::Started` (or the error that prevented the start). Later items go to
    /// `on_item`, the final response to `on_end` (not called if the stream fails to start).
    pub fn start_stream(
        &self,
        req: &Request,
        mut on_item: impl FnMut(Item) + Send + 'static,
        on_end: impl FnOnce(Response) + Send + 'static,
    ) -> Result<StreamHandle, RemoteError> {
        let (first_tx, first_rx) = mpsc::channel::<Result<(), RemoteError>>();
        let mut started = false;
        let mut on_end = Some(on_end);
        let handle = self.stream(req, move |m| match m {
            StreamMsg::Item(Item::Started) if !started => {
                started = true;
                let _ = first_tx.send(Ok(()));
            }
            StreamMsg::Item(item) => {
                if started {
                    on_item(item);
                }
            }
            StreamMsg::End(r) => {
                if started {
                    if let Some(f) = on_end.take() {
                        f(r);
                    }
                } else {
                    let err = match r {
                        Err(e) => e,
                        Ok(rep) => RemoteError::Internal(format!(
                            "stream ended with {} before start",
                            rep.name()
                        )),
                    };
                    let _ = first_tx.send(Err(err));
                }
            }
        })?;
        match first_rx.recv() {
            Ok(Ok(())) => Ok(handle),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(RemoteError::Disconnected("connection dropped".into())),
        }
    }

    /// Send a request without waiting: `on_response` runs on the reader thread with its response (or the
    /// disconnect error); it must not block. Requests sent this way from one thread keep their order on the wire
    /// as long as each fits into one fragment (durable-session input).
    pub fn request_async(
        &self,
        req: &Request,
        on_response: impl FnOnce(Response) + Send + 'static,
    ) -> Result<(), RemoteError> {
        let mut on_response = Some(on_response);
        let id = self
            .inner
            .register(Route::Stream(StreamCb::new(Box::new(move |m| {
                if let StreamMsg::End(r) = m
                    && let Some(f) = on_response.take()
                {
                    f(r);
                }
            }))))?;
        self.inner.send_request(id, req)
    }

    /// Start a stream whose messages arrive on a channel (the caller consumes them on its own thread).
    pub fn stream_channel(
        &self,
        req: &Request,
    ) -> Result<(StreamHandle, Receiver<StreamMsg>), RemoteError> {
        let (tx, rx) = mpsc::channel();
        let h = self.stream(req, move |m| {
            let _ = tx.send(m);
        })?;
        Ok((h, rx))
    }
}

/// Sends a `PING` every interval and closes the connection after `dead_after` without any byte from the helper.
/// Holds the connection only weakly: it ends with the connection.
fn keepalive_loop(
    k: KeepaliveOptions,
    activity: &Activity,
    stop: &Receiver<()>,
    inner: &Weak<Inner>,
) {
    let mut watch = Watch::new(k.interval, k.dead_after, Instant::now());
    loop {
        match stop.recv_timeout(k.interval) {
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            // The connection was dropped (or, never, a message).
            _ => return,
        }
        let Some(i) = inner.upgrade() else {
            return;
        };
        if i.lock().closed.is_some() {
            return;
        }
        match watch.look(Instant::now(), activity.last()) {
            Verdict::Ping => {
                // The answer itself is not awaited: any byte counts (see `crate::keepalive`).
                if let Ok(id) = i.register(Route::Stream(StreamCb::new(Box::new(|_| {})))) {
                    let _ = i.send_request(id, &Request::Ping);
                }
            }
            Verdict::Dead(quiet) => {
                i.close(format!(
                    "no data from the helper for {} s (connection hangs)",
                    quiet.as_secs()
                ));
                return;
            }
        }
    }
}

fn read_loop<R: Read>(mut messages: MessageReader<R>, inner: &Weak<Inner>) {
    let reason = loop {
        match messages.read() {
            Ok(m) => match inner.upgrade() {
                Some(i) => {
                    // A panicking stream callback (user code via `Connection::stream`) must not leave the
                    // connection half alive: fail everything instead.
                    let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        i.dispatch(m.kind, m.id, &m.payload)
                    }))
                    .is_ok();
                    if !ok {
                        break "stream callback panicked".to_owned();
                    }
                }
                None => return,
            },
            Err(FrameError::Eof) => break "helper closed the connection".to_owned(),
            Err(e) => break e.to_string(),
        }
    };
    if let Some(i) = inner.upgrade() {
        i.close(reason);
    }
}

/// A running stream; dropping it sends `CANCEL` (never blocks).
pub struct StreamHandle {
    inner: Arc<Inner>,
    id: u64,
}

impl fmt::Debug for StreamHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "StreamHandle({})", self.id)
    }
}

impl StreamHandle {
    /// ID of the stream; the same as in the frames.
    pub fn id(&self) -> u64 {
        self.id
    }

    /// Allow the helper `n` more chunks of a credit-controlled stream.
    pub fn credit(&self, n: u32) -> bool {
        self.inner
            .outbox
            .send(Kind::Credit, self.id, encode_credit(n))
    }
}

impl Drop for StreamHandle {
    fn drop(&mut self) {
        self.inner.unregister(self.id);
        // Harmless if the stream already ended: the helper ignores unknown IDs.
        self.inner.outbox.send(Kind::Cancel, self.id, Vec::new());
    }
}

// ---- RemoteFs --------------------------------------------------------------------------------------------

/// Tuning of `RemoteFs`.
#[derive(Debug, Clone, Copy)]
pub struct RemoteFsOptions {
    /// Chunk size of the raw byte stream (`read_bytes`).
    pub chunk: u64,
    /// Chunks the helper may send ahead without acknowledgement.
    pub window: u32,
    /// Pieces of a file being written (`open_write`) that may be unanswered at a time.
    pub write_window: u32,
    /// Chunks the helper may send ahead for `open_read` (transfers: more than `window`, the rate is bounded by
    /// the round trip of the credits).
    pub read_window: u32,
}

impl Default for RemoteFsOptions {
    fn default() -> Self {
        Self {
            chunk: 256 * 1024,
            window: 4,
            write_window: 4,
            read_window: 32,
        }
    }
}

/// The `Unsupported` error (cause `HelperTooOld`) of `open_write` on a helper without `fs.write_stream`.
fn helper_no_write_stream(path: &str) -> FsError {
    FsError::helper_too_old(
        path,
        caps::FS_WRITE_STREAM,
        "the helper is too old for writing files in pieces (fs.write_stream)",
    )
}

/// The `Unsupported` error (cause `HelperTooOld`) of `read_file_as`, and of `write_file` in a single-byte encoding,
/// on a helper without `fs.encodings`.
fn helper_no_encodings(path: &str) -> FsError {
    FsError::helper_too_old(
        path,
        caps::FS_ENCODINGS,
        "the helper is too old for single-byte text encodings (fs.encodings)",
    )
}

static WRITE_TOKEN: AtomicU64 = AtomicU64::new(1);

/// Reads a remote file: the credit-controlled stream of the helper, or ranges from an older helper.
enum RemoteReader {
    Stream {
        handle: StreamHandle,
        rx: Receiver<StreamMsg>,
        path: String,
        done: bool,
    },
    Ranges {
        fs: RemoteFs,
        path: String,
        offset: u64,
        done: bool,
    },
}

impl FileReader for RemoteReader {
    fn read_chunk(&mut self) -> tangram_fs::Result<Vec<u8>> {
        match self {
            RemoteReader::Stream {
                handle,
                rx,
                path,
                done,
            } => loop {
                if *done {
                    return Ok(Vec::new());
                }
                match rx.recv() {
                    Ok(StreamMsg::Item(Item::Bytes(b))) => {
                        handle.credit(1);
                        if !b.is_empty() {
                            return Ok(b);
                        }
                    }
                    Ok(StreamMsg::Item(_)) => {}
                    Ok(StreamMsg::End(Ok(_))) => *done = true,
                    Ok(StreamMsg::End(Err(e))) => {
                        *done = true;
                        return Err(e.into_fs(path));
                    }
                    Err(_) => {
                        *done = true;
                        return Err(
                            RemoteError::Disconnected("connection dropped".into()).into_fs(path)
                        );
                    }
                }
            },
            RemoteReader::Ranges {
                fs,
                path,
                offset,
                done,
            } => {
                if *done {
                    return Ok(Vec::new());
                }
                let chunk = fs.opts.chunk.max(1);
                let b = fs.read_range(path, *offset, chunk)?;
                *offset += b.len() as u64;
                if (b.len() as u64) < chunk {
                    *done = true;
                }
                Ok(b)
            }
        }
    }
}

#[derive(Default)]
struct WriteState {
    /// Pieces sent and not yet answered.
    inflight: u32,
    /// First error of a piece.
    error: Option<FsError>,
    /// Committed or aborted.
    finished: bool,
}

/// Writes a remote file in pieces (`WRITE_OPEN` ... `WRITE_COMMIT`); at most `window` pieces unanswered.
struct RemoteWriter {
    conn: Connection,
    token: u64,
    path: String,
    window: u32,
    state: Arc<(Mutex<WriteState>, Condvar)>,
}

impl RemoteWriter {
    fn lock(&self) -> std::sync::MutexGuard<'_, WriteState> {
        tangram_base::lock(&self.state.0)
    }

    fn closed(&self) -> FsError {
        FsError::new(ErrorKind::Other, &self.path, "transfer already finished")
    }
}

impl FileWriter for RemoteWriter {
    fn write_at(&self, offset: u64, data: &[u8]) -> tangram_fs::Result<()> {
        let mut s = self.lock();
        loop {
            if let Some(e) = &s.error {
                return Err(e.clone());
            }
            if s.finished {
                return Err(self.closed());
            }
            if s.inflight < self.window.max(1) {
                break;
            }
            s = self.state.1.wait(s).unwrap_or_else(|p| p.into_inner());
        }
        s.inflight += 1;
        drop(s);
        let state = self.state.clone();
        let path = self.path.clone();
        let req = Request::WriteChunk {
            token: self.token,
            offset,
            data: data.to_vec(),
        };
        let sent = self.conn.request_async(&req, move |resp| {
            let mut s = tangram_base::lock(&state.0);
            s.inflight = s.inflight.saturating_sub(1);
            match resp {
                Ok(Reply::Unit) => {}
                Ok(r) => {
                    s.error.get_or_insert_with(|| unexpected(&path, &r));
                }
                Err(e) => {
                    s.error.get_or_insert_with(|| e.into_fs(&path));
                }
            }
            drop(s);
            state.1.notify_all();
        });
        if let Err(e) = sent {
            let mut s = self.lock();
            s.inflight = s.inflight.saturating_sub(1);
            let e = e.into_fs(&self.path);
            s.error.get_or_insert_with(|| e.clone());
            return Err(e);
        }
        Ok(())
    }

    fn commit(&self, opts: &CommitOptions) -> tangram_fs::Result<()> {
        let mut s = self.lock();
        while s.inflight > 0 {
            s = self.state.1.wait(s).unwrap_or_else(|p| p.into_inner());
        }
        if s.finished {
            return Err(self.closed());
        }
        if let Some(e) = s.error.clone() {
            drop(s);
            self.abort();
            return Err(e);
        }
        // The helper forgets the token with the commit, also after an error.
        s.finished = true;
        drop(s);
        let req = Request::WriteCommit {
            token: self.token,
            size: opts.size,
            replace: opts.replace,
            modified: opts.modified,
        };
        match self.conn.request(&req).map_err(|e| e.into_fs(&self.path))? {
            Reply::Unit => Ok(()),
            r => Err(unexpected(&self.path, &r)),
        }
    }

    fn abort(&self) {
        let mut s = self.lock();
        if s.finished {
            return;
        }
        s.finished = true;
        drop(s);
        // Fire and forget: pieces still on the way fail on the helper once the token is gone.
        let _ = self
            .conn
            .request_async(&Request::WriteAbort { token: self.token }, |_| {});
    }
}

impl Drop for RemoteWriter {
    fn drop(&mut self) {
        self.abort();
    }
}

/// `tangram_fs::FileSystem` over a helper connection. Methods block like `LocalFs` (use `FsWorker`), except
/// `normalize` and `home_dir`, which are lexical and use the data of the handshake.
#[derive(Debug, Clone)]
pub struct RemoteFs {
    conn: Connection,
    opts: RemoteFsOptions,
}

fn unexpected(path: &str, rep: &Reply) -> FsError {
    FsError::new(
        ErrorKind::Other,
        path,
        format!("unexpected reply from helper: {}", rep.name()),
    )
}

impl RemoteFs {
    /// A client on `conn` with the default options.
    pub fn new(conn: Connection) -> Self {
        Self::with_options(conn, RemoteFsOptions::default())
    }

    /// A client on `conn` with `opts`.
    pub fn with_options(conn: Connection, opts: RemoteFsOptions) -> Self {
        Self { conn, opts }
    }

    /// The connection the client uses.
    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    fn call(&self, path: &str, req: &Request) -> tangram_fs::Result<Reply> {
        self.conn.request(req).map_err(|e| e.into_fs(path))
    }

    fn unit(&self, path: &str, req: &Request) -> tangram_fs::Result<()> {
        match self.call(path, req)? {
            Reply::Unit => Ok(()),
            r => Err(unexpected(path, &r)),
        }
    }

    fn info(&self, path: &str, req: &Request) -> tangram_fs::Result<FileInfo> {
        match self.call(path, req)? {
            Reply::FileInfo(i) => Ok(i),
            r => Err(unexpected(path, &r)),
        }
    }

    /// Raw bytes in chunks with credit-based flow control.
    fn read_bytes_stream(&self, path: &str, max_bytes: u64) -> tangram_fs::Result<Vec<u8>> {
        let req = Request::ReadStream {
            path: path.to_owned(),
            max_bytes,
            chunk: self.opts.chunk,
            window: self.opts.window.max(1),
        };
        let (handle, rx) = self
            .conn
            .stream_channel(&req)
            .map_err(|e| e.into_fs(path))?;
        let mut out = Vec::new();
        loop {
            match rx.recv() {
                Ok(StreamMsg::Item(Item::Started)) => {}
                Ok(StreamMsg::Item(Item::Bytes(b))) => {
                    out.extend_from_slice(&b);
                    if out.len() as u64 > max_bytes {
                        return Err(FsError::new(
                            ErrorKind::TooLarge,
                            path,
                            format!("more than {max_bytes} bytes"),
                        ));
                    }
                    handle.credit(1);
                }
                Ok(StreamMsg::Item(_)) => {}
                Ok(StreamMsg::End(Ok(_))) => return Ok(out),
                Ok(StreamMsg::End(Err(e))) => return Err(e.into_fs(path)),
                Err(_) => {
                    return Err(
                        RemoteError::Disconnected("connection dropped".into()).into_fs(path)
                    );
                }
            }
        }
    }
}

impl FileSystem for RemoteFs {
    fn normalize(&self, input: &str, base: Option<&str>) -> tangram_fs::Result<String> {
        let home = self.conn.welcome().home.as_deref();
        self.conn.welcome().path_style.normalize(input, base, home)
    }

    fn path_style(&self) -> PathStyle {
        self.conn.welcome().path_style
    }

    fn is_local(&self) -> bool {
        false
    }

    fn home_dir(&self) -> Option<String> {
        self.conn.welcome().home.clone()
    }

    fn list_dir(&self, path: &str) -> tangram_fs::Result<Vec<Entry>> {
        match self.call(path, &Request::ListDir { path: path.into() })? {
            Reply::Entries(v) => Ok(v),
            r => Err(unexpected(path, &r)),
        }
    }

    fn stat(&self, path: &str) -> tangram_fs::Result<Entry> {
        match self.call(path, &Request::Stat { path: path.into() })? {
            Reply::Entry(e) => Ok(e),
            r => Err(unexpected(path, &r)),
        }
    }

    fn create_dir(&self, path: &str) -> tangram_fs::Result<()> {
        self.unit(path, &Request::CreateDir { path: path.into() })
    }

    fn create_file(&self, path: &str) -> tangram_fs::Result<()> {
        self.unit(path, &Request::CreateFile { path: path.into() })
    }

    fn rename(&self, from: &str, to: &str) -> tangram_fs::Result<()> {
        self.unit(
            from,
            &Request::Rename {
                from: from.into(),
                to: to.into(),
            },
        )
    }

    fn trash(&self, path: &str) -> tangram_fs::Result<()> {
        self.unit(path, &Request::Trash { path: path.into() })
    }

    fn remove(&self, path: &str) -> tangram_fs::Result<()> {
        self.unit(path, &Request::Remove { path: path.into() })
    }

    fn file_info(&self, path: &str) -> tangram_fs::Result<FileInfo> {
        self.info(path, &Request::FileInfo { path: path.into() })
    }

    fn read_file(&self, path: &str, max_bytes: u64) -> tangram_fs::Result<FileContent> {
        // An older helper (no `fs.encodings`) answers with UTF-8/UTF-16 or binary only.
        let req = if self.conn.has(caps::FS_ENCODINGS) {
            Request::ReadText {
                path: path.into(),
                max_bytes,
                encoding: None,
                raw: false,
            }
        } else {
            Request::ReadFile {
                path: path.into(),
                max_bytes,
            }
        };
        match self.call(path, &req)? {
            Reply::Content(c) => Ok(c),
            r => Err(unexpected(path, &r)),
        }
    }

    fn read_file_as(
        &self,
        path: &str,
        max_bytes: u64,
        encoding: Encoding,
        raw: bool,
    ) -> tangram_fs::Result<FileContent> {
        if !self.conn.has(caps::FS_ENCODINGS) {
            return Err(helper_no_encodings(path));
        }
        let req = Request::ReadText {
            path: path.into(),
            max_bytes,
            encoding: Some(encoding),
            raw,
        };
        match self.call(path, &req)? {
            // The wire format does not carry `raw`: it is what was asked for.
            Reply::Content(FileContent::Text {
                text,
                mut format,
                info,
            }) => {
                format.raw = raw;
                Ok(FileContent::Text { text, format, info })
            }
            Reply::Content(c) => Ok(c),
            r => Err(unexpected(path, &r)),
        }
    }

    fn read_bytes(&self, path: &str, max_bytes: u64) -> tangram_fs::Result<Vec<u8>> {
        if self.conn.has(caps::FS_READ_STREAM) {
            return self.read_bytes_stream(path, max_bytes);
        }
        let req = Request::ReadBytes {
            path: path.into(),
            max_bytes,
        };
        match self.call(path, &req)? {
            Reply::Bytes(b) => Ok(b),
            r => Err(unexpected(path, &r)),
        }
    }

    fn read_range(&self, path: &str, offset: u64, max_len: u64) -> tangram_fs::Result<Vec<u8>> {
        let req = Request::ReadRange {
            path: path.into(),
            offset,
            max_len,
        };
        match self.call(path, &req)? {
            Reply::Bytes(b) => Ok(b),
            r => Err(unexpected(path, &r)),
        }
    }

    fn open_read(&self, path: &str) -> tangram_fs::Result<Box<dyn FileReader>> {
        if !self.conn.has(caps::FS_READ_STREAM) {
            return Ok(Box::new(RemoteReader::Ranges {
                fs: self.clone(),
                path: path.to_owned(),
                offset: 0,
                done: false,
            }));
        }
        let req = Request::ReadStream {
            path: path.to_owned(),
            max_bytes: u64::MAX,
            chunk: self.opts.chunk,
            window: self.opts.read_window.max(1),
        };
        let (handle, rx) = self
            .conn
            .stream_channel(&req)
            .map_err(|e| e.into_fs(path))?;
        // Wait for the start: errors such as "not found" belong to opening.
        match rx.recv() {
            Ok(StreamMsg::Item(Item::Started)) => {}
            Ok(StreamMsg::End(Err(e))) => return Err(e.into_fs(path)),
            Ok(_) => {
                return Err(FsError::new(
                    ErrorKind::Other,
                    path,
                    "unexpected stream start",
                ));
            }
            Err(_) => {
                return Err(RemoteError::Disconnected("connection dropped".into()).into_fs(path));
            }
        }
        Ok(Box::new(RemoteReader::Stream {
            handle,
            rx,
            path: path.to_owned(),
            done: false,
        }))
    }

    fn open_write(
        &self,
        path: &str,
        opts: &WriteOptions,
    ) -> tangram_fs::Result<Box<dyn FileWriter>> {
        if !self.conn.has(caps::FS_WRITE_STREAM) {
            return Err(helper_no_write_stream(path));
        }
        let token = WRITE_TOKEN.fetch_add(1, Ordering::Relaxed);
        let req = Request::WriteOpen {
            token,
            path: path.to_owned(),
            mode: opts.mode,
        };
        match self.call(path, &req)? {
            Reply::Unit => {}
            r => return Err(unexpected(path, &r)),
        }
        Ok(Box::new(RemoteWriter {
            conn: self.conn.clone(),
            token,
            path: path.to_owned(),
            window: self.opts.write_window,
            state: Arc::new((Mutex::new(WriteState::default()), Condvar::new())),
        }))
    }

    fn write_file(
        &self,
        path: &str,
        text: &str,
        format: TextFormat,
        expected_modified: Option<SystemTime>,
    ) -> tangram_fs::Result<FileInfo> {
        // An older helper cannot decode the codes of single-byte encodings: refuse here, write nothing.
        if (format.encoding.is_single_byte() || format.raw) && !self.conn.has(caps::FS_ENCODINGS) {
            return Err(helper_no_encodings(path));
        }
        let req = Request::WriteFile {
            path: path.into(),
            text: text.into(),
            format,
            expected_modified,
        };
        self.info(path, &req)
    }

    fn watch(&self, path: &str, tx: Sender<FsEvent>) -> tangram_fs::Result<WatchHandle> {
        if !self.conn.has(caps::FS_WATCH) {
            return Err(FsError::new(ErrorKind::Unsupported, path, "watch"));
        }
        let handle = self
            .conn
            .start_stream(
                &Request::Watch { path: path.into() },
                move |item| {
                    if let Item::FsEvent(ev) = item {
                        let _ = tx.send(ev);
                    }
                },
                |_| {},
            )
            .map_err(|e| e.into_fs(path))?;
        Ok(WatchHandle::from_guard(Box::new(handle)))
    }

    fn read_tail(&self, path: &str, max_lines: usize, max_bytes: u64) -> tangram_fs::Result<Chunk> {
        let req = Request::ReadTail {
            path: path.into(),
            max_lines: max_lines as u64,
            max_bytes,
        };
        match self.call(path, &req)? {
            Reply::Chunk(c) => Ok(c),
            r => Err(unexpected(path, &r)),
        }
    }

    fn read_appended(
        &self,
        path: &str,
        offset: u64,
        max_bytes: u64,
    ) -> tangram_fs::Result<Appended> {
        let req = Request::ReadAppended {
            path: path.into(),
            offset,
            max_bytes,
        };
        match self.call(path, &req)? {
            Reply::Appended(a) => Ok(a),
            r => Err(unexpected(path, &r)),
        }
    }

    fn follow(
        &self,
        path: &str,
        opts: FollowOptions,
        tx: Sender<FollowEvent>,
    ) -> tangram_fs::Result<FollowHandle> {
        if !self.conn.has(caps::FS_FOLLOW) {
            return Err(FsError::new(ErrorKind::Unsupported, path, "follow"));
        }
        let end_tx = tx.clone();
        let end_path = path.to_owned();
        let handle = self
            .conn
            .start_stream(
                &Request::follow(path, opts),
                move |item| {
                    if let Item::Follow(ev) = item {
                        let _ = tx.send(ev);
                    }
                },
                move |end| {
                    // A stream that ends without being cancelled (connection lost, helper error) is reported
                    // like a read error, so the log view shows it.
                    if let Err(e) = end
                        && e != RemoteError::Cancelled
                    {
                        let _ = end_tx.send(FollowEvent::Error(e.into_fs(&end_path)));
                    }
                },
            )
            .map_err(|e| e.into_fs(path))?;
        Ok(FollowHandle::from_guard(Box::new(handle)))
    }
}

// ---- RemoteSystem ----------------------------------------------------------------------------------------

/// `tangram_sys::SystemSource` over a helper connection (blocking; use `SysWorker` / `Sampler`).
#[derive(Debug, Clone)]
pub struct RemoteSystem {
    conn: Connection,
}

fn sys_unexpected(rep: &Reply) -> SysError {
    SysError::new(
        tangram_sys::ErrorKind::Other,
        format!("unexpected reply from helper: {}", rep.name()),
    )
}

impl RemoteSystem {
    /// Fails with `Unsupported` if the helper does not offer system data.
    pub fn new(conn: Connection) -> tangram_sys::Result<Self> {
        if !conn.has(caps::SYS) {
            return Err(SysError::new(
                tangram_sys::ErrorKind::Unsupported,
                "helper offers no system data",
            ));
        }
        Ok(Self { conn })
    }

    fn call(&self, req: &Request) -> tangram_sys::Result<Reply> {
        self.conn.request(req).map_err(RemoteError::into_sys)
    }

    /// Samples pushed by the helper every `interval` (instead of polling `sample`). Dropping the handle stops it.
    pub fn subscribe(
        &self,
        interval: Duration,
        tx: Sender<SystemSample>,
    ) -> tangram_sys::Result<StreamHandle> {
        if !self.conn.has(caps::SYS_SUBSCRIBE) {
            return Err(SysError::new(
                tangram_sys::ErrorKind::Unsupported,
                "subscribe",
            ));
        }
        self.conn
            .start_stream(
                &Request::Subscribe { interval },
                move |item| {
                    if let Item::Sample(s) = item {
                        let _ = tx.send(s);
                    }
                },
                |_| {},
            )
            .map_err(RemoteError::into_sys)
    }
}

impl SystemSource for RemoteSystem {
    fn sample(&self) -> tangram_sys::Result<SystemSample> {
        match self.call(&Request::Sample)? {
            Reply::Sample(s) => Ok(s),
            r => Err(sys_unexpected(&r)),
        }
    }

    fn processes(&self) -> tangram_sys::Result<Vec<ProcessInfo>> {
        match self.call(&Request::Processes)? {
            Reply::Processes(p) => Ok(p),
            r => Err(sys_unexpected(&r)),
        }
    }

    fn terminate(&self, pid: u32, signal: Signal) -> tangram_sys::Result<()> {
        match self.call(&Request::Terminate { pid, signal })? {
            Reply::Unit => Ok(()),
            r => Err(sys_unexpected(&r)),
        }
    }

    fn terminate_tree(&self, pid: u32, signal: Signal) -> tangram_sys::Result<TreeReport> {
        match self.call(&Request::TerminateTree { pid, signal })? {
            Reply::TreeReport(t) => Ok(t),
            r => Err(sys_unexpected(&r)),
        }
    }

    /// `Unsupported` without a round trip if the helper predates `sys.disks`.
    fn disks(&self) -> tangram_sys::Result<Vec<DiskUsage>> {
        if !self.conn.has(caps::SYS_DISKS) {
            return Err(SysError::new(
                tangram_sys::ErrorKind::Unsupported,
                "the helper is too old for disk usage (sys.disks)",
            ));
        }
        match self.call(&Request::Disks)? {
            Reply::Disks(d) => Ok(d),
            r => Err(sys_unexpected(&r)),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::*;
    use crate::frame::{self, CLIENT_MAGIC, HELPER_MAGIC, MAX_FRAME, Message};
    use crate::msg::Hello;
    use crate::msg::encode_response;
    use std::io::{PipeReader, PipeWriter};

    /// A scripted helper on pipes: the test reads the client's messages and writes answers by hand.
    struct Fake {
        r: MessageReader<PipeReader>,
        w: PipeWriter,
        hello: Hello,
    }

    impl Fake {
        fn recv(&mut self) -> Message {
            self.r.read().unwrap()
        }
        fn send(&mut self, kind: Kind, id: u64, payload: &[u8]) {
            frame::write_message(&mut self.w, kind, id, payload, 1 << 16).unwrap();
        }
        fn respond(&mut self, id: u64, r: &Response) {
            self.send(Kind::Response, id, &encode_response(r));
        }
        fn request(&mut self) -> (u64, Request) {
            let m = self.recv();
            assert_eq!(m.kind, Kind::Request);
            (m.id, Request::from_bytes(&m.payload).unwrap())
        }
    }

    fn welcome() -> Welcome {
        Welcome {
            version: PROTOCOL_VERSION,
            helper_version: "fake".into(),
            os: "linux".into(),
            arch: "x86_64".into(),
            path_style: PathStyle::Posix,
            home: Some("/home/u".into()),
            pid: 1,
            capabilities: vec![caps::FS.into(), caps::FS_WATCH.into(), caps::SYS.into()],
            max_message: 1 << 20,
            session_daemon_version: None,
            session_warning: None,
        }
    }

    #[test]
    fn a_password_for_a_switch_needs_a_helper_and_a_daemon_that_know_it() {
        let pw = SecretBytes::new(b"not-a-real-one".to_vec());
        let ask = |c: &Connection| {
            let wait = Duration::from_secs(1);
            c.switch_password("s", &pw, wait, SwitchVia::Su, "oracle", Some("web"))
        };
        // Without the capability nothing is sent: the next message is the ping.
        let (c, mut f) = pair();
        assert!(matches!(ask(&c), Err(RemoteError::Unsupported(_))));
        let c2 = c.clone();
        let ping = std::thread::spawn(move || c2.request(&Request::Ping));
        let (id, r) = f.request();
        assert_eq!(r, Request::Ping);
        f.respond(id, &Ok(Reply::Unit));
        ping.join().unwrap().unwrap();

        let mut w = welcome();
        w.capabilities.push(caps::SESSION_SWITCH_SECRET.into());
        let (c, mut f) = pair_full(ClientOptions::default(), w);
        let answers = [
            Ok(Reply::Unit),
            // What a daemon says to an operation it does not know.
            Err(RemoteError::BadRequest("unknown op".into())),
            Err(RemoteError::Session(crate::SessionError::new(
                crate::SessionErrorKind::OtherSwitch,
                "x",
            ))),
        ];
        let daemon = std::thread::spawn(move || {
            for a in answers {
                let (id, r) = f.request();
                let Request::SessionSwitchSecret(s) = r else {
                    panic!("{r:?}")
                };
                assert_eq!(s.secret.expose(), b"not-a-real-one\n");
                assert_eq!((s.wait_ms, s.via), (1000, SwitchVia::Su));
                assert_eq!((s.id.as_str(), s.target.as_str()), ("s", "oracle"));
                assert_eq!(s.asker, "web");
                f.respond(id, &a);
            }
        });
        assert_eq!(ask(&c), Ok(()));
        assert!(matches!(ask(&c), Err(RemoteError::Unsupported(_))));
        assert!(matches!(ask(&c), Err(RemoteError::Session(_))));
        daemon.join().unwrap();
    }

    fn pair() -> (Connection, Fake) {
        pair_with(ClientOptions::default())
    }

    fn pair_with(opts: ClientOptions) -> (Connection, Fake) {
        pair_full(opts, welcome())
    }

    fn pair_full(opts: ClientOptions, welcome: Welcome) -> (Connection, Fake) {
        let (c_read, mut f_write) = std::io::pipe().unwrap();
        let (f_read, c_write) = std::io::pipe().unwrap();
        let fake = std::thread::spawn(move || {
            let mut f_read = f_read;
            frame::read_magic(&mut f_read, &CLIENT_MAGIC, 0).unwrap();
            let mut r = MessageReader::new(f_read, MAX_FRAME);
            let hello = r.read().unwrap();
            assert_eq!(hello.kind, Kind::Hello);
            let h = Hello::from_bytes(&hello.payload).unwrap();
            assert_eq!(h.max_version, PROTOCOL_VERSION);
            f_write.write_all(&HELPER_MAGIC).unwrap();
            frame::write_message(&mut f_write, Kind::Welcome, 0, &welcome.to_bytes(), 1 << 16)
                .unwrap();
            Fake {
                r,
                w: f_write,
                hello: h,
            }
        });
        let conn = Connection::connect(c_read, c_write, opts).unwrap();
        (conn, fake.join().unwrap())
    }

    #[test]
    fn events_reach_the_sink_and_are_dropped_without_one() {
        let (tx, rx) = mpsc::channel();
        let opts = ClientOptions {
            on_event: Some(EventSink::new(move |p| {
                let _ = tx.send(p.to_vec());
            })),
            ..ClientOptions::default()
        };
        let (conn, mut fake) = pair_with(opts);
        fake.send(Kind::Event, 0, b"one");
        fake.send(Kind::Event, 0, b"two");
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), b"one");
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), b"two");
        assert!(!conn.is_closed());
    }

    #[test]
    fn only_events_with_an_id_are_acknowledged() {
        let opts = ClientOptions {
            on_event: Some(EventSink::new(|_| {})),
            ..ClientOptions::default()
        };
        let (conn, mut fake) = pair_with(opts);
        fake.send(Kind::Event, 0, b"plain");
        fake.send(Kind::Event, 7, b"numbered");
        let (id, req) = fake.request();
        assert_eq!(req, Request::ShellAck { event: 7 });
        fake.respond(id, &Ok(Reply::Unit));
        assert!(!conn.is_closed());
    }

    #[test]
    fn an_event_the_sink_did_not_take_is_not_acknowledged() {
        let opts = ClientOptions {
            on_event: Some(EventSink::numbered(|id, _| id != 7)),
            ..ClientOptions::default()
        };
        let (_conn, mut fake) = pair_with(opts);
        fake.send(Kind::Event, 7, b"refused");
        fake.send(Kind::Event, 8, b"taken");
        assert_eq!(fake.request().1, Request::ShellAck { event: 8 });
    }

    #[test]
    fn responses_are_matched_by_id_and_unknown_ids_dropped() {
        let (conn, mut fake) = pair();
        let c2 = conn.clone();
        let t = std::thread::spawn(move || c2.request(&Request::Ping));
        let (id, req) = fake.request();
        assert_eq!(req, Request::Ping);
        // Noise first: unknown IDs, an unsolicited event, an item for a plain request.
        fake.respond(id + 100, &Ok(Reply::Unit));
        fake.send(Kind::Event, 0, b"later");
        fake.send(Kind::Item, id, &Item::Started.to_bytes());
        fake.respond(id, &Err(RemoteError::Busy));
        assert_eq!(t.join().unwrap(), Err(RemoteError::Busy));
        assert!(!conn.is_closed());
    }

    #[test]
    fn dropping_a_stream_handle_sends_cancel() {
        let (conn, mut fake) = pair();
        let fs = RemoteFs::new(conn);
        let (tx, rx) = mpsc::channel();
        let fs2 = fs.clone();
        let t = std::thread::spawn(move || fs2.watch("/srv", tx));
        let (id, req) = fake.request();
        assert_eq!(
            req,
            Request::Watch {
                path: "/srv".into()
            }
        );
        fake.send(Kind::Item, id, &Item::Started.to_bytes());
        let handle = t.join().unwrap().unwrap();
        let ev = FsEvent {
            kind: tangram_fs::ChangeKind::Created,
            paths: vec!["/srv/a".into()],
        };
        fake.send(Kind::Item, id, &Item::FsEvent(ev.clone()).to_bytes());
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), ev);
        drop(handle);
        let m = fake.recv();
        assert_eq!((m.kind, m.id), (Kind::Cancel, id));
        // Late items after the cancel are dropped; the user's channel is closed.
        fake.send(Kind::Item, id, &Item::FsEvent(ev).to_bytes());
        fake.respond(id, &Err(RemoteError::Cancelled));
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(5)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
        // A stream that fails to start returns the error.
        let fs2 = fs.clone();
        let t = std::thread::spawn(move || fs2.watch("/nope", mpsc::channel().0).map(|_| ()));
        let (id, _) = fake.request();
        let e = FsError::new(ErrorKind::NotFound, "/nope", "");
        fake.respond(id, &Err(RemoteError::Fs(e.clone())));
        assert_eq!(t.join().unwrap(), Err(e));
    }

    #[test]
    fn timeout_cancels_and_late_response_is_ignored() {
        let (conn, mut fake) = pair();
        let r = conn.request_timeout(&Request::Processes, Duration::from_millis(50));
        assert_eq!(r, Err(RemoteError::Cancelled));
        let (id, _) = fake.request();
        let m = fake.recv();
        assert_eq!((m.kind, m.id), (Kind::Cancel, id));
        fake.respond(id, &Ok(Reply::Processes(Vec::new())));
        let c2 = conn.clone();
        let t = std::thread::spawn(move || c2.request(&Request::Sample));
        let (id2, req) = fake.request();
        assert_eq!(req, Request::Sample);
        assert_ne!(id, id2);
        fake.respond(id2, &Err(RemoteError::Internal("x".into())));
        assert_eq!(t.join().unwrap(), Err(RemoteError::Internal("x".into())));
    }

    #[test]
    fn connection_loss_fails_waiting_and_new_requests() {
        let (conn, mut fake) = pair();
        let c2 = conn.clone();
        let t = std::thread::spawn(move || c2.request(&Request::Ping));
        let _ = fake.request();
        drop(fake);
        assert!(matches!(
            t.join().unwrap(),
            Err(RemoteError::Disconnected(_))
        ));
        assert!(conn.is_closed());
        assert!(matches!(
            conn.request(&Request::Ping),
            Err(RemoteError::Disconnected(_))
        ));
        let fs = RemoteFs::new(conn);
        let e = fs.stat("/x").unwrap_err();
        assert_eq!(e.kind(), ErrorKind::Disconnected);
        // normalize/home_dir/path_style stay available offline (data from the handshake).
        assert_eq!(fs.normalize("~/a/../b", None).unwrap(), "/home/u/b");
        assert_eq!(fs.path_style(), PathStyle::Posix);
        assert_eq!(fs.path_style().join("/home/u", "a\\b"), "/home/u/a\\b");
        assert_eq!(fs.home_dir().as_deref(), Some("/home/u"));
    }

    /// Single-byte encodings with an older helper (no `fs.encodings`): the legacy `READ_FILE`, and nothing is sent
    /// that it could not decode. With a newer helper: `READ_TEXT`.
    #[test]
    fn text_encodings_follow_the_capability() {
        let latin1 = TextFormat {
            encoding: Encoding::Windows1252,
            ..TextFormat::default()
        };
        let (conn, mut fake) = pair();
        let fs = RemoteFs::new(conn);
        let e = fs
            .read_file_as("/t", 9, Encoding::Iso8859_1, false)
            .unwrap_err();
        assert_eq!(e, helper_no_encodings(e.path()));
        let e = fs.write_file("/t", "x", latin1, None).unwrap_err();
        assert_eq!(e, helper_no_encodings(e.path()));
        let info = FileInfo {
            size: 1,
            modified: None,
            read_only: false,
        };
        let reader = std::thread::spawn(move || fs.read_file("/t", 9));
        // The first request on the wire is the read: the two refusals above sent nothing.
        let (id, req) = fake.request();
        assert_eq!(
            req,
            Request::ReadFile {
                path: "/t".into(),
                max_bytes: 9
            }
        );
        fake.respond(
            id,
            &Ok(Reply::Content(FileContent::Binary { info: info.clone() })),
        );
        assert!(matches!(
            reader.join().unwrap(),
            Ok(FileContent::Binary { .. })
        ));

        let mut w = welcome();
        w.capabilities.push(caps::FS_ENCODINGS.into());
        let (conn, mut fake) = pair_full(ClientOptions::default(), w);
        let fs = RemoteFs::new(conn);
        let reader = std::thread::spawn(move || {
            (
                fs.read_file("/t", 9),
                fs.read_file_as("/t", 9, Encoding::Iso8859_15, true),
            )
        });
        for (want, raw) in [(None, false), (Some(Encoding::Iso8859_15), true)] {
            let (id, req) = fake.request();
            assert_eq!(
                req,
                Request::ReadText {
                    path: "/t".into(),
                    max_bytes: 9,
                    encoding: want,
                    raw,
                }
            );
            fake.respond(
                id,
                &Ok(Reply::Content(FileContent::Text {
                    text: "\u{2400}".into(),
                    format: TextFormat::default(),
                    info: info.clone(),
                })),
            );
        }
        let (a, b) = reader.join().unwrap();
        // `raw` is not on the wire inside the format: the client sets what it asked for.
        assert!(matches!(a, Ok(FileContent::Text { format, .. }) if !format.raw));
        assert!(matches!(b, Ok(FileContent::Text { format, .. }) if format.raw));
    }

    #[test]
    fn missing_capabilities_are_reported_locally() {
        let (conn, _fake) = pair();
        let fs = RemoteFs::new(conn.clone());
        let e = fs
            .follow("/l", FollowOptions::default(), mpsc::channel().0)
            .unwrap_err();
        assert_eq!(e.kind(), ErrorKind::Unsupported);
        let sys = RemoteSystem::new(conn).unwrap();
        let e = sys
            .subscribe(Duration::from_secs(1), mpsc::channel().0)
            .unwrap_err();
        assert_eq!(e.kind, tangram_sys::ErrorKind::Unsupported);
        // An older helper (no `sys.disks`): no request is sent (the fake would never answer it).
        let e = sys.disks().unwrap_err();
        assert_eq!(e.kind, tangram_sys::ErrorKind::Unsupported);
    }

    /// Race: the stream handle is dropped while the callback of an earlier item is still running. Items that
    /// arrive afterwards must not reach the callback (the callback used to be put back into the map).
    #[test]
    fn drop_during_item_callback_suppresses_later_items() {
        let (conn, mut fake) = pair();
        let (entered_tx, entered_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let calls2 = calls.clone();
        let release_rx = Mutex::new(release_rx);
        let h = conn
            .stream(
                &Request::Subscribe {
                    interval: Duration::from_secs(1),
                },
                move |m| {
                    if matches!(m, StreamMsg::Item(_)) && calls2.fetch_add(1, Ordering::SeqCst) == 0
                    {
                        let _ = entered_tx.send(());
                        let _ = release_rx.lock().unwrap().recv();
                    }
                },
            )
            .unwrap();
        let (sid, _) = fake.request();
        fake.send(Kind::Item, sid, &Item::Started.to_bytes());
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        // The reader is inside the callback now: cancel the stream, then let the callback return.
        drop(h);
        release_tx.send(()).unwrap();
        let m = fake.recv();
        assert_eq!((m.kind, m.id), (Kind::Cancel, sid));
        fake.send(Kind::Item, sid, &Item::Started.to_bytes());
        // A round trip through the reader proves that the late item has been handled.
        let c2 = conn.clone();
        let t = std::thread::spawn(move || c2.request(&Request::Ping));
        let (pid, _) = fake.request();
        fake.respond(pid, &Ok(Reply::Unit));
        assert!(t.join().unwrap().is_ok());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn panicking_stream_callback_closes_the_connection() {
        let (conn, mut fake) = pair();
        let _h = conn
            .stream(
                &Request::Subscribe {
                    interval: Duration::from_secs(1),
                },
                |m| {
                    if matches!(m, StreamMsg::Item(_)) {
                        panic!("callback bug (expected in this test)");
                    }
                },
            )
            .unwrap();
        let (sid, _) = fake.request();
        let c2 = conn.clone();
        let t = std::thread::spawn(move || c2.request(&Request::Ping));
        let _ = fake.request();
        fake.send(Kind::Item, sid, &Item::Started.to_bytes());
        assert!(matches!(
            t.join().unwrap(),
            Err(RemoteError::Disconnected(_))
        ));
        assert!(conn.is_closed());
    }

    #[test]
    fn unexpected_reply_kind_is_an_error() {
        let (conn, mut fake) = pair();
        let fs = RemoteFs::new(conn);
        let t = std::thread::spawn(move || fs.list_dir("/"));
        let (id, _) = fake.request();
        fake.respond(id, &Ok(Reply::Unit));
        let e = t.join().unwrap().unwrap_err();
        assert_eq!(e.kind(), ErrorKind::Other);
        assert!(e.detail().contains("unexpected reply"));
    }

    /// Short times for the tests, with room for a loaded machine (tests run in parallel).
    fn fast_keepalive() -> ClientOptions {
        ClientOptions {
            keepalive: Some(KeepaliveOptions {
                interval: Duration::from_millis(50),
                dead_after: Duration::from_secs(2),
                helper_idle: Duration::from_secs(5),
            }),
            ..ClientOptions::default()
        }
    }

    /// The keepalive is announced in `HELLO`; answered pings keep the connection open well past the limit.
    #[test]
    fn keepalive_is_announced_and_answered_pings_keep_it_open() {
        let (conn, mut fake) = pair_with(fast_keepalive());
        assert_eq!(
            fake.hello.keepalive,
            Some(crate::msg::HelloKeepalive {
                interval: Duration::from_millis(50),
                idle_limit: Duration::from_secs(5),
            })
        );
        // The fake answers on its own thread until the input ends, so nothing here can block for ever.
        let answering = std::thread::spawn(move || {
            let mut pings = 0;
            while let Ok(m) = fake.r.read() {
                assert_eq!(m.kind, Kind::Request);
                assert_eq!(Request::from_bytes(&m.payload).unwrap(), Request::Ping);
                fake.respond(m.id, &Ok(Reply::Unit));
                pings += 1;
            }
            pings
        });
        std::thread::sleep(Duration::from_secs(3));
        assert!(!conn.is_closed(), "answered pings keep it past dead_after");
        drop(conn);
        let pings = answering.join().unwrap();
        assert!(pings >= 5, "{pings}");
    }

    /// A helper that goes silent (connection dropped without an end) is given up after `dead_after`; a
    /// waiting call fails with `Disconnected` instead of hanging.
    #[test]
    fn silence_closes_the_connection_and_fails_waiting_calls() {
        let (conn, fake) = pair_with(fast_keepalive());
        let c2 = conn.clone();
        let t0 = Instant::now();
        let t = std::thread::spawn(move || c2.request(&Request::Sample));
        let r = t.join().unwrap();
        let took = t0.elapsed();
        assert!(
            matches!(&r, Err(RemoteError::Disconnected(m)) if m.contains("no data from the helper")),
            "{r:?}"
        );
        assert!(took >= Duration::from_millis(1900), "{took:?}");
        assert!(took < Duration::from_secs(10), "{took:?}");
        assert!(conn.is_closed());
        drop(fake);
    }

    /// Without keepalive nothing extra is sent or announced (as with older versions).
    #[test]
    fn without_keepalive_no_pings() {
        let (conn, mut fake) = pair_with(ClientOptions {
            keepalive: None,
            ..ClientOptions::default()
        });
        assert_eq!(fake.hello.keepalive, None);
        std::thread::sleep(Duration::from_millis(300));
        let c2 = conn.clone();
        let t = std::thread::spawn(move || c2.request(&Request::Processes));
        let (id, req) = fake.request();
        assert_eq!(req, Request::Processes);
        fake.respond(id, &Ok(Reply::Unit));
        assert_eq!(t.join().unwrap(), Ok(Reply::Unit));
    }

    /// The keepalive thread holds the connection only weakly: dropping it still ends the helper's input.
    #[test]
    fn dropping_the_connection_ends_the_input_despite_keepalive() {
        let (conn, mut fake) = pair_with(fast_keepalive());
        drop(conn);
        let t0 = Instant::now();
        loop {
            match fake.r.read() {
                Ok(m) => assert_eq!(m.kind, Kind::Request),
                Err(FrameError::Eof) => break,
                Err(e) => panic!("{e}"),
            }
            assert!(t0.elapsed() < Duration::from_secs(5));
        }
    }
}
