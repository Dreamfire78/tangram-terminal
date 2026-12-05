//! Terminals as another user against the OpenSSH test server in WSL: the stage scripts
//! of `tangram_remote::term_as` on a real PTY, as a normal shell channel and as a durable session of the login user's
//! daemon (`SESSION_SECRET`). Checks that the password never shows in the output, also not in the daemon's ring
//! (a full replay), and that a wrong one costs exactly one attempt.
//!
//! Test users: see `scripts/test-sshd-wsl.ps1` (random passwords on every start, read from files, never printed).
//! The helper and the daemon run from `/tmp/tangram-termas-<pid>` with an own `HOME` under `/tmp` (like
//! `wsl_sessions`), so nothing of another run or of the GUI is used or touched.
//!
//! Ignored by default. Run:
//!   powershell -ExecutionPolicy Bypass -File scripts\build-helper.ps1 -Target x86_64-unknown-linux-musl
//!   powershell -ExecutionPolicy Bypass -File scripts\test-sshd-wsl.ps1 -Action Start
//!   cargo test -p tangram-remote --test wsl_term_as -- --ignored --test-threads=1 --nocapture
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::io::Read;
use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use tangram_proto::session::{AttachSession, CreateSession, DEFAULT_RING, SessionErrorKind};
use tangram_proto::{Connection, Item, RemoteError, Reply, Request, SecretBytes, StreamMsg};
use tangram_remote::exec::{self, Exec, SshExec};
use tangram_remote::script::HelperDir;
use tangram_remote::term_as::{
    EXIT_NEEDS_PASSWORD, EXIT_NOT_ALLOWED, EXIT_SHELL_REFUSED, Marker, Stage, TermStart,
};
use tangram_remote::{
    Catalog, HelperPolicy, HelperState, Helpers, InstallPolicy, Options, SessionLinks, UpdatePolicy,
};
use tangram_ssh::{
    AuthMethod, ConnState, ConnectionKey, HostParams, IdentityAgent, PromptPolicy, PtySize, Secret,
    ShellExit, ShellOptions, SshManager, StrictHostKeyChecking,
};

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn test_dir() -> PathBuf {
    std::env::var_os("TANGRAM_SSHD_TEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("tangram-sshd-test"))
}

/// Password of a test user (random per start of the test server; never printed).
fn secret(user: &str) -> Secret {
    let file = if user == "tangramtest" {
        "password.txt".to_owned()
    } else {
        format!("password-{user}.txt")
    };
    Secret::new(
        std::fs::read_to_string(test_dir().join(file))
            .expect("run scripts\\test-sshd-wsl.ps1 -Action Start")
            .trim(),
    )
}

fn params(user: &str) -> HostParams {
    let port: u16 = std::fs::read_to_string(test_dir().join("port.txt"))
        .expect("run scripts\\test-sshd-wsl.ps1 -Action Start")
        .trim()
        .parse()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("tangram-termas-wsl-{}", std::process::id()));
    common::sweep_stale_dirs("tangram-termas-wsl-");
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
    p.alias = format!("wsl-{user}");
    p.user = user.into();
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

fn connect(user: &str) -> (Arc<SshManager>, HostParams, ConnectionKey) {
    let p = params(user);
    let m = Arc::new(SshManager::new(Arc::new(|| {})).unwrap());
    let key = m.connect(&p, PromptPolicy::NoPrompts);
    let deadline = Instant::now() + Duration::from_secs(20);
    while m.state(&key) != Some(ConnState::Connected) {
        assert!(Instant::now() < deadline, "{:?}", m.state(&key));
        std::thread::sleep(Duration::from_millis(20));
    }
    (m, p, key)
}

/// What a terminal run showed (markers removed) and how it ended.
struct Run {
    text: String,
    raw: Vec<u8>,
    markers: Vec<Marker>,
    exit: Option<ShellExit>,
}

/// Runs `start` on a normal shell channel. On our prompt it sends `password` (once); a second prompt closes the
/// channel. `then`: a line typed after the OK marker (e.g. `id -un; exit`).
fn plain(
    m: &Arc<SshManager>,
    p: &HostParams,
    start: &TermStart,
    password: Option<&Secret>,
    then: &str,
) -> Run {
    let mut opts = ShellOptions::new(PtySize::cells(30, 100));
    opts.command = start.channel_command();
    let sh = m.open_shell(p, opts, PromptPolicy::NoPrompts);
    let mut reader = sh.take_reader().unwrap();
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut buf = vec![0u8; 8192];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if tx.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });
    let mut f = start.filter();
    let (mut text, mut raw, mut markers) = (Vec::new(), Vec::new(), Vec::new());
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let Ok(chunk) = rx.recv_timeout(left) else {
            break;
        };
        raw.extend_from_slice(&chunk);
        let (out, found) = f.feed(&chunk);
        text.extend(out);
        for mk in found {
            markers.push(mk);
            match mk {
                Marker::Prompt if markers.iter().filter(|m| **m == Marker::Prompt).count() == 1 => {
                    if let Some(pw) = password {
                        sh.write(pw.expose().as_bytes());
                        sh.write(b"\n");
                    }
                }
                // A second prompt: the password was wrong; never a second try.
                Marker::Prompt => sh.close(),
                Marker::Ok if !then.is_empty() => {
                    sh.write(then.as_bytes());
                }
                _ => {}
            }
        }
    }
    text.extend(f.finish());
    let t0 = Instant::now();
    while sh.exit().is_none() && t0.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(20));
    }
    Run {
        text: String::from_utf8_lossy(&text).into_owned(),
        raw,
        markers,
        exit: sh.exit(),
    }
}

