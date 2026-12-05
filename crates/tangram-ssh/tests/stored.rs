//! Stored passwords and passphrases against the built-in test server, with a
//! `MemoryStore` (the real Windows store is tested in `tangram-secrets`).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;
use std::sync::atomic::Ordering;

use common::*;
use russh::MethodKind;
use russh::keys::Algorithm;
use tangram_ssh::tangram_secrets::{MemoryStore, SecretKey, SecretStore};
use tangram_ssh::*;

fn store() -> Arc<MemoryStore> {
    Arc::new(MemoryStore::new())
}

fn manager_with(store: &Arc<MemoryStore>) -> SshManager {
    let m = manager();
    let s: Arc<dyn SecretStore> = store.clone();
    m.set_secret_store(Some(s));
    m
}

fn pw_key(p: &HostParams) -> SecretKey {
    SecretKey::SshPassword {
        user: p.user.clone(),
        host: p.hostname.clone(),
        port: p.port,
    }
}

fn value(store: &MemoryStore, key: &SecretKey) -> Option<String> {
    store.get(key).unwrap().map(|v| v.as_str().to_owned())
}

fn password_server(cfg_edit: impl FnOnce(&mut ServerConfig)) -> TestServer {
    let mut cfg = ServerConfig::new();
    cfg.password = Some(PASSWORD.into());
    cfg_edit(&mut cfg);
    TestServer::start(cfg)
}

/// Connects and expects "connected" without any prompt.
fn connect_silently(m: &SshManager, p: &HostParams, policy: PromptPolicy) {
    let key = m.connect(p, policy);
    assert_eq!(wait_state(m, &key, is_settled), ConnState::Connected);
}

#[test]
fn remembered_password_is_used_without_prompt() {
    let srv = password_server(|_| {});
    let dir = temp_dir("st-pw");
    trust(&dir, srv.port, &srv.host_key);
    let p = params(srv.port, &dir);
    let st = store();
    {
        let m = manager_with(&st);
        let key = m.connect(&p, PromptPolicy::Interactive);
        let mut log = Vec::new();
        let pr = wait_prompt(&m, &mut log);
        assert!(matches!(pr.kind, PromptKind::Password { retry: false, .. }));
        assert_eq!(
            pr.remember,
            Some(Remember {
                available: true,
                checked: false,
                rejected: None
            })
        );
        pr.answer_secret_remember(PASSWORD, true);
        assert_eq!(wait_state(&m, &key, is_settled), ConnState::Connected);
    }
    assert_eq!(value(&st, &pw_key(&p)).as_deref(), Some(PASSWORD));
    let entry = &st.list().unwrap()[0];
    assert!(!entry.description.contains(PASSWORD));
    // Again (new manager = new connection): no prompt.
    connect_silently(&manager_with(&st), &p, PromptPolicy::Interactive);
    // Also when restoring without prompts.
    connect_silently(&manager_with(&st), &p, PromptPolicy::NoPrompts);
    assert_eq!(srv.stats.password_attempts.load(Ordering::SeqCst), 3);
}

#[test]
fn not_ticked_is_not_stored() {
    let srv = password_server(|_| {});
    let dir = temp_dir("st-no");
    trust(&dir, srv.port, &srv.host_key);
    let p = params(srv.port, &dir);
    let st = store();
    let m = manager_with(&st);
    let key = m.connect(&p, PromptPolicy::Interactive);
    let pr = wait_prompt(&m, &mut Vec::new());
    pr.answer_secret(PASSWORD);
    assert_eq!(wait_state(&m, &key, is_settled), ConnState::Connected);
    assert!(st.list().unwrap().is_empty());
}

