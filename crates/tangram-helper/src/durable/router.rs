//! Helper side of durable sessions: forwards the session requests of the program to the user's session
//! daemon and its answers back, keeping the request IDs. One worker thread takes the requests in arrival order
//! (input and resize of a session never overtake each other), connects to the daemon when needed (starting it
//! through the [`DaemonConnector`]) and puts the environment of this helper (= the current SSH login) under the
//! program's entries of a `CREATE`.

use super::core::lock;
use std::collections::{BTreeMap, HashSet};
use std::io::{BufReader, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use tangram_proto::frame::{
    self, DEFAULT_FRAGMENT, FrameError, Kind, MAX_FRAME, MessageReader, Outbox,
};
use tangram_proto::msg::encode_response;
use tangram_proto::session::{
    DaemonHello, DaemonWelcome, MIN_SESSION_PROTOCOL, SESSION_CLIENT_MAGIC, SESSION_DAEMON_MAGIC,
    SESSION_PROTOCOL, SessionError, SessionErrorKind,
};
use tangram_proto::wire::Wire;
use tangram_proto::{RemoteError, Reply, Request};

/// A byte stream to the daemon.
pub struct DaemonIo {
    /// Stream of messages from the daemon.
    pub reader: Box<dyn Read + Send>,
    /// Stream of messages to the daemon.
    pub writer: Box<dyn Write + Send>,
    /// Called after the handshake (clears the handshake's read timeout).
    pub handshake_done: Box<dyn FnOnce() + Send>,
    /// Closes the stream in both directions (also for the reading thread). Called when the helper lets go of the
    /// daemon because no session is attached any more.
    pub close: Box<dyn Fn() + Send>,
}

/// How the helper reaches the daemon.
pub trait DaemonConnector: Send + Sync {
    /// Connects; with `start`, starts the daemon first if none listens. Errors: `Daemon` (does not start or
    /// answer), `Unsafe` (folder or socket failed the checks).
    fn connect(&self, start: bool) -> Result<DaemonIo, SessionError>;
}

/// The daemon's answer in the handshake.
pub fn handshake(io: DaemonIo, helper_version: &str) -> Result<Link, SessionError> {
    let daemon_err = |what: &str| SessionError::new(SessionErrorKind::Daemon, what.to_owned());
    let DaemonIo {
        reader,
        mut writer,
        handshake_done,
        close,
    } = io;
    let hello = DaemonHello {
        min_version: MIN_SESSION_PROTOCOL,
        max_version: SESSION_PROTOCOL,
        helper_version: helper_version.to_owned(),
    };
    writer
        .write_all(&SESSION_CLIENT_MAGIC)
        .and_then(|()| {
            frame::write_message(
                &mut writer,
                Kind::Hello,
                0,
                &hello.to_bytes(),
                DEFAULT_FRAGMENT,
            )
        })
        .and_then(|()| writer.flush())
        .map_err(|e| daemon_err(&format!("writing to the session daemon: {e}")))?;
    let mut reader = BufReader::with_capacity(64 * 1024, reader);
    frame::read_magic(&mut reader, &SESSION_DAEMON_MAGIC, 0)
        .map_err(|e| daemon_err(&format!("session daemon handshake: {e}")))?;
    let mut messages = MessageReader::new(reader, MAX_FRAME);
    let m = messages
        .read()
        .map_err(|e| daemon_err(&format!("session daemon handshake: {e}")))?;
    let welcome = (m.kind == Kind::Welcome)
        .then(|| DaemonWelcome::from_bytes(&m.payload).ok())
        .flatten()
        .ok_or_else(|| daemon_err("unexpected answer of the session daemon"))?;
    if welcome.version == 0 {
        return Err(daemon_err(&format!(
            "session daemon {} speaks {}..={}, helper {MIN_SESSION_PROTOCOL}..={SESSION_PROTOCOL}",
            welcome.daemon_version, welcome.min_version, welcome.max_version
        )));
    }
    handshake_done();
    messages.set_max_message(256 << 20);
    Ok(Link {
        writer,
        messages,
        welcome,
        close,
    })
}

/// A connected daemon before the forwarding starts.
pub struct Link {
    writer: Box<dyn Write + Send>,
    messages: MessageReader<BufReader<Box<dyn Read + Send>>>,
    /// What the daemon announced in its welcome.
    pub welcome: DaemonWelcome,
    close: Box<dyn Fn() + Send>,
}

enum Cmd {
    Request(u64, Request),
    Cancel(u64),
    Credit(u64, Vec<u8>),
    /// The link with this serial has no request left (sent by its reading thread).
    LinkIdle(u64),
    /// The router was dropped.
    Stop,
}

/// The running link: requests waiting for their final response.
struct Live {
    outbox: Outbox,
    pending: Arc<Mutex<HashSet<u64>>>,
    dead: Arc<AtomicBool>,
    serial: u64,
    close: Box<dyn Fn() + Send>,
}

impl Drop for Live {
    fn drop(&mut self) {
        // The daemon sees the end of the connection (and may end for idleness); the reading thread
        // gets EOF and ends.
        (self.close)();
    }
}

/// Forwards one program connection's session requests (one per helper session).
pub struct SessionRouter {
    tx: mpsc::Sender<Cmd>,
    /// IDs of session requests not finished yet (Cancel/Credit for them go here, not to the file side).
    owned: Arc<Mutex<HashSet<u64>>>,
}

impl SessionRouter {
    /// Starts the worker. `app`: the outbox to the program; `base_env`: this helper's environment.
    pub fn start(
        connector: Arc<dyn DaemonConnector>,
        app: Outbox,
        base_env: Vec<(String, String)>,
        helper_version: String,
    ) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        let owned: Arc<Mutex<HashSet<u64>>> = Arc::default();
        let o = Arc::clone(&owned);
        let wake = tx.clone();
        std::thread::Builder::new()
            .name("tangram-helper-sessions".into())
            .spawn(move || worker(&connector, &app, &base_env, &helper_version, &rx, &wake, &o))?;
        Ok(Self { tx, owned })
    }

    /// A session request from the program.
    pub fn request(&self, id: u64, req: Request) {
        lock(&self.owned).insert(id);
        let _ = self.tx.send(Cmd::Request(id, req));
    }

    /// Whether `id` is a session request of this router (still running).
    pub fn owns(&self, id: u64) -> bool {
        lock(&self.owned).contains(&id)
    }

    /// Asks the daemon to cancel request `id`; ignored if it is not pending.
    pub fn cancel(&self, id: u64) {
        let _ = self.tx.send(Cmd::Cancel(id));
    }

    /// Raw `CREDIT` payload, forwarded as it is.
    pub fn credit(&self, id: u64, payload: Vec<u8>) {
        let _ = self.tx.send(Cmd::Credit(id, payload));
    }
}

