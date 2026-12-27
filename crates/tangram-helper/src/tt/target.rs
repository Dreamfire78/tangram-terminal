//! `tangram-helper tt-shell`: the helper of a shell that `tt sudo` / `tt su` started as another user.
//!
//! ```text
//!   tt view … (target user) ─ p/tt.sock ─▶ this process ─ b.sock ─▶ tangram-helper bridge (login user) ─▶ program
//! ```
//!
//! * Runs as the target user between sudo/su and the shell. Nothing goes to the target's `$HOME`; the sockets and the
//!   start files of the shell are in a fresh folder that is removed at the end. `tt` on the shell's `PATH` is a link
//!   to this running binary in a folder of the target user: nothing the login user could replace.
//! * The bridge socket takes connections of the login user only, and only with the secret of the latest marker, once
//!   and for a short time ([`SECRET_LIFE`]). The secret is in the terminal output and nowhere else.
//! * Without a bridge (or when the program does not acknowledge an event) a `tt` call writes a new marker with a new
//!   secret and waits for the program ([`Host::emit`]). `tt` says "ok" only after the acknowledgement.
//! * It tells the session daemon whether the terminal of the shell shows its input ([`super::line`]).
//! * It ends with the shell, and the shell ends with `tt sudo` ([`end_with`]) and with this process.

use std::cell::RefCell;
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use tangram_fs::LocalFs;
use tangram_i18n::{Text, t};
use tangram_proto::caps;
use tangram_proto::frame::{Kind, Outbox};
use tangram_proto::switch::{
    BRIDGE_OK, BRIDGE_SOCKET, FOLDERS, Ready, SECRET_LEN, SECRET_LIFE, SHELL_PREFIX,
};
use tangram_sys::LocalSystem;

use super::Accepts;
use super::proc::{
    OwnDir, Role, ShellBehind, Signals, end_with, exit_code, random_hex, supervise_with, sweep,
};
use super::stream::Streams;
use super::switch::{LOGIN_VAR, STARTED};
use super::unix::{
    Listener, SOCKET_VAR, euid, interactive_shell, login_shell, peer_cred, report_not_started,
    use_shell_language,
};
use crate::{Bridge, ServeOptions, serve};

/// How long a `tt` call waits for the program to open a bridge.
const BRIDGE_WAIT: Duration = SECRET_LIFE;
/// How long the program may take to acknowledge an event; then its bridge counts as lost.
const ACK_WAIT: Duration = Duration::from_secs(2);
/// Longest time until `tt` in this shell gets its answer: a lost bridge, a new one, the event again.
pub(super) const ANSWER_LIMIT: Duration = Duration::from_secs(15);
/// Time for the secret, and for the handshake of the program after it.
const SECRET_WAIT: Duration = Duration::from_secs(2);
const HANDSHAKE_WAIT: Duration = Duration::from_secs(10);
/// Connections at the bridge socket that did not show the secret yet.
const MAX_PENDING: usize = 8;

/// The mode `tt-shell` with the arguments after it.
pub fn main(args: &[String]) -> ExitCode {
    let parsed = match args {
        [l, login, s, switch] if l == "--login-uid" && s == "--switch-pid" => {
            login.parse().ok().zip(switch.parse().ok())
        }
        _ => None,
    };
    let Some((login, switch)) = parsed else {
        eprintln!("tangram-helper: tt-shell is started by tt sudo and tt su only");
        return ExitCode::from(2);
    };
    use_shell_language();
    mark_started();
    match run(login, switch) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            let text = t::tt_switch::no_sockets(Text::data(e.to_string()));
            eprintln!("tt: {}", text.resolve());
            ExitCode::FAILURE
        }
    }
}

/// Tells `tt sudo` that sudo/su let us through.
fn mark_started() {
    let file = std::env::current_exe()
        .ok()
        .and_then(|e| Some(e.parent()?.join(STARTED)));
    if let Some(mut f) = file.and_then(|p| {
        std::fs::OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(p)
            .ok()
    }) {
        let _ = f.write_all(b"1");
    }
}