#[test]
fn rejected_remembered_password_asks_with_hint_and_is_replaced_only_on_success() {
    let srv = password_server(|_| {});
    let dir = temp_dir("st-wrong");
    trust(&dir, srv.port, &srv.host_key);
    let p = params(srv.port, &dir);
    let st = store();
    st.set(&pw_key(&p), "outdated", "x").unwrap();
    let m = manager_with(&st);
    let key = m.connect(&p, PromptPolicy::Interactive);
    let mut log = Vec::new();
    let pr = wait_prompt(&m, &mut log);
    assert!(matches!(pr.kind, PromptKind::Password { retry: false, .. }));
    assert_eq!(
        pr.remember,
        Some(Remember {
            available: true,
            checked: true,
            rejected: Some(StoredSource::Remembered)
        })
    );
    // A wrong typed value does not replace the entry.
    pr.answer_secret_remember("also-wrong", true);
    let pr = wait_prompt(&m, &mut log);
    assert!(matches!(pr.kind, PromptKind::Password { retry: true, .. }));
    assert_eq!(pr.remember.as_ref().unwrap().rejected, None);
    assert_eq!(value(&st, &pw_key(&p)).as_deref(), Some("outdated"));
    pr.answer_secret_remember(PASSWORD, true);
    assert_eq!(wait_state(&m, &key, is_settled), ConnState::Connected);
    assert_eq!(value(&st, &pw_key(&p)).as_deref(), Some(PASSWORD));
}

#[test]
fn unticking_a_remembered_password_forgets_it() {
    let srv = password_server(|_| {});
    let dir = temp_dir("st-untick");
    trust(&dir, srv.port, &srv.host_key);
    let p = params(srv.port, &dir);
    let st = store();
    st.set(&pw_key(&p), "outdated", "x").unwrap();
    let m = manager_with(&st);
    let key = m.connect(&p, PromptPolicy::Interactive);
    let pr = wait_prompt(&m, &mut Vec::new());
    assert!(pr.remember.as_ref().unwrap().checked);
    pr.answer_secret_remember(PASSWORD, false);
    assert_eq!(wait_state(&m, &key, is_settled), ConnState::Connected);
    assert_eq!(value(&st, &pw_key(&p)), None);
}

#[test]
fn rejected_stored_password_without_prompts_needs_input() {
    let srv = password_server(|_| {});
    let dir = temp_dir("st-np");
    trust(&dir, srv.port, &srv.host_key);
    let p = params(srv.port, &dir);
    let st = store();
    st.set(&pw_key(&p), "outdated", "x").unwrap();
    let m = manager_with(&st);
    let key = m.connect(&p, PromptPolicy::NoPrompts);
    assert_eq!(
        wait_state(&m, &key, is_settled),
        ConnState::NeedsInput(NeedsInput::Password)
    );
    assert_eq!(value(&st, &pw_key(&p)).as_deref(), Some("outdated"));
}

#[test]
fn named_secret_is_tried_first_and_never_overwritten() {
    let srv = password_server(|_| {});
    let dir = temp_dir("st-named");
    trust(&dir, srv.port, &srv.host_key);
    let mut p = params(srv.port, &dir);
    p.password_secret = Some("build-pw".into());
    let st = store();
    let named = SecretKey::Named("build-pw".into());
    st.set(&named, PASSWORD, "").unwrap();
    // A remembered entry with another value is not needed (the named one comes first).
    st.set(&pw_key(&p), "outdated", "").unwrap();
    connect_silently(&manager_with(&st), &p, PromptPolicy::Interactive);
    assert_eq!(srv.stats.password_attempts.load(Ordering::SeqCst), 1);

    // Wrong named secret: the remembered one is tried next, then the dialog.
    st.set(&named, "wrong-named", "").unwrap();
    let m = manager_with(&st);
    let key = m.connect(&p, PromptPolicy::Interactive);
    let pr = wait_prompt(&m, &mut Vec::new());
    assert_eq!(
        pr.remember.as_ref().unwrap().rejected,
        Some(StoredSource::Remembered)
    );
    pr.answer_secret_remember(PASSWORD, true);
    assert_eq!(wait_state(&m, &key, is_settled), ConnState::Connected);
    assert_eq!(value(&st, &named).as_deref(), Some("wrong-named"));
    assert_eq!(value(&st, &pw_key(&p)).as_deref(), Some(PASSWORD));
}

