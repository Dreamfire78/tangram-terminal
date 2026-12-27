//! `Helpers` against a scripted target: the fake answers the probe and the install script like the real
//! scripts would (from the values in the command), and starts an in-process `tangram-helper` over pipes.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{Cursor, PipeWriter, Read, Write};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use tangram_remote::exec::{Channel, ChannelEnd, Exec, Exit, Io};
use tangram_remote::{
    Catalog, HelperBinary, HelperDir, HelperEvent, HelperFailure, HelperPolicy, HelperState,
    Helpers, InstallError, InstallPolicy, NoticeKind, Options, UpdatePolicy, script, sha256_hex,
};

/// The install failure a test expects: the script stage that failed.
enum Want {
    Stage(u32),
}

impl Want {
    fn matches(&self, f: &HelperFailure) -> bool {
        match (self, f) {
            (
                Want::Stage(c),
                HelperFailure::Install {
                    error: InstallError::Stage { code, .. },
                    ..
                },
            ) => code == c,
            _ => false,
        }
    }
}
use tangram_ssh::ConnectionKey;

// ----- the fake target ------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fail {
    /// `df` says there is no room.
    NoSpace,
    /// The upload arrives changed.
    Corrupt,
    /// The home is mounted `noexec`.
    NoExec,
}

#[derive(Default)]
struct Target {
    os: String,
    arch: String,
    sha_tool: bool,
    installed: Option<Vec<u8>>,
    mark: Option<String>,
    fail: Option<Fail>,
    probes: usize,
    installs: usize,
    starts: usize,
    /// Times an uploaded file was executed (`--version`).
    executed: usize,
    /// Kill switches of running helpers.
    running: Vec<Arc<FakeChannel>>,
    /// Payloads of `EVENT` messages a scripted helper sends right after the handshake (empty: the real helper).
    events: Vec<Vec<u8>>,
    /// Generations of session daemons that listen on the target.
    daemons: Vec<u16>,
    /// Durable sessions of the started helpers (an in-process daemon).
    sessions: Option<Arc<tangram_helper::durable::fake::FakeDaemon>>,
    /// What waits behind the bridges of `tt sudo` / `tt su`, in the order they are opened.
    bridges: Vec<FakeBridge>,
    bridge_commands: Vec<String>,
    /// Running bridges.
    bridged: Vec<Arc<FakeChannel>>,
    /// IDs of the events the program acknowledged over bridges.
    acks: Arc<Mutex<Vec<u64>>>,
    /// Removal scripts run and the exit code they answer with.
    removals: Vec<String>,
    remove_exit: u32,
}

/// The helper of a shell of another user: the line in front of the protocol, and events with their IDs.
#[derive(Clone)]
struct FakeBridge {
    line: &'static str,
    events: Vec<(u64, Vec<u8>)>,
}

#[derive(Default)]
struct ChanState {
    exit: Option<Exit>,
    stderr: String,
}

#[derive(Default)]
struct FakeChannel {
    io: Mutex<Option<Io>>,
    st: Mutex<ChanState>,
    cv: Condvar,
    kill: Mutex<Option<Arc<Mutex<Option<PipeWriter>>>>>,
}

impl FakeChannel {
    fn end(&self, exit: Exit, stderr: &str) {
        let mut s = self.st.lock().unwrap();
        if s.exit.is_none() {
            s.exit = Some(exit);
            s.stderr = stderr.into();
        }
        self.cv.notify_all();
    }

    /// The helper process dies: its output ends and the channel reports the signal.
    fn crash(&self) {
        self.leave(Exit::Other(ChannelEnd::Signal("SEGV".into())));
    }

    /// The process ends with `exit`, its output too.
    fn leave(&self, exit: Exit) {
        if let Some(k) = self.kill.lock().unwrap().take() {
            k.lock().unwrap().take();
        }
        self.end(exit, "");
    }
}

impl Channel for FakeChannel {
    fn take_io(&self) -> Option<Io> {
        self.io.lock().unwrap().take()
    }

    fn close(&self) {
        if let Some(k) = self.kill.lock().unwrap().take() {
            k.lock().unwrap().take();
        }
        self.end(Exit::Other(ChannelEnd::Closed), "");
    }

    fn wait_exit(&self, timeout: Duration) -> Option<Exit> {
        let deadline = Instant::now() + timeout;
        let mut s = self.st.lock().unwrap();
        loop {
            if let Some(e) = &s.exit {
                return Some(e.clone());
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            s = self.cv.wait_timeout(s, left).unwrap().0;
        }
    }

    fn stderr(&self) -> String {
        self.st.lock().unwrap().stderr.clone()
    }
}

struct FakeExec {
    target: Arc<Mutex<Target>>,
}

/// The value after `marker` up to the next `"`.
fn after<'a>(cmd: &'a str, marker: &str) -> &'a str {
    let i = cmd
        .find(marker)
        .unwrap_or_else(|| panic!("{marker} in {cmd}"))
        + marker.len();
    let rest = &cmd[i..];
    &rest[..rest.find('"').unwrap()]
}

/// Writer of the install command's stdin: on end of input it runs the script's stages.
struct Upload {
    data: Vec<u8>,
    target: Arc<Mutex<Target>>,
    sha: String,
    size: u64,
    version: String,
    /// Session generation of the uploaded helper (the script's daemon check).
    generation: u16,
    out: Option<PipeWriter>,
    chan: Arc<FakeChannel>,
}

