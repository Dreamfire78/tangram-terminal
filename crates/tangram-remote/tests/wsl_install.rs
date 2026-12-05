//! `Helpers` end to end against the OpenSSH test server in WSL (user `tangramtest`): looking, installing the embedded
//! x86_64 helper, starting it on first use, updating a changed one, refusing a wrong checksum and a `noexec`
//! folder. Works in folders under `/tmp` and `/run/lock` (noexec tmpfs), never in the test user's `~/.tangram`;
//! everything is removed again.
//!
//! Ignored by default. Run:
//!   powershell -ExecutionPolicy Bypass -File scripts\build-helper.ps1 -Target x86_64-unknown-linux-musl
//!   powershell -ExecutionPolicy Bypass -File scripts\test-sshd-wsl.ps1 -Action Start
//!   cargo test -p tangram-remote --test wsl_install -- --ignored --test-threads=1
//!   powershell -ExecutionPolicy Bypass -File scripts\test-sshd-wsl.ps1 -Action Stop
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tangram_remote::exec::{self, Exec, SshExec};
use tangram_remote::script::{self, HelperDir, InstallError, code};
use tangram_remote::{
    Catalog, HelperEvent, HelperPolicy, HelperState, Helpers, InstallPolicy, Options, UpdatePolicy,
    sha256_hex,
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

/// A connected manager: key login, own known_hosts, no agent, no default keys.
fn connect() -> (Arc<SshManager>, ConnectionKey) {
    let port: u16 = std::fs::read_to_string(test_dir().join("port.txt"))
        .expect("run scripts\\test-sshd-wsl.ps1 -Action Start")
        .trim()
        .parse()
        .unwrap();
    let dir = std::env::temp_dir().join(format!("tangram-install-wsl-{}", std::process::id()));
    common::sweep_stale_dirs("tangram-install-wsl-");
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
    let m = Arc::new(SshManager::new(Arc::new(|| {})).unwrap());
    let key = m.connect(&p, PromptPolicy::NoPrompts);
    let deadline = Instant::now() + Duration::from_secs(20);
    while m.state(&key) != Some(ConnState::Connected) {
        assert!(Instant::now() < deadline, "{:?}", m.state(&key));
        std::thread::sleep(Duration::from_millis(20));
    }
    (m, key)
}

/// Runs a shell line on the target and returns stdout.
fn sh(m: &Arc<SshManager>, key: &ConnectionKey, line: &str) -> String {
    let ch = SshExec(Arc::clone(m)).exec(key, line);
    let out = exec::run(&ch, None, Duration::from_secs(20)).unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Removes the test folders on the target, also after a failure.
struct Cleanup(Arc<SshManager>, ConnectionKey, Vec<String>);

impl Drop for Cleanup {
    fn drop(&mut self) {
        for d in &self.2 {
            let _ = sh(&self.0, &self.1, &format!("rm -rf \"{d}\""));
        }
    }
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

/// How many helpers run from `dir` on the target.
fn helpers_running(m: &Arc<SshManager>, key: &ConnectionKey, dir: &str) -> usize {
    // `[/]` keeps the pattern from matching the command line of this command's own shell.
    let pattern = format!("[/]{}/bin/tangram-helper", &dir[1..]);
    sh(
        m,
        key,
        &format!("pgrep -u tangramtest -f \"{pattern}\" | wc -l"),
    )
    .trim()
    .parse()
    .unwrap()
}

/// Changes the installed helper in place ("another version on the target"). Waits until the helper of `dir` has
/// ended first: a running program cannot be written to (`ETXTBSY`), and the connection's end reaches it only
/// shortly after `disconnected`. Checks that the file really changed.
fn change_installed(m: &Arc<SshManager>, key: &ConnectionKey, dir: &str, append: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while helpers_running(m, key, dir) != 0 {
        assert!(Instant::now() < deadline, "the helper did not end");
        std::thread::sleep(Duration::from_millis(20));
    }
    // `pgrep` no longer sees a process whose main thread has left while its other threads still exit (the helper
    // has a reader and a writer thread); the program file stays busy until the last one is gone. A failed
    // `>>` writes nothing, so trying again is safe.
    loop {
        let out = sh(
            m,
            key,
            &format!("printf {append} >> \"{dir}/bin/tangram-helper\" 2>/dev/null && echo changed"),
        );
        if out.trim() == "changed" {
            return;
        }
        assert!(Instant::now() < deadline, "the helper file stayed busy");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start and scripts/build-helper.ps1"]
fn install_start_update_and_refuse() {
    let catalog = Catalog::embedded();
    let Some(bin) = catalog.for_arch("x86_64") else {
        panic!("no x86_64 helper embedded: run scripts\\build-helper.ps1 first");
    };
    let (m, key) = connect();
    let pid = std::process::id();
    let dir = format!("/tmp/tangram-install-{pid}");
    let noexec = format!("/run/lock/tangram-install-{pid}");
    let _clean = Cleanup(
        Arc::clone(&m),
        key.clone(),
        vec![dir.clone(), noexec.clone()],
    );

    let h = Helpers::with(
        Arc::new(SshExec(Arc::clone(&m))),
        Arc::new(|| {}),
        catalog,
        HelperDir::absolute(&dir).unwrap(),
        Options::default(),
    );

    // Not installed: asked first.
    let t0 = Instant::now();
    h.connected(&key, HelperPolicy::default());
    assert_eq!(
        settle(&h, &key),
        HelperState::NeedsInstall { update: false }
    );
    eprintln!("probe: {:?}", t0.elapsed());
    assert_eq!(h.offer(&key).unwrap().size, bin.len());

    // Consent: installed, checked by SHA-256, folders and file 0700.
    let t0 = Instant::now();
    h.install(&key);
    assert_eq!(settle(&h, &key), HelperState::Idle);
    eprintln!("install: {:?}", t0.elapsed());
    let ev = h.drain_events();
    assert!(
        ev.iter()
            .any(|e| matches!(e, HelperEvent::Consented { .. })),
        "{ev:?}"
    );
    let modes = sh(
        &m,
        &key,
        &format!(
            "stat -c %a \"{dir}\" \"{dir}/bin\" \"{dir}/bin/tangram-helper\"; cat \"{dir}/bin/tangram-helper.sha256\""
        ),
    );
    assert_eq!(
        modes,
        format!("700\n700\n700\n{}  tangram-helper\n", bin.sha256())
    );

    // First use starts it.
    let fs = h.file_system(&key);
    assert!(
        fs.list_dir("/tmp")
            .unwrap()
            .iter()
            .any(|e| e.name == format!("tangram-install-{pid}"))
    );
    assert_eq!(h.state(&key), HelperState::Ready { generation: 1 });
    assert_eq!(fs.home_dir().as_deref(), Some("/home/tangramtest"));
    let procs = h.system(&key).processes().unwrap();
    assert!(
        procs.iter().any(|p| p.name == "tangram-helper"),
        "helper runs on the target"
    );
    assert_eq!(
        helpers_running(&m, &key, &dir),
        1,
        "the process check sees it"
    );

    // Another version on the target (changed file): replaced automatically after consent.
    h.disconnected(&key);
    change_installed(&m, &key, &dir, "x");
    h.connected(
        &key,
        HelperPolicy {
            install: InstallPolicy::Allowed,
            update: UpdatePolicy::Auto,
        },
    );
    assert_eq!(settle(&h, &key), HelperState::Idle);
    let ev = h.drain_events();
    assert!(
        ev.iter().any(|e| matches!(
            e,
            HelperEvent::Notice {
                kind: tangram_remote::NoticeKind::Installed {
                    update: true,
                    auto: true,
                    ..
                },
                error: false,
                ..
            }
        )),
        "{ev:?}"
    );
    let sha = sh(
        &m,
        &key,
        &format!("sha256sum \"{dir}/bin/tangram-helper\" | cut -d \" \" -f 1"),
    );
    assert_eq!(sha.trim(), bin.sha256());
    assert!(h.file_system(&key).stat("/tmp").is_ok());
    assert_eq!(h.state(&key), HelperState::Ready { generation: 2 });

    // With "ask every time" a changed one is offered instead.
    h.disconnected(&key);
    change_installed(&m, &key, &dir, "y");
    h.connected(
        &key,
        HelperPolicy {
            install: InstallPolicy::Allowed,
            update: UpdatePolicy::Ask,
        },
    );
    assert_eq!(settle(&h, &key), HelperState::NeedsInstall { update: true });

    // A wrong checksum: deleted, never run.
    let ch = SshExec(Arc::clone(&m)).exec(
        &key,
        &script::install_command(
            &HelperDir::absolute(&dir).unwrap(),
            &sha256_hex(b"x"),
            bin.len(),
            7,
        ),
    );
    let out = exec::run(&ch, Some(bin.bytes.to_vec()), Duration::from_secs(60)).unwrap();
    assert!(
        matches!(
            script::parse_install(&out),
            Err(InstallError::Stage {
                code: code::CHECKSUM,
                ..
            })
        ),
        "{out:?}"
    );
    assert_eq!(
        sh(&m, &key, &format!("ls -a \"{dir}/bin\" | grep -c tmp")),
        "0\n"
    );

    // A noexec folder: refused with a hint, nothing left behind.
    let hn = Helpers::with(
        Arc::new(SshExec(Arc::clone(&m))),
        Arc::new(|| {}),
        catalog,
        HelperDir::absolute(&noexec).unwrap(),
        Options::default(),
    );
    hn.connected(
        &key,
        HelperPolicy {
            install: InstallPolicy::Allowed,
            update: UpdatePolicy::Auto,
        },
    );
    match settle(&hn, &key) {
        HelperState::Failed(tangram_remote::HelperFailure::Install {
            error: tangram_remote::InstallError::Stage { code, .. },
            ..
        }) => assert_eq!(code, tangram_remote::script::code::NOEXEC),
        HelperState::Failed(t) => panic!("{t:?}"),
        s => panic!("{s:?}"),
    }
    assert_eq!(
        sh(&m, &key, &format!("ls -A \"{noexec}/bin\" | wc -l")),
        "0\n"
    );

    // Ending the connection ends the helper.
    h.disconnected(&key);
    hn.disconnected(&key);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        sh(&m, &key, "pgrep -u tangramtest -x tangram-helper | wc -l").trim(),
        "0"
    );
}
