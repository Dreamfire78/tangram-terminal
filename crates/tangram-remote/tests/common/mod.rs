//! Helpers shared by the WSL integration tests (each test file includes this with `mod common;`).
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::time::{Duration, Instant, SystemTime};

/// Removes folders `<temp>/<prefix>*` that earlier runs of the same test file left behind (the per-process
/// folder with the test `known_hosts` cannot be removed at the end of a test binary). Only folders of this
/// test's own prefix that were not touched for an hour are removed, so a run in parallel is never affected.
pub fn sweep_stale_dirs(prefix: &str) {
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else {
        return;
    };
    for e in entries.flatten() {
        let name = e.file_name();
        if !name.to_string_lossy().starts_with(prefix) {
            continue;
        }
        let old = e
            .metadata()
            .ok()
            .filter(|m| m.is_dir())
            .and_then(|m| m.modified().ok())
            .and_then(|t| SystemTime::now().duration_since(t).ok())
            .is_some_and(|age| age > Duration::from_secs(3600));
        if old {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// The OpenSSH test server in WSL (`scripts/test-sshd-wsl.ps1`): connection parameters, login, shell lines.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use tangram_proto::session::AttachSession;
use tangram_proto::{Connection, Request, StreamHandle, StreamMsg};
use tangram_remote::exec::{self, Channel, Exec, SshExec};
use tangram_remote::{HelperState, Helpers};
use tangram_ssh::{
    AuthMethod, ConnState, ConnectionKey, HostParams, IdentityAgent, PromptPolicy, Secret,
    SshManager, StrictHostKeyChecking,
};

/// Folder of the test server's keys, ports and passwords (`TANGRAM_SSHD_TEST_DIR` overrides it).
pub fn test_dir() -> PathBuf {
    std::env::var_os("TANGRAM_SSHD_TEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("tangram-sshd-test"))
}

/// Password of a test user, read from the test folder (`password.txt` for `tangramtest`, else
/// `password-<user>.txt`).
pub fn password(user: &str) -> String {
    let file = if user == "tangramtest" {
        "password.txt".to_owned()
    } else {
        format!("password-{user}.txt")
    };
    std::fs::read_to_string(test_dir().join(file))
        .expect("run scripts\\test-sshd-wsl.ps1 -Action Start")
        .trim()
        .to_owned()
}

pub fn secret(user: &str) -> Secret {
    Secret::new(password(user))
}

static SERIAL: Mutex<()> = Mutex::new(());

/// For tests that share users and look for leftovers: one at a time, also without `--test-threads=1`.
pub fn serial() -> MutexGuard<'static, ()> {
    tangram_base::lock(&SERIAL)
}

/// Parameters for a key login of `user` (alias `alias`) at the test server, with an own `known_hosts` in
/// `<temp>/<prefix><pid>`, no agent and no default keys. Folders of earlier runs with `prefix` are swept.
pub fn host_params(prefix: &str, user: &str, alias: &str) -> HostParams {
    let port: u16 = std::fs::read_to_string(test_dir().join("port.txt"))
        .expect("run scripts\\test-sshd-wsl.ps1 -Action Start")
        .trim()
        .parse()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("{prefix}{}", std::process::id()));
    sweep_stale_dirs(prefix);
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
    p.alias = alias.into();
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

/// [`host_params`] for the user `tangramtest` (alias `wsl-sshd`).
pub fn params(prefix: &str) -> HostParams {
    host_params(prefix, "tangramtest", "wsl-sshd")
}

/// [`host_params`] for `user` (alias `wsl-<user>`).
pub fn params_for(prefix: &str, user: &str) -> HostParams {
    host_params(prefix, user, &format!("wsl-{user}"))
}

/// Waits (at most 20 s) until the connection stands.
pub fn wait_connected(m: &SshManager, key: &ConnectionKey) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while m.state(key) != Some(ConnState::Connected) {
        assert!(Instant::now() < deadline, "{:?}", m.state(key));
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A new manager with a connection for `p`, waited for.
pub fn connect_with(p: &HostParams) -> (Arc<SshManager>, ConnectionKey) {
    let m = Arc::new(SshManager::new(Arc::new(|| {})).unwrap());
    let key = m.connect(p, PromptPolicy::NoPrompts);
    wait_connected(&m, &key);
    (m, key)
}

/// Runs `line` on the target (exit code, stdout); at most `secs` seconds.
pub fn sh_code(
    m: &Arc<SshManager>,
    key: &ConnectionKey,
    line: &str,
    secs: u64,
) -> (Option<u32>, String) {
    let ch = SshExec(Arc::clone(m)).exec(key, line);
    let out = exec::run(&ch, None, Duration::from_secs(secs)).unwrap();
    (
        out.code(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    )
}

/// Runs `line` on the target and returns stdout; at most `secs` seconds.
pub fn sh_text(m: &Arc<SshManager>, key: &ConnectionKey, line: &str, secs: u64) -> String {
    sh_code(m, key, line, secs).1
}

/// Runs `line` on the target and returns stdout (at most 20 s).
pub fn sh(m: &Arc<SshManager>, key: &ConnectionKey, line: &str) -> String {
    sh_text(m, key, line, 20)
}

/// Precondition of the tests that count `tangram-helper` processes at the end: no helper of `user` runs on the
/// target yet (an old session daemon left by a GUI check would fail the count much later, with a confusing
/// message). Fails at once and names the processes and the way to end them.
pub fn assert_no_stale_helper(m: &Arc<SshManager>, key: &ConnectionKey, user: &str) {
    let out = sh(m, key, &format!("pgrep -u {user} -a -x tangram-helper"));
    stale_helper_check(user, &out);
}

/// Panics when `pgrep -a` output `out` lists helpers of `user` (see [`assert_no_stale_helper`]).
pub fn stale_helper_check(user: &str, out: &str) {
    let out = out.trim();
    assert!(
        out.is_empty(),
        "old tangram-helper of {user} running on the test target (left by an earlier GUI check or test):\n{out}\n\
         The count at the end of this test would fail. End them first: \
         powershell -ExecutionPolicy Bypass -File scripts\\test-sshd-wsl.ps1 -Action KillHelpers \
         (only when no other check uses the test sshd), or `kill <pid>` as root in the test distribution."
    );
}

/// Like [`sh`] with `HOME` = `home` in the login shell of the test user.
pub fn sh_home(m: &Arc<SshManager>, key: &ConnectionKey, line: &str, home: &str) -> String {
    sh_text(m, key, &format!("HOME={home}; export HOME; {line}"), 20)
}

/// Runs every command of the helpers with `HOME` = `home` (inherited by the helpers and the daemon they start).
pub struct HomeExec {
    pub inner: SshExec,
    pub home: String,
}

impl HomeExec {
    pub fn new(m: &Arc<SshManager>, home: String) -> HomeExec {
        HomeExec {
            inner: SshExec(Arc::clone(m)),
            home,
        }
    }
}

impl Exec for HomeExec {
    fn exec(&self, key: &ConnectionKey, command: &str) -> Arc<dyn Channel> {
        self.inner
            .exec(key, &format!("env HOME={} {command}", self.home))
    }
}

/// Waits (at most 60 s) until the helper of `key` is no longer busy.
pub fn settle(h: &Helpers, key: &ConnectionKey) -> HelperState {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let s = h.state(key);
        if !s.is_busy() || Instant::now() > deadline {
            return s;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Waits (at most 20 s) until `f` holds.
pub fn wait_for(what: &str, f: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !f() {
        assert!(Instant::now() < deadline, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Id of the durable session number `n` (32 hex digits).
pub fn sid(n: u8) -> String {
    format!("{n:x}").repeat(32)
}

/// Attaches to session `n` (from the offset `from`, or the start); 100x30, window 8, orphan timeout 600 s.
pub fn attach(
    c: &Connection,
    n: u8,
    from: Option<u64>,
) -> (StreamHandle, std::sync::mpsc::Receiver<StreamMsg>) {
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

/// Types `text` into session `n`.
pub fn input(c: &Connection, n: u8, text: &str) {
    c.request(&Request::SessionInput {
        id: sid(n),
        bytes: text.as_bytes().to_vec(),
    })
    .unwrap();
}

/// Runs `line` as root in the test distribution, without SSH (only to look, and to signal processes of the test).
pub fn root(line: &str) -> String {
    let o = std::process::Command::new("wsl.exe")
        .args(["-d", "kali-linux", "-u", "root", "--exec", "sh", "-c", line])
        .output()
        .unwrap();
    String::from_utf8_lossy(&o.stdout).trim().to_owned()
}