fn assert_hidden(run: &Run, pw: &Secret) {
    let pw = pw.expose().as_bytes();
    assert!(
        !run.raw.windows(pw.len()).any(|w| w == pw),
        "the password showed in the output"
    );
    assert!(
        !run.text.contains("TANGRAM-RUNAS"),
        "a marker showed: {}",
        run.text
    );
}

#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start"]
fn plain_terminal_as_root_over_sudo() {
    let _s = serial();
    let (m, p, _) = connect("tangramsudo");
    let pw = secret("tangramsudo");
    // Without a password: the policy check wants one; nothing was asked (no PAM run).
    let probe = TermStart::new(Stage::Probe, "root").unwrap();
    let r = plain(&m, &p, &probe, None, "");
    assert_eq!(r.markers, vec![Marker::NeedsPassword], "{}", r.text);
    assert_eq!(r.exit, Some(ShellExit::Code(EXIT_NEEDS_PASSWORD as u32)));
    // With it: one prompt, the password, OK, a root shell.
    let t0 = Instant::now();
    let sudo = TermStart::new(Stage::Sudo, "root").unwrap();
    let r = plain(&m, &p, &sudo, Some(&pw), "id -un; exit\r");
    eprintln!("sudo stage until the end: {:?}", t0.elapsed());
    assert_eq!(r.markers, vec![Marker::Prompt, Marker::Ok], "{}", r.text);
    assert!(r.text.contains("root"), "{}", r.text);
    assert_hidden(&r, &pw);
    // Wrong password: the second prompt closes the channel (one failed attempt, nothing more sent).
    let wrong = Secret::new("not-the-password-0");
    let sudo = TermStart::new(Stage::Sudo, "root").unwrap();
    let r = plain(&m, &p, &sudo, Some(&wrong), "id -un; exit\r");
    assert_eq!(
        r.markers,
        vec![Marker::Prompt, Marker::Prompt],
        "{}",
        r.text
    );
    assert!(!r.text.contains("root\r\n"), "{}", r.text);
    assert_hidden(&r, &wrong);
}

#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start"]
fn plain_terminal_sudo_variants() {
    let _s = serial();
    // NOPASSWD: the probe goes straight to the shell.
    let (m, p, _) = connect("tangramnopw");
    let probe = TermStart::new(Stage::Probe, "root").unwrap();
    let r = plain(&m, &p, &probe, None, "id -un; exit\r");
    assert_eq!(r.markers, vec![Marker::Ok], "{}", r.text);
    assert!(r.text.contains("root"), "{}", r.text);
    // No sudo rights at all: `sudo -v` refuses without asking (sudo 1.9.17), "not allowed" (exit 96); the
    // password was never sent.
    let (m, p, _) = connect("tangramtest");
    let pw = secret("tangramtest");
    let sudo = TermStart::new(Stage::Sudo, "root").unwrap();
    let r = plain(&m, &p, &sudo, Some(&pw), "");
    assert_eq!(r.markers, vec![Marker::NotAllowed], "{}", r.text);
    assert_eq!(r.exit, Some(ShellExit::Code(EXIT_NOT_ALLOWED as u32)));
    assert_hidden(&r, &pw);
    // Rules for other commands only: -v passes, the shell is refused (exit 95).
    let (m, p, _) = connect("tangramlimit");
    let pw = secret("tangramlimit");
    let sudo = TermStart::new(Stage::Sudo, "root").unwrap();
    let r = plain(&m, &p, &sudo, Some(&pw), "");
    assert_eq!(
        r.markers,
        vec![Marker::Prompt, Marker::ShellRefused],
        "{}",
        r.text
    );
    assert_eq!(r.exit, Some(ShellExit::Code(EXIT_SHELL_REFUSED as u32)));
    assert_hidden(&r, &pw);
}