#[test]
fn missing_named_secret_warns_and_asks() {
    let srv = password_server(|_| {});
    let dir = temp_dir("st-missing");
    trust(&dir, srv.port, &srv.host_key);
    let mut p = params(srv.port, &dir);
    p.password_secret = Some("gone".into());
    let st = store();
    let m = manager_with(&st);
    let key = m.connect(&p, PromptPolicy::Interactive);
    let mut log = Vec::new();
    let pr = wait_prompt(&m, &mut log);
    assert!(
        log.iter()
            .any(|l| l.contains("Warning") && l.contains("gone")),
        "{log:#?}"
    );
    assert_eq!(pr.remember.as_ref().unwrap().rejected, None);
    pr.answer_secret(PASSWORD);
    assert_eq!(wait_state(&m, &key, is_settled), ConnState::Connected);
}

#[test]
fn without_store_the_prompt_says_unavailable() {
    let srv = password_server(|_| {});
    let dir = temp_dir("st-none");
    trust(&dir, srv.port, &srv.host_key);
    let mut p = params(srv.port, &dir);
    p.password_secret = Some("ignored".into());
    let m = manager();
    let key = m.connect(&p, PromptPolicy::Interactive);
    let pr = wait_prompt(&m, &mut Vec::new());
    assert_eq!(pr.remember, Some(Remember::default()));
    pr.answer_secret_remember(PASSWORD, true);
    assert_eq!(wait_state(&m, &key, is_settled), ConnState::Connected);
}

#[test]
fn remembered_passphrase_decrypts_without_prompt() {
    let user_key = new_key(Algorithm::Ed25519);
    let mut cfg = ServerConfig::new();
    cfg.authorized = vec![user_key.public_key().clone()];
    let srv = TestServer::start(cfg);
    let dir = temp_dir("st-pass");
    trust(&dir, srv.port, &srv.host_key);
    let path = write_key(&dir, "enc", &user_key, Some("geheim"));
    let mut p = params(srv.port, &dir);
    p.identity_files = vec![path.clone()];
    let st = store();
    let pass_key = SecretKey::KeyPassphrase {
        path: std::path::absolute(&path).unwrap().display().to_string(),
    };
    {
        let m = manager_with(&st);
        let key = m.connect(&p, PromptPolicy::Interactive);
        let mut log = Vec::new();
        let pr = wait_prompt(&m, &mut log);
        assert!(matches!(pr.kind, PromptKind::Passphrase { .. }));
        assert_eq!(pr.remember.as_ref().map(|r| r.available), Some(true));
        // Wrong first: not stored.
        pr.answer_secret_remember("falsch", true);
        let pr = wait_prompt(&m, &mut log);
        assert_eq!(value(&st, &pass_key), None);
        pr.answer_secret_remember("geheim", true);
        assert_eq!(wait_state(&m, &key, is_settled), ConnState::Connected);
    }
    assert_eq!(value(&st, &pass_key).as_deref(), Some("geheim"));
    connect_silently(&manager_with(&st), &p, PromptPolicy::Interactive);

    // A wrong remembered passphrase: dialog with hint, box ticked.
    st.set(&pass_key, "outdated", "").unwrap();
    let m = manager_with(&st);
    let key = m.connect(&p, PromptPolicy::Interactive);
    let pr = wait_prompt(&m, &mut Vec::new());
    assert_eq!(
        pr.remember,
        Some(Remember {
            available: true,
            checked: true,
            rejected: Some(StoredSource::Remembered)
        })
    );
    pr.answer_secret_remember("geheim", true);
    assert_eq!(wait_state(&m, &key, is_settled), ConnState::Connected);
    assert_eq!(value(&st, &pass_key).as_deref(), Some("geheim"));
}