impl Drop for SessionRouter {
    fn drop(&mut self) {
        // The worker holds a sender of its own (for `LinkIdle`), so it does not end with the channel.
        let _ = self.tx.send(Cmd::Stop);
    }
}

fn fail(app: &Outbox, owned: &Mutex<HashSet<u64>>, id: u64, e: SessionError) {
    lock(owned).remove(&id);
    app.send(
        Kind::Response,
        id,
        encode_response(&Err(RemoteError::Session(e))),
    );
}

/// Program entries over the helper's environment (same keys: the program wins).
pub fn merge_env(base: &[(String, String)], own: &[(String, String)]) -> Vec<(String, String)> {
    let mut m: BTreeMap<&str, &str> = base.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    for (k, v) in own {
        m.insert(k, v);
    }
    m.into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
}

fn connect(
    connector: &dyn DaemonConnector,
    app: &Outbox,
    owned: &Arc<Mutex<HashSet<u64>>>,
    helper_version: &str,
    serial: u64,
    wake: &mpsc::Sender<Cmd>,
) -> Result<Live, SessionError> {
    // A daemon that ends for idleness right now drops the handshake: connect (and start one) again, once.
    let link = match handshake(connector.connect(true)?, helper_version) {
        Ok(l) => l,
        Err(_) => handshake(connector.connect(true)?, helper_version)?,
    };
    let Link {
        writer,
        mut messages,
        close,
        ..
    } = link;
    let outbox = Outbox::spawn(writer, DEFAULT_FRAGMENT, "tangram-helper-daemon-write")
        .map_err(|e| SessionError::new(SessionErrorKind::Daemon, e.to_string()))?;
    let pending: Arc<Mutex<HashSet<u64>>> = Arc::default();
    let dead = Arc::new(AtomicBool::new(false));
    let (p, d, a, o, w) = (
        Arc::clone(&pending),
        Arc::clone(&dead),
        app.clone(),
        Arc::clone(owned),
        wake.clone(),
    );
    std::thread::Builder::new()
        .name("tangram-helper-daemon-read".into())
        .spawn(move || {
            let why = loop {
                match messages.read() {
                    Ok(m) => match m.kind {
                        Kind::Response => {
                            let idle = {
                                let mut p = lock(&p);
                                p.remove(&m.id);
                                p.is_empty()
                            };
                            lock(&o).remove(&m.id);
                            a.send(Kind::Response, m.id, m.payload);
                            if idle {
                                // The worker decides (it may just have queued a request on this link).
                                let _ = w.send(Cmd::LinkIdle(serial));
                            }
                        }
                        Kind::Item => {
                            a.send(Kind::Item, m.id, m.payload);
                        }
                        _ => {}
                    },
                    Err(FrameError::Eof) => break "the session daemon ended".to_owned(),
                    Err(e) => break format!("session daemon: {e}"),
                }
            };
            d.store(true, Ordering::SeqCst);
            let left: Vec<u64> = lock(&p).drain().collect();
            for id in left {
                fail(
                    &a,
                    &o,
                    id,
                    SessionError::new(SessionErrorKind::Daemon, why.clone()),
                );
            }
        })
        .map_err(|e| SessionError::new(SessionErrorKind::Daemon, e.to_string()))?;
    Ok(Live {
        outbox,
        pending,
        dead,
        serial,
        close,
    })
}

