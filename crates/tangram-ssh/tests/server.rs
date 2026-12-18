//! Integration tests against the built-in russh test server on 127.0.0.1.

mod common;

use std::time::Duration;

use common::*;
use russh::MethodKind;
use russh::keys::{Algorithm, EcdsaCurve};
use tangram_ssh::known_hosts::{self, HostKeyStatus};
use tangram_ssh::*;

fn shell_opts() -> ShellOptions {
    ShellOptions::new(PtySize::cells(24, 80))
}

fn password_server() -> TestServer {
    let mut cfg = ServerConfig::new();
    cfg.password = Some(PASSWORD.into());
    TestServer::start(cfg)
}

fn connect_ok(m: &SshManager, p: &HostParams) -> ConnectionKey {
    let key = m.connect(p, PromptPolicy::Interactive);
    let s = wait_state(m, &key, is_settled);
    assert_eq!(s, ConnState::Connected);
    key
}

#[test]
fn password_login_trust_and_save_and_shell_io() {
    let srv = password_server();
    let dir = temp_dir("pw");
    let p = params(srv.port, &dir);
    let m = manager();
    let mut opts = shell_opts();
    opts.env = vec![("LANG".into(), "de_DE.UTF-8".into())];
    let sh = m.open_shell(&p, opts, PromptPolicy::Interactive);
    let out = Output::start(sh.take_reader().unwrap());
    assert!(sh.take_reader().is_none(), "reader can be taken once");

    let mut log = Vec::new();
    // Typed before the shell is open: queued.
    assert!(sh.write(b"user\r"));

    let hk = wait_prompt(&m, &mut log);
    match &hk.kind {
        PromptKind::HostKeyUnknown {
            lookup_name,
            key_type,
            fingerprint,
            save_to,
            ..
        } => {
            assert_eq!(lookup_name, &format!("[127.0.0.1]:{}", srv.port));
            assert_eq!(key_type, "ssh-ed25519");
            assert_eq!(fingerprint, &known_hosts::fingerprint(&srv.host_key));
            assert_eq!(save_to.as_deref(), Some(dir.join("known_hosts").as_path()));
        }
        other => panic!("expected host key prompt, got {other:?}"),
    }
    assert_eq!(m.state(&hk.connection), Some(ConnState::WaitingForInput));
    hk.answer_host_key(HostKeyDecision::TrustAndSave);

    let pw = wait_prompt(&m, &mut log);
    assert!(
        matches!(pw.kind, PromptKind::Password { retry: false, .. }),
        "{:?}",
        pw.kind
    );
    pw.answer_secret(PASSWORD);

    out.wait_for("READY");
    out.wait_for("USER tester");
    assert_eq!(sh.status(), ShellStatus::Running);

    // Host key stored in OpenSSH format.
    assert!(matches!(
        known_hosts::check(
            &[dir.join("known_hosts")],
            &known_hosts::lookup_name("127.0.0.1", srv.port),
            &srv.host_key
        ),
        HostKeyStatus::Known { line: 1, .. }
    ));

    sh.write(b"size\r");
    out.wait_for("SIZE 80x24");
    sh.resize(PtySize::cells(40, 120));
    sh.write(b"size\r");
    out.wait_for("SIZE 120x40");
    sh.write(b"term\r");
    out.wait_for("TERM xterm-256color");
    sh.write(b"env LANG\r");
    out.wait_for("ENV LANG=de_DE.UTF-8");

    sh.write(b"exit 3\r");
    assert_eq!(wait_exit(&sh), ShellExit::Code(3));
    out.wait_eof();
    assert!(!sh.write(b"x"), "write after exit is refused");
    // The connection stays for other shells.
    assert_eq!(m.state(&ConnectionKey::of(&p)), Some(ConnState::Connected));
}

#[test]
fn large_output_is_complete() {
    let srv = password_server();
    let dir = temp_dir("big");
    trust(&dir, srv.port, &srv.host_key);
    let mut p = params(srv.port, &dir);
    p.preferred_auth = vec![AuthMethod::Password];
    let m = manager();
    let mut opts = shell_opts();
    opts.command = Some("big 3000000".into());
    let sh = m.open_shell(&p, opts, PromptPolicy::Interactive);
    let out = Output::start(sh.take_reader().unwrap());
    let mut log = Vec::new();
    wait_prompt(&m, &mut log).answer_secret(PASSWORD);
    assert_eq!(wait_exit(&sh), ShellExit::Code(0));
    out.wait_eof();
    let t = out.text();
    assert_eq!(t.bytes().filter(|b| *b == b'x').count(), 3_000_000);
    assert!(t.ends_with("END\r\n"));
}

#[test]
fn wrong_password_retries_then_fails() {
    let srv = password_server();
    let dir = temp_dir("pwwrong");
    trust(&dir, srv.port, &srv.host_key);
    let p = params(srv.port, &dir);
    let m = manager();
    let key = m.connect(&p, PromptPolicy::Interactive);
    let mut log = Vec::new();
    for i in 0..3 {
        let pr = wait_prompt(&m, &mut log);
        match pr.kind {
            PromptKind::Password { retry, .. } => assert_eq!(retry, i > 0),
            ref k => panic!("{k:?}"),
        }
        pr.answer_secret("wrong");
    }
    match wait_state(&m, &key, is_settled) {
        ConnState::Disconnected(DisconnectReason::AuthFailed { issues, .. }) => {
            assert!(issues.contains(&AuthIssue::PasswordWrong), "{issues:?}");
            assert!(matches!(issues[0], AuthIssue::NoKey { .. }), "{issues:?}");
        }
        s => panic!("{s:?}"),
    }
    assert_eq!(
        srv.stats
            .password_attempts
            .load(std::sync::atomic::Ordering::SeqCst),
        3
    );
}

