//! Durable blocks against the real helper and daemon protocol in process (`tangram_helper::serve` with a
//! `FakeDaemon` of echoing shells), with a scripted SSH state.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use std::io::Read;
use std::sync::atomic::AtomicUsize;
use tangram_helper::durable::fake::FakeDaemon;
use tangram_helper::{ServeOptions, SessionSupport, serve};
use tangram_i18n::Lang;
use tangram_proto::ClientOptions;
use tangram_term::{Starter, TestBackend};

struct FakeEnv {
    /// Sessions and uids of the markers of `tt sudo` / `tt su` the blocks reported.
    switched: Mutex<Vec<(String, u32)>>,
    ssh: Mutex<Option<ConnState>>,
    link: Mutex<Option<(Connection, Cut)>>,
    daemon: Arc<FakeDaemon>,
    /// No helper on this connection (not installed: it may still come).
    no_helper: std::sync::atomic::AtomicBool,
    /// The helper cannot come (off, unsupported, failed): `session_link` says this.
    fail: Mutex<Option<SessionLinkError>>,
    connects: AtomicUsize,
    /// When each connect was asked for.
    connect_times: Mutex<Vec<Instant>>,
    /// How often the block asked whether sessions are possible (the question's first look at the helper).
    polls: AtomicUsize,
    /// The helper turns up right after the first look at it (it is being checked at that moment).
    helper_after_first_look: std::sync::atomic::AtomicBool,
    /// Whether the last connect allowed prompts.
    interactive: Mutex<Option<bool>>,
    plain: Mutex<Option<Arc<TestBackend>>>,
    /// Installing the helper was declined or it was removed.
    declined: std::sync::atomic::AtomicBool,
}

type Cut = Arc<Mutex<Option<std::io::PipeWriter>>>;

/// A helper in process; dropping what `Cut` holds ends the connection for the client (as a dropped SSH channel).
fn helper(d: &Arc<FakeDaemon>) -> (Connection, Cut) {
    let (c_read, relay_write) = std::io::pipe().unwrap();
    let (mut relay_read, s_write) = std::io::pipe().unwrap();
    let (s_read, c_write) = std::io::pipe().unwrap();
    let cut: Cut = Arc::new(Mutex::new(Some(relay_write)));
    let c2 = cut.clone();
    std::thread::spawn(move || {
        let mut buf = [0u8; 64 * 1024];
        while let Ok(n) = relay_read.read(&mut buf) {
            if n == 0 {
                break;
            }
            let mut g = lock(&c2);
            let Some(w) = g.as_mut() else { break };
            if std::io::Write::write_all(w, &buf[..n]).is_err() {
                break;
            }
        }
    });
    let sessions = Some(SessionSupport {
        connector: d.clone(),
        daemon_version: None,
        warning: None,
        base_env: Vec::new(),
    });
    std::thread::spawn(move || {
        serve(
            s_read,
            s_write,
            Arc::new(tangram_fs::LocalFs::new()),
            Arc::new(tangram_sys::LocalSystem::new()),
            ServeOptions {
                sessions,
                ..ServeOptions::default()
            },
        )
    });
    (
        Connection::connect(c_read, c_write, ClientOptions::default()).unwrap(),
        cut,
    )
}

impl FakeEnv {
    fn new(no_helper: bool) -> Arc<Self> {
        Arc::new(Self {
            switched: Mutex::default(),
            ssh: Mutex::new(None),
            link: Mutex::new(None),
            daemon: Arc::new(FakeDaemon::new()),
            no_helper: std::sync::atomic::AtomicBool::new(no_helper),
            fail: Mutex::new(None),
            connects: AtomicUsize::new(0),
            connect_times: Mutex::new(Vec::new()),
            polls: AtomicUsize::new(0),
            helper_after_first_look: std::sync::atomic::AtomicBool::new(false),
            interactive: Mutex::new(None),
            plain: Mutex::new(None),
            declined: std::sync::atomic::AtomicBool::new(false),
        })
    }

    /// The connection comes (back): a new helper process.
    fn up(&self) {
        *lock(&self.link) = Some(helper(&self.daemon));
        *lock(&self.ssh) = Some(ConnState::Connected);
    }

    /// The connection drops: the helper ends with it.
    fn down(&self) {
        *lock(&self.ssh) = Some(ConnState::Disconnected(
            DisconnectReason::KeepaliveTimeout {
                after: Duration::from_secs(90),
            },
        ));
        if let Some((_, cut)) = lock(&self.link).take() {
            lock(&cut).take();
        }
    }
}

impl DurableEnv for FakeEnv {
    fn shell_switched(&self, id: &str, ready: tangram_proto::switch::Ready) {
        lock(&self.switched).push((id.to_owned(), ready.uid));
    }
    fn ssh_state(&self) -> Option<ConnState> {
        lock(&self.ssh).clone()
    }
    fn connect(&self, interactive: bool) {
        *lock(&self.interactive) = Some(interactive);
        lock(&self.connect_times).push(Instant::now());
        self.connects.fetch_add(1, Ordering::SeqCst);
    }
    fn session_link(&self, _wait: Duration) -> Result<Connection, SessionLinkError> {
        if let Some(e) = lock(&self.fail).as_ref() {
            return Err(match e {
                SessionLinkError::Helper(s) => SessionLinkError::Helper(s.clone()),
                SessionLinkError::NoSessions => SessionLinkError::NoSessions,
                SessionLinkError::NotStarted => SessionLinkError::NotStarted,
                SessionLinkError::Handshake(t) => SessionLinkError::Handshake(t.clone()),
            });
        }
        if self.no_helper.load(Ordering::SeqCst) {
            return Err(SessionLinkError::Helper(HelperState::NeedsInstall {
                update: false,
            }));
        }
        lock(&self.link)
            .as_ref()
            .map(|l| l.0.clone())
            .ok_or(SessionLinkError::Helper(HelperState::NotConnected))
    }
    fn open_plain(
        &self,
        _size: TermSize,
        _command: Option<String>,
    ) -> Result<Arc<dyn Backend>, TermError> {
        let b = TestBackend::new(false);
        *lock(&self.plain) = Some(Arc::clone(&b));
        Ok(b)
    }
    fn sessions_ready(&self, wait: Duration) -> Result<(), SessionLinkError> {
        let first = self.polls.fetch_add(1, Ordering::SeqCst) == 0;
        let seen = self.session_link(wait).map(|_| ());
        if first && self.helper_after_first_look.load(Ordering::SeqCst) {
            // On the block's own thread: no race with the test thread, however loaded the machine is.
            *lock(&self.link) = Some(helper(&self.daemon));
        }
        seen
    }
    fn install_declined(&self) -> bool {
        self.declined.load(Ordering::SeqCst) && self.no_helper.load(Ordering::SeqCst)
    }
    fn list_sessions(&self, wait: Duration) -> Option<Vec<SessionInfo>> {
        let c = self.session_link(wait).ok()?;
        match c.request_timeout(&Request::SessionList, Duration::from_secs(5)) {
            Ok(Reply::Sessions(l)) => Some(l),
            _ => None,
        }
    }
    fn end_session(&self, id: &str) {
        if let Ok(c) = self.session_link(Duration::from_secs(1)) {
            let _ = c.request_timeout(
                &Request::SessionClose { id: id.to_owned() },
                Duration::from_secs(5),
            );
        }
    }
}

