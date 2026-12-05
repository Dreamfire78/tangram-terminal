//! `Helpers` as another user against the OpenSSH test server in WSL: the hub installs the login user's
//! helper (into `/tmp/tangram-hubras-<pid>-<user>`, never a home), starts it as root or `tangramtarget` over sudo/su
//! (`tangram_remote::run_as`) and the views' file system reads a file only that user may read.
//!
//! Test users: see `wsl_run_as.rs` (`scripts/test-sshd-wsl.ps1`, random passwords on every start). Remembered
//! passwords go to a `MemoryStore`, never to the Windows Credential Manager.
//!
//! Ignored by default. Run:
//!   powershell -ExecutionPolicy Bypass -File scripts\build-helper.ps1 -Target x86_64-unknown-linux-musl
//!   powershell -ExecutionPolicy Bypass -File scripts\test-sshd-wsl.ps1 -Action Start
//!   cargo test -p tangram-remote --test wsl_hub_run_as -- --ignored
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use tangram_fs::{FileContent, FileSystem};
use tangram_remote::exec::{self, Exec, SshExec};
use tangram_remote::{
    Catalog, HelperDir, HelperKey, HelperPolicy, HelperState, Helpers, InstallPolicy, Options,
    RunAs, RunAsState, UpdatePolicy, Via,
};
use tangram_secrets::{MemoryStore, SecretKey, SecretStore};
use tangram_ssh::{
    AuthMethod, ConnState, ConnectionKey, HostParams, IdentityAgent, PromptPolicy, Secret,
    SshManager, StrictHostKeyChecking,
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

/// A connected manager for `user`: key login, own known_hosts, no agent, no default keys.
fn connect(user: &str) -> (Arc<SshManager>, ConnectionKey) {
    let port: u16 = std::fs::read_to_string(test_dir().join("port.txt"))
        .expect("run scripts\\test-sshd-wsl.ps1 -Action Start")
        .trim()
        .parse()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("tangram-hubras-wsl-{}", std::process::id()));
    common::sweep_stale_dirs("tangram-hubras-wsl-");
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

fn policy() -> HelperPolicy {
    HelperPolicy {
        install: InstallPolicy::Allowed,
        update: UpdatePolicy::Auto,
    }
}

/// The hub on a connection of `user`, with the helper installed into a folder of its own under `/tmp`.
struct Hub {
    m: Arc<SshManager>,
    key: ConnectionKey,
    dir: String,
    h: Helpers,
    store: Arc<MemoryStore>,
}

impl Hub {
    fn new(user: &str) -> Hub {
        assert!(
            Catalog::embedded().for_arch("x86_64").is_some(),
            "no x86_64 helper embedded: run scripts\\build-helper.ps1 first"
        );
        let (m, key) = connect(user);
        let dir = format!("/tmp/tangram-hubras-{}-{user}", std::process::id());
        let h = Helpers::with(
            Arc::new(SshExec(Arc::clone(&m))),
            Arc::new(|| {}),
            Catalog::embedded(),
            HelperDir::absolute(&dir).unwrap(),
            Options::default(),
        );
        let store = Arc::new(MemoryStore::new());
        let s: Arc<dyn SecretStore> = store.clone();
        h.set_secret_store(Some(s));
        let hub = Hub {
            m,
            key,
            dir,
            h,
            store,
        };
        hub.sh(&format!("rm -rf {}", hub.dir));
        hub.reconnect();
        hub
    }

    /// As after a new SSH connection: the hub looks at the target again (installs if needed).
    fn reconnect(&self) {
        self.h.disconnected(&self.key);
        self.h.connected(&self.key, policy());
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            let s = self.h.state(&self.key);
            if s == HelperState::Idle || s.is_ready() {
                return;
            }
            assert!(
                Instant::now() < deadline && (s.is_busy() || s == HelperState::NotConnected),
                "{s:?}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn sh(&self, line: &str) -> (Option<u32>, String) {
        let ch = SshExec(Arc::clone(&self.m)).exec(&self.key, line);
        let out = exec::run(&ch, None, Duration::from_secs(30)).unwrap();
        (
            out.code(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
        )
    }

    fn as_user(&self, user: &str, via: Via) -> HelperKey {
        HelperKey::as_user(self.key.clone(), RunAs::new(user, via))
    }

    fn settle(&self, k: &HelperKey) -> RunAsState {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            let s = self.h.run_as_state(k);
            if !s.is_busy() || Instant::now() > deadline {
                return s;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn wait_no_copies(&self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let (_, left) = self.sh(
                "find /tmp /var/tmp /dev/shm -maxdepth 1 -user \"$(id -u)\" -name tangram-runas.\\* 2>/dev/null",
            );
            if left.trim().is_empty() {
                return;
            }
            assert!(Instant::now() < deadline, "copies left: {left}");
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

impl Drop for Hub {
    fn drop(&mut self) {
        // Ends all helpers (their channels close), then removes the installed one.
        self.h.disconnected(&self.key);
        let _ = self.sh(&format!("rm -rf {}", self.dir));
        self.m.disconnect(&self.key);
    }
}

fn read_text(fs: &dyn FileSystem, path: &str) -> String {
    match fs.read_file(path, 1 << 20) {
        Ok(FileContent::Text { text, .. }) => text,
        other => panic!("{path}: {other:?}"),
    }
}

const ROOT_ONLY: &str = "/tmp/tangram-sshd-test/root-only.txt";
const TARGET_ONLY: &str = "/home/tangramtarget/secret.txt";

#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start and scripts/build-helper.ps1"]
fn reads_as_root_without_a_password_and_again_after_reconnecting() {
    let _s = serial();
    let hub = Hub::new("tangramnopw");
    let root = hub.as_user("root", Via::Sudo);
    let fs = hub.h.file_system_of(&root);
    let t0 = Instant::now();
    assert_eq!(read_text(&*fs, ROOT_ONLY), "tangram-runas-root\n");
    eprintln!(
        "first read as root (start + read): {} ms",
        t0.elapsed().as_millis()
    );
    assert_eq!(hub.h.home_of(&root).as_deref(), Some("/root"));
    let pid = hub.h.helper_pid_of(&root).unwrap();
    assert!(hub.h.own_pids(&hub.key).contains(&pid));
    // The directory view as root: `/root` is listed (the login user cannot even read it).
    let names: Vec<String> = fs
        .list_dir("/root")
        .unwrap()
        .into_iter()
        .map(|e| e.name)
        .collect();
    assert!(!names.is_empty(), "{names:?}");
    let login = hub.h.file_system(&hub.key);
    assert!(login.list_dir("/root").is_err());
    assert!(login.read_file(ROOT_ONLY, 1 << 20).is_err());
    // After a reconnect: `sudo -n` again by itself.
    hub.reconnect();
    assert_eq!(read_text(&*fs, ROOT_ONLY), "tangram-runas-root\n");
    assert!(hub.store.list().unwrap().is_empty(), "nothing to remember");
    drop(fs);
    hub.h.disconnected(&hub.key);
    hub.wait_no_copies();
}

#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start and scripts/build-helper.ps1"]
fn reads_as_another_user_after_the_password_and_remembers_it() {
    let _s = serial();
    let hub = Hub::new("tangramsudo");
    let target = hub.as_user("tangramtarget", Via::Sudo);
    let fs = hub.h.file_system_of(&target);
    // A restored block: `sudo -n` only, then "password needed" (no PAM attempt, no popup).
    let err = fs.read_file(TARGET_ONLY, 1 << 20).unwrap_err();
    assert!(err.to_string().contains("password needed"), "{err}");
    assert_eq!(hub.settle(&target), RunAsState::NeedsPassword);

    hub.h
        .submit_password(&target, secret("tangramsudo"), true)
        .unwrap();
    assert!(
        hub.settle(&target).is_ready(),
        "{:?}",
        hub.h.run_as_state(&target)
    );
    assert_eq!(read_text(&*fs, TARGET_ONLY), "tangram-runas-target\n");
    assert_eq!(
        hub.h.home_of(&target).as_deref(),
        Some("/home/tangramtarget")
    );
    // The directory view as tangramtarget lists its home (0750: the login user cannot).
    assert!(
        fs.list_dir("/home/tangramtarget")
            .unwrap()
            .iter()
            .any(|e| e.name == "secret.txt")
    );
    assert!(
        hub.h
            .file_system(&hub.key)
            .list_dir("/home/tangramtarget")
            .is_err()
    );
    let sk = SecretKey::SudoPassword {
        login: "tangramsudo".into(),
        host: "127.0.0.1".into(),
        port: hub.key.port,
    };
    assert_eq!(
        hub.store
            .get(&sk)
            .unwrap()
            .map(|v| v.as_str() == secret("tangramsudo").expose()),
        Some(true),
        "remembered after it worked"
    );

    // After a reconnect the remembered password is used by itself, also for root.
    hub.reconnect();
    assert_eq!(read_text(&*fs, TARGET_ONLY), "tangram-runas-target\n");
    let root = hub.as_user("root", Via::Sudo);
    assert_eq!(
        read_text(&*hub.h.file_system_of(&root), ROOT_ONLY),
        "tangram-runas-root\n"
    );
    drop(fs);
    hub.h.disconnected(&hub.key);
    hub.wait_no_copies();
}

#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start and scripts/build-helper.ps1"]
fn sudo_refused_then_su_with_the_targets_password() {
    let _s = serial();
    let hub = Hub::new("tangramtest");
    // tangramtest has no sudo rights: sudo asks, takes the password and refuses.
    let sudo = hub.as_user("tangramtarget", Via::Sudo);
    hub.h.ensure_key(&sudo);
    assert_eq!(hub.settle(&sudo), RunAsState::NeedsPassword);
    hub.h
        .submit_password(&sudo, secret("tangramtest"), true)
        .unwrap();
    let s = hub.settle(&sudo);
    assert!(
        matches!(s, RunAsState::Refused { asked: true, .. }),
        "{s:?}"
    );
    assert!(
        hub.store.list().unwrap().is_empty(),
        "refused: nothing remembered"
    );

    // su: never started without a password; with the target's it works.
    let su = hub.as_user("tangramtarget", Via::Su);
    let fs = hub.h.file_system_of(&su);
    assert!(fs.read_file(TARGET_ONLY, 1 << 20).is_err());
    assert_eq!(hub.settle(&su), RunAsState::NeedsPassword);
    hub.h
        .submit_password(&su, secret("tangramtarget"), false)
        .unwrap();
    assert!(hub.settle(&su).is_ready(), "{:?}", hub.h.run_as_state(&su));
    assert_eq!(read_text(&*fs, TARGET_ONLY), "tangram-runas-target\n");
    // The process list of that user works too.
    let procs = hub.h.system_of(&su).processes().unwrap();
    assert!(!procs.is_empty());
    drop(fs);
    hub.h.disconnected(&hub.key);
    hub.wait_no_copies();
}

/// Transfers in a block "as root" read and write as root; a replaced file keeps its owner.
#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start and scripts/build-helper.ps1"]
fn transfers_as_root() {
    use tangram_fs::transfer::{Phase, Transfer, TransferSpec};
    let _s = serial();
    let hub = Hub::new("tangramnopw");
    let root = hub.as_user("root", Via::Sudo);
    let fs = hub.h.file_system_of(&root);
    let dir = format!("/tmp/tangram-hubxfer-ra-{}", std::process::id());
    hub.sh(&format!(
        "rm -rf {dir}; mkdir -m 0777 {dir} && echo old > {dir}/mine.txt"
    ));
    let local = tangram_testutil::TestDir::new("hubxfer-ra");
    std::fs::write(local.join("mine.txt"), "uploaded as root\n").unwrap();
    std::fs::write(local.join("new.txt"), "new\n").unwrap();
    let run = |spec: TransferSpec| {
        let t = Transfer::start(spec, None).unwrap();
        let end = Instant::now() + Duration::from_secs(60);
        while t.snapshot().phase != Phase::Done {
            assert!(Instant::now() < end, "transfer hangs");
            std::thread::sleep(Duration::from_millis(10));
        }
        t.join().unwrap()
    };
    let localfs: Arc<dyn FileSystem> = Arc::new(tangram_fs::LocalFs::new());
    // Upload as root: the replaced file of the login user stays his, the new one belongs to root.
    let up = run(TransferSpec {
        src: localfs.clone(),
        items: vec![
            local.join("mine.txt").to_string_lossy().into_owned(),
            local.join("new.txt").to_string_lossy().into_owned(),
        ],
        dst: fs.clone(),
        dst_dir: dir.clone(),
        rename: None,
        replace_without_asking: true,
        same_fs: false,
    });
    assert_eq!(up.copied, 2, "{up:?}");
    let (_, owners) = hub.sh(&format!(
        "stat -c '%n %U' {dir}/mine.txt {dir}/new.txt; cat {dir}/mine.txt"
    ));
    assert_eq!(
        owners,
        format!("{dir}/mine.txt tangramnopw\n{dir}/new.txt root\nuploaded as root\n")
    );
    // Download a file only root may read.
    let down = run(TransferSpec {
        src: fs.clone(),
        items: vec![ROOT_ONLY.into()],
        dst: localfs,
        dst_dir: local.to_string_lossy().into_owned(),
        rename: None,
        replace_without_asking: false,
        same_fs: false,
    });
    assert_eq!(down.copied, 1, "{down:?}");
    assert_eq!(
        std::fs::read_to_string(local.join("root-only.txt")).unwrap(),
        "tangram-runas-root\n"
    );
    hub.sh(&format!("sudo -n rm -rf {dir}"));
}