impl Write for Upload {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.data.extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Drop for Upload {
    fn drop(&mut self) {
        let mut t = self.target.lock().unwrap();
        t.installs += 1;
        let (code, line) = (|| {
            if let Some(g) = t.daemons.iter().find(|g| **g != self.generation) {
                return (
                    32,
                    format!(
                        "TANGRAM-INSTALL busy {g}
"
                    ),
                );
            }
            if t.fail == Some(Fail::NoSpace) {
                return (25, String::new());
            }
            let mut got = std::mem::take(&mut self.data);
            if t.fail == Some(Fail::Corrupt) && !got.is_empty() {
                got[0] ^= 0xff;
            }
            if got.len() as u64 != self.size {
                return (26, String::new());
            }
            let method = if t.sha_tool {
                if sha256_hex(&got) != self.sha {
                    return (27, String::new());
                }
                "sha256"
            } else {
                "size"
            };
            if t.fail == Some(Fail::NoExec) {
                return (29, String::new());
            }
            t.executed += 1;
            // The helper's `--version`: the fake's binaries are their version line.
            if got != self.version.as_bytes() && !got.starts_with(b"helper") {
                return (30, String::new());
            }
            t.installed = Some(got);
            t.mark = Some(self.sha.clone());
            (0, format!("TANGRAM-INSTALL ok {method}\n"))
        })();
        drop(t);
        if let Some(mut o) = self.out.take() {
            let _ = o.write_all(line.as_bytes());
        }
        self.chan.end(Exit::Code(code), "");
    }
}

impl Exec for FakeExec {
    fn exec(&self, _key: &ConnectionKey, cmd: &str) -> Arc<dyn Channel> {
        let chan = Arc::new(FakeChannel::default());
        let mut t = self.target.lock().unwrap();
        if cmd.contains("TANGRAM-PROBE") {
            t.probes += 1;
            let mut out = format!(
                "motd line\nTANGRAM-PROBE os {}\nTANGRAM-PROBE arch {}\n",
                t.os, t.arch
            );
            if let Some(b) = &t.installed {
                out += &format!("TANGRAM-PROBE size {}\n", b.len());
                let sha = if t.sha_tool {
                    sha256_hex(b)
                } else {
                    String::new()
                };
                out += &format!("TANGRAM-PROBE sha256 {sha}\n");
                if let Some(m) = &t.mark {
                    out += &format!("TANGRAM-PROBE mark {m}  tangram-helper\n");
                }
                out += "TANGRAM-PROBE exec yes\n";
            }
            for g in &t.daemons {
                out += &format!("TANGRAM-PROBE daemon {g}\n");
            }
            out += "TANGRAM-PROBE end\n";
            *chan.io.lock().unwrap() = Some((
                Box::new(Cursor::new(out.into_bytes())),
                Box::new(std::io::sink()),
            ));
            chan.end(Exit::Code(0), "");
        } else if cmd.contains("TANGRAM-INSTALL") {
            let (r, w) = std::io::pipe().unwrap();
            let up = Upload {
                data: Vec::new(),
                target: Arc::clone(&self.target),
                sha: after(cmd, "if [ \"$s\" = \"").to_owned(),
                size: after(cmd, "if [ \"$((n+0))\" = \"").parse().unwrap(),
                version: after(cmd, "if [ \"$v\" = \"").to_owned(),
                generation: after(cmd, "if [ \"$g\" = \"").parse().unwrap(),
                out: Some(w),
                chan: Arc::clone(&chan),
            };
            *chan.io.lock().unwrap() = Some((Box::new(r), Box::new(up)));
        } else if cmd.contains("TANGRAM-REMOVE") {
            t.removals.push(cmd.to_owned());
            let code = t.remove_exit;
            if code == 0 {
                t.installed = None;
                t.mark = None;
                // The helpers end with their folder.
                for r in t.running.drain(..) {
                    r.crash();
                }
            }
            let out = if code == 0 { "TANGRAM-REMOVE ok\n" } else { "" };
            *chan.io.lock().unwrap() = Some((
                Box::new(Cursor::new(out.as_bytes().to_vec())),
                Box::new(std::io::sink()),
            ));
            chan.end(Exit::Code(code), "");
        } else if cmd.contains("tangram-helper bridge ") {
            t.bridge_commands.push(cmd.to_owned());
            if t.bridges.is_empty() {
                *chan.io.lock().unwrap() =
                    Some((Box::new(std::io::empty()), Box::new(std::io::sink())));
                chan.end(Exit::Code(12), "");
                return chan;
            }
            let bridge = t.bridges.remove(0);
            let (mut hin_r, hin_w) = std::io::pipe().unwrap();
            let (hout_r, hout_w) = std::io::pipe().unwrap();
            let kill = Arc::new(Mutex::new(Some(hout_w)));
            *chan.kill.lock().unwrap() = Some(Arc::clone(&kill));
            t.bridged.push(Arc::clone(&chan));
            let (mut out, acks) = (KillableWriter(kill), Arc::clone(&t.acks));
            std::thread::spawn(move || {
                let mut secret = [0u8; 64];
                hin_r.read_exact(&mut secret).unwrap();
                assert_eq!(secret, [b'a'; 64]);
                let _ = out.write_all(bridge.line.as_bytes());
                scripted_helper(hin_r, out, &bridge.events, &acks);
            });
            *chan.io.lock().unwrap() = Some((Box::new(hout_r), Box::new(hin_w)));
        } else if cmd.starts_with("sh -c 'exec ") {
            t.starts += 1;
            if t.installed.is_some() {
                // helper stdin: client -> helper; helper stdout: helper -> client.
                let (hin_r, hin_w) = std::io::pipe().unwrap();
                let (hout_r, hout_w) = std::io::pipe().unwrap();
                let kill = Arc::new(Mutex::new(Some(hout_w)));
                t.running.push(Arc::clone(&chan));
                *chan.kill.lock().unwrap() = Some(Arc::clone(&kill));
                let out = KillableWriter(kill);
                let c2 = Arc::clone(&chan);
                let events: Vec<_> = t.events.iter().map(|e| (0, e.clone())).collect();
                let acks = Arc::clone(&t.acks);
                let sessions = t.sessions.clone().map(|d| tangram_helper::SessionSupport {
                    connector: d,
                    daemon_version: None,
                    warning: None,
                    base_env: Vec::new(),
                });
                std::thread::spawn(move || {
                    if events.is_empty() {
                        let _ = tangram_helper::serve(
                            hin_r,
                            out,
                            Arc::new(tangram_fs::LocalFs::new()),
                            Arc::new(tangram_sys::LocalSystem::new()),
                            tangram_helper::ServeOptions {
                                sessions,
                                ..tangram_helper::ServeOptions::default()
                            },
                        );
                    } else {
                        scripted_helper(hin_r, out, &events, &acks);
                    }
                    c2.end(Exit::Code(0), "");
                });
                *chan.io.lock().unwrap() = Some((Box::new(hout_r), Box::new(hin_w)));
            } else {
                *chan.io.lock().unwrap() =
                    Some((Box::new(std::io::empty()), Box::new(std::io::sink())));
                chan.end(Exit::Code(127), "sh: 1: exec: tangram-helper: not found");
            }
        } else {
            panic!("unexpected command {cmd}");
        }
        chan
    }
}

/// A helper that does the handshake, sends `events` (ID, payload) as `EVENT` messages and then notes the
/// acknowledgements until its input ends.
fn scripted_helper(
    mut input: std::io::PipeReader,
    mut out: KillableWriter,
    events: &[(u64, Vec<u8>)],
    acks: &Mutex<Vec<u64>>,
) {
    use tangram_proto::frame::{self, CLIENT_MAGIC, HELPER_MAGIC, Kind, MAX_FRAME, MessageReader};
    use tangram_proto::msg::{PathStyle, Welcome, caps};
    use tangram_proto::wire::Wire;
    let _ = out.write_all(&HELPER_MAGIC);
    if frame::read_magic(&mut input, &CLIENT_MAGIC, 0).is_err() {
        return;
    }
    let mut r = MessageReader::new(input, MAX_FRAME);
    if r.read().is_err() {
        return;
    }
    let welcome = Welcome {
        version: tangram_proto::PROTOCOL_VERSION,
        helper_version: "scripted".into(),
        os: "linux".into(),
        arch: "x86_64".into(),
        path_style: PathStyle::Posix,
        home: Some("/home/u".into()),
        pid: 1,
        capabilities: vec![caps::FS.into(), caps::SHELL_COMMANDS.into()],
        max_message: 1 << 20,
        session_daemon_version: None,
        session_warning: None,
    };
    let _ = frame::write_message(&mut out, Kind::Welcome, 0, &welcome.to_bytes(), 1 << 16);
    for (id, e) in events {
        let _ = frame::write_message(&mut out, Kind::Event, *id, e, 1 << 16);
    }
    while let Ok(m) = r.read() {
        if let Ok(tangram_proto::Request::ShellAck { event }) =
            tangram_proto::Request::from_bytes(&m.payload)
        {
            acks.lock().unwrap().push(event);
        }
    }
}

/// The helper's stdout; `kill` closes it (the client sees the end, the helper's writes fail).
struct KillableWriter(Arc<Mutex<Option<PipeWriter>>>);

impl Write for KillableWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self.0.lock().unwrap().as_mut() {
            Some(w) => w.write(buf),
            None => Err(std::io::ErrorKind::BrokenPipe.into()),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self.0.lock().unwrap().as_mut() {
            Some(w) => w.flush(),
            None => Err(std::io::ErrorKind::BrokenPipe.into()),
        }
    }
}