fn cfg(id: Option<String>) -> DurableConfig {
    DurableConfig {
        id,
        orphan_s: Some(86_400),
        env: vec![("TERM".into(), "xterm-256color".into())],
        name: "web".into(),
        interactive: true,
        mode: StartMode::Durable,
        decide_wait: Duration::from_millis(300),
        create_wait: Duration::from_secs(30),
        command: None,
        plain_command: None,
        notes: Vec::new(),
        lookup: false,
        hint: None,
    }
}

struct Block {
    starter: DurableStarter,
    backend: Arc<dyn Backend>,
    out: Arc<Mutex<Vec<u8>>>,
    ended: Arc<std::sync::atomic::AtomicBool>,
}

fn size() -> TermSize {
    TermSize {
        cols: 80,
        rows: 24,
        cell_width: 8,
        cell_height: 16,
    }
}

fn start(env: &Arc<FakeEnv>, id: Option<String>) -> Block {
    start_as(env, id, StartMode::Durable)
}

fn start_as(env: &Arc<FakeEnv>, id: Option<String>, mode: StartMode) -> Block {
    start_with(env, cfg(id), mode)
}

fn start_with(env: &Arc<FakeEnv>, mut c: DurableConfig, mode: StartMode) -> Block {
    c.mode = mode;
    let starter = DurableStarter {
        env: env.clone(),
        cfg: c,
        waker: Arc::new(|| {}),
        current: Arc::default(),
    };
    run_block(starter)
}

/// Starts (or starts again, like Enter after the end) the block of `starter`.
fn run_block(mut starter: DurableStarter) -> Block {
    let backend = starter.start(size()).unwrap();
    let mut r = backend.take_reader().unwrap();
    let out: Arc<Mutex<Vec<u8>>> = Arc::default();
    let ended = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (o, e) = (out.clone(), ended.clone());
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        loop {
            match r.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => lock(&o).extend_from_slice(&buf[..n]),
            }
        }
        e.store(true, Ordering::SeqCst);
    });
    Block {
        starter,
        backend,
        out,
        ended,
    }
}

