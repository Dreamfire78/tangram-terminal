//! Looking after the durable sessions of a target against the OpenSSH test server in WSL (user
//! `tangramtest`): list them without starting a daemon, a session "as root" (our own switch script) among them,
//! end one, end all, refuse to remove the helper while sessions run, remove it (nothing of it left: files and
//! processes), install it again; and a target without a helper (nothing installed, nothing started).
//!
//! The helper lives in `$HOME/.tangram` of an own `HOME` under `/tmp` for each run, as in production where the
//! daemon's socket folder lies below the helper's folder: a daemon of another run or of the GUI is neither used
//! nor touched. Everything is removed at the end.
//!
//! Ignored by default. Run:
//!   powershell -ExecutionPolicy Bypass -File scripts\build-helper.ps1
//!   powershell -ExecutionPolicy Bypass -File scripts\test-sshd-wsl.ps1 -Action Start
//!   cargo test -p tangram-remote --test wsl_manage -- --ignored --test-threads=1 --nocapture
//!   powershell -ExecutionPolicy Bypass -File scripts\test-sshd-wsl.ps1 -Action Stop
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tangram_proto::session::{CreateSession, DEFAULT_RING};
use tangram_proto::{Reply, Request};
use tangram_remote::exec::{self, Exec, SshExec};
use tangram_remote::script::HelperDir;
use tangram_remote::term_as::{Stage, TermStart};
use tangram_remote::{
    Catalog, HelperPolicy, HelperState, Helpers, InstallPolicy, ManageError, Options, RemoveKind,
    SessionLinks, UpdatePolicy,
};
use tangram_ssh::{
    AuthMethod, ConnState, ConnectionKey, HostParams, IdentityAgent, PromptPolicy, SshManager,
    StrictHostKeyChecking,
};

const WAIT: Duration = Duration::from_secs(30);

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
    let dir = std::env::temp_dir().join(format!("tangram-manage-wsl-{}", std::process::id()));
    common::sweep_stale_dirs("tangram-manage-wsl-");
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

/// Runs every command of the helpers with `HOME` = `home` (inherited by the helpers and the daemon).
struct HomeExec(SshExec, String);

impl Exec for HomeExec {
    fn exec(&self, key: &ConnectionKey, command: &str) -> Arc<dyn exec::Channel> {
        self.0.exec(key, &format!("env HOME={} {command}", self.1))
    }
}

fn sh(m: &Arc<SshManager>, key: &ConnectionKey, line: &str) -> String {
    let ch = SshExec(Arc::clone(m)).exec(key, line);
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

/// PIDs of the processes that run the helper of `dir` (also a deleted binary).
fn helper_processes(m: &Arc<SshManager>, key: &ConnectionKey, dir: &str) -> Vec<String> {
    sh(
        m,
        key,
        &format!(
            "for p in /proc/[0-9]*; do e=$(readlink $p/exe 2>/dev/null); \
             case \"$e\" in \"{dir}/bin/tangram-helper\"|\"{dir}/bin/tangram-helper (deleted)\") echo ${{p#/proc/}};; esac; done"
        ),
    )
    .split_whitespace()
    .map(str::to_owned)
    .collect()
}

/// Kills what our helper started and removes our home, also after a failure.
struct Cleanup {
    m: Arc<SshManager>,
    params: HostParams,
    home: String,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        let key = self.m.connect(&self.params, PromptPolicy::NoPrompts);
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.m.state(&key) != Some(ConnState::Connected) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        let home = &self.home;
        let _ = sh(
            &self.m,
            &key,
            &format!(
                "for p in /proc/[0-9]*; do case \"$(readlink $p/exe 2>/dev/null)\" in \"{home}/.tangram/bin/tangram-helper\"*) \
                 kill -9 ${{p#/proc/}};; esac; done; rm -rf \"{home}\"; true"
            ),
        );
    }
}

fn sid(n: u8) -> String {
    format!("{n:x}").repeat(32)
}

fn create(c: &tangram_proto::Connection, n: u8, command: Option<Vec<String>>) {
    match c
        .request(&Request::SessionCreate(CreateSession {
            id: sid(n),
            command,
            cwd: None,
            env: vec![("TERM".into(), "xterm-256color".into())],
            cols: 100,
            rows: 30,
            ring_limit: DEFAULT_RING,
            orphan_timeout_s: Some(600),
        }))
        .unwrap()
    {
        Reply::Pid(_) => {}
        r => panic!("{r:?}"),
    }
}

fn ids(h: &Helpers, key: &ConnectionKey) -> Vec<String> {
    let mut v: Vec<String> = h
        .list_sessions(key, WAIT)
        .unwrap()
        .into_iter()
        .map(|s| s.id)
        .collect();
    v.sort();
    v
}