#[test]
fn key_file_logins_ed25519_and_ecdsa() {
    for alg in [
        Algorithm::Ed25519,
        Algorithm::Ecdsa {
            curve: EcdsaCurve::NistP256,
        },
    ] {
        let user_key = new_key(alg);
        let mut cfg = ServerConfig::new();
        cfg.authorized = vec![user_key.public_key().clone()];
        let srv = TestServer::start(cfg);
        let dir = temp_dir("key");
        trust(&dir, srv.port, &srv.host_key);
        let mut p = params(srv.port, &dir);
        // A missing file and a key the server does not know come first.
        let other = write_key(&dir, "other", &new_key(Algorithm::Ed25519), None);
        let good = write_key(&dir, "good", &user_key, None);
        p.identity_files = vec![dir.join("missing"), other, good];
        let m = manager();
        connect_ok(&m, &p);
    }
}

#[test]
fn default_identity_files_are_tried_when_none_configured() {
    let user_key = new_key(Algorithm::Ed25519);
    let mut cfg = ServerConfig::new();
    cfg.authorized = vec![user_key.public_key().clone()];
    let srv = TestServer::start(cfg);
    let dir = temp_dir("defkey");
    trust(&dir, srv.port, &srv.host_key);
    let keys = dir.join("dot-ssh");
    std::fs::create_dir_all(&keys).unwrap();
    write_key(&keys, "id_ed25519", &user_key, None);
    let mut p = params(srv.port, &dir);
    p.identity_files = Vec::new();
    p.default_identity_dir = Some(keys);
    let m = manager();
    connect_ok(&m, &p);
}

#[test]
fn encrypted_key_asks_passphrase_with_retry() {
    let user_key = new_key(Algorithm::Ed25519);
    let mut cfg = ServerConfig::new();
    cfg.authorized = vec![user_key.public_key().clone()];
    let srv = TestServer::start(cfg);
    let dir = temp_dir("pass");
    trust(&dir, srv.port, &srv.host_key);
    let path = write_key(&dir, "enc", &user_key, Some("geheim"));
    let mut p = params(srv.port, &dir);
    p.identity_files = vec![path.clone()];
    let m = manager();
    let key = m.connect(&p, PromptPolicy::Interactive);
    let mut log = Vec::new();
    let pr = wait_prompt(&m, &mut log);
    assert_eq!(
        pr.kind,
        PromptKind::Passphrase {
            key_file: path.clone(),
            retry: false
        }
    );
    pr.answer_secret("falsch");
    let pr = wait_prompt(&m, &mut log);
    assert_eq!(
        pr.kind,
        PromptKind::Passphrase {
            key_file: path,
            retry: true
        }
    );
    pr.answer_secret("geheim");
    assert_eq!(wait_state(&m, &key, is_settled), ConnState::Connected);
}

#[test]
fn encrypted_key_not_accepted_by_server_is_not_asked_for() {
    let mut cfg = ServerConfig::new();
    cfg.password = Some(PASSWORD.into());
    let srv = TestServer::start(cfg);
    let dir = temp_dir("passskip");
    trust(&dir, srv.port, &srv.host_key);
    let path = write_key(&dir, "enc", &new_key(Algorithm::Ed25519), Some("geheim"));
    let mut p = params(srv.port, &dir);
    p.identity_files = vec![path];
    let m = manager();
    let key = m.connect(&p, PromptPolicy::Interactive);
    let mut log = Vec::new();
    let pr = wait_prompt(&m, &mut log);
    assert!(
        matches!(pr.kind, PromptKind::Password { .. }),
        "{:?}",
        pr.kind
    );
    pr.answer_secret(PASSWORD);
    assert_eq!(wait_state(&m, &key, is_settled), ConnState::Connected);
}

#[test]
fn keyboard_interactive_login() {
    let mut cfg = ServerConfig::new();
    cfg.kbd = Some(vec![
        ("Passwort: ".into(), false, "eins".into()),
        ("Code: ".into(), true, "123456".into()),
    ]);
    cfg.methods = vec![MethodKind::KeyboardInteractive];
    let srv = TestServer::start(cfg);
    let dir = temp_dir("kbd");
    trust(&dir, srv.port, &srv.host_key);
    let p = params(srv.port, &dir);
    let m = manager();
    let key = m.connect(&p, PromptPolicy::Interactive);
    let mut log = Vec::new();
    let pr = wait_prompt(&m, &mut log);
    match &pr.kind {
        PromptKind::KeyboardInteractive {
            name,
            instructions,
            prompts,
            ..
        } => {
            assert_eq!(name, "Test");
            assert_eq!(instructions, "Bitte antworten");
            assert_eq!(
                prompts,
                &vec![
                    KbdPrompt {
                        text: "Passwort: ".into(),
                        echo: false
                    },
                    KbdPrompt {
                        text: "Code: ".into(),
                        echo: true
                    }
                ]
            );
        }
        k => panic!("{k:?}"),
    }
    pr.answer_responses(vec!["eins".into(), "123456".into()]);
    assert_eq!(wait_state(&m, &key, is_settled), ConnState::Connected);
}