fn worker(
    connector: &Arc<dyn DaemonConnector>,
    app: &Outbox,
    base_env: &[(String, String)],
    helper_version: &str,
    rx: &mpsc::Receiver<Cmd>,
    wake: &mpsc::Sender<Cmd>,
    owned: &Arc<Mutex<HashSet<u64>>>,
) {
    let mut live: Option<Live> = None;
    let mut serial = 0u64;
    for cmd in rx {
        if live.as_ref().is_some_and(|l| l.dead.load(Ordering::SeqCst)) {
            live = None;
        }
        match cmd {
            Cmd::Stop => break,
            // No session of this connection is attached (or running a request) any more: let go of the daemon,
            // so an old daemon can end for idleness and a deferred helper update can take effect. The
            // next request connects again (and starts a daemon if none runs). Sessions live on in the daemon.
            Cmd::LinkIdle(s) => {
                if let Some(l) = &live
                    && l.serial == s
                    && lock(&l.pending).is_empty()
                {
                    live = None;
                }
            }
            Cmd::Request(id, req) => {
                // Status and list only ask a daemon that runs: neither starts one.
                if live.is_none() && matches!(req, Request::SessionStatus | Request::SessionList) {
                    ask_daemon_once(connector, app, owned, id, req, helper_version);
                    continue;
                }
                if live.is_none() {
                    serial += 1;
                    match connect(&**connector, app, owned, helper_version, serial, wake) {
                        Ok(l) => live = Some(l),
                        Err(e) => {
                            fail(app, owned, id, e);
                            continue;
                        }
                    }
                }
                let Some(l) = &live else { continue };
                let req = match req {
                    Request::SessionCreate(mut c) => {
                        c.env = merge_env(base_env, &c.env);
                        Request::SessionCreate(c)
                    }
                    r => r,
                };
                lock(&l.pending).insert(id);
                if !l.outbox.send(Kind::Request, id, req.to_bytes()) {
                    lock(&l.pending).remove(&id);
                    fail(
                        app,
                        owned,
                        id,
                        SessionError::new(SessionErrorKind::Daemon, "session daemon gone"),
                    );
                }
            }
            Cmd::Cancel(id) => {
                if let Some(l) = &live
                    && lock(&l.pending).contains(&id)
                {
                    l.outbox.send(Kind::Cancel, id, Vec::new());
                }
            }
            Cmd::Credit(id, payload) => {
                if let Some(l) = &live
                    && lock(&l.pending).contains(&id)
                {
                    l.outbox.send(Kind::Credit, id, payload);
                }
            }
        }
    }
}

