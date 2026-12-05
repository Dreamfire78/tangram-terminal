//! "Run as" against the OpenSSH test server in WSL: [`tangram_remote::run_as::Launcher`] starts
//! `tangram-helper --run-as` as another user over `sudo` or `su` on an exec channel and the test reads a file only
//! that user may read. (It started as a spike prototype and is product code now.)
//!
//! Test users (created by `scripts/test-sshd-wsl.ps1`, random passwords on every start):
//! `tangramsudo` (sudo with password), `tangramnopw` (NOPASSWD), `tangramlimit` (only `/usr/bin/id`), `tangramtty`
//! (`requiretty`), `tangramtest` (no sudo rights, `su` path), target `tangramtarget` (home 0750, `~/secret.txt` 0600).
//! The login user's helper is uploaded to `/tmp/tangram-runas-<pid>-<user>/bin/tangram-helper` (0700, never into a
//! home) and removed again. Tests run one at a time (they share test users and check for leftovers).
//!
//! Ignored by default. Run:
//!   powershell -ExecutionPolicy Bypass -File scripts\build-helper.ps1 -Target x86_64-unknown-linux-musl
//!   powershell -ExecutionPolicy Bypass -File scripts\test-sshd-wsl.ps1 -Action Start
//!   cargo test -p tangram-remote --test wsl_run_as -- --ignored
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use tangram_fs::FileSystem;
use tangram_proto::{ClientOptions, Connection, RemoteFs, Welcome};
use tangram_remote::exec::{self, ChannelCtl, Exec, SshExec};
use tangram_remote::run_as::{Auth, LaunchError, LaunchOptions, Launched, Launcher, RunAsError};
use tangram_remote::{Catalog, HelperDir};
use tangram_ssh::{
    AuthMethod, ConnState, ConnectionKey, HostParams, IdentityAgent, PromptPolicy, Secret,
    SshManager, StrictHostKeyChecking,
};

// ---------------------------------------------------------------------------------------------------------------
// Test environment

/// The tests share users and look for leftovers: one at a time, also without `--test-threads=1`.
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
fn password(user: &str) -> String {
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

fn secret(user: &str) -> Secret {
    Secret::new(password(user))
}

/// A connected manager for `user`: key login, own known_hosts, no agent, no default keys.
fn connect(user: &str) -> (Arc<SshManager>, ConnectionKey) {
    let port: u16 = std::fs::read_to_string(test_dir().join("port.txt"))
        .expect("run scripts\\test-sshd-wsl.ps1 -Action Start")
        .trim()
        .parse()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("tangram-runas-wsl-{}", std::process::id()));
    common::sweep_stale_dirs("tangram-runas-wsl-");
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
    let m = Arc::new(SshManager::new(Arc::new(|| {})).unwrap());
    let key = m.connect(&p, PromptPolicy::NoPrompts);
    let deadline = Instant::now() + Duration::from_secs(20);
    while m.state(&key) != Some(ConnState::Connected) {
        assert!(Instant::now() < deadline, "{:?}", m.state(&key));
        std::thread::sleep(Duration::from_millis(20));
    }
    (m, key)
}