/// The app shows the "host key changed" dialog only for an attempt the user waits for: the
/// state event says whether the attempt could ask.
#[test]
fn changed_host_key_event_says_whether_the_attempt_could_ask() {
    let srv = password_server();
    let dir = temp_dir("changed-event");
    trust(&dir, srv.port, new_key(Algorithm::Ed25519).public_key());
    let p = params(srv.port, &dir);
    let changed = |s: &ConnState| {
        matches!(
            s,
            ConnState::Disconnected(DisconnectReason::HostKeyChanged(_))
        )
    };
    let m = manager();
    let key = m.connect(&p, PromptPolicy::NoPrompts);
    assert!(
        !wait_state_event(&m, &key, changed).1,
        "restored: no dialog"
    );
    m.connect(&p, PromptPolicy::Interactive);
    assert!(wait_state_event(&m, &key, changed).1, "interactive: dialog");
}

#[test]
fn changed_host_key_is_rejected_and_old_entry_can_be_removed() {
    let srv = password_server();
    let dir = temp_dir("changed");
    let old = new_key(Algorithm::Ed25519).public_key().clone();
    trust(&dir, srv.port, &old);
    let p = params(srv.port, &dir);
    let m = manager();
    let key = m.connect(&p, PromptPolicy::Interactive);
    let mismatch = match wait_state(&m, &key, is_settled) {
        ConnState::Disconnected(DisconnectReason::HostKeyChanged(mm)) => mm,
        s => panic!("{s:?}"),
    };
    assert_eq!(mismatch.line, 1);
    assert_eq!(mismatch.file, dir.join("known_hosts"));
    assert_eq!(mismatch.old_fingerprint, known_hosts::fingerprint(&old));
    assert_eq!(
        mismatch.new_fingerprint,
        known_hosts::fingerprint(&srv.host_key)
    );
    let text = DisconnectReason::HostKeyChanged(mismatch.clone()).to_string();
    assert!(
        text.contains("WARNING") && text.contains("line 1"),
        "{text}"
    );
    assert_eq!(
        srv.stats
            .password_attempts
            .load(std::sync::atomic::Ordering::SeqCst),
        0
    );

    // The app removes the old entry only after the user confirmed it.
    known_hosts::remove_changed_entry(&mismatch).unwrap();
    // A second call finds nothing and changes nothing.
    assert!(known_hosts::remove_changed_entry(&mismatch).is_err());
    m.connect(&p, PromptPolicy::Interactive);
    let mut log = Vec::new();
    let pr = wait_prompt(&m, &mut log);
    assert!(matches!(pr.kind, PromptKind::HostKeyUnknown { .. }));
    pr.cancel();
    assert_eq!(
        wait_state(&m, &key, is_settled),
        ConnState::Disconnected(DisconnectReason::Cancelled)
    );
}

/// Parameters with an own known_hosts file and a shared one that is only read (portable mode).
fn portable_params(port: u16, dir: &std::path::Path) -> (HostParams, std::path::PathBuf) {
    let mut p = params(port, dir);
    p.user_known_hosts_files = vec![dir.join("data").join("known_hosts")];
    let shared = dir.join("shared_known_hosts");
    p.read_only_known_hosts_files = vec![shared.clone()];
    (p, shared)
}

#[test]
fn host_known_in_read_only_file_is_not_asked_and_nothing_is_written() {
    let srv = password_server();
    let dir = temp_dir("ro-known");
    let (p, shared) = portable_params(srv.port, &dir);
    known_hosts::append(
        &shared,
        &known_hosts::lookup_name("127.0.0.1", srv.port),
        &srv.host_key,
        false,
    )
    .unwrap();
    let before = std::fs::read(&shared).unwrap();
    let m = manager();
    let key = m.connect(&p, PromptPolicy::Interactive);
    let mut log = Vec::new();
    let pr = wait_prompt(&m, &mut log);
    assert!(
        matches!(pr.kind, PromptKind::Password { .. }),
        "{:?}",
        pr.kind
    );
    pr.answer_secret(PASSWORD);
    assert_eq!(wait_state(&m, &key, is_settled), ConnState::Connected);
    assert_eq!(std::fs::read(&shared).unwrap(), before);
    assert!(!p.user_known_hosts_files[0].exists());
}

#[test]
fn unknown_host_is_saved_to_own_file_only() {
    let srv = password_server();
    let dir = temp_dir("ro-unknown");
    let (p, shared) = portable_params(srv.port, &dir);
    let m = manager();
    let key = m.connect(&p, PromptPolicy::Interactive);
    let mut log = Vec::new();
    let hk = wait_prompt(&m, &mut log);
    match &hk.kind {
        PromptKind::HostKeyUnknown { save_to, .. } => {
            assert_eq!(save_to.as_ref(), p.user_known_hosts_files.first())
        }
        k => panic!("{k:?}"),
    }
    hk.answer_host_key(HostKeyDecision::TrustAndSave);
    wait_prompt(&m, &mut log).answer_secret(PASSWORD);
    assert_eq!(wait_state(&m, &key, is_settled), ConnState::Connected);
    assert!(!shared.exists());
    assert!(matches!(
        known_hosts::check(
            &p.user_known_hosts_files,
            &known_hosts::lookup_name("127.0.0.1", srv.port),
            &srv.host_key
        ),
        HostKeyStatus::Known { line: 1, .. }
    ));
}