// ----- helpers ----------------------------------------------------------------------------------------------------

/// The fake's helper binary for x86_64: any bytes starting with "helper" pass its `--version`.
const BIN: &[u8] = b"helper-x64-v2";

fn catalog() -> &'static Catalog {
    Box::leak(Box::new(Catalog::new(vec![HelperBinary::new(
        "x86_64", BIN,
    )])))
}

fn key() -> ConnectionKey {
    ConnectionKey::new("web", "u", "web.example", 22)
}

fn setup(t: Target) -> (Helpers, Arc<Mutex<Target>>) {
    setup_with(
        t,
        Options {
            start_wait: Duration::from_secs(10),
            ..Options::default()
        },
    )
}

fn setup_with(t: Target, opts: Options) -> (Helpers, Arc<Mutex<Target>>) {
    let target = Arc::new(Mutex::new(t));
    let h = Helpers::with(
        Arc::new(FakeExec {
            target: Arc::clone(&target),
        }),
        Arc::new(|| {}),
        catalog(),
        HelperDir::default(),
        opts,
    );
    (h, target)
}

fn linux() -> Target {
    Target {
        os: "Linux".into(),
        arch: "x86_64".into(),
        sha_tool: true,
        ..Target::default()
    }
}

fn policy(install: InstallPolicy, update: UpdatePolicy) -> HelperPolicy {
    HelperPolicy { install, update }
}