/// `SESSION_STATUS` or `SESSION_LIST` while no link is open: asks a running daemon over a connection of its own,
/// on its own thread, and closes it again (a link left open would keep an idle daemon alive). No daemon (or none
/// that answers the handshake): no daemon status, or an empty list. Never starts a daemon.
fn ask_daemon_once(
    connector: &Arc<dyn DaemonConnector>,
    app: &Outbox,
    owned: &Arc<Mutex<HashSet<u64>>>,
    id: u64,
    req: Request,
    helper_version: &str,
) {
    let (c, a, o, v) = (
        Arc::clone(connector),
        app.clone(),
        Arc::clone(owned),
        helper_version.to_owned(),
    );
    let none = no_daemon_reply(&req);
    let fallback = none.clone();
    let spawned = std::thread::Builder::new()
        .name("tangram-helper-status".into())
        .spawn(move || {
            let payload = match c.connect(false).and_then(|io| handshake(io, &v)) {
                Err(_) => none,
                Ok(mut link) => ask_once(&mut link, &req).unwrap_or(none),
            };
            lock(&o).remove(&id);
            a.send(Kind::Response, id, payload);
        });
    if spawned.is_err() {
        lock(owned).remove(&id);
        app.send(Kind::Response, id, fallback);
    }
}

/// The answer to `req` when no daemon runs: no status, or no sessions.
fn no_daemon_reply(req: &Request) -> Vec<u8> {
    encode_response(&Ok(match req {
        Request::SessionList => Reply::Sessions(Vec::new()),
        _ => Reply::SessionStatus(None),
    }))
}

/// One request on a fresh link: the raw response payload.
fn ask_once(link: &mut Link, req: &Request) -> Option<Vec<u8>> {
    frame::write_message(
        &mut link.writer,
        Kind::Request,
        1,
        &req.to_bytes(),
        DEFAULT_FRAGMENT,
    )
    .and_then(|()| link.writer.flush())
    .ok()?;
    loop {
        let m = link.messages.read().ok()?;
        if m.kind == Kind::Response && m.id == 1 {
            return Some(m.payload);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn program_entries_win_over_the_login_environment() {
        let base = vec![
            ("PATH".to_owned(), "/usr/bin".to_owned()),
            ("TERM".to_owned(), "dumb".to_owned()),
            ("SSH_CONNECTION".to_owned(), "1 2 3 4".to_owned()),
        ];
        let own = vec![("TERM".to_owned(), "xterm-256color".to_owned())];
        let m = merge_env(&base, &own);
        assert!(m.contains(&("TERM".into(), "xterm-256color".into())));
        assert!(m.contains(&("SSH_CONNECTION".into(), "1 2 3 4".into())));
        assert_eq!(m.len(), 3);
    }
}