#[test]
fn changed_key_in_read_only_file_is_replaced_without_touching_it() {
    let srv = password_server();
    let dir = temp_dir("ro-changed");
    let (p, shared) = portable_params(srv.port, &dir);
    let own = p.user_known_hosts_files[0].clone();
    let name = known_hosts::lookup_name("127.0.0.1", srv.port);
    let old = new_key(Algorithm::Ed25519).public_key().clone();
    known_hosts::append(&shared, &name, &old, false).unwrap();
    let before = std::fs::read(&shared).unwrap();

    let m = manager();
    let key = m.connect(&p, PromptPolicy::Interactive);
    let mismatch = match wait_state(&m, &key, is_settled) {
        ConnState::Disconnected(DisconnectReason::HostKeyChanged(mm)) => mm,
        s => panic!("{s:?}"),
    };
    assert_eq!(mismatch.file, shared);
    assert!(mismatch.read_only);
    assert_eq!(mismatch.record_in.as_ref(), Some(&own));
    assert_eq!(
        srv.stats
            .password_attempts
            .load(std::sync::atomic::Ordering::SeqCst),
        0
    );

    // The user confirmed the replacement: recorded in the own file, shared file untouched.
    known_hosts::remove_changed_entry(&mismatch).unwrap();
    assert_eq!(std::fs::read(&shared).unwrap(), before);

    // The new key is asked for (no loop on the old entry) and saved to the own file.
    m.connect(&p, PromptPolicy::Interactive);
    let mut log = Vec::new();
    let hk = wait_prompt(&m, &mut log);
    assert!(
        matches!(hk.kind, PromptKind::HostKeyUnknown { .. }),
        "{:?}",
        hk.kind
    );
    hk.answer_host_key(HostKeyDecision::TrustAndSave);
    wait_prompt(&m, &mut log).answer_secret(PASSWORD);
    assert_eq!(wait_state(&m, &key, is_settled), ConnState::Connected);
    assert_eq!(std::fs::read(&shared).unwrap(), before);

    // From now on the old key is a change again, as after removing it in normal mode.
    let files = [
        known_hosts::HostsFile::changeable(&own),
        known_hosts::HostsFile::read_only(&shared),
    ];
    assert!(matches!(
        known_hosts::check_files(&files, &name, &srv.host_key),
        HostKeyStatus::Known { file, .. } if file == own
    ));
    assert!(matches!(
        known_hosts::check_files(&files, &name, &old),
        HostKeyStatus::Changed { file, .. } if file == own
    ));
}

#[test]
fn own_entry_of_the_same_type_wins_over_read_only_file() {
    let srv = password_server();
    let dir = temp_dir("ro-own-wins");
    let (p, shared) = portable_params(srv.port, &dir);
    let own = p.user_known_hosts_files[0].clone();
    let name = known_hosts::lookup_name("127.0.0.1", srv.port);
    // The shared file vouches for the server's key, the own file knows another one.
    let other = new_key(Algorithm::Ed25519).public_key().clone();
    known_hosts::append(&own, &name, &other, false).unwrap();
    known_hosts::append(&shared, &name, &srv.host_key, false).unwrap();
    let before = std::fs::read(&shared).unwrap();

    let m = manager();
    let key = m.connect(&p, PromptPolicy::Interactive);
    let mismatch = match wait_state(&m, &key, is_settled) {
        ConnState::Disconnected(DisconnectReason::HostKeyChanged(mm)) => mm,
        s => panic!("{s:?}"),
    };
    assert_eq!(mismatch.file, own);
    assert!(!mismatch.read_only);
    assert_eq!(mismatch.old_fingerprint, known_hosts::fingerprint(&other));
    assert_eq!(
        srv.stats
            .password_attempts
            .load(std::sync::atomic::Ordering::SeqCst),
        0
    );
    // Removing the own entry: the shared file counts again for this key type.
    known_hosts::remove_changed_entry(&mismatch).unwrap();
    assert_eq!(std::fs::read(&shared).unwrap(), before);
    m.connect(&p, PromptPolicy::Interactive);
    let mut log = Vec::new();
    let pr = wait_prompt(&m, &mut log);
    assert!(
        matches!(pr.kind, PromptKind::Password { .. }),
        "{:?}",
        pr.kind
    );
    pr.answer_secret(PASSWORD);
    assert_eq!(wait_state(&m, &key, is_settled), ConnState::Connected);
}

#[test]
fn hashed_known_hosts_entry_is_accepted() {
    let srv = password_server();
    let dir = temp_dir("hashed");
    known_hosts::append(
        &dir.join("known_hosts"),
        &known_hosts::lookup_name("127.0.0.1", srv.port),
        &srv.host_key,
        true,
    )
    .unwrap();
    let mut p = params(srv.port, &dir);
    p.hash_known_hosts = true;
    let m = manager();
    let key = m.connect(&p, PromptPolicy::Interactive);
    let mut log = Vec::new();
    let pr = wait_prompt(&m, &mut log);
    assert!(
        matches!(pr.kind, PromptKind::Password { .. }),
        "{:?}",
        pr.kind
    );
    pr.answer_secret(PASSWORD);
    assert_eq!(wait_state(&m, &key, is_settled), ConnState::Connected);
}

#[test]
fn trust_once_does_not_save() {
    let srv = password_server();
    let dir = temp_dir("once");
    let p = params(srv.port, &dir);
    let m = manager();
    let key = m.connect(&p, PromptPolicy::Interactive);
    let mut log = Vec::new();
    wait_prompt(&m, &mut log).answer_host_key(HostKeyDecision::TrustOnce);
    wait_prompt(&m, &mut log).answer_secret(PASSWORD);
    assert_eq!(wait_state(&m, &key, is_settled), ConnState::Connected);
    assert!(!dir.join("known_hosts").exists());
}