/// Waits until the state is not busy any more.
fn settle(h: &Helpers) -> HelperState {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let s = h.state(&key());
        if !s.is_busy() || Instant::now() > deadline {
            return s;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn notices(h: &Helpers) -> Vec<(NoticeKind, bool)> {
    h.drain_events()
        .into_iter()
        .filter_map(|e| match e {
            HelperEvent::Notice { kind, error, .. } => Some((kind, error)),
            _ => None,
        })
        .collect()
}

// ----- tests ------------------------------------------------------------------------------------------------------

#[test]
fn missing_helper_is_offered_and_installed_after_consent() {
    let (h, t) = setup(linux());
    assert_eq!(h.state(&key()), HelperState::NotConnected);
    h.connected(&key(), HelperPolicy::default());
    assert_eq!(settle(&h), HelperState::NeedsInstall { update: false });
    let offer = h.offer(&key()).unwrap();
    assert!(!offer.update);
    assert_eq!(offer.size, BIN.len() as u64);

    // "Nicht jetzt": hidden until the next connect, nothing installed.
    h.dismiss(&key());
    assert!(h.offer(&key()).is_none());
    h.connected(&key(), HelperPolicy::default());
    settle(&h);
    assert!(h.offer(&key()).is_some(), "asked again after reconnecting");
    assert_eq!(t.lock().unwrap().installs, 0);

    h.install(&key());
    assert_eq!(settle(&h), HelperState::Idle);
    let ev = h.drain_events();
    assert!(
        ev.iter()
            .any(|e| matches!(e, HelperEvent::Consented { key: k } if *k == key())),
        "{ev:?}"
    );
    assert!(ev.iter().any(|e| matches!(
        e,
        HelperEvent::Notice {
            kind: NoticeKind::Installed { update: false, .. },
            error: false,
            ..
        }
    )));
    let tg = t.lock().unwrap();
    assert_eq!(tg.installed.as_deref(), Some(BIN));
    assert_eq!(tg.mark.as_deref(), Some(sha256_hex(BIN).as_str()));
    assert!(h.offer(&key()).is_none());
}

#[test]
fn update_policies() {
    // Allowed + auto: replaced without asking, with a short message.
    let mut tg = linux();
    tg.installed = Some(b"helper-old".to_vec());
    let (h, t) = setup(tg);
    h.connected(&key(), policy(InstallPolicy::Allowed, UpdatePolicy::Auto));
    assert_eq!(settle(&h), HelperState::Idle);
    assert_eq!(t.lock().unwrap().installed.as_deref(), Some(BIN));
    let n = notices(&h);
    assert!(
        n.iter().any(|(k, e)| !e
            && matches!(
                k,
                NoticeKind::Installed {
                    update: true,
                    auto: true,
                    ..
                }
            )),
        "{n:?}"
    );

    // Same version on the next connect: nothing to do.
    h.connected(&key(), policy(InstallPolicy::Allowed, UpdatePolicy::Auto));
    assert_eq!(settle(&h), HelperState::Idle);
    assert_eq!(t.lock().unwrap().installs, 1);

    // Allowed + ask: asks.
    let mut tg = linux();
    tg.installed = Some(b"helper-old".to_vec());
    let (h, t) = setup(tg);
    h.connected(&key(), policy(InstallPolicy::Allowed, UpdatePolicy::Ask));
    assert_eq!(settle(&h), HelperState::NeedsInstall { update: true });
    assert!(h.offer(&key()).unwrap().update);
    assert_eq!(t.lock().unwrap().installs, 0);
    h.install(&key());
    assert_eq!(settle(&h), HelperState::Idle);

    // Not decided yet + other version: asks too (no consent).
    let mut tg = linux();
    tg.installed = Some(b"helper-old".to_vec());
    let (h, _) = setup(tg);
    h.connected(&key(), HelperPolicy::default());
    assert_eq!(settle(&h), HelperState::NeedsInstall { update: true });

    // Allowed + auto + missing: installs.
    let (h, t) = setup(linux());
    h.connected(&key(), policy(InstallPolicy::Allowed, UpdatePolicy::Auto));
    assert_eq!(settle(&h), HelperState::Idle);
    assert_eq!(t.lock().unwrap().installed.as_deref(), Some(BIN));
}

/// While a session daemon of another generation runs, the update waits (with one hint per program run)
/// and the installed helper stays in use; once that daemon has ended, the next connect updates.
#[test]
fn update_waits_while_a_daemon_of_another_generation_runs() {
    let g = tangram_proto::session::SESSION_GENERATION;
    let mut tg = linux();
    tg.installed = Some(b"helper-old".to_vec());
    tg.daemons = vec![g + 1];
    let (h, t) = setup(tg);
    for policy in [
        policy(InstallPolicy::Allowed, UpdatePolicy::Auto),
        policy(InstallPolicy::Allowed, UpdatePolicy::Ask),
        HelperPolicy::default(),
    ] {
        h.connected(&key(), policy);
        assert_eq!(settle(&h), HelperState::Idle, "the old helper is used");
        assert!(h.offer(&key()).is_none(), "no question while it waits");
    }
    assert_eq!(t.lock().unwrap().installs, 0);
    assert_eq!(
        t.lock().unwrap().installed.as_deref(),
        Some(&b"helper-old"[..])
    );
    let n = notices(&h);
    assert_eq!(n.len(), 1, "one hint per program run: {n:?}");
    assert!(
        matches!(n[0].0, NoticeKind::Deferred { .. }) && !n[0].1,
        "{n:?}"
    );
    // The old helper starts and serves.
    assert!(h.connection(&key(), Duration::from_secs(10)).is_ok());

    // A daemon starts between probe and install: the script itself refuses, nothing changes, no error.
    let mut tg = linux();
    tg.installed = Some(b"helper-old".to_vec());
    let (h, t) = setup(tg);
    h.connected(&key(), policy(InstallPolicy::Allowed, UpdatePolicy::Ask));
    assert_eq!(settle(&h), HelperState::NeedsInstall { update: true });
    t.lock().unwrap().daemons = vec![g + 1];
    h.install(&key());
    assert_eq!(settle(&h), HelperState::Idle);
    assert_eq!(
        t.lock().unwrap().installed.as_deref(),
        Some(&b"helper-old"[..])
    );
    let n = notices(&h);
    assert!(
        n.len() == 1 && !n[0].1 && matches!(n[0].0, NoticeKind::Deferred { .. }),
        "{n:?}"
    );

    // The daemon of the own generation does not hold it back; after the old one ended, the update runs.
    t.lock().unwrap().daemons = vec![g];
    h.connected(&key(), policy(InstallPolicy::Allowed, UpdatePolicy::Auto));
    assert_eq!(settle(&h), HelperState::Idle);
    assert_eq!(t.lock().unwrap().installed.as_deref(), Some(BIN));
}

/// The number of sessions and the daemon's PID come from `SESSION_STATUS` over the running helper, without
/// blocking and without starting a daemon; the session link's helper and the daemon count as own processes.
#[test]
fn daemon_status_and_own_processes() {
    use tangram_helper::durable::fake::FakeDaemon;
    let wait_for = |what: &dyn Fn() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !what() {
            assert!(Instant::now() < deadline, "timed out");
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let daemon = Arc::new(FakeDaemon::new());
    let mut tg = linux();
    tg.installed = Some(BIN.to_vec());
    tg.sessions = Some(Arc::clone(&daemon));
    let (h, _t) = setup(tg);
    h.connected(&key(), HelperPolicy::default());
    assert_eq!(settle(&h), HelperState::Idle);
    assert_eq!(
        h.session_count(&key()),
        None,
        "unknown while no helper runs"
    );
    let conn = h.connection(&key(), Duration::from_secs(10)).unwrap();
    let helper = conn.welcome().pid;
    wait_for(&|| h.session_count(&key()) == Some(0));
    assert_eq!(h.session_list(&key()), Some(Vec::new()));
    assert!(!daemon.is_running(), "asking must not start the daemon");
    assert_eq!(h.daemon_pid(&key()), None);
    assert_eq!(h.own_pids(&key()), vec![helper]);

    // A session: the daemon runs; after a refresh its PID and count are known.
    conn.request(&tangram_proto::Request::SessionCreate(
        tangram_proto::session::CreateSession {
            id: "a".repeat(32),
            command: None,
            cwd: None,
            env: Vec::new(),
            cols: 80,
            rows: 24,
            ring_limit: tangram_proto::session::DEFAULT_RING,
            orphan_timeout_s: None,
        },
    ))
    .unwrap();
    h.refresh_daemon_status(&key());
    wait_for(&|| h.session_count(&key()) == Some(1));
    assert_eq!(h.daemon_pid(&key()), Some(std::process::id()));
    // The list follows the count.
    wait_for(&|| h.session_list(&key()).is_some_and(|l| l.len() == 1));
    assert_eq!(h.session_list(&key()).unwrap()[0].id, "a".repeat(32));
    h.note_session_link(&key(), Some(4242), None);
    let own = h.own_pids(&key());
    assert!(own.contains(&helper) && own.contains(&4242) && own.contains(&std::process::id()));
    h.note_session_link(&key(), None, Some(4242));
    assert!(!h.own_pids(&key()).contains(&4242));

    // Gone with the connection.
    h.disconnected(&key());
    assert_eq!(h.session_count(&key()), None);
    assert!(h.own_pids(&key()).is_empty());
}

#[test]
fn never_checks_nothing_and_can_be_switched_back() {
    let (h, t) = setup(linux());
    h.connected(&key(), policy(InstallPolicy::Never, UpdatePolicy::Auto));
    assert_eq!(h.state(&key()), HelperState::Off);
    assert!(h.offer(&key()).is_none());
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(t.lock().unwrap().probes, 0);
    // A view's file call fails at once with the reason.
    let e = h.file_system(&key()).list_dir("/").unwrap_err();
    assert_eq!(e.kind(), tangram_fs::ErrorKind::Unsupported);
    assert!(e.to_string().contains("switched off"), "{e}");

    // "Nie" while asked: question gone.
    h.set_policy(&key(), HelperPolicy::default());
    assert_eq!(settle(&h), HelperState::NeedsInstall { update: false });
    h.set_policy(&key(), policy(InstallPolicy::Never, UpdatePolicy::Auto));
    assert_eq!(h.state(&key()), HelperState::Off);
    assert!(h.offer(&key()).is_none());
}

#[test]
fn unsupported_targets_get_no_offer() {
    for (os, arch) in [
        ("Darwin", "arm64"),
        ("Linux", "armv7l"),
        ("Linux", "aarch64"),
    ] {
        let (h, t) = setup(Target {
            os: os.into(),
            arch: arch.into(),
            ..linux()
        });
        h.connected(&key(), HelperPolicy::default());
        assert!(
            matches!(settle(&h), HelperState::Unsupported(_)),
            "{os} {arch}"
        );
        assert!(h.offer(&key()).is_none());
        h.install(&key());
        assert!(matches!(settle(&h), HelperState::Unsupported(_)));
        assert_eq!(t.lock().unwrap().installs, 0);
    }
}

#[test]
fn install_failures_are_explained_and_change_nothing() {
    for (fail, want) in [
        (Fail::NoSpace, Want::Stage(script::code::NO_SPACE)),
        (Fail::Corrupt, Want::Stage(script::code::CHECKSUM)),
        (Fail::NoExec, Want::Stage(script::code::NOEXEC)),
    ] {
        let mut tg = linux();
        tg.fail = Some(fail);
        let (h, t) = setup(tg);
        h.connected(&key(), HelperPolicy::default());
        settle(&h);
        h.install(&key());
        let s = settle(&h);
        match &s {
            HelperState::Failed(m) => assert!(want.matches(m), "{fail:?}: {m:?}"),
            s => panic!("{fail:?}: {s:?}"),
        }
        let ev = h.drain_events();
        assert!(
            !ev.iter()
                .any(|e| matches!(e, HelperEvent::Consented { .. })),
            "a failed installation stores no consent: {ev:?}"
        );
        let n: Vec<(NoticeKind, bool)> = ev
            .into_iter()
            .filter_map(|e| match e {
                HelperEvent::Notice { kind, error, .. } => Some((kind, error)),
                _ => None,
            })
            .collect();
        assert!(
            n.iter()
                .any(|(k, e)| *e && matches!(k, NoticeKind::Failed(f) if want.matches(f))),
            "{n:?}"
        );
        let tg = t.lock().unwrap();
        assert_eq!(tg.installed, None, "{fail:?}");
        if fail == Fail::Corrupt {
            assert_eq!(tg.executed, 0, "a file with a wrong checksum is never run");
        }
        drop(tg);
        // A file call says why.
        let e = h.file_system(&key()).stat("/x").unwrap_err();
        assert_eq!(e.kind(), tangram_fs::ErrorKind::Disconnected);
    }
}

#[test]
fn without_sha_tool_the_mark_and_size_identify_the_helper() {
    let mut tg = linux();
    tg.sha_tool = false;
    let (h, t) = setup(tg);
    h.connected(&key(), HelperPolicy::default());
    settle(&h);
    h.install(&key());
    assert_eq!(settle(&h), HelperState::Idle);
    assert_eq!(
        t.lock().unwrap().mark.as_deref(),
        Some(sha256_hex(BIN).as_str())
    );
    // Reconnect: recognised as current by mark + size.
    h.connected(&key(), HelperPolicy::default());
    assert_eq!(settle(&h), HelperState::Idle);
    assert_eq!(t.lock().unwrap().installs, 1);
}

#[test]
fn started_on_first_use_and_again_after_it_ended() {
    let mut tg = linux();
    tg.installed = Some(BIN.to_vec());
    let (h, t) = setup(tg);
    h.connected(&key(), HelperPolicy::default());
    assert_eq!(settle(&h), HelperState::Idle);
    assert_eq!(
        t.lock().unwrap().starts,
        0,
        "not started before it is needed"
    );

    let dir = tangram_testutil::TestDir::new("hub");
    std::fs::write(dir.join("a.txt"), "x").unwrap();
    let path = dir.to_string_lossy().into_owned();

    let fs = h.file_system(&key());
    assert_eq!(fs.path_style(), tangram_fs::PathStyle::Posix);
    assert!(!fs.is_local());
    assert_eq!(fs.home_dir(), None, "unknown before the first start");
    assert_eq!(h.helper_pid(&key()), None, "no helper runs yet");
    let names: Vec<String> = fs
        .list_dir(&path)
        .unwrap()
        .into_iter()
        .map(|e| e.name)
        .collect();
    assert_eq!(names, vec!["a.txt".to_owned()]);
    assert_eq!(h.state(&key()), HelperState::Ready { generation: 1 });
    assert!(fs.home_dir().is_some());
    assert!(
        h.helper_pid(&key()).is_some_and(|p| p > 0),
        "the running helper's PID, without waiting"
    );
    let sys = h.system(&key());
    assert!(!sys.processes().unwrap().is_empty());
    assert_eq!(
        t.lock().unwrap().starts,
        1,
        "one helper for files and system"
    );

    // The helper ends: Idle, and the next call starts generation 2.
    t.lock().unwrap().running.pop().unwrap().crash();
    let deadline = Instant::now() + Duration::from_secs(5);
    while h.state(&key()) != HelperState::Idle && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(h.state(&key()), HelperState::Idle);
    assert!(fs.stat(&path).is_ok());
    assert_eq!(h.state(&key()), HelperState::Ready { generation: 2 });

    // Disconnected: calls fail at once, the helper's channel is closed.
    h.disconnected(&key());
    assert_eq!(h.helper_pid(&key()), None);
    let t0 = Instant::now();
    let e = fs.stat(&path).unwrap_err();
    assert_eq!(e.kind(), tangram_fs::ErrorKind::Disconnected);
    assert!(t0.elapsed() < Duration::from_secs(1));
}

#[test]
fn commands_from_the_shell_arrive_with_the_key_of_their_connection() {
    use tangram_proto::shell::{OpenMode, ShellEvent};
    use tangram_proto::wire::Wire;
    let open = |path: &str, is_dir| {
        ShellEvent::Open {
            mode: OpenMode::View,
            path: path.to_owned(),
            is_dir,
            size: 3,
        }
        .to_bytes()
    };
    let mut tg = linux();
    tg.installed = Some(BIN.to_vec());
    tg.events = vec![
        open("/srv/a", true),
        b"garbage".to_vec(),
        open("/srv/b.txt", false),
    ];
    let (h, _t) = setup(tg);
    h.connected(&key(), HelperPolicy::default());
    assert_eq!(settle(&h), HelperState::Idle);
    h.ensure(&key());
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut got = Vec::new();
    while got.len() < 2 && Instant::now() < deadline {
        for ev in h.drain_events() {
            if let HelperEvent::Shell { key, event, target } = ev {
                assert_eq!(target, None);
                got.push((key, event));
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(got.len(), 2, "the garbage event is dropped: {got:?}");
    assert!(
        got.iter().all(|(k, _)| *k == key()),
        "named by the connection"
    );
    assert!(matches!(&got[0].1, ShellEvent::Open { path, is_dir: true, .. } if path == "/srv/a"));
    assert!(
        matches!(&got[1].1, ShellEvent::Open { path, is_dir: false, .. } if path == "/srv/b.txt")
    );
}

#[test]
fn a_helper_that_keeps_ending_counts_as_failed() {
    let mut tg = linux();
    tg.installed = Some(BIN.to_vec());
    let (h, t) = setup(tg);
    h.connected(&key(), HelperPolicy::default());
    settle(&h);
    for _ in 0..3 {
        h.ensure(&key());
        let deadline = Instant::now() + Duration::from_secs(5);
        while !h.state(&key()).is_ready() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        t.lock().unwrap().running.pop().unwrap().crash();
        while h.state(&key()) != HelperState::Idle && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    h.ensure(&key());
    assert!(matches!(
        h.state(&key()),
        HelperState::Failed(HelperFailure::CrashLoop { .. })
    ));
    // A new connection starts over.
    h.connected(&key(), HelperPolicy::default());
    assert_eq!(settle(&h), HelperState::Idle);
}

#[test]
fn vanished_helper_is_offered_again() {
    let mut tg = linux();
    tg.installed = Some(BIN.to_vec());
    let (h, t) = setup(tg);
    h.connected(&key(), HelperPolicy::default());
    assert_eq!(settle(&h), HelperState::Idle);
    t.lock().unwrap().installed = None;
    h.ensure(&key());
    assert_eq!(settle(&h), HelperState::NeedsInstall { update: false });
    assert!(h.offer(&key()).is_some());
}

#[test]
fn probe_output_without_end_is_a_failure() {
    struct Mute;
    impl Exec for Mute {
        fn exec(&self, _: &ConnectionKey, _: &str) -> Arc<dyn Channel> {
            let c = Arc::new(FakeChannel::default());
            *c.io.lock().unwrap() = Some((
                Box::new(Cursor::new(b"fish: Unknown command\n".to_vec())),
                Box::new(std::io::sink()),
            ));
            c.end(Exit::Code(127), "");
            c
        }
    }
    let h = Helpers::with(
        Arc::new(Mute),
        Arc::new(|| {}),
        catalog(),
        HelperDir::default(),
        Options::default(),
    );
    h.connected(&key(), HelperPolicy::default());
    let s = settle(&h);
    assert!(
        matches!(&s, HelperState::Failed(HelperFailure::Probe { fault: tangram_remote::ProbeFault::Output(o), .. }) if o.contains("Unknown command")),
        "{s:?}"
    );
}

/// "Hilfsprogramm entfernen": the script runs with the program's own processes, the connection is
/// afterwards as after "Nicht jetzt", also when the setting was "allowed".
#[test]
fn removing_the_helper_leaves_the_not_now_state() {
    let mut tg = linux();
    tg.installed = Some(BIN.to_vec());
    tg.mark = Some(sha256_hex(BIN));
    tg.sha_tool = true;
    let (h, t) = setup(tg);
    h.connected(&key(), policy(InstallPolicy::Allowed, UpdatePolicy::Auto));
    assert_eq!(settle(&h), HelperState::Idle);
    let conn = h.connection(&key(), Duration::from_secs(10)).unwrap();
    let pid = conn.welcome().pid;
    h.remove_helper(&key()).unwrap();
    {
        let t = t.lock().unwrap();
        assert_eq!(t.removals.len(), 1);
        let script = &t.removals[0];
        assert!(script.contains(&format!("K=\" {pid} \"")), "{script}");
        assert!(t.installed.is_none());
    }
    assert_eq!(h.state(&key()), HelperState::NeedsInstall { update: false });
    assert_eq!(h.offer(&key()), None, "no question until the next connect");
    // A block chosen durable must not wait for that question.
    assert!(h.install_declined(&key()));
    // The next connect asks again (the setting is "ask" now) and installs nothing by itself.
    h.disconnected(&key());
    h.connected(&key(), policy(InstallPolicy::Ask, UpdatePolicy::Auto));
    assert_eq!(settle(&h), HelperState::NeedsInstall { update: false });
    assert!(h.offer(&key()).is_some());
    assert!(!h.install_declined(&key()), "the question is shown");
    h.dismiss(&key());
    assert!(h.install_declined(&key()), "Nicht jetzt");
    // A failing script changes nothing on the target and looks again.
    t.lock().unwrap().remove_exit = 41;
    let e = h.remove_helper(&key()).unwrap_err();
    assert!(
        matches!(e.kind, tangram_remote::RemoveKind::Symlink { .. }),
        "{e}"
    );
    // Not connected: nothing to do.
    h.disconnected(&key());
    assert!(h.remove_helper(&key()).is_err());
}

/// A helper that stops answering (silent network) is given up by the keepalive of its connection; the next
/// use starts a new one instead of waiting forever.
#[test]
fn a_silent_helper_is_given_up_and_started_again() {
    let mut tg = linux();
    tg.installed = Some(BIN.to_vec());
    // The scripted helper does the handshake and then never answers (not even `PING`).
    tg.events = vec![b"x".to_vec()];
    let (h, t) = setup_with(
        tg,
        Options {
            start_wait: Duration::from_secs(10),
            keepalive: Some(tangram_proto::KeepaliveOptions {
                interval: Duration::from_millis(50),
                dead_after: Duration::from_secs(2),
                helper_idle: Duration::from_secs(10),
            }),
            ..Options::default()
        },
    );
    h.connected(&key(), HelperPolicy::default());
    assert_eq!(settle(&h), HelperState::Idle);
    let first = h.connection(&key(), Duration::from_secs(5)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    while !first.is_closed() {
        assert!(Instant::now() < deadline, "keepalive did not give up");
        std::thread::sleep(Duration::from_millis(10));
    }
    let second = h.connection(&key(), Duration::from_secs(5)).unwrap();
    assert!(!second.is_closed());
    assert_eq!(t.lock().unwrap().starts, 2);
}

// ----- shells of `tt sudo` / `tt su` ----------------------------------------------------------------------------------

mod target_shells {
    use super::*;
    use tangram_proto::shell::{OpenMode, ShellEvent};
    use tangram_proto::switch::Ready;
    use tangram_proto::wire::Wire;
    use tangram_remote::{HelperKey, RunAs, RunAsState, TargetShell, TargetShellChange, Via};

    const ORACLE: &str = "TANGRAM-BRIDGE 1 sudo oracle\n";

    fn ready(n: u8) -> Ready {
        Ready {
            socket: format!("/tmp/tangram-tts.{n:016x}/b.sock"),
            uid: 1001,
            secret: "a".repeat(64),
        }
    }

    fn open(id: u64, path: &str) -> (u64, Vec<u8>) {
        let event = ShellEvent::Open {
            mode: OpenMode::View,
            path: path.to_owned(),
            is_dir: true,
            size: 0,
        };
        (id, event.to_bytes())
    }

    fn sid() -> String {
        "a".repeat(32)
    }

    /// A connection with one durable session; its bridges answer with `bridges`.
    fn session(bridges: Vec<FakeBridge>) -> (Helpers, Arc<Mutex<Target>>) {
        let mut tg = linux();
        tg.installed = Some(BIN.to_vec());
        tg.sessions = Some(Arc::new(tangram_helper::durable::fake::FakeDaemon::new()));
        tg.bridges = bridges;
        let (h, t) = setup(tg);
        h.connected(&key(), HelperPolicy::default());
        assert_eq!(settle(&h), HelperState::Idle);
        let conn = h.connection(&key(), Duration::from_secs(10)).unwrap();
        let create = tangram_proto::session::CreateSession {
            id: sid(),
            command: None,
            cwd: None,
            env: Vec::new(),
            cols: 80,
            rows: 24,
            ring_limit: 1 << 20,
            orphan_timeout_s: None,
        };
        conn.request(&tangram_proto::Request::SessionCreate(create))
            .unwrap();
        (h, t)
    }

    /// Events until `n` of them are there.
    fn events(h: &Helpers, n: usize) -> Vec<HelperEvent> {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut got = Vec::new();
        while got.len() < n {
            assert!(Instant::now() < deadline, "only {got:?}");
            got.extend(h.drain_events());
            std::thread::sleep(Duration::from_millis(5));
        }
        got
    }

    fn change(e: &HelperEvent) -> (TargetShell, TargetShellChange) {
        match e {
            HelperEvent::Target { shell, change, .. } => (shell.clone(), *change),
            e => panic!("{e:?}"),
        }
    }

    /// The path of a command and the shell it came from.
    fn path(e: &HelperEvent) -> (&str, Option<&TargetShell>) {
        match e {
            HelperEvent::Shell {
                event: ShellEvent::Open { path, .. },
                target,
                ..
            } => (path, target.as_ref()),
            e => panic!("{e:?}"),
        }
    }

    #[test]
    fn an_event_that_comes_again_is_carried_out_once() {
        let bridge = |events| FakeBridge {
            line: ORACLE,
            events,
        };
        let (h, t) = session(vec![
            bridge(vec![open(1, "/a"), open(2, "/b"), open(2, "/b")]),
            // The acknowledgement of 2 got lost; garbage and an event without an ID mean nothing.
            bridge(vec![
                open(2, "/b"),
                (3, b"garbage".to_vec()),
                open(0, "/zero"),
                open(4, "/c"),
            ]),
            // Another shell has its own count.
            bridge(vec![open(1, "/other")]),
        ]);
        h.shell_switched(&key(), &sid(), ready(1));
        let got = events(&h, 3);
        let (shell, up) = change(&got[0]);
        assert_eq!(up, TargetShellChange::Up);
        assert_eq!(shell.run_as, RunAs::new("oracle", Via::Sudo));
        assert_eq!(shell.session, sid());
        assert_eq!(path(&got[1]), ("/a", Some(&shell)));
        assert_eq!(path(&got[2]), ("/b", Some(&shell)));

        // A new marker of the same shell: its new bridge replaces the old one without a word about an end.
        h.shell_switched(&key(), &sid(), ready(1));
        let got = events(&h, 2);
        assert_eq!(change(&got[0]), (shell.clone(), TargetShellChange::Up));
        assert_eq!(path(&got[1]), ("/c", Some(&shell)));
        assert_eq!(h.target_shells(&key()), std::slice::from_ref(&shell));

        h.shell_switched(&key(), &sid(), ready(2));
        let got = events(&h, 2);
        let (other, _) = change(&got[0]);
        assert_ne!(other.id, shell.id);
        assert_eq!(path(&got[1]), ("/other", Some(&other)));
        assert!(h.drain_events().is_empty());
        let acks = Arc::clone(&t.lock().unwrap().acks);
        let deadline = Instant::now() + Duration::from_secs(5);
        // Taken, known and useless ones alike: none of them shall come again.
        while acks.lock().unwrap().len() < 7 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        let mut acks = acks.lock().unwrap().clone();
        acks.sort_unstable();
        assert_eq!(acks, [1, 1, 2, 2, 2, 3, 4]);
    }

    #[test]
    fn the_user_is_served_by_the_bridge_until_it_ends() {
        let bridge = FakeBridge {
            line: ORACLE,
            events: Vec::new(),
        };
        let (h, t) = session(vec![bridge.clone(), bridge]);
        let user = HelperKey::as_user(key(), RunAs::new("oracle", Via::Sudo));
        let by_su = HelperKey::as_user(key(), RunAs::new("oracle", Via::Su));
        h.shell_switched(&key(), &sid(), ready(1));
        let (shell, _) = change(&events(&h, 1)[0]);
        assert_eq!(h.run_as_state(&user), RunAsState::Ready { generation: 1 });
        // Reached another way it is another key, with a password of its own.
        assert_eq!(h.run_as_state(&by_su), RunAsState::Idle);
        assert_eq!(h.home_of(&user).as_deref(), Some("/home/u"));
        assert_eq!(h.home_of(&by_su), None);
        // The PID is what that helper says: never among those that are ended with the helper.
        assert!(!h.own_pids(&key()).contains(&1));
        let command = t.lock().unwrap().bridge_commands[0].clone();
        assert!(command.contains("/b.sock 1001 1000"), "{command}");
        assert!(
            !command.contains("aaaa"),
            "the secret is on no command line"
        );

        // The connection ends: the bridge with it, the shell is still known when it comes back.
        h.disconnected(&key());
        assert_eq!(
            change(&events(&h, 1)[0]),
            (shell.clone(), TargetShellChange::Lost)
        );
        assert!(h.target_shells(&key()).is_empty());
        h.connected(&key(), HelperPolicy::default());
        assert_eq!(settle(&h), HelperState::Idle);
        h.shell_switched(&key(), &sid(), ready(1));
        assert_eq!(
            change(&events(&h, 1)[0]),
            (shell.clone(), TargetShellChange::Up)
        );
        assert_eq!(h.run_as_state(&user), RunAsState::Ready { generation: 2 });

        // The shell ends.
        let ch = t.lock().unwrap().bridged.pop().unwrap();
        ch.leave(Exit::Code(0));
        assert_eq!(
            change(&events(&h, 1)[0]),
            (shell.clone(), TargetShellChange::Ended)
        );
        assert_eq!(h.run_as_state(&user), RunAsState::Idle);
        assert!(
            h.target_connection(&key(), shell.id, Duration::from_secs(5))
                .is_none()
        );
    }

    #[test]
    fn only_the_newest_prompt_of_a_session_waits_for_the_program() {
        use tangram_proto::switch::{Prompt, SwitchVia};
        let (h, _t) = session(Vec::new());
        let prompt = |nonce: &str| Prompt {
            nonce: nonce.into(),
            via: SwitchVia::Su,
            target: "oracle".into(),
        };
        let other = "b".repeat(32);
        h.password_asked(&key(), &sid(), prompt("01"));
        h.password_asked(&key(), &other, prompt("02"));
        h.password_asked(&key(), &sid(), prompt("03"));
        let got: Vec<_> = events(&h, 2)
            .into_iter()
            .map(|e| match e {
                HelperEvent::Prompt {
                    session, prompt, ..
                } => (session, prompt.nonce),
                e => panic!("{e:?}"),
            })
            .collect();
        assert_eq!(got, [(other, "02".into()), (sid(), "03".into())]);
    }

    #[test]
    fn markers_that_lead_nowhere_change_nothing() {
        let line = |line| FakeBridge {
            line,
            events: vec![open(1, "/x")],
        };
        let (h, t) = session(vec![
            line("TANGRAM-BRIDGE 1 sudo -x\n"),
            line("something else\n"),
        ]);
        for n in 1..=3 {
            h.shell_switched(&key(), &sid(), ready(n));
        }
        // A session that does not exist, a connection nobody has, a made-up path.
        h.shell_switched(&key(), &"b".repeat(32), ready(4));
        h.shell_switched(
            &ConnectionKey::new("db", "u", "db.example", 22),
            &sid(),
            ready(5),
        );
        let mut path = ready(6);
        path.socket = "/tmp/x; id".into();
        h.shell_switched(&key(), &sid(), path);
        let deadline = Instant::now() + Duration::from_secs(5);
        while t.lock().unwrap().bridge_commands.len() < 3 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(t.lock().unwrap().bridge_commands.len(), 3);
        assert!(h.drain_events().is_empty());
        assert!(h.target_shells(&key()).is_empty());
    }
}
