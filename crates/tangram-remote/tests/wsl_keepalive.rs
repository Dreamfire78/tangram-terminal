//! Remote hardening against the OpenSSH test server in WSL (user `tangramtest`): the handshake time limit on a
//! real channel, the process list without helper threads and with the own processes known, and a **silent network**
//! (the connection's `sshd` process frozen with `SIGSTOP`, nothing is closed): the helpers notice it through the
//! keepalive and end, the program gives the connection up, the durable session keeps running on the target and can
//! be attached again over a new connection. Also: the check after waking up (`SshManager::probe`) on a frozen
//! connection, and an older helper without keepalive under the new program (`TANGRAM_OLD_HELPER`).
//!
//! The helpers and the daemon run with an own `HOME` under `/tmp` for each run (as in `wsl_sessions.rs`), so nothing
//! of another run or of the GUI is used or touched. Everything is removed at the end; a frozen `sshd` is killed.
//!
//! Ignored by default. Run:
//!   powershell -ExecutionPolicy Bypass -File scripts\build-helper.ps1 -Target x86_64-unknown-linux-musl
//!   powershell -ExecutionPolicy Bypass -File scripts\test-sshd-wsl.ps1 -Action Start
//!   cargo test -p tangram-remote --test wsl_keepalive -- --ignored --test-threads=1 --nocapture
//!   powershell -ExecutionPolicy Bypass -File scripts\test-sshd-wsl.ps1 -Action Stop
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use tangram_proto::session::{AttachSession, CreateSession, DEFAULT_RING};
use tangram_proto::{
    ClientOptions, Connection, Item, KeepaliveOptions, RemoteError, Reply, Request, StreamHandle,
    StreamMsg, caps,
};
use tangram_remote::exec::{self, ChannelCtl, Exec, SshExec};
use tangram_remote::script::HelperDir;
use tangram_remote::{
    Catalog, HelperPolicy, HelperState, Helpers, InstallPolicy, Options, SessionLinks, UpdatePolicy,
};
use tangram_ssh::{
    AuthMethod, ConnState, ConnectionKey, DisconnectReason, HostParams, IdentityAgent,
    PromptPolicy, SshManager, StrictHostKeyChecking,
};

fn test_dir() -> PathBuf {
    std::env::var_os("TANGRAM_SSHD_TEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("tangram-sshd-test"))
}

fn params() -> HostParams {
    let port: u16 = std::fs::read_to_string(test_dir().join("port.txt"))
        .expect("run scripts\\test-sshd-wsl.ps1 -Action Start")
        .trim()
        .parse()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("tangram-keepalive-wsl-{}", std::process::id()));
    common::sweep_stale_dirs("tangram-keepalive-wsl-");
    std::fs::create_dir_all(&dir).unwrap();
    let mut known = String::new();
    for t in ["ed25519", "ecdsa", "rsa"] {
        let pubkey = std::fs::read_to_string(test_dir().join(format!("host_{t}.pub"))).unwrap();
        let mut parts = pubkey.split_whitespace();
        let (kind, b64) = (parts.next().unwrap(), parts.next().unwrap());
        known.push_str(&format!("[127.0.0.1]:{port} {kind} {b64}\n"));
    }
    std::fs::write(dir.join("known_hosts"), known).unwrap();
    let mut p = HostParams::new("127.0.0.1");
    p.alias = "wsl-sshd".into();
    p.user = "tangramtest".into();
    p.port = port;
    p.identity_files = vec![test_dir().join("id_ed25519")];
    p.default_identity_dir = Some(dir.join("no-default-keys"));
    p.identity_agent = IdentityAgent::None;
    p.user_known_hosts_files = vec![dir.join("known_hosts")];
    p.global_known_hosts_files = Vec::new();
    p.strict_host_key_checking = StrictHostKeyChecking::Ask;
    p.preferred_auth = vec![AuthMethod::PublicKey];
    p.connect_timeout = Duration::from_secs(10);
    p
}

/// A new manager with one connection (a second manager = a second, independent SSH connection).
fn connect(p: &HostParams) -> (Arc<SshManager>, ConnectionKey) {
    let m = Arc::new(SshManager::new(Arc::new(|| {})).unwrap());
    let key = m.connect(p, PromptPolicy::NoPrompts);
    let deadline = Instant::now() + Duration::from_secs(20);
    while m.state(&key) != Some(ConnState::Connected) {
        assert!(Instant::now() < deadline, "{:?}", m.state(&key));
        std::thread::sleep(Duration::from_millis(20));
    }
    (m, key)
}