#[test]
fn strict_yes_rejects_and_accept_new_saves() {
    let srv = password_server();
    let dir = temp_dir("strict");
    let mut p = params(srv.port, &dir);
    p.strict_host_key_checking = StrictHostKeyChecking::Yes;
    let m = manager();
    let key = m.connect(&p, PromptPolicy::Interactive);
    assert!(matches!(
        wait_state(&m, &key, is_settled),
        ConnState::Disconnected(DisconnectReason::HostKeyNotTrusted { .. })
    ));
    p.strict_host_key_checking = StrictHostKeyChecking::AcceptNew;
    m.connect(&p, PromptPolicy::Interactive);
    let mut log = Vec::new();
    let pr = wait_prompt(&m, &mut log);
    assert!(
        matches!(pr.kind, PromptKind::Password { .. }),
        "{:?}",
        pr.kind
    );
    assert!(dir.join("known_hosts").exists());
    pr.cancel();
}

#[test]
fn no_prompts_mode_reports_needs_input_and_can_be_upgraded() {
    let srv = password_server();
    let dir = temp_dir("noprompt");
    let p = params(srv.port, &dir);
    let m = manager();
    let key = m.connect(&p, PromptPolicy::NoPrompts);
    assert_eq!(
        wait_state(&m, &key, is_settled),
        ConnState::NeedsInput(NeedsInput::HostKey)
    );
    // An unknown key is neither accepted nor written without a question (also not after a reconnect).
    assert!(!dir.join("known_hosts").exists());
    trust(&dir, srv.port, &srv.host_key);
    let sh = m.open_shell(&p, shell_opts(), PromptPolicy::NoPrompts);
    assert_eq!(
        wait_state(&m, &key, is_settled),
        ConnState::NeedsInput(NeedsInput::Password)
    );
    assert_eq!(
        wait_exit(&sh),
        ShellExit::Disconnected(DisconnectReason::NeedsInput(NeedsInput::Password))
    );
    // "Enter: verbinden": interactive attempt.
    let sh = m.open_shell(&p, shell_opts(), PromptPolicy::Interactive);
    let out = Output::start(sh.take_reader().unwrap());
    let mut log = Vec::new();
    wait_prompt(&m, &mut log).answer_secret(PASSWORD);
    out.wait_for("READY");
}

#[test]
fn shells_share_one_connection_and_disconnect_ends_all() {
    let srv = password_server();
    let dir = temp_dir("share");
    trust(&dir, srv.port, &srv.host_key);
    let p = params(srv.port, &dir);
    let m = manager();
    let a = m.open_shell(&p, shell_opts(), PromptPolicy::Interactive);
    let b = m.open_shell(&p, shell_opts(), PromptPolicy::Interactive);
    let oa = Output::start(a.take_reader().unwrap());
    let ob = Output::start(b.take_reader().unwrap());
    let mut log = Vec::new();
    wait_prompt(&m, &mut log).answer_secret(PASSWORD);
    oa.wait_for("READY");
    ob.wait_for("READY");
    let c = m.open_shell(&p, shell_opts(), PromptPolicy::Interactive);
    let oc = Output::start(c.take_reader().unwrap());
    oc.wait_for("READY");
    assert_eq!(srv.connections(), 1);
    assert_eq!(srv.sessions(), 3);
    let infos = m.connections();
    assert_eq!(infos.len(), 1);
    assert_eq!(infos[0].state, ConnState::Connected);

    // Closing one shell leaves the others running.
    c.close();
    assert_eq!(wait_exit(&c), ShellExit::Closed);
    a.write(b"hallo\r");
    oa.wait_for("ECHO hallo");

    m.disconnect(&ConnectionKey::of(&p));
    for sh in [&a, &b] {
        assert_eq!(
            wait_exit(sh),
            ShellExit::Disconnected(DisconnectReason::ByUser)
        );
    }
    oa.wait_eof();
    ob.wait_eof();
    assert_eq!(
        m.state(&ConnectionKey::of(&p)),
        Some(ConnState::Disconnected(DisconnectReason::ByUser))
    );
    m.forget(&ConnectionKey::of(&p));
    assert!(m.connections().is_empty());
}

#[test]
fn disconnect_during_prompt_closes_the_prompt() {
    let srv = password_server();
    let dir = temp_dir("closeprompt2");
    let p = params(srv.port, &dir);
    let m = manager();
    let key = m.connect(&p, PromptPolicy::Interactive);
    let mut log = Vec::new();
    let pr = wait_prompt(&m, &mut log);
    m.disconnect(&key);
    let start = std::time::Instant::now();
    loop {
        let evs = m.drain_events();
        if evs
            .iter()
            .any(|e| matches!(e, SshEvent::PromptClosed { id } if *id == pr.id))
        {
            break;
        }
        assert!(start.elapsed() < WAIT, "no PromptClosed");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        wait_state(&m, &key, is_settled),
        ConnState::Disconnected(DisconnectReason::ByUser)
    );
    // Answering late is harmless.
    pr.answer_host_key(HostKeyDecision::TrustOnce);
}