fn run(login: u32, switch: u32) -> io::Result<u8> {
    // Before any thread: all of them leave the signals to `supervise`.
    let signals = Signals::block()?;
    let behind = ShellBehind::of(switch);
    end_with(switch)?;
    for base in FOLDERS {
        sweep(base, SHELL_PREFIX);
    }
    let dir = new_dir()?;
    let private = dir.path().join("p");
    std::fs::DirBuilder::new().mode(0o700).create(&private)?;
    std::os::unix::fs::symlink(
        format!("/proc/{}/exe", std::process::id()),
        private.join("tt"),
    )?;
    let tt_socket = private.join("tt.sock");
    let tt = UnixListener::bind(&tt_socket)?;
    tt.set_nonblocking(true)?;
    let bridge_socket = dir.path().join(BRIDGE_SOCKET);
    let bridge = UnixListener::bind(&bridge_socket)?;
    // Everybody may connect; `Host::connection` decides.
    std::fs::set_permissions(&bridge_socket, std::fs::Permissions::from_mode(0o666))?;

    let host = Arc::new(Host::new(bridge_socket, login, Box::new(write_terminal)));
    let h = Arc::clone(&host);
    let listener = RefCell::new(Some(Listener::run(
        tt_socket.clone(),
        tt,
        Arc::new(LocalFs::new()),
        move |payload| h.emit(payload),
        Accepts::ALL,
        Arc::clone(&host.streams),
    )));
    // A `tt` call still waiting for the program must not hold up the end.
    let close = || {
        host.close();
        listener.borrow_mut().take();
    };
    let h = Arc::clone(&host);
    std::thread::Builder::new()
        .name("tt-bridge".into())
        .spawn(move || h.accept(&bridge))?;
    // Without it (the name is taken) the user types passwords in this shell.
    let _ = super::line::report(login);
    host.announce();

    let shell = login_shell();
    let mut cmd = interactive_shell(&shell, &private, Some(&private));
    cmd.env(SOCKET_VAR, &tt_socket)
        .env(LOGIN_VAR, login.to_string());
    signals.restore_in(&mut cmd);
    hang_up_with_parent(&mut cmd);
    let code = match cmd.spawn() {
        Ok(mut child) => {
            // A shell that is ending needs no `tt` any more, and the folder may not be removed later (see there).
            // The listener first: it would make its socket and folder again.
            let status = supervise_with(&mut child, Role::Shell { switch }, &signals, || {
                close();
                let _ = std::fs::remove_dir_all(dir.path());
            });
            behind.give_back(switch, child.id());
            exit_code(status)
        }
        Err(e) => {
            report_not_started(&shell, &e);
            1
        }
    };
    close();
    Ok(code)
}

fn new_dir() -> io::Result<OwnDir> {
    let mut last = io::Error::from(io::ErrorKind::NotFound);
    for base in FOLDERS {
        match OwnDir::create(base, SHELL_PREFIX) {
            Ok(d) => return Ok(d),
            Err(e) => last = io::Error::new(e.kind(), format!("{base}: {e}")),
        }
    }
    Err(last)
}

/// The shell gets SIGHUP when this process is killed (with su nothing else would end it).
fn hang_up_with_parent(cmd: &mut std::process::Command) {
    let parent = std::process::id();
    // SAFETY: prctl and getppid are async-signal-safe.
    unsafe {
        cmd.pre_exec(move || {
            if libc::prctl(
                libc::PR_SET_PDEATHSIG,
                libc::SIGHUP as libc::c_ulong,
                0,
                0,
                0,
            ) != 0
            {
                return Err(io::Error::last_os_error());
            }
            // It may have died before the line above.
            if libc::getppid() as u32 != parent {
                return Err(io::ErrorKind::NotFound.into());
            }
            Ok(())
        });
    }
}

