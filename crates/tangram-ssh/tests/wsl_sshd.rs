//! Tests against a real OpenSSH `sshd` in WSL (only on 127.0.0.1, test user `tangramtest`).
//!
//! Ignored by default. Run:
//!   powershell -ExecutionPolicy Bypass -File scripts\test-sshd-wsl.ps1 -Action Start
//!   cargo test -p tangram-ssh --test wsl_sshd -- --ignored
//!   powershell -ExecutionPolicy Bypass -File scripts\test-sshd-wsl.ps1 -Action Stop
//!
//! The script writes keys, host keys and the random password of the test user to
//! `%TEMP%\tangram-sshd-test` (or `TANGRAM_SSHD_TEST_DIR`).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;
#[path = "common/ppk_writer.rs"]
mod ppk_writer;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use common::{
    Output, is_settled, manager, temp_dir, wait_exit, wait_prompt, wait_state, wait_state_event,
};
use russh::keys::PublicKey;
use tangram_ssh::known_hosts;
use tangram_ssh::*;

const TEST_USER: &str = "tangramtest";
const PASSPHRASE: &str = "tangram-test-passphrase";

fn test_dir() -> PathBuf {
    std::env::var_os("TANGRAM_SSHD_TEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("tangram-sshd-test"))
}

fn distro() -> String {
    std::env::var("TANGRAM_SSHD_DISTRO").unwrap_or_else(|_| "kali-linux".into())
}

fn port() -> u16 {
    let p = std::fs::read_to_string(test_dir().join("port.txt"))
        .expect("test sshd not set up: run scripts\\test-sshd-wsl.ps1 -Action Start");
    p.trim().parse().unwrap()
}

fn password() -> String {
    std::fs::read_to_string(test_dir().join("password.txt"))
        .unwrap()
        .trim()
        .to_owned()
}

fn host_key(t: &str) -> PublicKey {
    let text = std::fs::read_to_string(test_dir().join(format!("host_{t}.pub"))).unwrap();
    PublicKey::from_openssh(text.trim()).unwrap()
}

fn lookup() -> String {
    known_hosts::lookup_name("127.0.0.1", port())
}

/// Parameters with all host keys trusted in a private known_hosts file.
fn params(dir: &Path, methods: &[AuthMethod]) -> HostParams {
    let mut p = common::params(port(), dir);
    p.alias = "wsl-sshd".into();
    p.user = TEST_USER.into();
    p.preferred_auth = methods.to_vec();
    p
}

fn trust_all(dir: &Path) {
    for t in ["ed25519", "ecdsa", "rsa"] {
        known_hosts::append(&dir.join("known_hosts"), &lookup(), &host_key(t), false).unwrap();
    }
}

fn shell(m: &SshManager, p: &HostParams, opts: ShellOptions) -> (ShellHandle, Output) {
    let sh = m.open_shell(p, opts, PromptPolicy::Interactive);
    let out = Output::start(sh.take_reader().unwrap());
    (sh, out)
}

fn wsl_path(p: &Path) -> String {
    let out = Command::new("wsl.exe")
        .args(["-d", &distro(), "--", "wslpath", "-a"])
        .arg(p.to_string_lossy().replace('\\', "/"))
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// `ssh-keygen` of the WSL distribution on a Windows file; returns the exit status.
fn ssh_keygen(args: &[&str], file: &Path) -> bool {
    Command::new("wsl.exe")
        .args(["-d", &distro(), "--", "ssh-keygen"])
        .args(args)
        .args(["-f", &wsl_path(file)])
        .output()
        .unwrap()
        .status
        .success()
}

#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start"]
fn key_logins_ed25519_ecdsa_rsa() {
    for name in ["id_ed25519", "id_ecdsa", "id_rsa"] {
        let dir = temp_dir("wsl-key");
        trust_all(&dir);
        let mut p = params(&dir, &[AuthMethod::PublicKey]);
        p.identity_files = vec![test_dir().join(name)];
        let m = manager();
        let key = m.connect(&p, PromptPolicy::Interactive);
        assert_eq!(
            wait_state(&m, &key, is_settled),
            ConnState::Connected,
            "{name}"
        );
    }
}

#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start"]
fn shell_io_resize_env_exit() {
    let dir = temp_dir("wsl-shell");
    trust_all(&dir);
    let mut p = params(&dir, &[AuthMethod::PublicKey]);
    p.identity_files = vec![test_dir().join("id_ed25519")];
    let m = manager();
    let mut opts = ShellOptions::new(PtySize::cells(24, 80));
    opts.env = vec![("TANGRAM_TEST".into(), "hallo".into())];
    let (sh, out) = shell(&m, &p, opts);
    sh.write(b"echo T$((40+2)) $TANGRAM_TEST $TERM; stty size\n");
    out.wait_for("T42 hallo xterm-256color");
    out.wait_for("24 80");
    sh.resize(PtySize::cells(40, 120));
    sh.write(b"stty size\n");
    out.wait_for("40 120");
    sh.write(b"exit 7\n");
    assert_eq!(wait_exit(&sh), ShellExit::Code(7));
    out.wait_eof();
}

/// The `shell` of a connection: the command runs on the terminal instead of the login shell (bash of the test
/// user, which would report `-bash` as `$0`).
#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start"]
fn shell_command_replaces_the_login_shell() {
    let dir = temp_dir("wsl-shell-cmd");
    trust_all(&dir);
    let mut p = params(&dir, &[AuthMethod::PublicKey]);
    p.identity_files = vec![test_dir().join("id_ed25519")];
    let m = manager();
    let mut opts = ShellOptions::new(PtySize::cells(24, 80));
    opts.command = Some("sh -i".into());
    let (sh, out) = shell(&m, &p, opts);
    sh.write(b"echo shell=$0 tty=$(tty | cut -c1-9); stty size\n");
    out.wait_for("shell=sh tty=/dev/pts/");
    out.wait_for("24 80");
    sh.write(b"exit 3\n");
    assert_eq!(wait_exit(&sh), ShellExit::Code(3));
    // Without it: the login shell.
    let (sh, out) = shell(&m, &p, ShellOptions::new(PtySize::cells(24, 80)));
    sh.write(b"echo shell=$0\n");
    out.wait_for("shell=-bash");
    sh.write(b"exit\n");
    wait_exit(&sh);
}

#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start"]
fn unknown_host_key_saved_compatible_with_openssh() {
    for hashed in [false, true] {
        let dir = temp_dir("wsl-hk");
        let mut p = params(&dir, &[AuthMethod::PublicKey]);
        p.identity_files = vec![test_dir().join("id_ed25519")];
        p.hash_known_hosts = hashed;
        let m = manager();
        let key = m.connect(&p, PromptPolicy::Interactive);
        let mut log = Vec::new();
        let pr = wait_prompt(&m, &mut log);
        match &pr.kind {
            PromptKind::HostKeyUnknown {
                key_type,
                fingerprint,
                ..
            } => {
                assert_eq!(key_type, "ssh-ed25519");
                assert_eq!(fingerprint, &known_hosts::fingerprint(&host_key("ed25519")));
            }
            k => panic!("{k:?}"),
        }
        pr.answer_host_key(HostKeyDecision::TrustAndSave);
        assert_eq!(wait_state(&m, &key, is_settled), ConnState::Connected);
        // OpenSSH finds the entry we wrote (plain and hashed).
        let kh = dir.join("known_hosts");
        assert!(ssh_keygen(&["-F", &lookup()], &kh), "hashed={hashed}");
    }

    // An entry hashed by OpenSSH (`ssh-keygen -H`) is accepted without a question.
    let dir = temp_dir("wsl-hk-h");
    trust_all(&dir);
    assert!(ssh_keygen(&["-H"], &dir.join("known_hosts")));
    let text = std::fs::read_to_string(dir.join("known_hosts")).unwrap();
    assert!(text.starts_with("|1|"), "{text}");
    let mut p = params(&dir, &[AuthMethod::PublicKey]);
    p.identity_files = vec![test_dir().join("id_ed25519")];
    let m = manager();
    let key = m.connect(&p, PromptPolicy::Interactive);
    assert_eq!(wait_state(&m, &key, is_settled), ConnState::Connected);
}

#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start"]
fn changed_host_key_rejected() {
    let dir = temp_dir("wsl-changed");
    let other = common::new_key(russh::keys::Algorithm::Ed25519);
    known_hosts::append(
        &dir.join("known_hosts"),
        &lookup(),
        other.public_key(),
        false,
    )
    .unwrap();
    let mut p = params(&dir, &[AuthMethod::PublicKey]);
    p.identity_files = vec![test_dir().join("id_ed25519")];
    let changed = |s: &ConnState| {
        matches!(
            s,
            ConnState::Disconnected(DisconnectReason::HostKeyChanged(_))
        )
    };
    let m = manager();
    let key = m.connect(&p, PromptPolicy::Interactive);
    // The app shows its dialog only for an attempt that could ask.
    assert!(wait_state_event(&m, &key, changed).1);
    m.connect(&p, PromptPolicy::NoPrompts);
    assert!(!wait_state_event(&m, &key, changed).1);
}

#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start"]
fn own_file_with_shared_read_only_file() {
    // As in portable mode: the shared file is only read, new keys and replacements go to the
    // own file.
    let dir = temp_dir("wsl-ro");
    let own = dir.join("data").join("known_hosts");
    let shared = dir.join("shared_known_hosts");
    let mut p = params(&dir, &[AuthMethod::PublicKey]);
    p.identity_files = vec![test_dir().join("id_ed25519")];
    p.user_known_hosts_files = vec![own.clone()];
    p.read_only_known_hosts_files = vec![shared.clone()];

    // Known in the shared file: no question, nothing written.
    known_hosts::append(&shared, &lookup(), &host_key("ed25519"), false).unwrap();
    let before = std::fs::read(&shared).unwrap();
    let m = manager();
    let key = m.connect(&p, PromptPolicy::Interactive);
    assert_eq!(wait_state(&m, &key, is_settled), ConnState::Connected);
    m.disconnect(&key);
    assert!(!own.exists());

    // Changed in the shared file: warning, the replacement is recorded in the own file.
    let other = common::new_key(russh::keys::Algorithm::Ed25519);
    std::fs::write(&shared, "").unwrap();
    known_hosts::append(&shared, &lookup(), other.public_key(), false).unwrap();
    let before_changed = std::fs::read(&shared).unwrap();
    assert_ne!(before, before_changed);
    let m = manager();
    let key = m.connect(&p, PromptPolicy::Interactive);
    let mismatch = match wait_state(&m, &key, is_settled) {
        ConnState::Disconnected(DisconnectReason::HostKeyChanged(mm)) => mm,
        s => panic!("{s:?}"),
    };
    assert!(mismatch.read_only);
    known_hosts::remove_changed_entry(&mismatch).unwrap();
    m.connect(&p, PromptPolicy::Interactive);
    let mut log = Vec::new();
    let pr = wait_prompt(&m, &mut log);
    assert!(
        matches!(pr.kind, PromptKind::HostKeyUnknown { .. }),
        "{:?}",
        pr.kind
    );
    pr.answer_host_key(HostKeyDecision::TrustAndSave);
    assert_eq!(wait_state(&m, &key, is_settled), ConnState::Connected);
    assert_eq!(std::fs::read(&shared).unwrap(), before_changed);
    // OpenSSH reads the own file (the record is a comment for it) and finds the new key.
    assert!(ssh_keygen(&["-F", &lookup()], &own));
}

#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start"]
fn own_entry_of_the_same_type_wins_over_shared_file() {
    // The shared (read-only) file knows the real key, the own file another key of the same
    // type: the own file decides, the connection is refused with a warning.
    let dir = temp_dir("wsl-ro-own");
    let own = dir.join("data").join("known_hosts");
    let shared = dir.join("shared_known_hosts");
    let mut p = params(&dir, &[AuthMethod::PublicKey]);
    p.identity_files = vec![test_dir().join("id_ed25519")];
    p.user_known_hosts_files = vec![own.clone()];
    p.read_only_known_hosts_files = vec![shared.clone()];
    let other = common::new_key(russh::keys::Algorithm::Ed25519);
    known_hosts::append(&own, &lookup(), other.public_key(), false).unwrap();
    known_hosts::append(&shared, &lookup(), &host_key("ed25519"), false).unwrap();
    let m = manager();
    let key = m.connect(&p, PromptPolicy::Interactive);
    let mismatch = match wait_state(&m, &key, is_settled) {
        ConnState::Disconnected(DisconnectReason::HostKeyChanged(mm)) => mm,
        s => panic!("{s:?}"),
    };
    assert_eq!(mismatch.file, own);
    assert!(!mismatch.read_only);
    // After the user removed the own entry, the shared file counts again.
    known_hosts::remove_changed_entry(&mismatch).unwrap();
    let m = manager();
    let key = m.connect(&p, PromptPolicy::Interactive);
    assert_eq!(wait_state(&m, &key, is_settled), ConnState::Connected);
}

#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start"]
fn encrypted_key_with_passphrase() {
    let dir = temp_dir("wsl-enc");
    trust_all(&dir);
    let mut p = params(&dir, &[AuthMethod::PublicKey]);
    let path = test_dir().join("id_ed25519_enc");
    p.identity_files = vec![path.clone()];
    let m = manager();
    let key = m.connect(&p, PromptPolicy::Interactive);
    let mut log = Vec::new();
    let pr = wait_prompt(&m, &mut log);
    assert_eq!(
        pr.kind,
        PromptKind::Passphrase {
            key_file: path,
            retry: false
        }
    );
    pr.answer_secret(PASSPHRASE);
    assert_eq!(wait_state(&m, &key, is_settled), ConnState::Connected);
}

/// PuTTY key files (`.ppk` v2 and v3, written by the test writer from the test keys): unencrypted
/// ones log in directly, encrypted ones after the passphrase prompt (a wrong one asks again).
#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start"]
fn ppk_key_files_log_in() {
    use ppk_writer::{Argon, Options, to_ppk};
    let dir = temp_dir("wsl-ppk");
    trust_all(&dir);
    for name in ["id_ed25519", "id_ecdsa", "id_rsa"] {
        let key = russh::keys::load_secret_key(test_dir().join(name), None).unwrap();
        for version in [2, 3] {
            let path = dir.join(format!("{name}-v{version}.ppk"));
            std::fs::write(&path, to_ppk(&key, &Options::v(version))).unwrap();
            let mut p = params(&dir, &[AuthMethod::PublicKey]);
            p.identity_files = vec![path];
            let m = manager();
            let c = m.connect(&p, PromptPolicy::Interactive);
            assert_eq!(
                wait_state(&m, &c, is_settled),
                ConnState::Connected,
                "{name} v{version}"
            );
        }
    }
    let key = russh::keys::load_secret_key(test_dir().join("id_ed25519"), None).unwrap();
    for version in [2, 3] {
        // No extension: recognised by content. PuTTY's Argon2 defaults (8 MiB, one lane).
        let path = dir.join(format!("putty-enc-v{version}"));
        let o = Options {
            passphrase: Some(PASSPHRASE),
            argon: Argon {
                memory: 8192,
                passes: 8,
                ..Argon::default()
            },
            ..Options::v(version)
        };
        std::fs::write(&path, to_ppk(&key, &o)).unwrap();
        let mut p = params(&dir, &[AuthMethod::PublicKey]);
        p.identity_files = vec![path.clone()];
        let m = manager();
        let c = m.connect(&p, PromptPolicy::Interactive);
        let mut log = Vec::new();
        let pr = wait_prompt(&m, &mut log);
        assert_eq!(
            pr.kind,
            PromptKind::Passphrase {
                key_file: path.clone(),
                retry: false
            }
        );
        pr.answer_secret("wrong");
        let pr = wait_prompt(&m, &mut log);
        assert_eq!(
            pr.kind,
            PromptKind::Passphrase {
                key_file: path,
                retry: true
            }
        );
        pr.answer_secret(PASSPHRASE);
        assert_eq!(
            wait_state(&m, &c, is_settled),
            ConnState::Connected,
            "v{version}"
        );
    }
}

/// A damaged PuTTY key file is reported (warning), the next key is still tried.
#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start"]
fn damaged_ppk_is_reported_and_the_next_key_used() {
    use ppk_writer::{Options, to_ppk};
    let dir = temp_dir("wsl-ppk-bad");
    trust_all(&dir);
    let key = russh::keys::load_secret_key(test_dir().join("id_ed25519"), None).unwrap();
    let bad = dir.join("bad.ppk");
    let text = to_ppk(&key, &Options::v(3)).replace("Private-MAC: ", "Private-MAC: 00");
    std::fs::write(&bad, text).unwrap();
    let mut p = params(&dir, &[AuthMethod::PublicKey]);
    p.identity_files = vec![bad.clone(), test_dir().join("id_rsa")];
    let m = manager();
    let c = m.connect(&p, PromptPolicy::Interactive);
    let start = std::time::Instant::now();
    let mut warned = false;
    loop {
        for ev in m.drain_events() {
            if let SshEvent::Warning {
                warning: SshWarning::KeyFileUnusable { file, problem },
                ..
            } = ev
            {
                assert_eq!((file, problem), (bad.clone(), KeyFileProblem::PpkDamaged));
                warned = true;
            }
        }
        if m.state(&c).as_ref().is_some_and(is_settled) {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(30), "timeout");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(warned);
    assert_eq!(m.state(&c), Some(ConnState::Connected));
}

/// Key files written by OpenSSH in the older PEM formats (`ssh-keygen -m PEM|PKCS8`) still
/// decrypt: since russh 0.66 that needs the `key-encryption` feature.
#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start"]
fn pem_and_pkcs8_key_files_decrypt() {
    let dir = temp_dir("wsl-keyfmt");
    // Not covered: encrypted PEM ECDSA keys (`BEGIN EC PRIVATE KEY` + DEK-Info); russh decodes
    // encrypted legacy PEM only as RSA. tangram reports them instead
    // (`encrypted_pkcs8_and_pem_key_files_log_in`).
    for (format, kind) in [("PEM", "rsa"), ("PKCS8", "rsa"), ("PKCS8", "ecdsa")] {
        let file = dir.join(format!("{kind}_{format}"));
        assert!(
            ssh_keygen(&["-q", "-t", kind, "-m", format, "-N", PASSPHRASE], &file),
            "{format} {kind}"
        );
        let text = std::fs::read_to_string(&file).unwrap();
        let key = russh::keys::decode_secret_key(&text, Some(PASSPHRASE));
        assert!(key.is_ok(), "{format} {kind}: {key:?}");
        // No dot in the file name, so `with_extension` gives `<name>.pub`.
        let public = russh::keys::load_public_key(file.with_extension("pub"));
        assert_eq!(
            key.ok().map(|k| k.public_key().key_data().clone()),
            public.ok().map(|k| k.key_data().clone()),
            "{format} {kind}"
        );
    }
}

#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start"]
fn password_and_keyboard_interactive() {
    for method in [AuthMethod::Password, AuthMethod::KeyboardInteractive] {
        let dir = temp_dir("wsl-pw");
        trust_all(&dir);
        let p = params(&dir, &[method]);
        let m = manager();
        let key = m.connect(&p, PromptPolicy::Interactive);
        let mut log = Vec::new();
        let pr = wait_prompt(&m, &mut log);
        match (&pr.kind, method) {
            (PromptKind::Password { .. }, AuthMethod::Password) => {
                pr.answer_secret(password());
            }
            (PromptKind::KeyboardInteractive { prompts, .. }, AuthMethod::KeyboardInteractive) => {
                assert_eq!(prompts.len(), 1, "{prompts:?}");
                assert!(!prompts[0].echo);
                pr.answer_responses(vec![password().into()]);
            }
            (k, _) => panic!("{method:?}: {k:?}"),
        }
        assert_eq!(wait_state(&m, &key, is_settled), ConnState::Connected);
    }
}

#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start"]
fn shells_share_connection_and_proxy_jump() {
    let dir = temp_dir("wsl-share");
    trust_all(&dir);
    let mut p = params(&dir, &[AuthMethod::PublicKey]);
    p.identity_files = vec![test_dir().join("id_ed25519")];
    let m = manager();
    let opts = ShellOptions::new(PtySize::cells(24, 80));
    let (a, oa) = shell(&m, &p, opts.clone());
    let (b, ob) = shell(&m, &p, opts.clone());
    a.write(b"echo CONN=$SSH_CONNECTION=\n");
    b.write(b"echo CONN=$SSH_CONNECTION=\n");
    let grab = |t: String| {
        let i = t.rfind("CONN=127").unwrap();
        t[i..].split('=').nth(1).unwrap().to_owned()
    };
    let ca = grab(oa.wait_for("CONN=127"));
    let cb = grab(ob.wait_for("CONN=127"));
    assert_eq!(ca, cb, "same TCP connection (same client port)");

    // ProxyJump through the same sshd (direct-tcpip to itself).
    let mut pj = p.clone();
    pj.alias = "wsl-sshd-jump".into();
    let mut jump = p.clone();
    jump.alias = "wsl-sshd-hop".into();
    pj.proxy_jump = vec![jump];
    let (c, oc) = shell(&m, &pj, opts);
    c.write(b"echo J$((6*7))\n");
    oc.wait_for("J42");
    assert_eq!(m.connections().len(), 2);
}

#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start"]
fn keepalive_keeps_healthy_connection() {
    let dir = temp_dir("wsl-ka");
    trust_all(&dir);
    let mut p = params(&dir, &[AuthMethod::PublicKey]);
    p.identity_files = vec![test_dir().join("id_ed25519")];
    p.keepalive_interval = Duration::from_millis(500);
    p.keepalive_count_max = 1;
    let m = manager();
    let key = m.connect(&p, PromptPolicy::Interactive);
    assert_eq!(wait_state(&m, &key, is_settled), ConnState::Connected);
    std::thread::sleep(Duration::from_secs(4));
    assert_eq!(m.state(&key), Some(ConnState::Connected));
}

/// Stored secrets with the real Windows credential store under an own test prefix;
/// every entry under it is removed afterwards, even on failure.
#[cfg(windows)]
#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start"]
fn stored_password_and_passphrase_with_windows_store() {
    use std::sync::Arc;
    use tangram_ssh::tangram_secrets::{SecretKey, SecretStore, WindowsStore};

    struct Cleanup(Arc<WindowsStore>);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            if let Ok(list) = self.0.list() {
                for e in list {
                    let _ = self.0.delete(&e.key);
                }
            }
        }
    }

    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let prefix = format!("tangram-test-{}-{nanos:08x}:", std::process::id());
    let store = Arc::new(WindowsStore::with_prefix(&prefix).unwrap());
    let _cleanup = Cleanup(store.clone());
    let with_store = || {
        let m = manager();
        let s: Arc<dyn SecretStore> = store.clone();
        m.set_secret_store(Some(s));
        m
    };
    let silent = |p: &HostParams| {
        let m = with_store();
        let key = m.connect(p, PromptPolicy::Interactive);
        assert_eq!(wait_state(&m, &key, is_settled), ConnState::Connected);
    };
    let dir = temp_dir("wsl-stored");
    trust_all(&dir);
    let p = params(&dir, &[AuthMethod::Password]);
    let pw_key = SecretKey::SshPassword {
        user: TEST_USER.into(),
        host: "127.0.0.1".into(),
        port: port(),
    };

    // Password: remember, then connect again without a dialog.
    let m = with_store();
    let key = m.connect(&p, PromptPolicy::Interactive);
    let pr = wait_prompt(&m, &mut Vec::new());
    assert!(matches!(pr.kind, PromptKind::Password { .. }));
    assert_eq!(pr.remember.as_ref().map(|r| r.available), Some(true));
    pr.answer_secret_remember(password(), true);
    assert_eq!(wait_state(&m, &key, is_settled), ConnState::Connected);
    assert!(store.get(&pw_key).unwrap().is_some());
    silent(&p);
    // keyboard-interactive (PAM asks "Password:") uses the remembered password, too.
    silent(&params(&dir, &[AuthMethod::KeyboardInteractive]));

    // Wrong remembered password: dialog with hint, replaced by the accepted new value.
    store.set(&pw_key, "outdated", "test").unwrap();
    let m = with_store();
    let key = m.connect(&p, PromptPolicy::Interactive);
    let pr = wait_prompt(&m, &mut Vec::new());
    assert_eq!(
        pr.remember.as_ref().unwrap().rejected,
        Some(StoredSource::Remembered)
    );
    assert!(pr.remember.as_ref().unwrap().checked);
    pr.answer_secret_remember(password(), true);
    assert_eq!(wait_state(&m, &key, is_settled), ConnState::Connected);
    assert_eq!(
        store.get(&pw_key).unwrap().unwrap().as_str(),
        password().as_str()
    );

    // Named secret referenced by the connection; the remembered one is gone.
    store.delete(&pw_key).unwrap();
    store
        .set(&SecretKey::Named("named-pw".into()), &password(), "test")
        .unwrap();
    let mut named = p.clone();
    named.password_secret = Some("named-pw".into());
    silent(&named);
    assert!(store.get(&pw_key).unwrap().is_none(), "nothing remembered");

    // Passphrase of the encrypted test key.
    let mut k = params(&dir, &[AuthMethod::PublicKey]);
    k.identity_files = vec![test_dir().join("id_ed25519_enc")];
    let m = with_store();
    let key = m.connect(&k, PromptPolicy::Interactive);
    let pr = wait_prompt(&m, &mut Vec::new());
    assert!(matches!(pr.kind, PromptKind::Passphrase { .. }));
    pr.answer_secret_remember(PASSPHRASE, true);
    assert_eq!(wait_state(&m, &key, is_settled), ConnState::Connected);
    silent(&k);
    assert_eq!(store.list().unwrap().len(), 2, "named secret + passphrase");
}

/// Converts a copy of the test key `name` inside WSL (the key files need mode 0600 there) with
/// `cmd` (`$K` is the copy, `$P` the test passphrase) and writes the result to `dst`, with
/// `<dst>.pub` when `with_pub`.
fn convert_key(name: &str, cmd: &str, dst: &Path, with_pub: bool) {
    let script = format!(
        "set -e; t=$(mktemp -d); K=$t/k; P='{PASSPHRASE}'; cp \"$1\" $K; chmod 600 $K; {cmd}; \
         cp $K \"$2\"; rm -rf $t"
    );
    let ok = Command::new("wsl.exe")
        .args(["-d", &distro(), "--exec", "bash", "-c", &script, "convert"])
        .arg(wsl_path(&test_dir().join(name)))
        .arg(wsl_path(dst))
        .output()
        .unwrap()
        .status
        .success();
    assert!(ok, "{name}: {cmd}");
    if with_pub {
        let mut pub_path = dst.as_os_str().to_owned();
        pub_path.push(".pub");
        std::fs::copy(
            test_dir().join(format!("{name}.pub")),
            PathBuf::from(pub_path),
        )
        .unwrap();
    }
}

/// Waits until the connection settles; returns the state and the key file warnings on the way.
fn settle(m: &SshManager, c: &ConnectionKey) -> (ConnState, Vec<(PathBuf, KeyFileProblem)>) {
    let start = std::time::Instant::now();
    let mut warned = Vec::new();
    loop {
        for ev in m.drain_events() {
            if let SshEvent::Warning {
                warning: SshWarning::KeyFileUnusable { file, problem },
                ..
            } = ev
            {
                warned.push((file, problem));
            }
        }
        if let Some(s) = m.state(c).filter(is_settled) {
            return (s, warned);
        }
        assert!(start.elapsed() < Duration::from_secs(30), "timeout");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn key_file_issues(state: &ConnState) -> Vec<(PathBuf, KeyFileProblem)> {
    match state {
        ConnState::Disconnected(DisconnectReason::AuthFailed { issues, .. }) => issues
            .iter()
            .filter_map(|i| match i {
                AuthIssue::KeyFile { file, problem } => Some((file.clone(), problem.clone())),
                _ => None,
            })
            .collect(),
        other => panic!("not refused: {other:?}"),
    }
}

/// Encrypted PKCS#8 files (as written by `ssh-keygen -m PKCS8` and `openssl pkcs8`) ask for the
/// passphrase like OpenSSH keys: with and without `<file>.pub`, a wrong passphrase asks again,
/// giving up names the file. Files that cannot be decrypted (legacy PEM ECDSA, PKCS#8 with
/// 3DES) are reported with the reason, also in the error message of the sign-in.
#[test]
#[ignore = "needs scripts/test-sshd-wsl.ps1 -Action Start"]
fn encrypted_pkcs8_and_pem_key_files_log_in() {
    let dir = temp_dir("wsl-keyenc");
    trust_all(&dir);
    let keygen = "ssh-keygen -q -p -m PKCS8 -P '' -N \"$P\" -f $K";
    let cases = [
        ("id_ecdsa", keygen, true),
        ("id_rsa", keygen, false),
        (
            "id_ecdsa",
            "ssh-keygen -q -p -m PEM -P '' -N \"$P\" -f $K",
            false,
        ),
        (
            "id_rsa",
            "ssh-keygen -q -p -m PEM -P '' -N \"$P\" -f $K",
            true,
        ),
    ];
    let mut ok = 0;
    for (i, (name, cmd, with_pub)) in cases.into_iter().enumerate() {
        let path = dir.join(format!("key{i}"));
        convert_key(name, cmd, &path, with_pub);
        let text = std::fs::read_to_string(&path).unwrap();
        let mut p = params(&dir, &[AuthMethod::PublicKey]);
        p.identity_files = vec![path.clone()];
        let m = manager();
        let c = m.connect(&p, PromptPolicy::Interactive);
        if text.contains("BEGIN EC PRIVATE KEY") {
            let (state, warned) = settle(&m, &c);
            let problem = KeyFileProblem::PemEncryption {
                kind: "EC".into(),
                cipher: "AES-128-CBC".into(),
            };
            assert_eq!(warned, vec![(path.clone(), problem.clone())]);
            assert_eq!(key_file_issues(&state), vec![(path, problem)]);
            continue;
        }
        let mut log = Vec::new();
        let pr = wait_prompt(&m, &mut log);
        assert_eq!(
            pr.kind,
            PromptKind::Passphrase {
                key_file: path.clone(),
                retry: false
            },
            "{name} {cmd}"
        );
        pr.answer_secret("wrong");
        let pr = wait_prompt(&m, &mut log);
        assert!(
            matches!(pr.kind, PromptKind::Passphrase { retry: true, .. }),
            "{name} {cmd}"
        );
        pr.answer_secret(PASSPHRASE);
        assert_eq!(
            wait_state(&m, &c, is_settled),
            ConnState::Connected,
            "{name} {cmd}"
        );
        ok += 1;

        // Giving up after the allowed number of wrong passphrases names the file.
        p.number_of_password_prompts = 1;
        let m = manager();
        let c = m.connect(&p, PromptPolicy::Interactive);
        let pr = wait_prompt(&m, &mut log);
        pr.answer_secret("wrong");
        let (state, warned) = settle(&m, &c);
        assert!(warned.is_empty(), "{warned:?}");
        assert_eq!(
            key_file_issues(&state),
            vec![(path, KeyFileProblem::PassphraseWrong)],
            "{name} {cmd}"
        );
    }
    assert_eq!(ok, 3);

    // openssl: PKCS#8 with AES-256-CBC (supported) and 3DES (not supported), from a plain
    // PKCS#8 copy of the ECDSA test key.
    let plain = dir.join("ecdsa-pkcs8-plain");
    convert_key(
        "id_ecdsa",
        "ssh-keygen -q -p -m PKCS8 -P '' -N '' -f $K",
        &plain,
        false,
    );
    for (cipher, supported) in [("aes-256-cbc", true), ("des3", false)] {
        let path = dir.join(format!("ecdsa-pkcs8-{cipher}"));
        let ok = Command::new("wsl.exe")
            .args([
                "-d",
                &distro(),
                "--",
                "openssl",
                "pkcs8",
                "-topk8",
                "-v2",
                cipher,
            ])
            .args(["-passout", &format!("pass:{PASSPHRASE}"), "-in"])
            .arg(wsl_path(&plain))
            .arg("-out")
            .arg(wsl_path(&path))
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "openssl {cipher}");
        std::fs::copy(
            test_dir().join("id_ecdsa.pub"),
            dir.join(format!("ecdsa-pkcs8-{cipher}.pub")),
        )
        .unwrap();
        let mut p = params(&dir, &[AuthMethod::PublicKey]);
        p.identity_files = vec![path.clone()];
        let m = manager();
        let c = m.connect(&p, PromptPolicy::Interactive);
        if supported {
            let mut log = Vec::new();
            let pr = wait_prompt(&m, &mut log);
            assert!(matches!(
                pr.kind,
                PromptKind::Passphrase { retry: false, .. }
            ));
            pr.answer_secret(PASSPHRASE);
            assert_eq!(wait_state(&m, &c, is_settled), ConnState::Connected);
        } else {
            // Reported without asking; another key still logs in.
            let (state, warned) = settle(&m, &c);
            assert_eq!(warned.len(), 1, "{warned:?}");
            assert!(matches!(&warned[0].1, KeyFileProblem::Pkcs8Encryption(_)));
            assert_eq!(key_file_issues(&state), warned);
            p.identity_files.push(test_dir().join("id_ed25519"));
            let m = manager();
            let c = m.connect(&p, PromptPolicy::Interactive);
            assert_eq!(wait_state(&m, &c, is_settled), ConnState::Connected);
        }
    }

    // Default keys that merely lie around do not warn when the sign-in succeeds; when it
    // fails, the error message names them.
    let defaults = dir.join("defaults");
    std::fs::create_dir_all(&defaults).unwrap();
    convert_key(
        "id_ecdsa",
        "ssh-keygen -q -p -m PEM -P '' -N \"$P\" -f $K",
        &defaults.join("id_ecdsa"),
        false,
    );
    let mut p = params(&dir, &[AuthMethod::PublicKey]);
    p.default_identity_dir = Some(defaults.clone());
    let m = manager();
    let c = m.connect(&p, PromptPolicy::Interactive);
    let (state, warned) = settle(&m, &c);
    assert!(warned.is_empty(), "{warned:?}");
    assert_eq!(key_file_issues(&state).len(), 1);
    std::fs::copy(test_dir().join("id_ed25519"), defaults.join("id_ed25519")).unwrap();
    let m = manager();
    let c = m.connect(&p, PromptPolicy::Interactive);
    let (state, warned) = settle(&m, &c);
    assert_eq!(state, ConnState::Connected);
    assert!(warned.is_empty(), "{warned:?}");
}