#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start and scripts/build-helper.ps1"]
fn sessions_are_listed_ended_and_the_helper_removed() {
    let catalog = Catalog::embedded();
    assert!(
        catalog.for_arch("x86_64").is_some(),
        "no x86_64 helper embedded: run scripts\\build-helper.ps1 first"
    );
    let p = params();
    let m = Arc::new(SshManager::new(Arc::new(|| {})).unwrap());
    let key = m.connect(&p, PromptPolicy::NoPrompts);
    wait_connected(&m, &key);
    let home = format!("/tmp/tangram-manage-{}-home", std::process::id());
    let dir = format!("{home}/.tangram");
    let _clean = Cleanup {
        m: Arc::clone(&m),
        params: p.clone(),
        home: home.clone(),
    };
    sh(&m, &key, &format!("mkdir -p -m 700 \"{home}\""));
    let helpers = Helpers::with(
        Arc::new(HomeExec(SshExec(Arc::clone(&m)), home.clone())),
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

    // No daemon: an empty list, and looking did not start one.
    assert_eq!(ids(&helpers, &key), Vec::<String>::new());
    std::thread::sleep(Duration::from_millis(300));
    let socks = sh(
        &m,
        &key,
        &format!("ls {dir}/run/*/sessions-v*.sock 2>/dev/null; true"),
    );
    assert!(socks.trim().is_empty(), "a daemon was started: {socks}");
    assert_eq!(
        helper_processes(&m, &key, &dir).len(),
        1,
        "only the helper runs"
    );

    // Two sessions: a login shell and one "as root" over our own switch script (it waits for a password or
    // fails; it is a session of the login user either way).
    let links = SessionLinks::new(helpers.clone());
    let c = links.connection(&key, WAIT).unwrap();
    create(&c, 1, None);
    let root = TermStart::new(Stage::Probe, "root")
        .unwrap()
        .session_argv()
        .unwrap();
    create(&c, 2, Some(root));
    let list = helpers.list_sessions(&key, WAIT).unwrap();
    assert_eq!(list.len(), 2, "{list:?}");
    let as_root = list.iter().find(|s| s.id == sid(2)).unwrap();
    assert_eq!(
        tangram_remote::term_as::session_run_as(&as_root.command).map(|(u, _)| u),
        Some("root".to_owned()),
        "{}",
        as_root.command
    );

    // Not removed while sessions run.
    let e = helpers.remove_helper_when_idle(&key, WAIT).unwrap_err();
    assert!(
        matches!(e.kind, RemoveKind::Busy { sessions } if sessions >= 1),
        "{e:?}"
    );
    assert_eq!(
        sh(&m, &key, &format!("test -d {dir} && echo yes")).trim(),
        "yes"
    );

    // End one, then all.
    assert!(
        helpers
            .close_sessions(&key, &[sid(1)], WAIT)
            .unwrap()
            .is_empty()
    );
    assert_eq!(ids(&helpers, &key), vec![sid(2)]);
    let (n, failed) = helpers.close_all_sessions(&key, WAIT).unwrap();
    assert_eq!((n, failed.len()), (1, 0));
    assert_eq!(ids(&helpers, &key), Vec::<String>::new());
    drop(c);

    // Removed: nothing of the helper is left, files or processes.
    helpers.remove_helper_when_idle(&key, WAIT).unwrap();
    assert_eq!(
        helpers.state(&key),
        HelperState::NeedsInstall { update: false }
    );
    assert_eq!(
        sh(&m, &key, &format!("test -e {dir} || echo gone")).trim(),
        "gone"
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let left = helper_processes(&m, &key, &dir);
        if left.is_empty() {
            break;
        }
        assert!(Instant::now() < deadline, "processes left: {left:?}");
        std::thread::sleep(Duration::from_millis(200));
    }
    links.disconnected(&key);

    // Not installed now: looking says so and installs nothing.
    assert!(matches!(
        helpers.list_sessions(&key, WAIT),
        Err(ManageError::Helper(HelperState::NeedsInstall {
            update: false
        }))
    ));
    assert_eq!(
        sh(&m, &key, &format!("test -e {dir} || echo gone")).trim(),
        "gone"
    );

    // Installed again on request: works as before.
    helpers.install(&key);
    assert_eq!(settle(&helpers, &key), HelperState::Idle);
    assert_eq!(ids(&helpers, &key), Vec::<String>::new());
}

/// A target without a helper and the setting "ask": looking at the sessions says "not installed", installs
/// nothing and starts nothing.
#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start and scripts/build-helper.ps1"]
fn no_helper_means_no_sessions_and_no_installation() {
    let p = params();
    let m = Arc::new(SshManager::new(Arc::new(|| {})).unwrap());
    let key = m.connect(&p, PromptPolicy::NoPrompts);
    wait_connected(&m, &key);
    let home = format!("/tmp/tangram-manage-none-{}-home", std::process::id());
    let dir = format!("{home}/.tangram");
    let _clean = Cleanup {
        m: Arc::clone(&m),
        params: p.clone(),
        home: home.clone(),
    };
    sh(&m, &key, &format!("mkdir -p -m 700 \"{home}\""));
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
            update: UpdatePolicy::Ask,
        },
    );
    assert_eq!(
        settle(&helpers, &key),
        HelperState::NeedsInstall { update: false }
    );
    assert!(matches!(
        helpers.list_sessions(&key, Duration::from_secs(2)),
        Err(ManageError::Helper(HelperState::NeedsInstall {
            update: false
        }))
    ));
    assert!(matches!(
        helpers.close_all_sessions(&key, Duration::from_secs(2)),
        Err(ManageError::Helper(_))
    ));
    let e = helpers
        .remove_helper_when_idle(&key, Duration::from_secs(2))
        .unwrap_err();
    assert_eq!(e.kind, RemoveKind::SessionsUnknown);
    assert_eq!(
        sh(&m, &key, &format!("test -e {dir} || echo gone")).trim(),
        "gone"
    );
}