impl Block {
    fn d(&self) -> Arc<Durable> {
        lock(&self.starter.current).clone().unwrap()
    }
    fn text(&self) -> String {
        String::from_utf8_lossy(&lock(&self.out)).into_owned()
    }
    fn wait_for(&self, what: &str, f: impl Fn(&Block) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while !f(self) {
            assert!(
                Instant::now() < deadline,
                "timeout waiting for {what}: phase {:?}, out {:?}",
                self.d().phase(),
                self.text()
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    fn wait_text(&self, s: &str) {
        self.wait_for(s, |b| b.text().contains(s));
    }
    fn wait_phase(&self, p: impl Fn(&Phase) -> bool) {
        self.wait_for("phase", |b| p(&b.d().phase()));
    }
}

#[test]
fn ids_and_backoff() {
    let a = new_session_id();
    let b = new_session_id();
    assert!(tangram_proto::session::valid_session_id(&a), "{a}");
    assert_ne!(a, b);
    let mut bo = Backoff::default();
    let s: Vec<u64> = (0..8).map(|_| bo.next().as_secs()).collect();
    assert_eq!(s, [1, 2, 4, 8, 16, 30, 30, 30]);
    bo.reset();
    assert_eq!(bo.next().as_secs(), 1);
}

#[test]
fn bar_texts() {
    let now = Instant::now();
    let en = |t: Option<Text>| t.unwrap().resolve_in(Lang::En);
    let de = |t: Option<Text>| t.unwrap().resolve_in(Lang::De);
    let retry = Phase::Disconnected {
        reason: Why::Remote(tangram_proto::RemoteError::Internal("timed out".into())),
        retry_at: Some(now + Duration::from_millis(3500)),
        needs_input: false,
    };
    let t = de(bar_text(&retry, now));
    assert!(
        t.starts_with(
            "Getrennt – verbinde neu … (nächster Versuch in 4 s; Fehler im Helfer (timed out)"
        ),
        "{t}"
    );
    let t = en(bar_text(&retry, now));
    assert!(
        t.starts_with(
            "Disconnected – reconnecting … (next attempt in 4 s; Error in the helper (timed out)"
        ),
        "{t}"
    );
    // The attempt runs once its time has come: no counter standing at 1, the text says so.
    for later in [Duration::ZERO, Duration::from_secs(7)] {
        let t = de(bar_text(&retry, now + Duration::from_millis(3500) + later));
        assert!(t.contains("Versuch läuft") && !t.contains(" in 1 s"), "{t}");
        let t = en(bar_text(&retry, now + Duration::from_millis(3500) + later));
        assert!(t.contains("attempt in progress"), "{t}");
    }
    // Just before it: the last second still counts.
    let t = de(bar_text(&retry, now + Duration::from_millis(3000)));
    assert!(t.contains("nächster Versuch in 1 s"), "{t}");
    let waits = Phase::Disconnected {
        reason: Why::NeedsInput(tangram_ssh::NeedsInput::Password),
        retry_at: None,
        needs_input: true,
    };
    let t = de(bar_text(&waits, now));
    assert!(t.contains("Enter: verbinden"), "{t}");
    let t = en(bar_text(&waits, now));
    assert!(t.contains("Enter: connect"), "{t}");
    // A reason that ends with a full stop does not double it in front of "Enter: ...".
    let stop = Phase::Disconnected {
        reason: Why::SshLost(DisconnectReason::HostKeyNotTrusted {
            host: "u@web".into(),
            fingerprint: "SHA256:x".into(),
        }),
        retry_at: None,
        needs_input: true,
    };
    let t = en(bar_text(&stop, now));
    assert!(t.contains("Connection refused. Enter: connect"), "{t}");
    assert!(!t.contains(".."), "{t}");
    let t = de(bar_text(&stop, now));
    assert!(t.contains("abgelehnt. Enter: verbinden"), "{t}");
    assert!(!t.contains(".."), "{t}");
    // ... and one without a full stop stays as it is.
    let t = en(bar_text(&waits, now));
    assert!(!t.contains(".."), "{t}");
    // The state word is not repeated as the reason ("Disconnected - Disconnected by you").
    let by_you = |reason| {
        bar_text(
            &Phase::Disconnected {
                reason,
                retry_at: None,
                needs_input: true,
            },
            now,
        )
    };
    assert_eq!(
        en(by_you(Why::DetachedByUser)),
        "Disconnected by you. Enter: connect"
    );
    assert_eq!(
        de(by_you(Why::DetachedByUser)),
        "Von dir getrennt. Enter: verbinden"
    );
    assert_eq!(
        en(by_you(Why::Disconnected)),
        "Disconnected. Enter: connect"
    );
    assert_eq!(
        en(by_you(Why::SshLost(DisconnectReason::ByUser))),
        "Disconnected. Enter: connect"
    );
    assert!(bar_text(&Phase::Attached, now).is_none());
    assert!(de(bar_text(&Phase::Lost, now)).contains("verloren"));
    assert!(en(bar_text(&Phase::Lost, now)).contains("lost"));
}

#[test]
fn new_block_creates_a_session_and_survives_a_drop() {
    let env = FakeEnv::new(false);
    env.up();
    let b = start(&env, None);
    b.wait_phase(|p| *p == Phase::Attached);
    let id = b.d().id().expect("id for the spec");
    assert!(b.d().is_live());
    b.backend.write(b"one ").unwrap();
    b.wait_text("one ");

    // The connection drops; output keeps coming on the target.
    env.down();
    b.wait_phase(|p| matches!(p, Phase::Disconnected { .. }));
    let pty = env.daemon.spawner().made()[0].1.clone();
    pty.write_output(b"while-away ");
    // Input while disconnected is dropped, with a hint.
    b.backend.write(b"lost").unwrap();
    assert!(b.d().dropped_recently(Instant::now()));
    let e2 = env.clone();
    b.wait_for("reconnect attempt", move |_| {
        e2.connects.load(Ordering::SeqCst) >= 1
    });

    // Back: reattached from the offset, nothing twice, nothing lost.
    env.up();
    b.d().retry_now(false);
    b.wait_text("while-away ");
    b.wait_phase(|p| *p == Phase::Attached);
    assert_eq!(b.text(), "one while-away ");
    assert_eq!(b.d().id(), Some(id.clone()));
    b.backend.write(b"two").unwrap();
    b.wait_text("two");
    assert!(!b.text().contains("lost"));

    // The block lets go (closed with "Weiterlaufen lassen", program ends): the session stays.
    b.backend.kill();
    b.wait_for("end", |b| b.ended.load(Ordering::SeqCst));
    assert_eq!(env.daemon.table().len(), 1);

    // A restored block attaches to it and replays everything.
    let r = start(&env, Some(id));
    r.wait_text("one while-away two");
    // "Beenden": the session ends on the target.
    r.d().close_session();
    r.wait_for("end", |b| b.ended.load(Ordering::SeqCst));
    assert!(env.daemon.table().is_empty());
}

#[test]
fn markers_of_tt_sudo_are_taken_out_and_reported_only_while_the_block_is_attached() {
    let marker = |uid| {
        tangram_proto::switch::Ready {
            socket: "/tmp/tangram-tts.0123456789abcdef/b.sock".into(),
            uid,
            secret: "a".repeat(64),
        }
        .to_marker()
    };
    let env = FakeEnv::new(false);
    env.up();
    let b = start(&env, None);
    b.wait_phase(|p| *p == Phase::Attached);
    let id = b.d().id().unwrap();
    let pty = env.daemon.spawner().made()[0].1.clone();
    // Cut in the middle.
    let first = marker(1);
    pty.write_output(format!("one {}", &first[..60]).as_bytes());
    b.wait_text("one ");
    pty.write_output(format!("{}two ", &first[60..]).as_bytes());
    b.wait_text("one two ");
    assert_eq!(*lock(&env.switched), [(id.clone(), 1)]);

    // Written while nobody was attached: a replay, like everything a restored block gets first.
    env.down();
    b.wait_phase(|p| matches!(p, Phase::Disconnected { .. }));
    pty.write_output(format!("{}three ", marker(2)).as_bytes());
    env.up();
    b.d().retry_now(false);
    b.wait_text("one two three ");
    pty.write_output(format!("{}four ", marker(3)).as_bytes());
    b.wait_text("one two three four ");
    b.backend.kill();
    b.wait_for("end", |b| b.ended.load(Ordering::SeqCst));
    let restored = start(&env, Some(id.clone()));
    restored.wait_text("one two three four ");
    assert_eq!(*lock(&env.switched), [(id.clone(), 1), (id, 3)]);
    restored.d().close_session();
}

/// A new block of a PuTTY session says first what connecting leaves out; a restored one does not repeat it.
#[test]
fn a_new_block_shows_its_notes_first() {
    let env = FakeEnv::new(false);
    env.up();
    let mut c = cfg(None);
    c.notes = vec![
        Text::data("NOTE-A".to_owned()),
        Text::data("NOTE-B".to_owned()),
    ];
    let b = start_with(&env, c, StartMode::Durable);
    b.wait_phase(|p| *p == Phase::Attached);
    b.backend.write(b"hi").unwrap();
    b.wait_text("hi");
    assert!(
        b.text()
            .starts_with("\x1b[2mNOTE-A\x1b[0m\r\n\x1b[2mNOTE-B\x1b[0m\r\n"),
        "{:?}",
        b.text()
    );
    let id = b.d().id().expect("id");
    b.backend.kill();
    b.wait_for("end", |b| b.ended.load(Ordering::SeqCst));
    let mut c = cfg(Some(id));
    c.notes = vec![Text::data("NOTE-A".to_owned())];
    let r = start_with(&env, c, StartMode::Durable);
    r.wait_text("hi");
    assert!(!r.text().contains("NOTE-A"), "{:?}", r.text());
    r.d().close_session();
    r.wait_for("end", |b| b.ended.load(Ordering::SeqCst));
}

/// A resize while the attach is on its way (sent, `SessionStarted` not back yet) reaches the shell once
/// the block is attached; before, it was only stored and the shell kept the old width.
#[test]
fn a_resize_during_the_attach_reaches_the_shell() {
    let env = FakeEnv::new(false);
    env.up();
    let b = start(&env, None);
    b.wait_phase(|p| *p == Phase::Attached);
    let pty = env.daemon.spawner().made()[0].1.clone();
    env.down();
    b.wait_phase(|p| matches!(p, Phase::Disconnected { .. }));

    // Back, but the helper's answers are held: the attach goes out, `SessionStarted` does not come back.
    env.up();
    let cut = lock(&env.link).as_ref().unwrap().1.clone();
    let hold = lock(&cut);
    b.d().retry_now(false);
    let table = env.daemon.table();
    let deadline = Instant::now() + Duration::from_secs(60);
    while !table.list().first().is_some_and(|s| s.attached) {
        assert!(Instant::now() < deadline, "attach did not arrive");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_ne!(b.d().phase(), Phase::Attached);
    let wider = TermSize {
        cols: 100,
        rows: 30,
        ..size()
    };
    b.backend.resize(wider).unwrap();
    let resized = |p: &tangram_helper::durable::fake::EchoPty| {
        p.log().iter().filter(|l| l.starts_with("resize")).count()
    };
    assert_eq!(resized(&pty), 0, "{:?}", pty.log());
    drop(hold);

    b.wait_phase(|p| *p == Phase::Attached);
    let deadline = Instant::now() + Duration::from_secs(60);
    while !pty.log().contains(&"resize 100x30".to_owned()) {
        assert!(Instant::now() < deadline, "{:?}", pty.log());
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn shell_exit_ends_the_block_with_its_code() {
    let env = FakeEnv::new(false);
    env.up();
    let b = start(&env, None);
    b.wait_phase(|p| *p == Phase::Attached);
    b.backend.write(b"exit 5\n").unwrap();
    b.wait_for("end", |b| b.ended.load(Ordering::SeqCst));
    assert_eq!(b.d().phase(), Phase::Ended);
    assert_eq!(
        b.backend.wait_end(Duration::from_secs(30)).unwrap().code,
        Some(5)
    );
    // Read to the end: the program closed it on the target.
    let deadline = Instant::now() + Duration::from_secs(60);
    while !env.daemon.table().is_empty() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_lost_session_says_so() {
    let env = FakeEnv::new(false);
    env.up();
    let b = start(&env, Some("a".repeat(32)));
    b.wait_for("end", |b| b.ended.load(Ordering::SeqCst));
    assert_eq!(b.d().phase(), Phase::Lost);
    let n = b.backend.wait_end(Duration::from_secs(30)).unwrap();
    assert!(n.notice.unwrap().contains("new shell"));
    assert_eq!(b.d().id(), None);
}

/// A daemon that hangs on CREATE ends the block with a clear message after `create_wait`; it never falls back
/// to a normal shell.
#[test]
fn a_silent_daemon_ends_the_block_with_a_message() {
    let env = FakeEnv::new(false);
    env.up();
    env.daemon.spawner().hang.store(true, Ordering::SeqCst);
    let mut c = cfg(None);
    c.create_wait = Duration::from_millis(300);
    let t = Instant::now();
    let b = run_block(DurableStarter {
        env: env.clone(),
        cfg: c,
        waker: Arc::new(|| {}),
        current: Arc::default(),
    });
    b.wait_for("end", |b| b.ended.load(Ordering::SeqCst));
    assert!(t.elapsed() >= Duration::from_millis(300));
    assert_eq!(b.d().phase(), Phase::Failed(Why::DaemonSilent));
    let n = b.backend.wait_end(Duration::from_secs(30)).unwrap();
    let notice = n.notice.unwrap();
    assert!(
        notice.contains("The session service does not answer."),
        "{notice}"
    );
    assert!(notice.contains("Enter"), "{notice}");
    assert!(lock(&env.plain).is_none(), "no silent normal shell");
    assert_eq!(b.d().id(), None);
    env.daemon.spawner().hang.store(false, Ordering::SeqCst);
}

#[test]
fn start_modes() {
    // (attach, block, setting, helper, run, restored)
    let m = start_mode;
    assert_eq!(
        m(false, None, None, None, false, false),
        Some(StartMode::Ask)
    );
    assert_eq!(
        m(false, None, None, Some(true), false, false),
        Some(StartMode::Ask)
    );
    // The connection's setting, and the block's own choice over it.
    assert_eq!(
        m(false, None, Some(true), None, false, false),
        Some(StartMode::Durable)
    );
    assert_eq!(m(false, None, Some(false), None, false, false), None);
    assert_eq!(
        m(false, Some(true), Some(false), None, false, false),
        Some(StartMode::Durable)
    );
    assert_eq!(m(false, Some(false), Some(true), None, false, false), None);
    // Durable chosen with the helper off: still durable (it says why it cannot run, no silent normal shell).
    assert_eq!(
        m(false, Some(true), None, Some(false), false, false),
        Some(StartMode::Durable)
    );
    // No question: helper off, restored after a restart, command blocks.
    assert_eq!(m(false, None, None, Some(false), false, false), None);
    assert_eq!(m(false, None, None, None, false, true), None);
    assert_eq!(m(false, Some(true), None, None, true, false), None);
    // A session to attach to: attach, without asking.
    assert_eq!(
        m(true, None, Some(false), Some(false), false, true),
        Some(StartMode::Durable)
    );
}

#[test]
fn the_menu_switches_by_the_real_state() {
    // "ausschalten" for every block that is durable by choice, "einschalten" for normal
    // shells (also a fallen-back or chosen one) and for a block that still asks.
    for p in [
        Phase::Starting,
        Phase::Attached,
        Phase::Disconnected {
            reason: Why::Disconnected,
            retry_at: None,
            needs_input: true,
        },
        Phase::Waiting(Why::NotConnected),
        Phase::Failed(Why::DaemonSilent),
        Phase::Ended,
        Phase::Lost,
    ] {
        assert!(durable_on(Some(&p)), "{p:?}");
    }
    for p in [None, Some(Phase::Plain(Why::Chosen)), Some(Phase::Asking)] {
        assert!(!durable_on(p.as_ref()), "{p:?}");
    }
}

#[test]
fn the_question_comes_only_when_a_session_is_possible() {
    // Helper ready: the block asks and starts nothing before the answer.
    let env = FakeEnv::new(false);
    env.up();
    let b = start_as(&env, None, StartMode::Ask);
    b.wait_phase(|p| *p == Phase::Asking);
    assert!(b.d().is_asking());
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(b.d().phase(), Phase::Asking, "waits for the answer");
    assert_eq!(b.d().id(), None);
    assert!(lock(&env.plain).is_none());
    // Typing does not answer (the app takes the keys); it goes nowhere.
    b.backend.write(b"x\r").unwrap();
    assert!(!b.d().dropped_recently(Instant::now()));
    // "Dauerhaft": a durable session.
    b.d().answer(true);
    b.wait_phase(|p| *p == Phase::Attached);
    assert!(b.d().id().is_some());
    assert_eq!(b.d().answered(), Some(true));
    b.d().answer(false);
    assert_eq!(b.d().answered(), Some(true), "only the first answer counts");
    // Without a helper: no question, a normal shell (nothing to choose).
    let env = FakeEnv::new(true);
    env.up();
    let b = start_as(&env, None, StartMode::Ask);
    b.wait_phase(|p| matches!(p, Phase::Plain(_)));
    assert!(lock(&env.plain).is_some());
}

#[test]
fn a_slow_login_does_not_use_up_the_time_to_ask() {
    // The helper's time to decide counts from the connection being up, not from the block's start.
    let env = FakeEnv::new(false);
    *lock(&env.ssh) = Some(ConnState::Connecting);
    env.helper_after_first_look.store(true, Ordering::SeqCst);
    let b = start_as(&env, None, StartMode::Ask);
    std::thread::sleep(Duration::from_millis(600)); // longer than `decide_wait` of `cfg`
    assert_eq!(
        env.polls.load(Ordering::SeqCst),
        0,
        "nothing asked while connecting"
    );
    // Up, but the helper is not there yet for a moment (being checked): it turns up right after the block's first
    // look, so the block must wait for it. Counting from its start it would have decided on that look already.
    *lock(&env.ssh) = Some(ConnState::Connected);
    b.wait_phase(|p| *p == Phase::Asking);
    assert!(lock(&env.plain).is_none());
}

#[test]
fn the_answer_normal_runs_a_plain_shell_and_holds_for_the_next_start() {
    let env = FakeEnv::new(false);
    env.up();
    let b = start_as(&env, None, StartMode::Ask);
    b.wait_phase(|p| *p == Phase::Asking);
    b.d().answer(false);
    b.wait_phase(|p| matches!(p, Phase::Plain(_)));
    assert_eq!(b.d().id(), None);
    let plain = lock(&env.plain).clone().unwrap();
    plain.end(ExitStatus::exited(Some(0)));
    b.wait_for("end", |b| b.ended.load(Ordering::SeqCst));
    // Enter after the end: the same choice, no second question.
    *lock(&env.plain) = None;
    let again = run_block(b.starter);
    again.wait_phase(|p| matches!(p, Phase::Plain(_)));
    assert!(lock(&env.plain).is_some());
}

#[test]
fn explicit_durable_waits_or_ends_with_the_reason() {
    // Not installed yet: the block waits (visibly) and attaches once the helper is there.
    let env = FakeEnv::new(true);
    env.up();
    let b = start(&env, None);
    b.wait_phase(|p| matches!(p, Phase::Waiting(_)));
    let Phase::Waiting(why) = b.d().phase() else {
        unreachable!()
    };
    let text = why.text().resolve_in(Lang::De);
    assert!(text.contains("nicht installiert"), "{text}");
    let text = why.text().resolve_in(Lang::En);
    assert!(text.contains("not installed"), "{text}");
    assert!(bar_text(&b.d().phase(), Instant::now()).is_some());
    std::thread::sleep(Duration::from_millis(1200));
    assert!(matches!(b.d().phase(), Phase::Waiting(_)), "no time limit");
    assert!(lock(&env.plain).is_none());
    env.no_helper.store(false, Ordering::SeqCst);
    assert!(b.d().network_changed(), "the installed helper wakes it");
    b.wait_phase(|p| *p == Phase::Attached);
    // The helper cannot come (off for the connection, unsupported, failed): the reason, no shell.
    for e in [
        SessionLinkError::Helper(HelperState::Off),
        SessionLinkError::NoSessions,
        SessionLinkError::NotStarted,
        SessionLinkError::Handshake(tangram_proto::HandshakeFault::Protocol {
            detail: "broken".into(),
        }),
    ] {
        let env = FakeEnv::new(false);
        env.up();
        let why = Why::Link(e.clone());
        *lock(&env.fail) = Some(e);
        let b = start(&env, None);
        b.wait_for("end", |b| b.ended.load(Ordering::SeqCst));
        assert_eq!(b.d().phase(), Phase::Failed(why.clone()));
        assert!(!why.text().resolve_in(Lang::En).is_empty());
        assert!(
            b.text().is_empty(),
            "the notice comes with the exit: {}",
            b.text()
        );
        assert!(lock(&env.plain).is_none(), "{why:?}");
    }
}

/// After "Hilfsprogramm entfernen" (or "Nicht jetzt") no question to install comes; a block chosen durable
/// must not wait for it forever. It runs a normal shell and says why; while the question is shown it still waits.
#[test]
fn explicit_durable_without_a_pending_install_question_runs_a_normal_shell() {
    let env = FakeEnv::new(true);
    env.up();
    env.declined.store(true, Ordering::SeqCst);
    let b = start(&env, None);
    b.wait_phase(|p| matches!(p, Phase::Plain(_)));
    assert_eq!(b.d().phase(), Phase::Plain(Why::NotInstalled));
    assert_eq!(b.d().id(), None);
    b.wait_text("not durable");
    assert!(lock(&env.plain).is_some());

    // The question is shown: it waits; "Nicht jetzt" (the question goes away) ends the wait with a normal shell.
    let env = FakeEnv::new(true);
    env.up();
    let b = start(&env, None);
    b.wait_phase(|p| matches!(p, Phase::Waiting(_)));
    std::thread::sleep(Duration::from_millis(700));
    assert!(matches!(b.d().phase(), Phase::Waiting(_)));
    env.declined.store(true, Ordering::SeqCst);
    b.wait_phase(|p| matches!(p, Phase::Plain(_)));
    b.wait_text("not durable");

    // A block that has a session never falls back (it shows "getrennt" and waits for the helper).
    let env = FakeEnv::new(true);
    env.up();
    env.declined.store(true, Ordering::SeqCst);
    let b = start(&env, Some("a".repeat(32)));
    std::thread::sleep(Duration::from_millis(300));
    assert!(lock(&env.plain).is_none());
    assert!(!matches!(b.d().phase(), Phase::Plain(_)));
}

/// Enter in a block whose durable session ended starts durable again (the earlier answer holds); without
/// the helper and its question it is a normal shell, not an endless wait.
#[test]
fn enter_after_the_end_without_helper_runs_a_normal_shell() {
    let env = FakeEnv::new(false);
    env.up();
    let mut b = start(&env, None);
    b.wait_phase(|p| *p == Phase::Attached);
    b.d().close_session();
    b.wait_for("end", |b| b.ended.load(Ordering::SeqCst));
    env.no_helper.store(true, Ordering::SeqCst);
    env.declined.store(true, Ordering::SeqCst);
    let starter = std::mem::replace(
        &mut b.starter,
        DurableStarter {
            env: env.clone(),
            cfg: cfg(None),
            waker: Arc::new(|| {}),
            current: Arc::default(),
        },
    );
    let again = run_block(starter);
    again.wait_phase(|p| matches!(p, Phase::Plain(_)));
    again.wait_text("not durable");
}

#[test]
fn without_helper_a_normal_shell_runs() {
    // Only when the block would ask; an explicit choice waits instead (see above).
    let env = FakeEnv::new(true);
    env.up();
    let b = start_as(&env, None, StartMode::Ask);
    b.wait_phase(|p| matches!(p, Phase::Plain(_)));
    assert_eq!(b.d().id(), None);
    assert!(!b.d().is_live());
    let plain = lock(&env.plain).clone().unwrap();
    plain.output(b"plain prompt$ ");
    b.wait_text("plain prompt$ ");
    b.backend.write(b"ls\r").unwrap();
    assert_eq!(plain.take_written(), b"ls\r");
    plain.end(ExitStatus::exited(Some(0)));
    b.wait_for("end", |b| b.ended.load(Ordering::SeqCst));
}

#[test]
fn a_restored_block_never_falls_back_and_waits_for_enter_when_input_is_needed() {
    let env = FakeEnv::new(false);
    *lock(&env.ssh) = Some(ConnState::NeedsInput(tangram_ssh::NeedsInput::Password));
    let b = start(&env, Some("b".repeat(32)));
    b.wait_phase(|p| {
        matches!(
            p,
            Phase::Disconnected {
                needs_input: true,
                ..
            }
        )
    });
    assert!(lock(&env.plain).is_none());
    b.backend.kill();
    b.wait_for("end", |b| b.ended.load(Ordering::SeqCst));
}

#[test]
fn logind_warning_is_explained() {
    let d = Durable::new(None, None, size(), Arc::new(|| {}));
    assert!(d.warning().is_none());
    lock(&d.st).warning = Some(tangram_proto::session::WARN_KILL_USER_PROCESSES.into());
    let w = d.warning().unwrap();
    assert!(w.resolve_in(Lang::De).contains("KillUserProcesses=yes"));
    assert!(w.resolve_in(Lang::En).contains("KillUserProcesses=yes"));
    assert!(w.resolve_in(Lang::En).contains("administrator"));
    lock(&d.st).warning = Some("WARN_FUTURE".into());
    let w = d.warning().unwrap();
    assert!(w.resolve_in(Lang::En).contains("WARN_FUTURE"));
}

#[test]
fn ending_the_session_in_a_block_that_stays_says_so() {
    let env = FakeEnv::new(false);
    env.up();
    let b = start(&env, None);
    b.wait_phase(|p| *p == Phase::Attached);
    b.d().close_session();
    b.wait_for("end", |b| b.ended.load(Ordering::SeqCst));
    assert_eq!(b.d().phase(), Phase::Ended);
    assert_eq!(b.d().id(), None);
    let st = b.backend.wait_end(Duration::from_secs(30)).unwrap();
    assert!(st.notice.unwrap().contains("Session ended"));
    assert!(env.daemon.table().is_empty());
}

/// "Trennen" of one block detaches it from its session (the session keeps running) and waits for the
/// user; "Neu verbinden" attaches to the same session again and replays what came meanwhile.
#[test]
fn the_user_detaches_a_block_and_attaches_it_again() {
    let env = FakeEnv::new(false);
    env.up();
    let b = start(&env, None);
    b.wait_phase(|p| *p == Phase::Attached);
    let id = b.d().id().expect("id");
    b.backend.write(b"one ").unwrap();
    b.wait_text("one ");

    assert!(b.d().is_attached());
    b.d().detach_by_user();
    b.wait_phase(|p| {
        matches!(
            p,
            Phase::Disconnected {
                retry_at: None,
                needs_input: true,
                ..
            }
        )
    });
    // The session runs on; the block does not attach by itself.
    assert!(!b.d().is_attached());
    assert!(b.d().is_live());
    assert_eq!(env.daemon.table().len(), 1);
    let pty = env.daemon.spawner().made()[0].1.clone();
    pty.write_output(b"while-away ");
    std::thread::sleep(Duration::from_millis(300));
    assert!(matches!(b.d().phase(), Phase::Disconnected { .. }));
    assert_eq!(b.text(), "one ");

    b.d().reconnect();
    b.wait_text("while-away ");
    b.wait_phase(|p| *p == Phase::Attached);
    assert_eq!(b.text(), "one while-away ");
    assert_eq!(b.d().id(), Some(id));

    // "Neu verbinden" of an attached block: detaches and attaches again, nothing twice.
    b.d().reconnect();
    pty.write_output(b"more ");
    b.wait_text("more ");
    b.wait_phase(|p| *p == Phase::Attached);
    assert_eq!(b.text(), "one while-away more ");
}

/// Back from sleep or a new network, a block waiting for its next automatic attempt tries at once and
/// starts its backoff again; a block that waits for the user is left alone.
#[test]
fn system_events_end_the_backoff_wait() {
    let env = FakeEnv::new(false);
    env.up();
    let b = start(&env, None);
    b.wait_phase(|p| *p == Phase::Attached);
    env.down();
    // Wait until the next attempt is more than 1.5 s away (backoff 2 s or more).
    let scheduled: Mutex<Option<Instant>> = Mutex::new(None);
    b.wait_for("a long backoff", |b| match b.d().phase() {
        Phase::Disconnected {
            retry_at: Some(t),
            needs_input: false,
            ..
        } if t.saturating_duration_since(Instant::now()) > Duration::from_millis(1500) => {
            *lock(&scheduled) = Some(t);
            true
        }
        _ => false,
    });
    let scheduled = lock(&scheduled).unwrap_or_else(Instant::now);
    let before = env.connects.load(Ordering::SeqCst);
    // The injected event reaches the blocks the way the program passes it on each frame.
    let events = crate::sysevents::SystemEvents::for_test();
    events.inject(crate::sysevents::SystemEvent::Resumed);
    let woken = crate::durable::on_system_event(events.take(), [b.d()].into_iter());
    assert_eq!(woken, 1, "a waiting block is woken");
    b.wait_for("an attempt now", |_| {
        env.connects.load(Ordering::SeqCst) > before
    });
    // The attempt was made when the event came, long before the backoff was due (judged by when the attempt was
    // asked for, not by when this thread got to look: a loaded machine delays only the looking).
    let attempt = lock(&env.connect_times).last().copied();
    assert!(
        attempt.is_some_and(|t| t < scheduled),
        "attempt {attempt:?}, due {scheduled:?}"
    );
    // The backoff starts again: the next attempt is about 1 s away.
    b.wait_for("a short backoff", |b| match b.d().phase() {
        Phase::Disconnected {
            retry_at: Some(t), ..
        } => t.saturating_duration_since(Instant::now()) <= Duration::from_millis(1100),
        _ => false,
    });

    // Disconnected by the user: waits for Enter, a system event does nothing.
    *lock(&env.ssh) = Some(ConnState::Disconnected(DisconnectReason::ByUser));
    b.wait_phase(|p| {
        matches!(
            p,
            Phase::Disconnected {
                needs_input: true,
                ..
            }
        )
    });
    let n = env.connects.load(Ordering::SeqCst);
    assert!(!b.d().network_changed());
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        env.connects.load(Ordering::SeqCst),
        n,
        "no attempt without the user"
    );

    // Back: attached again, and an attached block is not touched.
    env.up();
    b.d().retry_now(false);
    b.wait_phase(|p| *p == Phase::Attached);
    assert!(!b.d().network_changed());
    assert_eq!(
        crate::durable::on_system_event(None, [b.d()].into_iter()),
        0
    );
    b.backend.kill();
}

fn changed_key() -> ConnState {
    ConnState::Disconnected(DisconnectReason::HostKeyChanged(Box::new(
        tangram_ssh::HostKeyMismatch {
            host: "u@web".into(),
            lookup_name: "web".into(),
            key_type: "ssh-ed25519".into(),
            new_fingerprint: "SHA256:new".into(),
            old_fingerprint: "SHA256:old".into(),
            old_key_openssh: "ssh-ed25519 AAAA".into(),
            file: std::path::PathBuf::from("kh"),
            line: 7,
            read_only: false,
            record_in: None,
            hash_known_hosts: false,
        },
    )))
}

fn revoked_key() -> ConnState {
    ConnState::Disconnected(DisconnectReason::HostKeyRevoked {
        host: "u@web".into(),
        fingerprint: "SHA256:rev".into(),
        file: std::path::PathBuf::from("kh"),
        line: 3,
    })
}

fn untrusted_key() -> ConnState {
    ConnState::Disconnected(DisconnectReason::HostKeyNotTrusted {
        host: "u@web".into(),
        fingerprint: "SHA256:new".into(),
    })
}

/// Which SSH states wait for the user and which are tried again by themselves.
#[test]
fn a_changed_host_key_waits_for_the_user() {
    assert!(waits_for_user(&changed_key()));
    assert!(waits_for_user(&revoked_key()));
    assert!(waits_for_user(&untrusted_key()));
    assert!(waits_for_user(&ConnState::NeedsInput(
        tangram_ssh::NeedsInput::Password
    )));
    assert!(waits_for_user(&ConnState::Disconnected(
        DisconnectReason::ByUser
    )));
    for s in [
        ConnState::Disconnected(DisconnectReason::KeepaliveTimeout {
            after: Duration::from_secs(90),
        }),
        ConnState::Connected,
        ConnState::Connecting,
    ] {
        assert!(!waits_for_user(&s), "{s:?}");
    }
}

/// A durable block whose host key changed while it was away does not try again every few seconds: it shows the
/// reason and waits for Enter, which connects with prompts (the dialog comes then).
#[test]
fn a_changed_host_key_is_not_tried_again_by_itself() {
    let env = FakeEnv::new(false);
    env.up();
    let b = start(&env, None);
    b.wait_phase(|p| *p == Phase::Attached);
    env.down();
    *lock(&env.ssh) = Some(changed_key());
    b.wait_phase(|p| {
        matches!(
            p,
            Phase::Disconnected {
                reason: Why::SshLost(DisconnectReason::HostKeyChanged(_)),
                retry_at: None,
                needs_input: true,
            }
        )
    });
    let n = env.connects.load(Ordering::SeqCst);
    // Neither time nor a system event starts an attempt.
    std::thread::sleep(Duration::from_millis(1500));
    assert!(!b.d().network_changed());
    std::thread::sleep(Duration::from_millis(1000));
    assert_eq!(
        env.connects.load(Ordering::SeqCst),
        n,
        "no attempt without the user"
    );
    // Enter: one attempt with prompts.
    b.d().retry_now(true);
    b.wait_for("an attempt", |_| env.connects.load(Ordering::SeqCst) > n);
    assert_eq!(*lock(&env.interactive), Some(true));
    b.backend.kill();
    b.wait_for("end", |b| b.ended.load(Ordering::SeqCst));
}

/// Revoked and untrusted host keys: no attempt by itself (time, system event), Enter connects with prompts.
#[test]
fn a_revoked_or_untrusted_host_key_is_not_tried_again_by_itself() {
    for (state, revoked) in [(revoked_key(), true), (untrusted_key(), false)] {
        let env = FakeEnv::new(false);
        env.up();
        let b = start(&env, None);
        b.wait_phase(|p| *p == Phase::Attached);
        env.down();
        *lock(&env.ssh) = Some(state);
        b.wait_phase(|p| match p {
            Phase::Disconnected {
                reason: Why::SshLost(r),
                retry_at: None,
                needs_input: true,
            } => match r {
                DisconnectReason::HostKeyRevoked { .. } => revoked,
                DisconnectReason::HostKeyNotTrusted { .. } => !revoked,
                _ => false,
            },
            _ => false,
        });
        let n = env.connects.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(1500));
        assert!(!b.d().network_changed());
        assert_eq!(
            crate::durable::on_system_event(None, [b.d()].into_iter()),
            0
        );
        std::thread::sleep(Duration::from_millis(1000));
        assert_eq!(
            env.connects.load(Ordering::SeqCst),
            n,
            "no attempt without the user"
        );
        b.d().retry_now(true);
        b.wait_for("an attempt", |_| env.connects.load(Ordering::SeqCst) > n);
        assert_eq!(*lock(&env.interactive), Some(true));
        b.backend.kill();
        b.wait_for("end", |b| b.ended.load(Ordering::SeqCst));
    }
}

/// Enter connects with prompts; the automatic attempts after it do not (no dialog out of the blue).
#[test]
fn automatic_attempts_after_enter_do_not_ask() {
    let env = FakeEnv::new(false);
    env.up();
    let b = start(&env, None);
    b.wait_phase(|p| *p == Phase::Attached);
    env.down();
    *lock(&env.ssh) = Some(untrusted_key());
    b.wait_phase(|p| {
        matches!(
            p,
            Phase::Disconnected {
                needs_input: true,
                ..
            }
        )
    });
    let n = env.connects.load(Ordering::SeqCst);
    *lock(&env.ssh) = Some(ConnState::Connecting);
    b.d().retry_now(true);
    b.wait_for("the Enter attempt", |_| {
        env.connects.load(Ordering::SeqCst) > n
    });
    assert_eq!(*lock(&env.interactive), Some(true));
    // The connection came up and dropped again: the next attempt is automatic.
    *lock(&env.ssh) = Some(ConnState::Disconnected(
        DisconnectReason::KeepaliveTimeout {
            after: Duration::from_secs(90),
        },
    ));
    b.wait_for("an automatic attempt", |_| {
        env.connects.load(Ordering::SeqCst) > n + 1
    });
    assert_eq!(*lock(&env.interactive), Some(false));
    b.backend.kill();
    b.wait_for("end", |b| b.ended.load(Ordering::SeqCst));
}

fn drop_then_automatic_attempt_does_not_ask(env: &FakeEnv, b: &Block) {
    env.down();
    b.wait_for("an automatic attempt", |_| {
        env.connects.load(Ordering::SeqCst) > 0
    });
    assert_eq!(*lock(&env.interactive), Some(false));
}

/// Enter while SSH stands (after "Abgedockt") connects nothing; a drop hours later must not ask.
#[test]
fn enter_after_detaching_does_not_make_later_automatic_attempts_ask() {
    let env = FakeEnv::new(false);
    env.up();
    let b = start(&env, None);
    b.wait_phase(|p| *p == Phase::Attached);
    b.d().detach_by_user();
    b.wait_phase(|p| {
        matches!(
            p,
            Phase::Disconnected {
                needs_input: true,
                ..
            }
        )
    });
    b.d().reconnect();
    b.wait_phase(|p| *p == Phase::Attached);
    assert_eq!(env.connects.load(Ordering::SeqCst), 0, "SSH stood");
    drop_then_automatic_attempt_does_not_ask(&env, &b);
    b.backend.kill();
}

/// The same after an error of the helper link with SSH up.
#[test]
fn enter_after_a_helper_error_does_not_make_later_automatic_attempts_ask() {
    let env = FakeEnv::new(false);
    env.up();
    let b = start(&env, None);
    b.wait_phase(|p| *p == Phase::Attached);
    // The helper link breaks, SSH stays up: the block waits for its next automatic attempt.
    if let Some((_, cut)) = lock(&env.link).take() {
        lock(&cut).take();
    }
    b.wait_phase(|p| matches!(p, Phase::Disconnected { .. }));
    b.d().retry_now(true);
    std::thread::sleep(Duration::from_millis(200));
    env.up();
    b.d().retry_now(true);
    b.wait_phase(|p| *p == Phase::Attached);
    assert_eq!(env.connects.load(Ordering::SeqCst), 0, "SSH stood");
    drop_then_automatic_attempt_does_not_ask(&env, &b);
    b.backend.kill();
}

/// A block that looks for free sessions first (`lookup`), with a remembered one (`hint`).
fn start_looking(env: &Arc<FakeEnv>, hint: Option<&str>) -> Block {
    let mut c = cfg(None);
    c.lookup = true;
    c.hint = hint.map(Into::into);
    start_with(env, c, StartMode::Durable)
}

/// A block that made a session, wrote `text` into it and let go (closed with "Keep running"): its session ID.
fn left_running(env: &Arc<FakeEnv>, text: &str) -> String {
    let b = start(env, None);
    b.wait_phase(|p| *p == Phase::Attached);
    b.backend.write(text.as_bytes()).unwrap();
    b.wait_text(text);
    let id = b.d().id().unwrap();
    b.backend.kill();
    b.wait_for("detached", |_| {
        env.list_sessions(Duration::from_secs(1))
            .is_some_and(|l| l.iter().any(|s| s.id == id && !s.attached))
    });
    id
}

fn wait_offer(b: &Block) -> crate::durable_pick::Offer {
    b.wait_for("offer", |b| b.d().offer().is_some());
    b.d().offer().unwrap()
}

#[test]
fn a_free_session_is_offered_and_taken_up_with_its_output() {
    let env = FakeEnv::new(false);
    env.up();
    let id = left_running(&env, "before ");
    let b = start_looking(&env, Some(&id));
    let offer = wait_offer(&b);
    assert_eq!(offer.hint.as_deref(), Some(id.as_str()));
    assert!(b.d().awaits_hint());
    assert_eq!(offer.list.len(), 1);
    b.d().pick(Pick::Take(id.clone()));
    b.wait_phase(|p| *p == Phase::Attached);
    // The same session, its earlier output replayed; no new session was made.
    assert_eq!(b.d().id().as_deref(), Some(id.as_str()));
    b.wait_text("before ");
    assert_eq!(env.daemon.spawner().made().len(), 1);
    assert!(!b.d().awaits_hint());
}

#[test]
fn without_free_sessions_nothing_is_offered() {
    let env = FakeEnv::new(false);
    env.up();
    let b = start_looking(&env, None);
    b.wait_phase(|p| *p == Phase::Attached);
    assert!(b.d().offer().is_none());
    assert_eq!(env.daemon.spawner().made().len(), 1);
}

#[test]
fn the_list_can_end_a_session_make_a_new_one_or_leave_the_block_unconnected() {
    let env = FakeEnv::new(false);
    env.up();
    let first = left_running(&env, "a ");
    let _second = left_running(&env, "b ");
    let b = start_looking(&env, None);
    let offer = wait_offer(&b);
    assert_eq!(offer.list.len(), 2);
    b.d().show_choice();
    assert_eq!(b.d().phase(), Phase::Choosing);
    // "End session": asked again, the list stays (even with one left).
    b.d().pick(Pick::Close(first.clone()));
    b.wait_for("list again", |b| {
        b.d().offer().is_some_and(|o| o.keep && o.list.len() == 1)
    });
    // "New session".
    b.d().pick(Pick::New);
    b.wait_phase(|p| *p == Phase::Attached);
    assert_eq!(env.daemon.spawner().made().len(), 3);

    // Esc: not connected, nothing started.
    let c = start_looking(&env, None);
    wait_offer(&c);
    c.d().pick(Pick::Cancel);
    c.wait_for("end", |c| c.ended.load(Ordering::SeqCst));
    assert!(c.d().id().is_none());
    assert_eq!(env.daemon.spawner().made().len(), 3);
}

/// What programs ask the terminal: device attributes, cursor position, colours, text area, a mode.
const QUERIES: &[u8] = b"\x1b[c\x1b[>c\x1b[6n\x1b[5n\x1b]10;?\x07\x1b]11;?\x07\x1b[14t\x1b[?2004$p";

/// The block with the real emulator, as in the program.
fn terminal(env: &Arc<FakeEnv>, id: Option<String>) -> tangram_term::Terminal {
    let starter = DurableStarter {
        env: env.clone(),
        cfg: cfg(id),
        waker: Arc::new(|| {}),
        current: Arc::default(),
    };
    tangram_term::Terminal::with_backend(
        starter,
        size(),
        tangram_term::TermOptions::default(),
        Arc::new(|| {}),
        &tangram_term::History::default(),
    )
    .unwrap()
}

fn until(what: &str, f: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !f() {
        assert!(Instant::now() < deadline, "timeout waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn shows(t: &tangram_term::Terminal, text: &str) {
    until(text, || t.export_text(1000).contains(text));
}

/// Queries in the replayed output are old; answers would end up in the shell's input line.
#[test]
fn replayed_queries_are_not_answered_and_live_ones_are() {
    let env = FakeEnv::new(false);
    env.up();
    let id = left_running(&env, "$ ");
    let pty = env.daemon.spawner().made()[0].1.clone();
    let before = pty.typed();
    pty.write_output(QUERIES);
    pty.write_output(b"replayed");

    // The program was restarted: the whole ring is replayed.
    let t = terminal(&env, Some(id));
    shows(&t, "replayed");
    // Answers leave in order, so the one to a live query shows that none went before it.
    pty.write_output(b"\r\x1b[6n");
    until("answer", || pty.typed().len() > before.len());
    let mut want = before;
    want.extend_from_slice(b"\x1b[1;1R");
    assert_eq!(
        pty.typed().escape_ascii().to_string(),
        want.escape_ascii().to_string()
    );

    // The connection drops and comes back in the same run: only what was missed is replayed.
    env.down();
    until("drop", || {
        !env.daemon.table().list().iter().any(|s| s.attached)
    });
    pty.write_output(QUERIES);
    pty.write_output(b"missed");
    env.up();
    shows(&t, "missed");
    pty.write_output(b"\r\n\x1b[6n");
    until("answer", || pty.typed().len() > want.len());
    want.extend_from_slice(b"\x1b[2;1R");
    assert_eq!(
        pty.typed().escape_ascii().to_string(),
        want.escape_ascii().to_string()
    );
}

/// What a new shell asks before the block is attached to its session is no replay: it waits for the answer.
#[test]
fn a_new_shell_gets_the_answers_to_its_first_queries() {
    let env = FakeEnv::new(false);
    *lock(&env.daemon.spawner().greeting) = b"\x1b[6n".to_vec();
    env.up();
    let _t = terminal(&env, None);
    until("shell", || !env.daemon.spawner().made().is_empty());
    let pty = env.daemon.spawner().made()[0].1.clone();
    until("answer", || pty.typed() == b"\x1b[1;1R");
}