fn test_home() -> String {
    format!("/tmp/tangram-keepalive-{}-home", std::process::id())
}

fn helper_dir() -> String {
    format!("/tmp/tangram-keepalive-{}", std::process::id())
}

/// Runs every command of the helpers with [`test_home`] as `HOME`; with `silent` set, the start of a helper runs a
/// command that never answers instead (a hanging helper).
struct HomeExec {
    ssh: SshExec,
    silent: Arc<AtomicBool>,
}

impl Exec for HomeExec {
    fn exec(&self, key: &ConnectionKey, command: &str) -> Arc<dyn exec::Channel> {
        if self.silent.load(Ordering::SeqCst) && command.starts_with("sh -c 'exec ") {
            return self.ssh.exec(key, "sleep 30");
        }
        self.ssh
            .exec(key, &format!("env HOME={} {command}", test_home()))
    }
}

fn sh(m: &Arc<SshManager>, key: &ConnectionKey, line: &str) -> String {
    let line = format!("HOME={}; export HOME; {line}", test_home());
    let ch = SshExec(Arc::clone(m)).exec(key, &line);
    let out = exec::run(&ch, None, Duration::from_secs(20)).unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn settle(h: &Helpers, key: &ConnectionKey) -> HelperState {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let s = h.state(key);
        if !s.is_busy() || Instant::now() > deadline {
            return s;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Helpers on `m` with this run's folder and home, installed.
fn helpers(m: &Arc<SshManager>, key: &ConnectionKey, opts: Options) -> (Helpers, Arc<AtomicBool>) {
    let silent = Arc::new(AtomicBool::new(false));
    let h = Helpers::with(
        Arc::new(HomeExec {
            ssh: SshExec(Arc::clone(m)),
            silent: Arc::clone(&silent),
        }),
        Arc::new(|| {}),
        Catalog::embedded(),
        HelperDir::absolute(&helper_dir()).unwrap(),
        opts,
    );
    h.connected(
        key,
        HelperPolicy {
            install: InstallPolicy::Allowed,
            update: UpdatePolicy::Auto,
        },
    );
    assert_eq!(settle(&h, key), HelperState::Idle);
    (h, silent)
}

/// Kills our helpers, daemons and frozen `sshd` processes and removes our folders, also after a failure.
struct Cleanup {
    p: HostParams,
    frozen: Arc<std::sync::Mutex<Vec<u32>>>,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        let (m, key) = connect(&self.p);
        let frozen: Vec<String> = self
            .frozen
            .lock()
            .map(|v| v.iter().map(u32::to_string).collect())
            .unwrap_or_default();
        let dir = helper_dir();
        let _ = sh(
            &m,
            &key,
            &format!(
                "for p in {frozen} ; do kill -CONT $p; kill -9 $p; done 2>/dev/null; \
                 for p in /proc/[0-9]*; do [ \"$(readlink $p/exe 2>/dev/null)\" = \"{dir}/bin/tangram-helper\" ] \
                 && kill -9 ${{p#/proc/}}; done; rm -rf \"{dir}\" \"{home}\" /tmp/tangram-keepalive-old-{pid}; true",
                frozen = frozen.join(" "),
                home = test_home(),
                pid = std::process::id()
            ),
        );
    }
}

fn cleanup(p: &HostParams) -> Cleanup {
    Cleanup {
        p: p.clone(),
        frozen: Arc::new(std::sync::Mutex::new(Vec::new())),
    }
}

fn sid(n: u8) -> String {
    format!("{n:x}").repeat(32)
}

fn attach(c: &Connection, n: u8) -> (StreamHandle, mpsc::Receiver<StreamMsg>) {
    c.stream_channel(&Request::SessionAttach(AttachSession {
        id: sid(n),
        from: None,
        cols: 100,
        rows: 30,
        window: 8,
        orphan_timeout_s: Some(600),
    }))
    .unwrap()
}

fn read_until(h: &StreamHandle, rx: &mpsc::Receiver<StreamMsg>, want: &str) -> String {
    let mut got = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(15);
    while !String::from_utf8_lossy(&got).contains(want) {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok(StreamMsg::Item(Item::SessionOutput { bytes, .. })) => {
                got.extend_from_slice(&bytes);
                h.credit(1);
            }
            Ok(StreamMsg::Item(Item::SessionStarted(_))) => {}
            Ok(other) => panic!("unexpected {other:?}"),
            Err(_) => panic!(
                "no {want:?} in {:?}",
                String::from_utf8_lossy(&got).into_owned()
            ),
        }
    }
    String::from_utf8_lossy(&got).into_owned()
}

fn input(c: &Connection, n: u8, text: &str) {
    c.request(&Request::SessionInput {
        id: sid(n),
        bytes: text.as_bytes().to_vec(),
    })
    .unwrap();
}

/// `true` once `pid` is gone or a zombie (its parent may be frozen and cannot reap it).
fn ended(m: &Arc<SshManager>, key: &ConnectionKey, pid: u32) -> bool {
    let stat = sh(m, key, &format!("ps -o stat= -p {pid} 2>/dev/null"));
    let s = stat.trim();
    s.is_empty() || s.starts_with('Z')
}

fn alive(m: &Arc<SshManager>, key: &ConnectionKey, pid: u32) -> bool {
    !ended(m, key, pid)
}

fn ppid(m: &Arc<SshManager>, key: &ConnectionKey, pid: u32) -> u32 {
    sh(m, key, &format!("ps -o ppid= -p {pid}"))
        .trim()
        .parse()
        .unwrap()
}

/// The `sshd` process (of the logged-in user) that carries `pid`'s connection: the nearest ancestor named sshd.
fn sshd_of(m: &Arc<SshManager>, key: &ConnectionKey, pid: u32) -> (u32, String) {
    let mut p = pid;
    for _ in 0..6 {
        p = ppid(m, key, p);
        let args = sh(m, key, &format!("ps -o args= -p {p}"));
        if args.contains("sshd") {
            return (p, args.trim().to_owned());
        }
    }
    panic!("no sshd above {pid}");
}

fn embedded_present() {
    assert!(
        Catalog::embedded().for_arch("x86_64").is_some(),
        "no x86_64 helper embedded: run scripts\\build-helper.ps1 first"
    );
}

/// Point 1: a helper that starts but never answers ends in a clear failure after the handshake time limit (not a
/// hang, no silent fallback).
#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start and scripts/build-helper.ps1"]
fn handshake_time_limit_on_a_real_channel() {
    embedded_present();
    let p = params();
    let _clean = cleanup(&p);
    let (m, key) = connect(&p);
    sh(&m, &key, "mkdir -p -m 700 \"$HOME\"");
    let (h, silent) = helpers(
        &m,
        &key,
        Options {
            handshake_timeout: Duration::from_secs(2),
            ..Options::default()
        },
    );
    silent.store(true, Ordering::SeqCst);
    let t0 = Instant::now();
    let e = h.connection(&key, Duration::from_secs(20)).unwrap_err();
    let took = t0.elapsed();
    eprintln!("silent helper: {took:?}: {e}");
    match &e {
        HelperState::Failed(tangram_remote::HelperFailure::Handshake { fault, .. }) => {
            assert!(
                matches!(fault, tangram_proto::HandshakeFault::Timeout { .. }),
                "{fault:?}"
            )
        }
        other => panic!("{other:?}"),
    }
    assert!(took >= Duration::from_secs(2), "{took:?}");
    assert!(took < Duration::from_secs(6), "{took:?}");
    // The real helper starts again after "retry".
    silent.store(false, Ordering::SeqCst);
    h.retry(&key);
    settle(&h, &key);
    assert!(h.connection(&key, Duration::from_secs(20)).is_ok());
}

/// Point 4: the process list of the target shows the helpers and the daemon once each (no threads), and they are
/// all known as own processes (greyed out, never offered for terminating).
#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start and scripts/build-helper.ps1"]
fn process_list_has_no_helper_threads_and_knows_own_processes() {
    embedded_present();
    let p = params();
    let _clean = cleanup(&p);
    let (m, key) = connect(&p);
    sh(&m, &key, "mkdir -p -m 700 \"$HOME\"");
    let (h, _) = helpers(&m, &key, Options::default());
    let links = SessionLinks::new(h.clone());
    let c = links.connection(&key, Duration::from_secs(30)).unwrap();
    let shell = match c
        .request(&Request::SessionCreate(CreateSession {
            id: sid(4),
            command: None,
            cwd: None,
            env: vec![("TERM".into(), "xterm".into())],
            cols: 80,
            rows: 24,
            ring_limit: DEFAULT_RING,
            orphan_timeout_s: Some(60),
        }))
        .unwrap()
    {
        Reply::Pid(p) => p,
        r => panic!("{r:?}"),
    };
    // Some requests in parallel so the helpers really run threads.
    let sys = h.system(&key);
    let mut daemon = None;
    let deadline = Instant::now() + Duration::from_secs(15);
    while daemon.is_none() {
        assert!(Instant::now() < deadline, "daemon pid not known");
        h.refresh_daemon_status(&key);
        std::thread::sleep(Duration::from_millis(200));
        daemon = h.daemon_pid(&key);
    }
    let helper = h.helper_pid(&key).unwrap();
    let link = c.welcome().pid;
    let daemon = daemon.unwrap();
    let own = h.own_pids(&key);
    eprintln!("helper {helper}, session link {link}, daemon {daemon}, shell {shell}; own {own:?}");
    for pid in [helper, link, daemon] {
        assert!(own.contains(&pid), "{pid} not in {own:?}");
    }
    assert!(!own.contains(&shell), "the session's shell is the user's");
    let procs = sys.processes().unwrap();
    let listed: Vec<u32> = procs.iter().map(|p| p.pid).collect();
    for pid in [helper, link, daemon] {
        assert_eq!(
            listed.iter().filter(|p| **p == pid).count(),
            1,
            "{pid} once"
        );
        let tids: Vec<u32> = sh(&m, &key, &format!("ls /proc/{pid}/task"))
            .split_whitespace()
            .filter_map(|t| t.parse().ok())
            .collect();
        eprintln!("{pid}: {} tasks", tids.len());
        if pid == helper {
            assert!(tids.len() > 1, "the helper runs threads: {tids:?}");
        }
        for t in tids.iter().filter(|t| **t != pid) {
            assert!(!listed.contains(t), "thread {t} of {pid} listed");
        }
    }
    let _ = c.request_timeout(
        &Request::SessionClose { id: sid(4) },
        Duration::from_secs(5),
    );
}

/// Points 2 and 3: a silent network. The `sshd` process of the program's connection is frozen (`SIGSTOP`): nothing
/// is closed, nothing arrives. The program gives the helper connections up after its limit, the helpers end after
/// theirs, the daemon and the durable session keep running and are attached again over a new connection. The check
/// after waking up gives the frozen SSH connection up within its own time.
#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start and scripts/build-helper.ps1"]
fn silent_network_ends_the_helpers_and_the_session_survives() {
    embedded_present();
    let p = params();
    let clean = cleanup(&p);
    // The observer: a second, independent connection.
    let (m2, key2) = connect(&p);
    sh(&m2, &key2, "mkdir -p -m 700 \"$HOME\"");
    // The program's connection: SSH keepalive off, so only the helper keepalive and the check can notice.
    let mut p1 = p.clone();
    p1.keepalive_interval = Duration::ZERO;
    let (m1, key1) = connect(&p1);
    let ka = KeepaliveOptions {
        interval: Duration::from_secs(1),
        dead_after: Duration::from_secs(5),
        helper_idle: Duration::from_secs(8),
    };
    let (h1, _) = helpers(
        &m1,
        &key1,
        Options {
            keepalive: Some(ka),
            ..Options::default()
        },
    );
    let links1 = SessionLinks::new(h1.clone());
    let c = links1.connection(&key1, Duration::from_secs(30)).unwrap();
    assert!(c.has(caps::KEEPALIVE), "{:?}", c.welcome().capabilities);
    let shell = match c
        .request(&Request::SessionCreate(CreateSession {
            id: sid(7),
            command: None,
            cwd: None,
            env: vec![("TERM".into(), "xterm".into())],
            cols: 100,
            rows: 30,
            ring_limit: DEFAULT_RING,
            orphan_timeout_s: Some(600),
        }))
        .unwrap()
    {
        Reply::Pid(p) => p,
        r => panic!("{r:?}"),
    };
    let (sh_handle, rx) = attach(&c, 7);
    input(&c, 7, "echo before-$((6*7))\r");
    read_until(&sh_handle, &rx, "before-42");
    let main = h1.connection(&key1, Duration::from_secs(5)).unwrap();
    let helper = main.welcome().pid;
    let link = c.welcome().pid;
    let daemon_pid = loop {
        h1.refresh_daemon_status(&key1);
        std::thread::sleep(Duration::from_millis(200));
        if let Some(d) = h1.daemon_pid(&key1) {
            break d;
        }
    };
    let (sshd, comm) = sshd_of(&m2, &key2, helper);
    assert_eq!(
        sshd_of(&m2, &key2, link).0,
        sshd,
        "both helpers on one connection"
    );
    eprintln!(
        "helper {helper}, link {link}, daemon {daemon_pid}, shell {shell}, sshd {sshd} ({comm})"
    );
    // Some quiet time first: the keepalive keeps an idle connection open.
    std::thread::sleep(Duration::from_secs(7));
    assert!(!main.is_closed() && !c.is_closed(), "idle is not dead");
    // Output streams while the network freezes: the session helper's writer blocks on the full pipe to the frozen
    // sshd, and it must end all the same.
    input(&c, 7, "yes flood | head -c 30000000; echo done-$((6*7))\r");
    read_until(&sh_handle, &rx, "flood\r\nflood");

    // Freeze the network of the program's connection.
    clean.frozen.lock().unwrap().push(sshd);
    sh(&m2, &key2, &format!("kill -STOP {sshd}"));
    let t0 = Instant::now();

    // The program: its helper connections are given up after `dead_after` (5 s, looked at every second).
    let mut client_dead = None;
    let mut helper_end = None;
    let mut link_end = None;
    let deadline = t0 + Duration::from_secs(30);
    while (client_dead.is_none() || helper_end.is_none() || link_end.is_none())
        && Instant::now() < deadline
    {
        if client_dead.is_none() && main.is_closed() && c.is_closed() {
            client_dead = Some(t0.elapsed());
        }
        if helper_end.is_none() && ended(&m2, &key2, helper) {
            helper_end = Some(t0.elapsed());
        }
        if link_end.is_none() && ended(&m2, &key2, link) {
            link_end = Some(t0.elapsed());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    eprintln!(
        "frozen: program gave up after {client_dead:?}, helper ended after {helper_end:?}, \
         session helper after {link_end:?}"
    );
    let client_dead = client_dead.expect("program did not give up");
    let helper_end = helper_end.expect("helper did not end");
    let link_end = link_end.expect("session helper did not end");
    assert!(client_dead >= Duration::from_secs(4), "{client_dead:?}");
    assert!(client_dead < Duration::from_secs(9), "{client_dead:?}");
    for d in [helper_end, link_end] {
        assert!(d >= Duration::from_secs(7), "{d:?}");
        assert!(d < Duration::from_secs(14), "{d:?}");
    }
    // The attached stream ended with the connection (the block would reconnect).
    let end = loop {
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(StreamMsg::End(r)) => break r,
            Ok(_) => {}
            Err(e) => panic!("{e:?}"),
        }
    };
    assert!(matches!(end, Err(RemoteError::Disconnected(_))), "{end:?}");
    drop(sh_handle);

    // The daemon and the durable session live on.
    assert!(alive(&m2, &key2, daemon_pid), "daemon ended");
    assert!(alive(&m2, &key2, shell), "session shell ended");

    // The check after waking up gives the frozen SSH connection up within its time.
    assert_eq!(m1.state(&key1), Some(ConnState::Connected));
    let t1 = Instant::now();
    m1.probe(&key1, Duration::from_secs(3));
    let deadline = t1 + Duration::from_secs(10);
    while m1.state(&key1).is_some_and(|s| s.is_live()) {
        assert!(Instant::now() < deadline, "probe did not give up");
        std::thread::sleep(Duration::from_millis(50));
    }
    let probe_took = t1.elapsed();
    eprintln!("probe gave the frozen connection up after {probe_took:?}");
    assert_eq!(
        m1.state(&key1),
        Some(ConnState::Disconnected(
            DisconnectReason::KeepaliveTimeout {
                after: Duration::from_secs(3)
            }
        ))
    );
    assert!(probe_took >= Duration::from_millis(2900), "{probe_took:?}");

    // A healthy connection survives the check.
    m2.probe(&key2, Duration::from_secs(3));
    std::thread::sleep(Duration::from_secs(4));
    assert_eq!(m2.state(&key2), Some(ConnState::Connected));

    // Attach again over the observer's connection: same session, still working.
    let (h2, _) = helpers(&m2, &key2, Options::default());
    let links2 = SessionLinks::new(h2.clone());
    let c2 = links2.connection(&key2, Duration::from_secs(30)).unwrap();
    let (h2s, rx2) = attach(&c2, 7);
    input(&c2, 7, "echo after-$((6*7))\r");
    // The flood went on while nobody was attached (the ring keeps its end) and finished.
    read_until(&h2s, &rx2, "done-42");
    let out = read_until(&h2s, &rx2, "after-42");
    assert!(out.contains("after-42"), "{out}");
    drop(h2s);
    let _ = c2.request_timeout(
        &Request::SessionClose { id: sid(7) },
        Duration::from_secs(5),
    );
}

/// Compatibility: an older helper without keepalive under the new program (it answers the `PING`s, the connection
/// stays), and the new helper under an older program (no keepalive in `HELLO`: silence never ends it). The older
/// helper binary comes from `TANGRAM_OLD_HELPER` (e.g. a `target\helper\…\tangram-helper` built before the keepalive
/// existed); without it that half is skipped.
#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start and scripts/build-helper.ps1"]
fn old_and_new_helpers_and_programs_get_along() {
    embedded_present();
    let p = params();
    let _clean = cleanup(&p);
    let (m, key) = connect(&p);
    sh(&m, &key, "mkdir -p -m 700 \"$HOME\"");
    let fast = KeepaliveOptions {
        interval: Duration::from_millis(500),
        dead_after: Duration::from_secs(3),
        helper_idle: Duration::from_secs(3),
    };
    let start = |bin: &str, keepalive: Option<KeepaliveOptions>| {
        let ch = SshExec(Arc::clone(&m)).exec(&key, &format!("env HOME={} {bin}", test_home()));
        let (r, w) = ch.take_io().unwrap();
        let conn = Connection::connect_with(
            r,
            w,
            ClientOptions {
                keepalive,
                ..ClientOptions::default()
            },
            &ChannelCtl(Arc::clone(&ch)),
        )
        .unwrap();
        (conn, ch)
    };
    if let Some(old) = std::env::var_os("TANGRAM_OLD_HELPER") {
        let bytes = std::fs::read(&old).unwrap();
        let path = format!("/tmp/tangram-keepalive-old-{}", std::process::id());
        let ch = SshExec(Arc::clone(&m)).exec(
            &key,
            &format!(
                "mkdir -p -m 700 {path} && cat > {path}/tangram-helper && chmod 700 {path}/tangram-helper"
            ),
        );
        exec::run(&ch, Some(bytes), Duration::from_secs(30)).unwrap();
        let (conn, _ch) = start(&format!("{path}/tangram-helper"), Some(fast));
        assert!(!conn.has(caps::KEEPALIVE), "an older helper");
        std::thread::sleep(Duration::from_secs(5));
        assert!(!conn.is_closed(), "its answers to PING keep it");
        assert_eq!(conn.request(&Request::Ping), Ok(Reply::Unit));
        eprintln!(
            "old helper {} under the new program: fine",
            conn.welcome().helper_version
        );
    } else {
        eprintln!("TANGRAM_OLD_HELPER not set: older helper skipped");
    }
    let (h, _) = helpers(&m, &key, Options::default());
    drop(h);
    let (conn, _ch) = start(&format!("{}/bin/tangram-helper", helper_dir()), None);
    assert!(!conn.has(caps::KEEPALIVE), "no keepalive asked for");
    let pid = conn.welcome().pid;
    std::thread::sleep(Duration::from_secs(5));
    assert!(alive(&m, &key, pid), "silence does not end it");
    assert_eq!(conn.request(&Request::Ping), Ok(Reply::Unit));
}
