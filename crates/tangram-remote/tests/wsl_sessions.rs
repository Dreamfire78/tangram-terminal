//! Durable sessions end to end against the OpenSSH test server in WSL (user `tangramtest`): the real
//! helper and session daemon (installed under `/tmp`), a login shell on a PTY, output while the SSH connection is
//! gone, reattach from the offset over a new connection, takeover, the environment of each login, `close` with
//! hangup of jobs, a short orphan timeout, rights of folder and socket.
//!
//! The helpers and the daemon run with an own `HOME` under `/tmp` for each run, so the daemon's socket
//! (`$HOME/.tangram/run/<host>/`) and log (`$HOME/.tangram/log/`) are this run's own: a daemon of another run or of
//! the GUI is neither used nor touched. Everything is removed at the end.
//!
//! Ignored by default. Run:
//!   powershell -ExecutionPolicy Bypass -File scripts\build-helper.ps1 -Target x86_64-unknown-linux-musl
//!   powershell -ExecutionPolicy Bypass -File scripts\test-sshd-wsl.ps1 -Action Start
//!   cargo test -p tangram-remote --test wsl_sessions -- --ignored --test-threads=1 --nocapture
//!   powershell -ExecutionPolicy Bypass -File scripts\test-sshd-wsl.ps1 -Action Stop
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use tangram_proto::session::{
    AttachSession, CreateSession, DEFAULT_RING, EndReason, SessionInfo, SessionState,
};
use tangram_proto::{Connection, Item, Reply, Request, StreamHandle, StreamMsg};
use tangram_remote::exec::{self, Exec, SshExec};
use tangram_remote::script::HelperDir;
use tangram_remote::{
    Catalog, HelperPolicy, HelperState, Helpers, InstallPolicy, Options, SessionLinks, UpdatePolicy,
};
use tangram_ssh::{
    AuthMethod, ConnState, ConnectionKey, HostParams, IdentityAgent, PromptPolicy, SshManager,
    StrictHostKeyChecking,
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
    let dir = std::env::temp_dir().join(format!("tangram-sessions-wsl-{}", std::process::id()));
    common::sweep_stale_dirs("tangram-sessions-wsl-");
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

fn wait_connected(m: &SshManager, key: &ConnectionKey) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while m.state(key) != Some(ConnState::Connected) {
        assert!(Instant::now() < deadline, "{:?}", m.state(key));
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// This run's own `HOME` on the target: the daemon keeps its socket and log under `$HOME/.tangram`, so
/// with the test user's real home a daemon left from another run (or the GUI) would be used, and cleaning up
/// would take its socket away. Never inside the helper folder (the installer creates that one itself).
fn test_home() -> String {
    format!("/tmp/tangram-sessions-{}-home", std::process::id())
}

/// Runs every command of the helpers with [`test_home`] as `HOME` (inherited by the helpers and the daemon they
/// start). The sessions' shells still get the home from the password database.
struct HomeExec(SshExec);

impl Exec for HomeExec {
    fn exec(&self, key: &ConnectionKey, command: &str) -> Arc<dyn exec::Channel> {
        self.0
            .exec(key, &format!("env HOME={} {command}", test_home()))
    }
}

/// Runs `line` in the login shell (bash) of the test user, with `HOME` = [`test_home`].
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

/// Kills the daemons started from our helper and removes our folders, also after a failure.
struct Cleanup {
    m: Arc<SshManager>,
    params: HostParams,
    dir: String,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        let key = self.m.connect(&self.params, PromptPolicy::NoPrompts);
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.m.state(&key) != Some(ConnState::Connected) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let dir = &self.dir;
        let _ = sh(
            &self.m,
            &key,
            &format!(
                "for p in /proc/[0-9]*; do [ \"$(readlink $p/exe 2>/dev/null)\" = \"{dir}/bin/tangram-helper\" ] \
                 && kill -9 ${{p#/proc/}}; done; rm -rf \"{dir}\" \"{home}\"; true",
                home = test_home()
            ),
        );
    }
}

fn sid(n: u8) -> String {
    format!("{n:x}").repeat(32)
}

fn list(c: &Connection) -> Vec<SessionInfo> {
    match c.request(&Request::SessionList).unwrap() {
        Reply::Sessions(l) => l,
        r => panic!("{r:?}"),
    }
}

fn attach(c: &Connection, n: u8, from: Option<u64>) -> (StreamHandle, mpsc::Receiver<StreamMsg>) {
    c.stream_channel(&Request::SessionAttach(AttachSession {
        id: sid(n),
        from,
        cols: 100,
        rows: 30,
        window: 8,
        orphan_timeout_s: Some(600),
    }))
    .unwrap()
}

/// Output until `want` appears (credited as it comes); the offset after it.
fn read_until(
    h: &StreamHandle,
    rx: &mpsc::Receiver<StreamMsg>,
    want: &str,
    mut end: u64,
) -> (u64, String) {
    let mut got = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(15);
    while !String::from_utf8_lossy(&got).contains(want) {
        let left = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok(StreamMsg::Item(Item::SessionOutput { offset, bytes })) => {
                assert_eq!(offset, end, "no gap, nothing twice");
                end += bytes.len() as u64;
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
    (end, String::from_utf8_lossy(&got).into_owned())
}

fn input(c: &Connection, n: u8, text: &str) {
    c.request(&Request::SessionInput {
        id: sid(n),
        bytes: text.as_bytes().to_vec(),
    })
    .unwrap();
}

#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start and scripts/build-helper.ps1"]
fn durable_shell_survives_the_ssh_connection() {
    let catalog = Catalog::embedded();
    assert!(
        catalog.for_arch("x86_64").is_some(),
        "no x86_64 helper embedded: run scripts\\build-helper.ps1 first"
    );
    let p = params();
    let m = Arc::new(SshManager::new(Arc::new(|| {})).unwrap());
    let key = m.connect(&p, PromptPolicy::NoPrompts);
    wait_connected(&m, &key);
    let dir = format!("/tmp/tangram-sessions-{}", std::process::id());
    let _clean = Cleanup {
        m: Arc::clone(&m),
        params: p.clone(),
        dir: dir.clone(),
    };
    sh(&m, &key, "mkdir -p -m 700 \"$HOME\"");
    let helpers = Helpers::with(
        Arc::new(HomeExec(SshExec(Arc::clone(&m)))),
        Arc::new(|| {}),
        catalog,
        HelperDir::absolute(&dir).unwrap(),
        Options::default(),
    );
    let policy = HelperPolicy {
        install: InstallPolicy::Allowed,
        update: UpdatePolicy::Auto,
    };
    helpers.connected(&key, policy);
    assert_eq!(settle(&helpers, &key), HelperState::Idle);
    let links = SessionLinks::new(helpers.clone());

    // First login: a login shell on a PTY.
    let t0 = Instant::now();
    let c = links.connection(&key, Duration::from_secs(30)).unwrap();
    eprintln!(
        "session link (main helper + second helper): {:?}",
        t0.elapsed()
    );
    let t0 = Instant::now();
    let pid = match c
        .request(&Request::SessionCreate(CreateSession {
            id: sid(1),
            command: None,
            cwd: None,
            env: vec![
                ("TERM".into(), "xterm-256color".into()),
                ("TANGRAM_SESSIONS_TEST".into(), "yes".into()),
            ],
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
    eprintln!(
        "create (daemon start included): {:?}, pid {pid}",
        t0.elapsed()
    );
    let (h, rx) = attach(&c, 1, None);
    input(
        &c,
        1,
        "echo env=$TANGRAM_SESSIONS_TEST term=$TERM conn=${SSH_CONNECTION%% *} path=$PATH; tty\r",
    );
    let (end, out1) = read_until(&h, &rx, "env=yes term=xterm-256color", 0);
    eprintln!("first output: {:?}", t0.elapsed());
    let (mut end, out2) = read_until(&h, &rx, "/dev/pts/", end);
    let out = out1 + &out2;
    assert!(out.contains("conn=127.0.0.1"), "{out}");
    // Started through the helper's shell launcher: its folder is on PATH, for `tt`.
    assert!(out.contains(&format!("{dir}/bin")), "{out}");
    // A job that writes while we are away; and one with nohup that must survive `close`.
    // The sleep times carry this run's PID, so checks and `pkill` below never meet a parallel run's jobs.
    let (job, nohup_job) = (
        format!("sleep 1001{}", std::process::id()),
        format!("sleep 1002{}", std::process::id()),
    );
    input(
        &c,
        1,
        &format!(
            "(for i in 1 2 3; do sleep 1; echo tick$i; done) & {job} & nohup {nohup_job} >/dev/null 2>&1 &\r"
        ),
    );
    std::thread::sleep(Duration::from_millis(300));

    // Rights of the daemon's folder and socket, and the daemon runs in its own session. `$HOME` is this run's
    // own (see `sh`): the socket must be there, not in the test user's home or the `/tmp/tangram-<uid>` fallback.
    let host = sh(&m, &key, "hostname").trim().to_owned();
    let rights = sh(
        &m,
        &key,
        &format!(
            "stat -c '%a %F' \"$HOME/.tangram\" \"$HOME/.tangram/run\" \"$HOME/.tangram/run/{host}\" \
             \"$HOME/.tangram/run/{host}/sessions-v2.sock\""
        ),
    );
    eprintln!("rights:\n{rights}");
    assert_eq!(
        rights
            .lines()
            .map(|l| l.split(' ').next().unwrap_or(""))
            .collect::<Vec<_>>(),
        // umask 077 before bind: the socket node is srwx------ (no rights for group/other).
        vec!["700", "700", "700", "700"],
        "{rights}"
    );

    // The SSH connection goes away (as after sleep or a network change).
    drop(h);
    drop(c);
    links.disconnected(&key);
    helpers.disconnected(&key);
    m.disconnect(&key);
    let deadline = Instant::now() + Duration::from_secs(10);
    while m.state(&key) == Some(ConnState::Connected) {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_secs(4));

    // A new login: the shell is still there, and so is what it wrote meanwhile.
    let key2 = m.connect(&p, PromptPolicy::NoPrompts);
    assert_eq!(key2, key);
    wait_connected(&m, &key);
    helpers.connected(&key, policy);
    let t0 = Instant::now();
    let c = links.connection(&key, Duration::from_secs(30)).unwrap();
    eprintln!("reconnect: session link {:?}", t0.elapsed());
    let l = list(&c);
    assert_eq!(l.len(), 1, "{l:?}");
    assert_eq!(l[0].state, SessionState::Running);
    assert!(!l[0].attached);
    assert_eq!(l[0].pid, pid);
    let (h, rx) = attach(&c, 1, Some(end));
    let (e, out) = read_until(&h, &rx, "tick3", end);
    eprintln!("reattach to tick3: {:?}", t0.elapsed());
    assert!(out.contains("tick1") && out.contains("tick2"), "{out}");
    end = e;

    // A second client takes over.
    let c2 = links.connection(&key, Duration::from_secs(30)).unwrap();
    let (h2, rx2) = attach(&c2, 1, Some(end));
    loop {
        match rx.recv_timeout(Duration::from_secs(5)).unwrap() {
            StreamMsg::End(Ok(Reply::SessionEnd(EndReason::TakenOver))) => break,
            StreamMsg::Item(_) => {}
            other => panic!("{other:?}"),
        }
    }
    drop(h);

    // Sessions created later get the environment of their own login (here: another source port).
    match c2
        .request(&Request::SessionCreate(CreateSession {
            id: sid(2),
            command: None,
            cwd: Some("/tmp".into()),
            env: vec![("TERM".into(), "xterm-256color".into())],
            cols: 80,
            rows: 24,
            ring_limit: DEFAULT_RING,
            orphan_timeout_s: Some(2),
        }))
        .unwrap()
    {
        Reply::Pid(_) => {}
        r => panic!("{r:?}"),
    }
    assert_eq!(list(&c2).len(), 2);
    // Session 2 is never attached: its orphan timeout (2 s) ends it.
    std::thread::sleep(Duration::from_secs(4));
    let l = list(&c2);
    assert_eq!(l.len(), 1, "orphan ended: {l:?}");

    // Close: shell and its jobs get the hangup, nohup survives (like the end of an SSH session).
    c2.request(&Request::SessionClose { id: sid(1) }).unwrap();
    loop {
        match rx2.recv_timeout(Duration::from_secs(5)).unwrap() {
            StreamMsg::End(Ok(Reply::SessionEnd(EndReason::Closed))) => break,
            StreamMsg::Item(_) => {}
            other => panic!("{other:?}"),
        }
    }
    drop(h2);
    std::thread::sleep(Duration::from_millis(500));
    let procs = sh(&m, &key, "ps -u tangramtest -o pid=,args=");
    eprintln!("processes after close:\n{procs}");
    let runs = |cmd: &str| {
        procs
            .lines()
            .any(|l| l.split_whitespace().skip(1).collect::<Vec<_>>().join(" ") == cmd)
    };
    assert!(!runs(&job), "job got the hangup");
    assert!(runs(&nohup_job), "nohup survives");
    let _ = sh(
        &m,
        &key,
        &format!("pkill -u tangramtest -x -f '{nohup_job}'"),
    );
    assert!(list(&c2).is_empty());
    let log = sh(&m, &key, "cat \"$HOME/.tangram/log/session-daemon.log\"");
    eprintln!("daemon log:\n{log}");
    assert!(!log.contains("tick"), "no session output in the log");
}

/// The `shell` of a connection in a durable session: the command runs through the login shell instead of it
/// (`tangram_remote::shell_session_argv`), with a terminal; a command with arguments and the program it names
/// come through unchanged.
#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start and scripts/build-helper.ps1"]
fn durable_session_runs_the_shell_setting() {
    let catalog = Catalog::embedded();
    assert!(
        catalog.for_arch("x86_64").is_some(),
        "no x86_64 helper embedded: run scripts\\build-helper.ps1 first"
    );
    let p = params();
    let m = Arc::new(SshManager::new(Arc::new(|| {})).unwrap());
    let key = m.connect(&p, PromptPolicy::NoPrompts);
    wait_connected(&m, &key);
    let dir = format!("/tmp/tangram-sessions-shell-{}", std::process::id());
    let _clean = Cleanup {
        m: Arc::clone(&m),
        params: p.clone(),
        dir: dir.clone(),
    };
    sh(&m, &key, "mkdir -p -m 700 \"$HOME\"");
    let helpers = Helpers::with(
        Arc::new(HomeExec(SshExec(Arc::clone(&m)))),
        Arc::new(|| {}),
        catalog,
        HelperDir::absolute(&dir).unwrap(),
        Options::default(),
    );
    helpers.connected(
        &key,
        HelperPolicy {
            install: InstallPolicy::Allowed,
            update: UpdatePolicy::Auto,
        },
    );
    assert_eq!(settle(&helpers, &key), HelperState::Idle);
    let links = SessionLinks::new(helpers.clone());
    let c = links.connection(&key, Duration::from_secs(30)).unwrap();
    let create = |n: u8, command: &str| match c
        .request(&Request::SessionCreate(CreateSession {
            id: sid(n),
            command: Some(tangram_remote::shell_session_argv(command)),
            cwd: None,
            env: vec![("TERM".into(), "xterm-256color".into())],
            cols: 100,
            rows: 30,
            ring_limit: DEFAULT_RING,
            orphan_timeout_s: Some(60),
        }))
        .unwrap()
    {
        Reply::Pid(p) => p,
        r => panic!("{r:?}"),
    };
    create(3, "sh -i");
    let (h, rx) = attach(&c, 3, None);
    input(&c, 3, "echo shell=$0 tty=$(tty | cut -c1-9)\r");
    read_until(&h, &rx, "shell=sh tty=/dev/pts/", 0);
    input(&c, 3, "exit\r");
    drop(h);
    // Quotes and a `;` stay one command line for the login shell.
    create(4, "echo \"a  b\"; exec sh -i");
    let (h, rx) = attach(&c, 4, None);
    let (end, _) = read_until(&h, &rx, "a  b", 0);
    input(&c, 4, "echo shell=$0\r");
    read_until(&h, &rx, "shell=sh", end);
    let _ = c.request(&Request::SessionClose { id: sid(4) });
    drop(h);
}