#[test]
fn keepalive_detects_hanging_connection() {
    let srv = password_server();
    let proxy = FreezeProxy::start(srv.port);
    let dir = temp_dir("keepalive");
    trust(&dir, proxy.port, &srv.host_key);
    let mut p = params(proxy.port, &dir);
    p.keepalive_interval = Duration::from_millis(300);
    p.keepalive_count_max = 2;
    let m = manager();
    let sh = m.open_shell(&p, shell_opts(), PromptPolicy::Interactive);
    let out = Output::start(sh.take_reader().unwrap());
    let mut log = Vec::new();
    wait_prompt(&m, &mut log).answer_secret(PASSWORD);
    out.wait_for("READY");
    // Keepalives on a healthy connection keep it open.
    std::thread::sleep(Duration::from_millis(1200));
    assert_eq!(m.state(&ConnectionKey::of(&p)), Some(ConnState::Connected));
    proxy.freeze();
    let started = std::time::Instant::now();
    let s = wait_state(&m, &ConnectionKey::of(&p), |s| !s.is_live());
    assert_eq!(
        s,
        ConnState::Disconnected(DisconnectReason::KeepaliveTimeout {
            after: Duration::from_millis(900)
        })
    );
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(matches!(
        wait_exit(&sh),
        ShellExit::Disconnected(DisconnectReason::KeepaliveTimeout { .. })
    ));
}

/// The check after waking up (`SshManager::probe`) keeps a healthy connection and gives up a silent one
/// within its own time, long before the regular keepalive would (here: off).
#[test]
fn probe_keeps_a_live_connection_and_ends_a_silent_one() {
    let srv = password_server();
    let proxy = FreezeProxy::start(srv.port);
    let dir = temp_dir("probe");
    trust(&dir, proxy.port, &srv.host_key);
    let mut p = params(proxy.port, &dir);
    // Regular keepalive off: only the check can notice the silent network.
    p.keepalive_interval = Duration::ZERO;
    let m = manager();
    let sh = m.open_shell(&p, shell_opts(), PromptPolicy::Interactive);
    let out = Output::start(sh.take_reader().unwrap());
    let mut log = Vec::new();
    wait_prompt(&m, &mut log).answer_secret(PASSWORD);
    out.wait_for("READY");
    let key = ConnectionKey::of(&p);
    // Healthy: the answer arrives, the connection stays (also after the check's time).
    m.probe(&key, Duration::from_millis(800));
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(m.state(&key), Some(ConnState::Connected));
    // Silent network: given up after the check's time.
    proxy.freeze();
    let started = std::time::Instant::now();
    m.probe(&key, Duration::from_millis(800));
    let s = wait_state(&m, &key, |s| !s.is_live());
    let took = started.elapsed();
    assert_eq!(
        s,
        ConnState::Disconnected(DisconnectReason::KeepaliveTimeout {
            after: Duration::from_millis(800)
        })
    );
    assert!(took >= Duration::from_millis(700), "{took:?}");
    assert!(took < Duration::from_secs(5), "{took:?}");
    assert!(matches!(
        wait_exit(&sh),
        ShellExit::Disconnected(DisconnectReason::KeepaliveTimeout { .. })
    ));
    // A check of an ended connection does nothing (never connects).
    m.probe(&key, Duration::from_millis(100));
    std::thread::sleep(Duration::from_millis(300));
    assert!(!m.state(&key).is_some_and(|s| s.is_live()));
}

/// The check after waking up uses the connection's own time (`HostParams::alive_check`); without one
/// (`ServerAliveInterval 0`) a connection is never checked.
#[test]
fn check_alive_uses_the_time_of_the_connection_and_none_means_no_check() {
    let srv = password_server();
    let proxy = FreezeProxy::start(srv.port);
    let dir = temp_dir("check-alive");
    trust(&dir, proxy.port, &srv.host_key);
    let mut p = params(proxy.port, &dir);
    p.keepalive_interval = Duration::ZERO;
    p.alive_check = None;
    let m = manager();
    let sh = m.open_shell(&p, shell_opts(), PromptPolicy::Interactive);
    let out = Output::start(sh.take_reader().unwrap());
    let mut log = Vec::new();
    wait_prompt(&m, &mut log).answer_secret(PASSWORD);
    out.wait_for("READY");
    let key = ConnectionKey::of(&p);
    // No check: a silent network does not end the connection.
    proxy.freeze();
    assert!(!m.check_alive(&key));
    std::thread::sleep(Duration::from_millis(1200));
    assert_eq!(m.state(&key), Some(ConnState::Connected));
    m.disconnect(&key);
    let _ = wait_state(&m, &key, |s| !s.is_live());
    drop(sh);

    // With a time: given up after it.
    let proxy = FreezeProxy::start(srv.port);
    trust(&dir, proxy.port, &srv.host_key);
    let mut p = params(proxy.port, &dir);
    p.keepalive_interval = Duration::ZERO;
    p.alive_check = Some(Duration::from_millis(600));
    let sh = m.open_shell(&p, shell_opts(), PromptPolicy::Interactive);
    let out = Output::start(sh.take_reader().unwrap());
    wait_prompt(&m, &mut log).answer_secret(PASSWORD);
    out.wait_for("READY");
    let key = ConnectionKey::of(&p);
    proxy.freeze();
    assert!(m.check_alive(&key));
    let s = wait_state(&m, &key, |s| !s.is_live());
    assert_eq!(
        s,
        ConnState::Disconnected(DisconnectReason::KeepaliveTimeout {
            after: Duration::from_millis(600)
        })
    );
    // Not connected any more: nothing to check.
    assert!(!m.check_alive(&key));
}

