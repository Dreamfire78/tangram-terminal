//! `tt view` output streams end to end against the OpenSSH test server in WSL (user `tangramtest`): in a
//! durable session `seq 1 5 | tt view` and `tt view -- sh -c …` announce a stream to the program (an event of
//! the helper), the program takes it with `ShellStream` and gets the output (stdout and stderr apart), then the
//! end (end of input or exit code); `tt` leaves with the command's exit code. Closing the stream (`CANCEL`, as
//! closing the block does) ends `tt` and its command at once.
//!
//! Everything runs with an own `HOME` under `/tmp` (helper in `$HOME/.tangram`, daemon socket and log there), so
//! the test user's real home and a daemon of the GUI are neither used nor touched. Everything is removed at the end.
//!
//! Ignored by default. Run:
//!   powershell -ExecutionPolicy Bypass -File scripts\build-helper.ps1 -Target x86_64-unknown-linux-musl
//!   powershell -ExecutionPolicy Bypass -File scripts\test-sshd-wsl.ps1 -Action Start
//!   cargo test -p tangram-remote --test wsl_tt_stream -- --ignored --test-threads=1 --nocapture
//!   powershell -ExecutionPolicy Bypass -File scripts\test-sshd-wsl.ps1 -Action Stop
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use tangram_proto::pipe::{Channel, StreamEnd, StreamKind};
use tangram_proto::session::{AttachSession, CreateSession, DEFAULT_RING};
use tangram_proto::shell::ShellEvent;
use tangram_proto::{Connection, Item, Reply, Request, StreamHandle, StreamMsg};
use tangram_remote::exec::{self, Exec, SshExec};
use tangram_remote::script::HelperDir;
use tangram_remote::{
    Catalog, HelperEvent, HelperPolicy, HelperState, Helpers, InstallPolicy, Options, SessionLinks,
    UpdatePolicy,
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
    let dir = std::env::temp_dir().join(format!("tangram-ttstream-wsl-{}", std::process::id()));
    common::sweep_stale_dirs("tangram-ttstream-wsl-");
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

/// This run's own `HOME` on the target.
fn test_home() -> String {
    format!("/tmp/tangram-ttstream-{}-home", std::process::id())
}

/// Runs every command of the helpers with [`test_home`] as `HOME`.
struct HomeExec(SshExec);

impl Exec for HomeExec {
    fn exec(&self, key: &ConnectionKey, command: &str) -> Arc<dyn exec::Channel> {
        self.0
            .exec(key, &format!("env HOME={} {command}", test_home()))
    }
}

/// Runs `line` with `HOME` = [`test_home`].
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

/// Kills the helpers, daemon and test commands of this run and removes its home, also after a failure.
struct Cleanup {
    m: Arc<SshManager>,
    params: HostParams,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        let key = self.m.connect(&self.params, PromptPolicy::NoPrompts);
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.m.state(&key) != Some(ConnState::Connected) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let home = test_home();
        let _ = sh(
            &self.m,
            &key,
            &format!(
                "pkill -f [t]tstream-loop-{pid}; \
                 for p in /proc/[0-9]*; do [ \"$(readlink $p/exe 2>/dev/null)\" = \"{home}/.tangram/bin/tangram-helper\" ] \
                 && kill -9 ${{p#/proc/}}; done; rm -rf \"{home}\"; true",
                pid = std::process::id()
            ),
        );
    }
}

/// Session output until `want` appears (credited as it comes).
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

/// The next stream announced by a shell of `key`.
fn next_stream(helpers: &Helpers) -> (u64, StreamKind, String) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        for e in helpers.drain_events() {
            if let HelperEvent::Shell {
                event:
                    ShellEvent::Stream {
                        stream,
                        kind,
                        title,
                    },
                ..
            } = e
            {
                return (stream, kind, title);
            }
        }
        assert!(Instant::now() < deadline, "no stream announced");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Takes the stream and reads it to its end: (stdout, stderr, end).
fn take_all(c: &Connection, stream: u64) -> (String, String, StreamEnd) {
    let (h, rx) = c
        .stream_channel(&Request::ShellStream { stream, window: 8 })
        .unwrap();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    loop {
        match rx.recv_timeout(Duration::from_secs(15)).unwrap() {
            StreamMsg::Item(Item::ShellData { channel, bytes }) => {
                match channel {
                    Channel::Out => out.extend_from_slice(&bytes),
                    Channel::Err => err.extend_from_slice(&bytes),
                }
                h.credit(1);
            }
            StreamMsg::Item(_) => {}
            StreamMsg::End(Ok(Reply::ShellEnd(end))) => {
                return (
                    String::from_utf8_lossy(&out).into_owned(),
                    String::from_utf8_lossy(&err).into_owned(),
                    end,
                );
            }
            other => panic!("unexpected {other:?}"),
        }
    }
}