#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start"]
fn plain_terminal_su_with_the_user_typing() {
    let _s = serial();
    let (m, p, _) = connect("tangramlimit");
    let pw = secret("tangramtarget");
    let su = TermStart::new(Stage::Su, "tangramtarget").unwrap();
    let mut opts = ShellOptions::new(PtySize::cells(30, 100));
    opts.command = su.channel_command();
    let sh = m.open_shell(&p, opts, PromptPolicy::NoPrompts);
    let mut reader = sh.take_reader().unwrap();
    // The user waits for su's prompt (whatever its language) and types; echo is off by then.
    let mut raw = Vec::new();
    let mut buf = vec![0u8; 4096];
    let n = reader.read(&mut buf).unwrap();
    raw.extend_from_slice(&buf[..n]);
    std::thread::sleep(Duration::from_millis(300));
    sh.write(pw.expose().as_bytes());
    sh.write(b"\r");
    let mut f = su.filter();
    let (mut text, mut markers) = f.feed(&raw);
    let deadline = Instant::now() + Duration::from_secs(20);
    while !String::from_utf8_lossy(&text).contains("whoami=tangramtarget") {
        assert!(
            Instant::now() < deadline,
            "{}",
            String::from_utf8_lossy(&text)
        );
        let n = reader.read(&mut buf).unwrap();
        assert!(n > 0, "{}", String::from_utf8_lossy(&text));
        raw.extend_from_slice(&buf[..n]);
        let (o, mk) = f.feed(&buf[..n]);
        text.extend(o);
        if mk.contains(&Marker::Ok) {
            sh.write(b"echo whoami=$(id -un) jc=$(set -o | grep -c monitor.*on)\r");
        }
        markers.extend(mk);
    }
    assert_eq!(markers, vec![Marker::Ok]);
    let t = String::from_utf8_lossy(&text);
    assert!(t.contains("jc=1") && !t.contains("no job control"), "{t}");
    let pwb = pw.expose().as_bytes();
    assert!(!raw.windows(pwb.len()).any(|w| w == pwb), "password echoed");
    sh.close();
}

// ----- durable sessions -----------------------------------------------------------------------------------------

fn test_home(user: &str) -> String {
    format!("/tmp/tangram-termas-{}-{user}-home", std::process::id())
}

/// Every command of the helpers with this run's own `HOME` (daemon socket and log under it).
struct HomeExec(SshExec, String);

impl Exec for HomeExec {
    fn exec(&self, key: &ConnectionKey, command: &str) -> Arc<dyn exec::Channel> {
        self.0.exec(key, &format!("env HOME={} {command}", self.1))
    }
}