#[test]
fn connect_timeout_and_unreachable() {
    let silent = SilentServer::start();
    let dir = temp_dir("timeout");
    let mut p = params(silent.port, &dir);
    p.connect_timeout = Duration::from_secs(1);
    let m = manager();
    let key = m.connect(&p, PromptPolicy::Interactive);
    let s = wait_state(&m, &key, is_settled);
    assert_eq!(
        s,
        ConnState::Disconnected(DisconnectReason::ConnectTimeout {
            host: "127.0.0.1".into(),
            timeout: Duration::from_secs(1)
        })
    );
    if let ConnState::Disconnected(r) = s {
        assert_eq!(
            r.to_string(),
            "Host 127.0.0.1 not reachable (timeout after 1 s)"
        );
    }

    let p = params(closed_port(), &dir);
    let key = m.connect(&p, PromptPolicy::Interactive);
    assert!(matches!(
        wait_state(&m, &key, is_settled),
        ConnState::Disconnected(DisconnectReason::Unreachable { .. })
    ));
}

#[test]
fn unknown_host_name_is_reported() {
    let dir = temp_dir("resolve");
    let mut p = params(22, &dir);
    // Reserved TLD (RFC 2606): never resolves, no network traffic beyond the local resolver.
    p.hostname = "does-not-exist.invalid".into();
    p.connect_timeout = Duration::from_secs(10);
    let m = manager();
    let key = m.connect(&p, PromptPolicy::NoPrompts);
    match wait_state(&m, &key, is_settled) {
        ConnState::Disconnected(DisconnectReason::Resolve { host, .. }) => {
            assert_eq!(host, "does-not-exist.invalid")
        }
        ConnState::Disconnected(DisconnectReason::ConnectTimeout { .. }) => {}
        s => panic!("{s:?}"),
    }
}

#[test]
fn proxy_jump_over_two_hosts() {
    let mut jcfg = ServerConfig::new();
    jcfg.password = Some(PASSWORD.into());
    jcfg.allow_direct_tcpip = true;
    let jump1 = TestServer::start(jcfg.clone());
    jcfg.host_key = new_key(Algorithm::Ed25519);
    let jump2 = TestServer::start(jcfg);
    let target = password_server();
    let dir = temp_dir("jump");
    for s in [&jump1, &jump2, &target] {
        trust(&dir, s.port, &s.host_key);
    }
    let mut p = params(target.port, &dir);
    p.proxy_jump = vec![params(jump1.port, &dir), params(jump2.port, &dir)];
    let m = manager();
    let sh = m.open_shell(&p, shell_opts(), PromptPolicy::Interactive);
    let out = Output::start(sh.take_reader().unwrap());
    let mut log = Vec::new();
    let mut hosts = Vec::new();
    for _ in 0..3 {
        let pr = wait_prompt(&m, &mut log);
        assert!(matches!(pr.kind, PromptKind::Password { .. }));
        hosts.push(pr.host.clone());
        pr.answer_secret(PASSWORD);
    }
    assert_eq!(
        hosts,
        vec![
            params(jump1.port, &dir).label(),
            params(jump2.port, &dir).label(),
            p.label()
        ]
    );
    out.wait_for("READY");
    sh.write(b"user\r");
    out.wait_for("USER tester");
    assert_eq!(jump1.connections(), 1);
    assert_eq!(jump2.connections(), 1);
    assert_eq!(target.connections(), 1);
    let info = &m.connections()[0];
    assert_eq!(info.jumps.len(), 2);
}

#[test]
fn failing_jump_host_is_named() {
    let mut jcfg = ServerConfig::new();
    jcfg.password = Some(PASSWORD.into());
    jcfg.allow_direct_tcpip = false;
    let jump = TestServer::start(jcfg);
    let target = password_server();
    let dir = temp_dir("jumpfail");
    trust(&dir, jump.port, &jump.host_key);
    trust(&dir, target.port, &target.host_key);
    let mut p = params(target.port, &dir);
    p.proxy_jump = vec![params(jump.port, &dir)];
    let m = manager();
    let key = m.connect(&p, PromptPolicy::Interactive);
    let mut log = Vec::new();
    wait_prompt(&m, &mut log).answer_secret(PASSWORD);
    match wait_state(&m, &key, is_settled) {
        ConnState::Disconnected(DisconnectReason::Unreachable { via, .. }) => {
            assert!(via.is_some(), "{via:?}")
        }
        s => panic!("{s:?}"),
    }

    // Unknown key on the jump host in no-prompts mode: input needed (not a jump error).
    let dir2 = temp_dir("jumpfail2");
    trust(&dir2, target.port, &target.host_key);
    let mut p2 = params(target.port, &dir2);
    p2.proxy_jump = vec![params(jump.port, &dir2)];
    let key = m.connect(&p2, PromptPolicy::NoPrompts);
    assert_eq!(
        wait_state(&m, &key, is_settled),
        ConnState::NeedsInput(NeedsInput::HostKey)
    );

    // Refused TCP on the first hop: reason names the hop.
    let mut p3 = params(target.port, &dir);
    p3.proxy_jump = vec![params(closed_port(), &dir)];
    let key = m.connect(&p3, PromptPolicy::NoPrompts);
    match wait_state(&m, &key, is_settled) {
        ConnState::Disconnected(DisconnectReason::Jump { hop, reason }) => {
            assert!(hop.starts_with("tester@test"), "{hop}");
            assert!(matches!(*reason, DisconnectReason::Unreachable { .. }));
        }
        s => panic!("{s:?}"),
    }
}

