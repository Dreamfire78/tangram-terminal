//! The read loop `serve`: handshake, decoding, one thread per request, cancellation and credits.

use super::*;
use crate::dispatch::handle;

/// Cancellation flag and credits of one running request.
#[derive(Default)]
pub(crate) struct Ctl {
    pub(crate) state: Mutex<CtlState>,
    pub(crate) cv: Condvar,
}

#[derive(Default)]
pub(crate) struct CtlState {
    cancelled: bool,
    credits: u64,
}

impl Ctl {
    pub(crate) fn lock(&self) -> std::sync::MutexGuard<'_, CtlState> {
        tangram_base::lock(&self.state)
    }

    pub(crate) fn cancel(&self) {
        self.lock().cancelled = true;
        self.cv.notify_all();
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.lock().cancelled
    }

    pub(crate) fn add_credit(&self, n: u32) {
        let mut s = self.lock();
        s.credits = s.credits.saturating_add(u64::from(n));
        drop(s);
        self.cv.notify_all();
    }

    /// Block until one credit is available and take it; `false` if cancelled.
    pub(crate) fn take_credit(&self) -> bool {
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
    pub(crate) fn sleep(&self, d: Duration) -> bool {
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
pub(crate) const MAX_WRITERS: usize = 64;
/// Largest piece of a file being written.
pub(crate) const MAX_WRITE_CHUNK: usize = 16 << 20;

pub(crate) struct Session {
    pub(crate) outbox: Outbox,
    pub(crate) fs: Arc<dyn FileSystem>,
    pub(crate) sys: Arc<dyn SystemSource>,
    pub(crate) running: Mutex<HashMap<u64, Arc<Ctl>>>,
    /// Files being written (`WRITE_OPEN` .. `WRITE_COMMIT`) by the client's token.
    pub(crate) writers: Mutex<HashMap<u64, Arc<dyn FileWriter>>>,
    pub(crate) inflight: AtomicUsize,
    /// Largest message the client accepts.
    pub(crate) client_max: usize,
    pub(crate) poll: Duration,
    /// Output streams of `tt view` waiting for the client (`SHELL_STREAM`).
    pub(crate) streams: Arc<tt::stream::Streams>,
    /// The connection is a bridge to another user's shell.
    pub(crate) bridge: Option<Bridge>,
}

impl Session {
    pub(crate) fn running(&self) -> std::sync::MutexGuard<'_, HashMap<u64, Arc<Ctl>>> {
        tangram_base::lock(&self.running)
    }

    pub(crate) fn respond(&self, id: u64, resp: &Response) {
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
    pub(crate) fn item(&self, id: u64, item: &Item) -> bool {
        let payload = item.to_bytes();
        payload.len() <= self.client_max && self.outbox.send(Kind::Item, id, payload)
    }

    pub(crate) fn cancel_all(&self) {
        for ctl in self.running().values() {
            ctl.cancel();
        }
    }

    pub(crate) fn writers(&self) -> std::sync::MutexGuard<'_, HashMap<u64, Arc<dyn FileWriter>>> {
        tangram_base::lock(&self.writers)
    }

    pub(crate) fn writer(&self, token: u64) -> Result<Arc<dyn FileWriter>, RemoteError> {
        self.writers()
            .get(&token)
            .cloned()
            .ok_or_else(|| RemoteError::BadRequest(format!("unknown write token {token}")))
    }

    /// The session ends: remove the temporary files of all files still being written (the process exits right
    /// after `serve`, so this must not wait for drops on request threads).
    pub(crate) fn abort_writers(&self) {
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
                c.push(caps::SESSION_SWITCH_SECRET.to_owned());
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
    let streams = match &opts.bridge {
        Some(b) => Arc::clone(&b.streams),
        None => Arc::new(tt::stream::Streams::new()),
    };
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
        bridge: opts.bridge.clone(),
    });
    if let Some(b) = &opts.bridge {
        (b.attach)(session.outbox.clone(), &hello.accepts);
    }
    // `tt` of the shells of this connection; the socket goes away when the session ends. Output streams only
    // for a client that takes them (an older program would drop their announcement).
    #[cfg(unix)]
    let _tt = if opts.shell_commands {
        let accepts = tt::Accepts::of(&hello.accepts);
        tt::unix::listen(tt_fs, session.outbox.clone(), accepts, streams)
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