fn sh_line(m: &Arc<SshManager>, key: &ConnectionKey, line: &str) -> String {
    let ch = SshExec(Arc::clone(m)).exec(key, line);
    let out = exec::run(&ch, None, Duration::from_secs(20)).unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// The daemon of one test user with its own folders; kills its processes and removes them at the end.
struct Daemon {
    m: Arc<SshManager>,
    key: ConnectionKey,
    dir: String,
    home: String,
    links: SessionLinks,
}

impl Daemon {
    fn new(user: &str) -> Daemon {
        assert!(
            Catalog::embedded().for_arch("x86_64").is_some(),
            "no x86_64 helper embedded: run scripts\\build-helper.ps1 first"
        );
        let (m, _p, key) = connect(user);
        let dir = format!("/tmp/tangram-termas-{}-{user}", std::process::id());
        let home = test_home(user);
        sh_line(
            &m,
            &key,
            &format!("rm -rf {dir} {home}; mkdir -p -m 700 {home}"),
        );
        let helpers = Helpers::with(
            Arc::new(HomeExec(SshExec(Arc::clone(&m)), home.clone())),
            Arc::new(|| {}),
            Catalog::embedded(),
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
        let deadline = Instant::now() + Duration::from_secs(60);
        while helpers.state(&key) != HelperState::Idle {
            assert!(Instant::now() < deadline, "{:?}", helpers.state(&key));
            std::thread::sleep(Duration::from_millis(20));
        }
        let links = SessionLinks::new(helpers);
        Daemon {
            m,
            key,
            dir,
            home,
            links,
        }
    }

    fn conn(&self) -> Connection {
        self.links
            .connection(&self.key, Duration::from_secs(30))
            .unwrap()
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = sh_line(
            &self.m,
            &self.key,
            &format!(
                "for p in /proc/[0-9]*; do [ \"$(readlink $p/exe 2>/dev/null)\" = \"{d}/bin/tangram-helper\" ] \
                 && kill -9 ${{p#/proc/}}; done; rm -rf \"{d}\" \"{h}\"; true",
                d = self.dir,
                h = self.home
            ),
        );
    }
}

fn sid(n: u8) -> String {
    format!("{n:x}").repeat(32)
}

fn create(c: &Connection, n: u8, argv: Vec<String>) {
    let r = c
        .request(&Request::SessionCreate(CreateSession {
            id: sid(n),
            command: Some(argv),
            cwd: None,
            env: vec![("TERM".into(), "xterm-256color".into())],
            cols: 100,
            rows: 30,
            ring_limit: DEFAULT_RING,
            orphan_timeout_s: Some(600),
        }))
        .unwrap();
    assert!(matches!(r, Reply::Pid(_)), "{r:?}");
}

/// Attaches to session `n` and reads until `stop` says so (or the session ends): (raw output, ended).
fn follow(
    c: &Connection,
    n: u8,
    from: Option<u64>,
    mut on: impl FnMut(&[u8]) -> bool,
) -> (Vec<u8>, bool) {
    let (h, rx) = c
        .stream_channel(&Request::SessionAttach(AttachSession {
            id: sid(n),
            from,
            cols: 100,
            rows: 30,
            window: 8,
            orphan_timeout_s: Some(600),
        }))
        .unwrap();
    let mut raw = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        // A replay (`from: None`) ends when nothing more comes for a second.
        let left = deadline.saturating_duration_since(Instant::now());
        let left = if from.is_none() && !raw.is_empty() {
            left.min(Duration::from_secs(1))
        } else {
            left
        };
        match rx.recv_timeout(left) {
            Ok(StreamMsg::Item(Item::SessionOutput { bytes, .. })) => {
                raw.extend_from_slice(&bytes);
                h.credit(1);
                if on(&bytes) {
                    return (raw, false);
                }
            }
            Ok(StreamMsg::Item(_)) => {}
            Ok(StreamMsg::End(_)) | Err(_) => return (raw, true),
        }
    }
}

fn input(c: &Connection, n: u8, bytes: &[u8]) {
    c.request(&Request::SessionInput {
        id: sid(n),
        bytes: bytes.to_vec(),
    })
    .unwrap();
}

fn secret_req(c: &Connection, n: u8, pw: &Secret, wait_ms: u32) -> Result<Reply, RemoteError> {
    let mut b = pw.expose().as_bytes().to_vec();
    b.push(b'\n');
    c.request_timeout(
        &Request::SessionSecret {
            id: sid(n),
            secret: SecretBytes::new(b),
            wait_ms,
        },
        Duration::from_millis(u64::from(wait_ms) + 5000),
    )
}

#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start and scripts/build-helper.ps1"]
fn durable_terminal_as_root_keeps_the_password_out_of_the_ring() {
    let _s = serial();
    let d = Daemon::new("tangramsudo");
    let pw = secret("tangramsudo");
    let c = d.conn();
    let start = TermStart::new(Stage::Sudo, "root").unwrap();
    create(&c, 1, start.session_argv().unwrap());
    let mut f = start.filter();
    let mut markers = Vec::new();
    let t0 = Instant::now();
    let (raw, ended) = follow(&c, 1, Some(0), |bytes| {
        let (_, found) = f.feed(bytes);
        for mk in found {
            markers.push(mk);
            match mk {
                Marker::Prompt => {
                    // The daemon writes it only at the quiet prompt of the session's own process.
                    let r = secret_req(&c, 1, &pw, 10_000);
                    assert!(matches!(r, Ok(Reply::Unit)), "{r:?}");
                }
                Marker::Ok => {
                    eprintln!("durable sudo until OK: {:?}", t0.elapsed());
                    input(
                        &c,
                        1,
                        b"echo whoami=$(id -un) jc=$(set -o | grep -c monitor.*on)\r",
                    );
                }
                _ => {}
            }
        }
        String::from_utf8_lossy(bytes).contains("whoami=root")
    });
    assert!(!ended, "{}", String::from_utf8_lossy(&raw));
    assert_eq!(markers, vec![Marker::Prompt, Marker::Ok]);
    let text = String::from_utf8_lossy(&raw);
    assert!(
        text.contains("jc=1") && !text.contains("no job control"),
        "{text}"
    );
    // Now the root shell: a password request finds no prompt there (readline, other process group).
    let r = secret_req(&c, 1, &Secret::new("never-written-0"), 500);
    match r {
        Err(RemoteError::Session(e)) => assert_eq!(e.kind, SessionErrorKind::NoPrompt),
        other => panic!("{other:?}"),
    }
    // The whole ring after a restart of the program: no password, no marker as text.
    let (replay, _) = follow(&c, 1, None, |_| false);
    let pwb = pw.expose().as_bytes();
    assert!(
        !replay.windows(pwb.len()).any(|w| w == pwb),
        "password in the ring"
    );
    assert!(
        !replay.windows(15).any(|w| w == b"never-written-0"),
        "written at the shell"
    );
    assert!(String::from_utf8_lossy(&replay).contains("whoami=root"));
    // The daemon's log has no input.
    let log = sh_line(
        &d.m,
        &d.key,
        &format!("cat {}/.tangram/log/session-daemon.log 2>/dev/null", d.home),
    );
    assert!(!log.contains(pw.expose()), "password in the daemon log");
    let _ = c.request(&Request::SessionClose { id: sid(1) });
}

#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start and scripts/build-helper.ps1"]
fn durable_terminal_as_target_over_su_and_reattach() {
    let _s = serial();
    let d = Daemon::new("tangramlimit");
    let pw = secret("tangramtarget");
    let c = d.conn();
    let start = TermStart::new(Stage::Su, "tangramtarget").unwrap();
    create(&c, 2, start.session_argv().unwrap());
    // The password goes along at once: the daemon waits for su's prompt (its language does not matter).
    let c2 = c.clone();
    let pw2 = Secret::new(pw.expose());
    let sent = std::thread::spawn(move || secret_req(&c2, 2, &pw2, 15_000));
    let mut f = start.filter();
    let mut markers = Vec::new();
    let (raw, ended) = follow(&c, 2, Some(0), |bytes| {
        let (_, found) = f.feed(bytes);
        for mk in found {
            markers.push(mk);
            if mk == Marker::Ok {
                input(
                    &c,
                    2,
                    b"echo whoami=$(id -un) jc=$(set -o | grep -c monitor.*on)\r",
                );
            }
        }
        String::from_utf8_lossy(bytes).contains("whoami=tangramtarget")
    });
    assert!(!ended, "{}", String::from_utf8_lossy(&raw));
    // The interactive shell has the terminal (job control), not a new session without one.
    let text = String::from_utf8_lossy(&raw);
    assert!(
        text.contains("jc=1") && !text.contains("no job control"),
        "{text}"
    );
    assert!(matches!(sent.join().unwrap(), Ok(Reply::Unit)));
    assert_eq!(markers, vec![Marker::Ok]);
    // Detach, attach again from the start (program restart): the shell of the target, no password anywhere.
    let (replay, _) = follow(&c, 2, None, |_| false);
    let pwb = pw.expose().as_bytes();
    assert!(
        !replay.windows(pwb.len()).any(|w| w == pwb),
        "password in the ring"
    );
    input(&c, 2, b"echo again=$(id -un)\r");
    let (after, _) = follow(&c, 2, None, |b| {
        String::from_utf8_lossy(b).contains("again=tangramtarget")
    });
    assert!(String::from_utf8_lossy(&after).contains("again=tangramtarget"));
    // A wrong su password: su ends (exit 1), no OK, exactly one attempt.
    create(
        &c,
        3,
        TermStart::new(Stage::Su, "tangramtarget")
            .unwrap()
            .session_argv()
            .unwrap(),
    );
    let r = secret_req(&c, 3, &Secret::new("not-the-password-1"), 15_000);
    assert!(matches!(r, Ok(Reply::Unit)), "{r:?}");
    let (raw, ended) = follow(&c, 3, Some(0), |_| false);
    assert!(ended);
    assert!(!String::from_utf8_lossy(&raw).contains("not-the-password-1"));
    let list = match c.request(&Request::SessionList).unwrap() {
        Reply::Sessions(l) => l,
        r => panic!("{r:?}"),
    };
    let s3 = list.iter().find(|s| s.id == sid(3)).unwrap();
    assert!(
        matches!(
            s3.state,
            tangram_proto::SessionState::Exited { code: Some(1), .. }
        ),
        "{:?}",
        s3.state
    );
    for n in [2, 3] {
        let _ = c.request(&Request::SessionClose { id: sid(n) });
    }
}