/// The value after `rc=` in the line that the shell printed for `tag` (not the echo of the typed line).
fn rc(out: &str, tag: &str) -> String {
    let mark = format!("{tag} rc=");
    out.lines()
        .filter_map(|l| l.find(&mark).map(|i| &l[i + mark.len()..]))
        .map(str::trim_end)
        .find(|v| !v.starts_with('$'))
        .unwrap_or_else(|| panic!("no {mark} in {out}"))
        .to_owned()
}

#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start and scripts/build-helper.ps1"]
fn tt_view_streams_output_from_a_durable_session() {
    let catalog = Catalog::embedded();
    assert!(
        catalog.for_arch("x86_64").is_some(),
        "no x86_64 helper embedded: run scripts\\build-helper.ps1 first"
    );
    let p = params();
    let m = Arc::new(SshManager::new(Arc::new(|| {})).unwrap());
    let key = m.connect(&p, PromptPolicy::NoPrompts);
    wait_connected(&m, &key);
    let _clean = Cleanup {
        m: Arc::clone(&m),
        params: p.clone(),
    };
    let home = test_home();
    sh(&m, &key, "mkdir -p -m 700 \"$HOME\"");
    let helpers = Helpers::with(
        Arc::new(HomeExec(SshExec(Arc::clone(&m)))),
        Arc::new(|| {}),
        catalog,
        HelperDir::absolute(&format!("{home}/.tangram")).unwrap(),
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
    let c: Connection = links.connection(&key, Duration::from_secs(30)).unwrap();
    let id = "a7".repeat(16);
    match c
        .request(&Request::SessionCreate(CreateSession {
            id: id.clone(),
            command: None,
            cwd: None,
            env: vec![("TERM".into(), "xterm-256color".into())],
            cols: 120,
            rows: 30,
            ring_limit: DEFAULT_RING,
            orphan_timeout_s: Some(600),
        }))
        .unwrap()
    {
        Reply::Pid(_) => {}
        r => panic!("{r:?}"),
    }
    let (h, rx) = c
        .stream_channel(&Request::SessionAttach(AttachSession {
            id: id.clone(),
            from: None,
            cols: 120,
            rows: 30,
            window: 8,
            orphan_timeout_s: Some(600),
        }))
        .unwrap();
    let type_line = |line: &str| {
        c.request(&Request::SessionInput {
            id: id.clone(),
            bytes: format!("{line}\r").into_bytes(),
        })
        .unwrap();
    };
    // The program's side as the app does it: a connection of the helper hub.
    let app = helpers.connection(&key, Duration::from_secs(5)).unwrap();

    // Pipe form: stdin of `tt`, end of input, exit code 0.
    type_line("seq 1 5 | tt view; echo pipe rc=$?");
    let (stream, kind, title) = next_stream(&helpers);
    assert_eq!(kind, StreamKind::Pipe);
    assert_eq!(title, "");
    let (out, err, end) = take_all(&app, stream);
    assert_eq!(out, "1\n2\n3\n4\n5\n");
    assert_eq!(err, "");
    assert_eq!(end, StreamEnd::Eof);
    assert_eq!(rc(&read_until(&h, &rx, "pipe rc=0"), "pipe"), "0");

    // Command form: stdout and stderr apart, the exit code to the program and to the shell.
    type_line("tt view -- sh -c 'echo a; echo b >&2; exit 3'; echo cmd rc=$?");
    let (stream, kind, title) = next_stream(&helpers);
    assert_eq!(kind, StreamKind::Command);
    assert_eq!(title, "sh -c \"echo a; echo b >&2; exit 3\"");
    let (out, err, end) = take_all(&app, stream);
    assert_eq!(out, "a\n");
    assert_eq!(err, "b\n");
    assert_eq!(end, StreamEnd::Exit(3));
    assert_eq!(rc(&read_until(&h, &rx, "cmd rc=3"), "cmd"), "3");

    // Closing the stream (the block) while the command runs: `tt` and the command end at once.
    let pid = std::process::id();
    type_line(&format!(
        "tt view -- sh -c 'while :; do echo x; sleep 0.2; done' ttstream-loop-{pid}; echo loop rc=$?"
    ));
    let (stream, _, _) = next_stream(&helpers);
    let (sh_handle, sh_rx) = app
        .stream_channel(&Request::ShellStream { stream, window: 8 })
        .unwrap();
    match sh_rx.recv_timeout(Duration::from_secs(15)).unwrap() {
        StreamMsg::Item(_) => {}
        other => panic!("unexpected {other:?}"),
    }
    let t0 = Instant::now();
    drop(sh_handle);
    drop(sh_rx);
    let out = read_until(&h, &rx, "loop rc=1");
    assert_eq!(rc(&out, "loop"), "1");
    assert!(t0.elapsed() < Duration::from_secs(5), "{:?}", t0.elapsed());
    eprintln!("closed after {:?}: {out}", t0.elapsed());
    let left = sh(
        &m,
        &key,
        &format!("sleep 0.5; pgrep -f [t]tstream-loop-{pid} || echo none"),
    );
    assert_eq!(left.trim(), "none", "command still running");

    let _ = c.request(&Request::SessionClose { id });
}