/// Runs a shell line on the target and returns (exit code, stdout).
fn sh_in(
    m: &Arc<SshManager>,
    key: &ConnectionKey,
    line: &str,
    input: Option<Vec<u8>>,
) -> (Option<u32>, String) {
    let ch = SshExec(Arc::clone(m)).exec(key, line);
    let out = exec::run(&ch, input, Duration::from_secs(30)).unwrap();
    (
        out.code(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    )
}

/// A login user with the embedded helper uploaded to `/tmp/tangram-runas-<pid>-<user>/bin/tangram-helper` (folder
/// 0700: other users cannot reach it, as with `~/.tangram`).
struct Login {
    m: Arc<SshManager>,
    key: ConnectionKey,
    dir: String,
    launcher: Launcher,
}

impl Login {
    fn new(user: &str) -> Login {
        let bin = Catalog::embedded()
            .for_arch("x86_64")
            .expect("no x86_64 helper embedded: run scripts\\build-helper.ps1 first")
            .bytes
            .to_vec();
        let (m, key) = connect(user);
        let dir = format!("/tmp/tangram-runas-{}-{user}", std::process::id());
        let (code, _) = sh_in(
            &m,
            &key,
            &format!(
                "umask 077 && rm -rf {dir} && mkdir -p {dir}/bin && cat > {dir}/bin/tangram-helper \
                 && chmod 700 {dir}/bin/tangram-helper"
            ),
            Some(bin),
        );
        assert_eq!(code, Some(0), "upload for {user}");
        let launcher = Launcher::new(Arc::new(SshExec(Arc::clone(&m))));
        Login {
            m,
            key,
            dir,
            launcher,
        }
    }

    fn sh(&self, line: &str) -> (Option<u32>, String) {
        sh_in(&self.m, &self.key, line, None)
    }

    fn opts(&self) -> LaunchOptions {
        LaunchOptions {
            helper_dir: HelperDir::absolute(&self.dir).unwrap(),
            exec_dirs: vec!["/tmp".into()],
            ..LaunchOptions::default()
        }
    }

    fn launch(&self, target: &str, auth: Auth) -> Result<Launched, LaunchError> {
        self.launch_with(target, auth, &self.opts())
    }

    fn launch_with(
        &self,
        target: &str,
        auth: Auth,
        opts: &LaunchOptions,
    ) -> Result<Launched, LaunchError> {
        self.launcher.launch(&self.key, target, auth, opts)
    }

    fn kind(&self, target: &str, auth: Auth) -> RunAsError {
        match self.launch(target, auth) {
            Ok(l) => {
                l.channel.close();
                panic!("started as {target}")
            }
            Err(e) => e.kind,
        }
    }

    /// Copies of this login user left in the candidate folders.
    fn leftovers(&self) -> String {
        self.sh(
            "find /tmp /var/tmp /dev/shm -maxdepth 1 -user \"$(id -u)\" -name tangram-runas.\\* 2>/dev/null",
        )
        .1
    }

    fn wait_no_leftovers(&self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let left = self.leftovers();
            if left.trim().is_empty() {
                return;
            }
            assert!(Instant::now() < deadline, "copies left: {left}");
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

impl Drop for Login {
    fn drop(&mut self) {
        let _ = self.sh(&format!("rm -rf {}", self.dir));
        self.m.disconnect(&self.key);
    }
}

/// Root as `tangramnopw` (NOPASSWD): checks on the target that the login users of the tests cannot make.
struct Root(Login);

impl Root {
    fn new() -> Root {
        Root(Login::new("tangramnopw"))
    }

    /// Runs `line` as root with `input` on stdin (patterns go through stdin, never argv).
    fn sh(&self, line: &str, input: Option<&str>) -> (Option<u32>, String) {
        sh_in(
            &self.0.m,
            &self.0.key,
            &format!("sudo -n sh -c \"{line}\""),
            input.map(|s| s.as_bytes().to_vec()),
        )
    }

    /// Files under `/proc/*/cmdline` and `/proc/*/environ` that contain the line given on stdin.
    fn proc_hits(&self, pattern: &str) -> String {
        let (code, out) = self.sh(
            "grep -l -a -F -f - /proc/[0-9]*/cmdline /proc/[0-9]*/environ 2>/dev/null; exit 0",
            Some(&format!("{pattern}\n")),
        );
        assert_eq!(code, Some(0));
        out
    }

    /// Whether `path` exists (checked as root; a failing check fails the test instead of saying "no").
    fn exists(&self, path: &str) -> bool {
        let (code, out) = self.sh(
            &format!("if test -e {path}; then echo yes; else echo no; fi"),
            None,
        );
        assert_eq!(code, Some(0), "check of {path}");
        match out.trim() {
            "yes" => true,
            "no" => false,
            other => panic!("check of {path}: {other:?}"),
        }
    }
}

/// Handshake on a started helper; returns the welcome and the file system (the caller closes the channel).
fn connect_helper(l: Launched) -> (Welcome, RemoteFs, Arc<dyn exec::Channel>) {
    let ch = Arc::clone(&l.channel);
    let conn = Connection::connect_with(
        l.reader,
        l.writer,
        ClientOptions::default(),
        &ChannelCtl(Arc::clone(&ch)),
    )
    .unwrap();
    let welcome = conn.welcome().clone();
    (welcome, RemoteFs::new(conn), ch)
}

fn read_text(fs: &RemoteFs, path: &str) -> String {
    match fs.read_file(path, 1 << 20) {
        Ok(tangram_fs::FileContent::Text { text, .. }) => text,
        other => panic!("{path}: {other:?}"),
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Tests

#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start and scripts/build-helper.ps1"]
fn sudo_as_root_reads_a_root_only_file() {
    let _s = serial();
    let root = Root::new();
    let login = Login::new("tangramsudo");
    // The first try is always `sudo -n`: no password, no attempt counted.
    assert_eq!(
        login.kind("root", Auth::SudoNoPassword),
        RunAsError::PasswordNeeded
    );
    let pw = password("tangramsudo");
    let t0 = Instant::now();
    let l = login
        .launch("root", Auth::Sudo(secret("tangramsudo")))
        .unwrap();
    let launch_ms = t0.elapsed().as_millis();
    assert_eq!(l.uid, 0);
    assert!(l.password_sent);
    let (welcome, fs, ch) = connect_helper(l);
    eprintln!("sudo root: launch {launch_ms} ms");
    // The run-as mode: the target's real home, files and system data only.
    assert_eq!(welcome.home.as_deref(), Some("/root"));
    assert!(
        !welcome
            .capabilities
            .iter()
            .any(|c| c.starts_with("session"))
    );
    assert_eq!(
        read_text(&fs, "/tmp/tangram-sshd-test/root-only.txt"),
        "tangram-runas-root\n"
    );
    // The password is in no command line and no environment while sudo and the helper run (positive control:
    // the copy's folder name is found in the command lines).
    assert!(root.proc_hits("tangram-runas.").contains("/cmdline"));
    assert_eq!(root.proc_hits(&pw).trim(), "");
    assert!(fs.stat("/root/.tangram").is_err());
    // Positive control of the leftover check: the copy is there while the helper runs.
    assert!(login.leftovers().contains("/tmp/tangram-runas."));
    drop(fs);
    ch.close();
    // The login user itself cannot read the file.
    let (code, _) = login.sh("cat /tmp/tangram-sshd-test/root-only.txt");
    assert_ne!(code, Some(0));
    login.wait_no_leftovers();
    assert!(!root.exists("/root/.tangram"));
}

#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start and scripts/build-helper.ps1"]
fn sudo_as_other_user_reads_its_file_through_a_copy() {
    let _s = serial();
    let root = Root::new();
    let login = Login::new("tangramsudo");
    // The target cannot reach the login user's helper (folder 0700): the copy is what makes it work.
    let l = login
        .launch("tangramtarget", Auth::Sudo(secret("tangramsudo")))
        .unwrap();
    let (_, uid) = login.sh("id -u tangramtarget");
    assert_eq!(l.uid.to_string(), uid.trim());
    let (welcome, fs, ch) = connect_helper(l);
    assert_eq!(welcome.home.as_deref(), Some("/home/tangramtarget"));
    assert_eq!(
        read_text(&fs, "/home/tangramtarget/secret.txt"),
        "tangram-runas-target\n"
    );
    drop(fs);
    ch.close();
    let (code, _) = login.sh("cat /home/tangramtarget/secret.txt");
    assert_ne!(code, Some(0));
    login.wait_no_leftovers();
    assert!(!root.exists("/home/tangramtarget/.tangram"));
    assert!(!root.exists("/root/.tangram"));
}

#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start and scripts/build-helper.ps1"]
fn su_as_other_user_reads_its_file() {
    let _s = serial();
    let root = Root::new();
    let login = Login::new("tangramtest");
    let pw = password("tangramtarget");
    let t0 = Instant::now();
    let l = login
        .launch("tangramtarget", Auth::Su(secret("tangramtarget")))
        .unwrap();
    let launch_ms = t0.elapsed().as_millis();
    assert!(l.password_sent);
    let (welcome, fs, ch) = connect_helper(l);
    eprintln!("su: launch {launch_ms} ms");
    assert_eq!(welcome.home.as_deref(), Some("/home/tangramtarget"));
    assert_eq!(
        read_text(&fs, "/home/tangramtarget/secret.txt"),
        "tangram-runas-target\n"
    );
    assert!(root.proc_hits("tangram-runas.").contains("/cmdline"));
    assert_eq!(root.proc_hits(&pw).trim(), "");
    drop(fs);
    ch.close();
    login.wait_no_leftovers();
    assert!(!root.exists("/home/tangramtarget/.tangram"));
}

#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start and scripts/build-helper.ps1"]
fn nopasswd_starts_without_sending_a_password() {
    let _s = serial();
    let login = Login::new("tangramnopw");
    // `sudo -n`: starts without any password.
    let l = login.launch("root", Auth::SudoNoPassword).unwrap();
    assert_eq!(l.uid, 0);
    assert!(!l.password_sent);
    let (_, fs, ch) = connect_helper(l);
    assert_eq!(
        read_text(&fs, "/tmp/tangram-sshd-test/root-only.txt"),
        "tangram-runas-root\n"
    );
    drop(fs);
    ch.close();
    // `sudo -S` with a password at hand: sudo never shows our prompt, so the password is never sent.
    let l = login
        .launch("root", Auth::Sudo(secret("tangramnopw")))
        .unwrap();
    assert!(!l.password_sent);
    let (_, fs, ch) = connect_helper(l);
    assert_eq!(
        read_text(&fs, "/tmp/tangram-sshd-test/root-only.txt"),
        "tangram-runas-root\n"
    );
    drop(fs);
    ch.close();
    login.wait_no_leftovers();
}

#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start and scripts/build-helper.ps1"]
fn old_copies_are_swept_new_ones_kept() {
    let _s = serial();
    let login = Login::new("tangramnopw");
    let clean = "rm -rf /tmp/tangram-runas.runasold /tmp/tangram-runas.runasnew";
    let (code, _) = login.sh(&format!(
        "{clean} && mkdir /tmp/tangram-runas.runasold /tmp/tangram-runas.runasnew          && touch -d \"2 days ago\" /tmp/tangram-runas.runasold"
    ));
    assert_eq!(code, Some(0));
    let started = login.launch("root", Auth::SudoNoPassword);
    if let Ok(l) = &started {
        l.channel.close();
    }
    let (_, left) = login.sh("ls -d /tmp/tangram-runas.runas* 2>/dev/null");
    let _ = login.sh(clean);
    assert!(started.is_ok(), "{:?}", started.err());
    assert_eq!(left.trim(), "/tmp/tangram-runas.runasnew");
    login.wait_no_leftovers();
}

#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start and scripts/build-helper.ps1"]
fn errors_are_told_apart_without_reading_text() {
    let _s = serial();
    let sudo = Login::new("tangramsudo");
    let o = sudo.opts();
    // Wrong password: sudo asks again, the channel is closed at once.
    let e = sudo
        .launch("root", Auth::Sudo(Secret::new("not-the-password")))
        .unwrap_err();
    assert_eq!(e.kind, RunAsError::WrongPassword);
    assert!(!e.details.contains("not-the-password"));
    // Unknown target user.
    assert_eq!(
        sudo.kind("nosuchuser-runas", Auth::Sudo(secret("tangramsudo"))),
        RunAsError::NoSuchUser
    );
    // sudo not installed (a tool name that does not exist).
    let mut missing = o.clone();
    missing.tool = Some("sudo-missing-runas".into());
    assert_eq!(
        sudo.launch_with("root", Auth::Sudo(secret("tangramsudo")), &missing)
            .unwrap_err()
            .kind,
        RunAsError::NoTool
    );
    // Only noexec folders: no copy the target could run. /run/lock is a noexec tmpfs in WSL.
    let mut noexec = o.clone();
    noexec.exec_dirs = vec!["/run/lock".into()];
    assert_eq!(
        sudo.launch_with("root", Auth::Sudo(secret("tangramsudo")), &noexec)
            .unwrap_err()
            .kind,
        RunAsError::NoExecDir
    );
    // A noexec folder first, then /tmp: falls back and works.
    noexec.exec_dirs = vec!["/run/lock".into(), "/tmp".into()];
    let l = sudo
        .launch_with("root", Auth::Sudo(secret("tangramsudo")), &noexec)
        .unwrap();
    l.channel.close();
    // No helper at the given path.
    let mut nohelper = o.clone();
    nohelper.helper_dir = HelperDir::absolute("/tmp/tangram-runas-none").unwrap();
    assert_eq!(
        sudo.launch_with("root", Auth::Sudo(secret("tangramsudo")), &nohelper)
            .unwrap_err()
            .kind,
        RunAsError::NoHelper
    );
    sudo.wait_no_leftovers();
    drop(sudo);

    // Password right, but no sudo rights at all: refused.
    let test = Login::new("tangramtest");
    assert_eq!(
        test.kind("root", Auth::Sudo(secret("tangramtest"))),
        RunAsError::Refused
    );
    // su with a wrong target password: one failed attempt.
    let e = test
        .launch("tangramtarget", Auth::Su(Secret::new("not-the-password")))
        .unwrap_err();
    assert_eq!(e.kind, RunAsError::AuthFailed);
    assert!(e.kind.password_rejected() && !e.details.contains("not-the-password"));
    test.wait_no_leftovers();
    drop(test);

    // A rule for other commands only: the same class as no rights.
    let limit = Login::new("tangramlimit");
    assert_eq!(
        limit.kind("root", Auth::Sudo(secret("tangramlimit"))),
        RunAsError::Refused
    );
    limit.wait_no_leftovers();
    drop(limit);

    // requiretty: sudo refuses before asking; the password is never sent.
    let tty = Login::new("tangramtty");
    assert_eq!(
        tty.kind("root", Auth::Sudo(secret("tangramtty"))),
        RunAsError::RefusedWithoutPrompt
    );
    tty.wait_no_leftovers();
}