/// Writes to the terminal of the session, wherever the output of the calling program goes. Gives up when the terminal
/// takes nothing for a while (Ctrl+S), instead of blocking `tt` for good.
fn write_terminal(mut bytes: &[u8]) -> io::Result<()> {
    let mut tty = std::fs::OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
        .open("/dev/tty")?;
    let until = Instant::now() + Duration::from_secs(2);
    while !bytes.is_empty() {
        match tty.write(bytes) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => bytes = &bytes[n..],
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                let left = until.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                let mut p = libc::pollfd {
                    fd: tty.as_raw_fd(),
                    events: libc::POLLOUT,
                    revents: 0,
                };
                // SAFETY: one valid pollfd.
                unsafe { libc::poll(&mut p, 1, left.as_millis() as libc::c_int) };
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// The bridge that is up.
struct Link {
    /// Tells this bridge from the ones before.
    number: u64,
    outbox: Outbox,
    conn: UnixStream,
}

#[derive(Default)]
struct State {
    /// The secret of the latest marker and when it was made; gone after its use.
    secret: Option<(String, Instant)>,
    link: Option<Link>,
    /// Bridges so far.
    links: u64,
    /// Events so far; the ID of the latest one.
    events: u64,
    /// The latest event the program acknowledged.
    acked: u64,
    closing: bool,
}

type WriteMarker = Box<dyn Fn(&[u8]) -> io::Result<()> + Send + Sync>;

/// The bridge side of the helper: markers, secrets, the connection to the program, acknowledged events.
pub(crate) struct Host {
    socket: PathBuf,
    /// Only this user may open a bridge.
    login: u32,
    write_marker: WriteMarker,
    state: Mutex<State>,
    changed: Condvar,
    streams: Arc<Streams>,
    pending: AtomicUsize,
}

impl Host {
    fn new(socket: PathBuf, login: u32, write_marker: WriteMarker) -> Self {
        Self {
            socket,
            login,
            write_marker,
            state: Mutex::default(),
            changed: Condvar::new(),
            streams: Arc::new(Streams::new()),
            pending: AtomicUsize::new(0),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        tangram_base::lock(&self.state)
    }

    /// Waits until `done`, at most `limit`, or until the helper ends.
    fn wait(&self, limit: Duration, done: impl Fn(&State) -> bool) -> MutexGuard<'_, State> {
        let s = self.lock();
        self.changed
            .wait_timeout_while(s, limit, |s| !s.closing && !done(s))
            .unwrap_or_else(|p| p.into_inner())
            .0
    }

    /// Writes a marker with a new secret; the one before is void. `false`: the terminal did not take it.
    fn announce(&self) -> bool {
        let Ok(secret) = random_hex(SECRET_LEN / 2) else {
            return false;
        };
        let ready = Ready {
            socket: self.socket.to_string_lossy().into_owned(),
            uid: euid(),
            secret,
        };
        self.lock().secret = Some((ready.secret.clone(), Instant::now()));
        (self.write_marker)(ready.to_marker().as_bytes()).is_ok()
    }

    /// Hands an event to the program; `true` once the program acknowledged it. Called by one thread only (the one
    /// that serves `tt`). A program that got the event but lost the connection before its acknowledgement arrived
    /// sees it again, with the same ID.
    fn emit(&self, payload: Vec<u8>) -> bool {
        let (event, up) = {
            let mut s = self.lock();
            s.events += 1;
            (s.events, s.link.is_some())
        };
        if up && self.deliver(event, &payload) {
            return true;
        }
        if !self.announce() {
            return false;
        }
        drop(self.wait(BRIDGE_WAIT, |s| s.link.is_some()));
        self.deliver(event, &payload)
    }

    /// Sends the event over the current bridge and waits for the acknowledgement; without one the bridge is dropped.
    fn deliver(&self, event: u64, payload: &[u8]) -> bool {
        let number = {
            let s = self.lock();
            let Some(link) = &s.link else { return false };
            link.outbox.send(Kind::Event, event, payload.to_vec());
            link.number
        };
        let current = |s: &State| s.link.as_ref().is_some_and(|l| l.number == number);
        let mut s = self.wait(ACK_WAIT, |s| s.acked == event || !current(s));
        if s.acked == event {
            return true;
        }
        if current(&s) {
            Self::cut(&mut s);
        }
        false
    }

    /// Ends the current bridge.
    fn cut(s: &mut State) {
        if let Some(l) = s.link.take() {
            let _ = l.conn.shutdown(Shutdown::Both);
        }
    }

    fn close(&self) {
        let mut s = self.lock();
        s.closing = true;
        s.secret = None;
        Self::cut(&mut s);
        drop(s);
        self.changed.notify_all();
    }

    /// The accept loop of the bridge socket (runs until the process ends).
    fn accept(self: &Arc<Self>, listener: &UnixListener) {
        loop {
            let Ok((conn, _)) = listener.accept() else {
                // Out of descriptors, for example: no busy loop.
                std::thread::sleep(Duration::from_millis(200));
                continue;
            };
            if self.pending.fetch_add(1, Ordering::AcqRel) >= MAX_PENDING {
                self.pending.fetch_sub(1, Ordering::AcqRel);
                continue;
            }
            let h = Arc::clone(self);
            let started = std::thread::Builder::new()
                .name("tt-bridge-conn".into())
                .spawn(move || {
                    let ok = h.admit(&conn);
                    h.pending.fetch_sub(1, Ordering::AcqRel);
                    if ok {
                        h.serve(&conn);
                    }
                    let _ = conn.shutdown(Shutdown::Both);
                });
            if started.is_err() {
                self.pending.fetch_sub(1, Ordering::AcqRel);
            }
        }
    }

    /// Whether the other side is the login user and knows the secret, which is used up then.
    fn admit(&self, conn: &UnixStream) -> bool {
        if !peer_cred(conn).is_ok_and(|(uid, _)| uid == self.login) {
            return false;
        }
        let mut got = [0u8; SECRET_LEN];
        let mut r = conn;
        if conn.set_read_timeout(Some(SECRET_WAIT)).is_err() || r.read_exact(&mut got).is_err() {
            return false;
        }
        self.redeem(&got, Instant::now())
    }

    /// Uses the secret up. A wrong one leaves it valid: else a wrong guess could lock the program out.
    fn redeem(&self, got: &[u8], now: Instant) -> bool {
        let mut s = self.lock();
        let Some((want, made)) = &s.secret else {
            return false;
        };
        if now.saturating_duration_since(*made) >= SECRET_LIFE {
            s.secret = None;
            return false;
        }
        let right = want.len() == got.len()
            && want.bytes().zip(got).fold(0u8, |a, (x, y)| a | (x ^ y)) == 0;
        if right {
            s.secret = None;
        }
        right
    }

    /// The helper protocol over an admitted connection, with the rights of this user.
    fn serve(self: &Arc<Self>, conn: &UnixStream) {
        let number = {
            let mut s = self.lock();
            s.links += 1;
            s.links
        };
        let _ = self.speak(conn, number);
        let mut s = self.lock();
        if s.link.as_ref().is_some_and(|l| l.number == number) {
            s.link = None;
        }
        drop(s);
        self.changed.notify_all();
    }

    fn speak(self: &Arc<Self>, conn: &UnixStream, number: u64) -> io::Result<()> {
        // Holds for all handles of the socket; `attach` lifts it when the program has introduced itself.
        conn.set_read_timeout(Some(HANDSHAKE_WAIT))?;
        let mut out = conn.try_clone()?;
        out.write_all(BRIDGE_OK)?;
        let (h, a) = (Arc::clone(self), Arc::clone(self));
        let own = Mutex::new(Some(conn.try_clone()?));
        let bridge = Bridge {
            streams: Arc::clone(&self.streams),
            attach: Arc::new(move |outbox, accepts| {
                let Some(conn) = tangram_base::lock(&own).take() else {
                    return;
                };
                let _ = conn.set_read_timeout(None);
                h.attach(number, outbox, conn, accepts);
            }),
            ack: Arc::new(move |event| a.ack(event)),
        };
        let opts = ServeOptions {
            bridge: Some(bridge),
            ..ServeOptions::run_as()
        };
        serve(
            conn.try_clone()?,
            out,
            Arc::new(LocalFs::new()),
            Arc::new(LocalSystem::new()),
            opts,
        )
        .map_err(|e| io::Error::other(e.to_string()))
    }

    /// The handshake is done: this bridge replaces the one before. A program that does not acknowledge events
    /// gets none (its `tt` calls end with "no longer connected").
    fn attach(&self, number: u64, outbox: Outbox, conn: UnixStream, accepts: &[String]) {
        if !accepts.iter().any(|a| a == caps::SHELL_ACK) {
            return;
        }
        let mut s = self.lock();
        Self::cut(&mut s);
        if s.closing {
            let _ = conn.shutdown(Shutdown::Both);
        } else {
            s.link = Some(Link {
                number,
                outbox,
                conn,
            });
        }
        drop(s);
        self.changed.notify_all();
    }

    fn ack(&self, event: u64) {
        let mut s = self.lock();
        // Late acknowledgements of older events change nothing.
        s.acked = s.acked.max(event.min(s.events));
        drop(s);
        self.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use std::sync::mpsc::{self, Receiver, Sender};
    use tangram_proto::client::{ClientOptions, Connection, EventSink, RemoteFs};
    use tangram_proto::switch::{MARKER, MARKER_END};
    use tangram_proto::{Request, TransportControl, TransportExit};

    /// A program that reads the markers of a host.
    struct Fixture {
        host: Arc<Host>,
        markers: Receiver<Ready>,
        _dir: tangram_testutil::TestDir,
    }

    fn fixture(login: u32) -> Fixture {
        let dir = tangram_testutil::TestDir::new("tt-host");
        let path = dir.path().join("b.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let (tx, markers): (Sender<Ready>, _) = mpsc::channel();
        // The form of the path is checked by `Ready::parse` and has its own tests: here the fields count.
        let write = move |b: &[u8]| {
            let s = std::str::from_utf8(b).unwrap();
            let body = s.strip_prefix(MARKER).unwrap();
            let body = body.strip_suffix(MARKER_END).unwrap();
            let f: Vec<&str> = body.split(';').collect();
            let _ = tx.send(Ready {
                socket: f[1].into(),
                uid: f[2].parse().unwrap(),
                secret: f[3].into(),
            });
            Ok(())
        };
        let host = Arc::new(Host::new(path, login, Box::new(write)));
        let h = Arc::clone(&host);
        std::thread::spawn(move || h.accept(&listener));
        Fixture {
            host,
            markers,
            _dir: dir,
        }
    }

    struct NoControl;
    impl TransportControl for NoControl {
        fn shutdown(&self) {}
        fn exit(&self, _: Duration) -> Option<TransportExit> {
            None
        }
    }

    /// Shows the secret; the connection if it was right.
    fn knock(r: &Ready, secret: &str) -> Option<UnixStream> {
        let mut c = UnixStream::connect(&r.socket).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let _ = c.write_all(secret.as_bytes());
        let mut ok = [0u8; 3];
        (c.read_exact(&mut ok).is_ok() && &ok == BRIDGE_OK).then_some(c)
    }

    /// The program's side of a bridge; events go to `events` unless it hangs (`None`).
    fn program(c: UnixStream, events: Option<Sender<Vec<u8>>>, ack: bool) -> Connection {
        let opts = ClientOptions {
            on_event: Some(EventSink::new(move |b| match &events {
                Some(tx) => {
                    let _ = tx.send(b.to_vec());
                }
                None => std::thread::sleep(Duration::from_secs(4)),
            })),
            accepts: if ack {
                vec![caps::SHELL_ACK.into()]
            } else {
                Vec::new()
            },
            ..ClientOptions::default()
        };
        c.set_read_timeout(None).unwrap();
        Connection::connect_with(c.try_clone().unwrap(), c, opts, &NoControl).unwrap()
    }

    #[test]
    fn a_secret_works_once_and_a_new_marker_voids_the_old_one() {
        let f = fixture(euid());
        f.host.announce();
        let first = f.markers.recv().unwrap();
        f.host.announce();
        let second = f.markers.recv().unwrap();
        assert_ne!(first.secret, second.secret);
        assert_eq!(second.uid, euid());
        assert!(knock(&second, &first.secret).is_none());
        assert!(knock(&second, &"0".repeat(SECRET_LEN)).is_none());
        // Wrong guesses did not void it.
        let c = knock(&second, &second.secret);
        assert!(c.is_some());
        assert!(knock(&second, &second.secret).is_none());
    }

    #[test]
    fn an_unused_secret_expires() {
        let f = fixture(euid());
        f.host.announce();
        let r = f.markers.recv().unwrap();
        let now = Instant::now();
        assert!(!f.host.redeem(r.secret.as_bytes(), now + SECRET_LIFE));
        assert!(!f.host.redeem(r.secret.as_bytes(), now), "gone for good");
    }

    #[test]
    fn another_user_is_turned_away_even_with_the_secret() {
        let f = fixture(euid().wrapping_add(1));
        f.host.announce();
        let r = f.markers.recv().unwrap();
        assert!(knock(&r, &r.secret).is_none());
        assert!(f.host.lock().secret.is_some());
    }

    #[test]
    fn an_event_counts_as_delivered_only_with_its_acknowledgement() {
        let f = fixture(euid());
        f.host.announce();
        let r = f.markers.recv().unwrap();
        // A program that hangs: it takes the event and never answers in time.
        let stuck = program(knock(&r, &r.secret).unwrap(), None, true);
        drop(f.host.wait(Duration::from_secs(5), |s| s.link.is_some()));
        let h = Arc::clone(&f.host);
        let call = std::thread::spawn(move || h.emit(b"event".to_vec()));
        // The helper gives the bridge up and asks for a new one; the same event arrives there.
        let r = f.markers.recv_timeout(Duration::from_secs(10)).unwrap();
        let (tx, events) = mpsc::channel();
        let c = program(knock(&r, &r.secret).unwrap(), Some(tx), true);
        assert_eq!(
            events.recv_timeout(Duration::from_secs(5)).unwrap(),
            b"event"
        );
        assert!(call.join().unwrap());
        // The bridge that stands is used without another marker, with the files of this user.
        assert!(f.host.emit(b"next".to_vec()));
        assert_eq!(
            events.recv_timeout(Duration::from_secs(5)).unwrap(),
            b"next"
        );
        assert!(f.markers.try_recv().is_err());
        use tangram_fs::FileSystem;
        assert!(RemoteFs::new(c.clone()).stat("/").is_ok());
        assert!(c.request(&Request::ShellAck { event: 99 }).is_ok());
        drop(stuck);
    }

    #[test]
    fn a_program_without_acknowledgements_gets_no_events() {
        let f = fixture(euid());
        f.host.announce();
        let r = f.markers.recv().unwrap();
        let (tx, events) = mpsc::channel();
        let c = program(knock(&r, &r.secret).unwrap(), Some(tx), false);
        assert!(c.request(&Request::Ping).is_ok());
        assert!(f.host.lock().link.is_none());
        assert!(events.try_recv().is_err());
    }

    #[test]
    fn the_end_of_the_shell_does_not_wait_for_the_program() {
        let f = fixture(euid());
        let h = Arc::clone(&f.host);
        let call = std::thread::spawn(move || h.emit(b"event".to_vec()));
        f.markers.recv().unwrap();
        let t = Instant::now();
        f.host.close();
        assert!(!call.join().unwrap());
        assert!(t.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn the_longest_wait_fits_into_the_limit_of_tt() {
        assert!(ACK_WAIT + BRIDGE_WAIT + ACK_WAIT < ANSWER_LIMIT);
    }
}