#[test]
fn named_passphrase_secret_is_used() {
    let user_key = new_key(Algorithm::Ed25519);
    let mut cfg = ServerConfig::new();
    cfg.authorized = vec![user_key.public_key().clone()];
    let srv = TestServer::start(cfg);
    let dir = temp_dir("st-pass-named");
    trust(&dir, srv.port, &srv.host_key);
    let path = write_key(&dir, "enc", &user_key, Some("geheim"));
    let mut p = params(srv.port, &dir);
    p.identity_files = vec![path];
    p.passphrase_secret = Some("key-pass".into());
    let st = store();
    st.set(&SecretKey::Named("key-pass".into()), "geheim", "")
        .unwrap();
    connect_silently(&manager_with(&st), &p, PromptPolicy::Interactive);
    assert_eq!(st.list().unwrap().len(), 1, "nothing else stored");
}

fn kbd_server(prompts: Vec<(String, bool, String)>) -> TestServer {
    let mut cfg = ServerConfig::new();
    cfg.kbd = Some(prompts);
    cfg.methods = vec![MethodKind::KeyboardInteractive];
    TestServer::start(cfg)
}

#[test]
fn keyboard_interactive_single_password_is_remembered() {
    let srv = kbd_server(vec![("Password: ".into(), false, PASSWORD.into())]);
    let dir = temp_dir("st-kbd");
    trust(&dir, srv.port, &srv.host_key);
    let p = params(srv.port, &dir);
    let st = store();
    {
        let m = manager_with(&st);
        let key = m.connect(&p, PromptPolicy::Interactive);
        let pr = wait_prompt(&m, &mut Vec::new());
        assert!(matches!(pr.kind, PromptKind::KeyboardInteractive { .. }));
        assert_eq!(pr.remember.as_ref().map(|r| r.available), Some(true));
        pr.answer_responses_remember(vec![PASSWORD.into()], true);
        assert_eq!(wait_state(&m, &key, is_settled), ConnState::Connected);
    }
    assert_eq!(value(&st, &pw_key(&p)).as_deref(), Some(PASSWORD));
    connect_silently(&manager_with(&st), &p, PromptPolicy::Interactive);

    // Wrong remembered value: dialog with hint.
    st.set(&pw_key(&p), "outdated", "").unwrap();
    let m = manager_with(&st);
    let key = m.connect(&p, PromptPolicy::Interactive);
    let pr = wait_prompt(&m, &mut Vec::new());
    assert_eq!(
        pr.remember.as_ref().unwrap().rejected,
        Some(StoredSource::Remembered)
    );
    pr.answer_responses_remember(vec![PASSWORD.into()], true);
    assert_eq!(wait_state(&m, &key, is_settled), ConnState::Connected);
    assert_eq!(value(&st, &pw_key(&p)).as_deref(), Some(PASSWORD));
}

#[test]
fn keyboard_interactive_other_questions_get_no_stored_password() {
    let srv = kbd_server(vec![
        ("Passwort: ".into(), false, PASSWORD.into()),
        ("Code: ".into(), true, "123456".into()),
    ]);
    let dir = temp_dir("st-kbd2");
    trust(&dir, srv.port, &srv.host_key);
    let p = params(srv.port, &dir);
    let st = store();
    st.set(&pw_key(&p), PASSWORD, "").unwrap();
    let m = manager_with(&st);
    let key = m.connect(&p, PromptPolicy::Interactive);
    let pr = wait_prompt(&m, &mut Vec::new());
    assert_eq!(pr.remember, None, "two questions: nothing to remember");
    pr.answer_responses(vec![PASSWORD.into(), "123456".into()]);
    assert_eq!(wait_state(&m, &key, is_settled), ConnState::Connected);

    // A one-time code alone is never answered from the store either.
    let srv = kbd_server(vec![("Verification code: ".into(), false, "999".into())]);
    trust(&dir, srv.port, &srv.host_key);
    let p = params(srv.port, &dir);
    st.set(&pw_key(&p), "999", "").unwrap();
    let m = manager_with(&st);
    let key = m.connect(&p, PromptPolicy::Interactive);
    let pr = wait_prompt(&m, &mut Vec::new());
    assert_eq!(pr.remember, None);
    pr.answer_responses(vec!["999".into()]);
    assert_eq!(wait_state(&m, &key, is_settled), ConnState::Connected);
}