#[test]
fn server_side_disconnect_reports_reason() {
    let mut cfg = ServerConfig::new();
    cfg.password = Some(PASSWORD.into());
    cfg.banner = Some("Willkommen auf dem Testserver".into());
    let srv = TestServer::start(cfg);
    let dir = temp_dir("kick");
    trust(&dir, srv.port, &srv.host_key);
    let p = params(srv.port, &dir);
    let m = manager();
    let sh = m.open_shell(&p, shell_opts(), PromptPolicy::Interactive);
    let out = Output::start(sh.take_reader().unwrap());
    let mut log = Vec::new();
    wait_prompt(&m, &mut log).answer_secret(PASSWORD);
    assert!(
        log.iter()
            .any(|e| e.contains("Willkommen auf dem Testserver")),
        "banner missing: {log:#?}"
    );
    out.wait_for("READY");
    sh.write(b"kill\r");
    let expected = DisconnectReason::ServerDisconnected {
        message: "bye from server".into(),
    };
    assert_eq!(wait_exit(&sh), ShellExit::Disconnected(expected.clone()));
    assert_eq!(
        wait_state(&m, &ConnectionKey::of(&p), is_settled),
        ConnState::Disconnected(expected)
    );
}

#[test]
fn exec_command_reports_exit_code() {
    let srv = password_server();
    let dir = temp_dir("exec");
    trust(&dir, srv.port, &srv.host_key);
    let p = params(srv.port, &dir);
    let m = manager();
    let mut opts = shell_opts();
    opts.command = Some("exit 42".into());
    let sh = m.open_shell(&p, opts, PromptPolicy::Interactive);
    let mut log = Vec::new();
    wait_prompt(&m, &mut log).answer_secret(PASSWORD);
    assert_eq!(wait_exit(&sh), ShellExit::Code(42));
}

#[test]
fn auth_failure_without_methods_is_explained() {
    let mut cfg = ServerConfig::new();
    cfg.methods = vec![MethodKind::PublicKey];
    let srv = TestServer::start(cfg);
    let dir = temp_dir("nomethod");
    trust(&dir, srv.port, &srv.host_key);
    let p = params(srv.port, &dir);
    let m = manager();
    let key = m.connect(&p, PromptPolicy::Interactive);
    match wait_state(&m, &key, is_settled) {
        ConnState::Disconnected(r @ DisconnectReason::AuthFailed { .. }) => {
            let t = r.to_string();
            assert!(
                t.contains("password authentication not allowed by the server"),
                "{t}"
            );
            assert!(t.contains("no key available"), "{t}");
        }
        s => panic!("{s:?}"),
    }
}

#[test]
fn agent_login() {
    let user_key = new_key(Algorithm::Ed25519);
    let mut cfg = ServerConfig::new();
    cfg.authorized = vec![user_key.public_key().clone()];
    let srv = TestServer::start(cfg);
    let dir = temp_dir("agent");
    trust(&dir, srv.port, &srv.host_key);
    let agent = TestAgent::start(&dir, &[new_key(Algorithm::Ed25519), user_key]);
    let mut p = params(srv.port, &dir);
    p.identity_agent = IdentityAgent::Path(agent.path.clone());
    let m = manager();
    connect_ok(&m, &p);

    // IdentitiesOnly without a matching file: agent keys are not used.
    let mut p2 = params(srv.port, &dir);
    p2.alias = "only".into();
    p2.identity_agent = IdentityAgent::Path(agent.path.clone());
    p2.identities_only = true;
    p2.preferred_auth = vec![AuthMethod::PublicKey];
    let key = m.connect(&p2, PromptPolicy::Interactive);
    assert!(matches!(
        wait_state(&m, &key, is_settled),
        ConnState::Disconnected(DisconnectReason::AuthFailed { .. })
    ));
}

/// Login through a real OpenSSH `ssh-agent` found via `SSH_AUTH_SOCK` (the default agent on Unix), with an
/// Ed25519, an ECDSA and an RSA key (RSA signs with rsa-sha2 through the agent). Ignored: run by
/// `scripts/test-secrets-linux.sh`, which starts a private agent with fresh test keys and sets
/// `TANGRAM_AGENT_TEST_KEYS` (folder of the `.pub` files) and `TANGRAM_AGENT_TEST_SOCK`.
#[cfg(unix)]
#[test]
#[ignore = "needs the private ssh-agent of scripts/test-secrets-linux.sh"]
fn openssh_agent_login_via_ssh_auth_sock() {
    let (Some(keys), Some(sock)) = (
        std::env::var_os("TANGRAM_AGENT_TEST_KEYS"),
        std::env::var_os("TANGRAM_AGENT_TEST_SOCK"),
    ) else {
        eprintln!("skipped: run through scripts/test-secrets-linux.sh (private ssh-agent)");
        return;
    };
    // Only the private test agent, never the agent of the user's session.
    assert_eq!(std::env::var_os("SSH_AUTH_SOCK"), Some(sock));
    let keys = std::path::PathBuf::from(keys);
    for name in ["id_ed25519", "id_ecdsa", "id_rsa"] {
        let text = std::fs::read_to_string(keys.join(format!("{name}.pub"))).unwrap();
        let public = russh::keys::PublicKey::from_openssh(text.trim()).unwrap();
        let mut cfg = ServerConfig::new();
        cfg.authorized = vec![public];
        let srv = TestServer::start(cfg);
        let dir = temp_dir("openssh-agent");
        trust(&dir, srv.port, &srv.host_key);
        let mut p = params(srv.port, &dir);
        p.identity_agent = IdentityAgent::Default;
        p.preferred_auth = vec![AuthMethod::PublicKey];
        let m = manager();
        let key = m.connect(&p, PromptPolicy::Interactive);
        assert_eq!(
            wait_state(&m, &key, is_settled),
            ConnState::Connected,
            "login with {name} through ssh-agent"
        );
    }
}
