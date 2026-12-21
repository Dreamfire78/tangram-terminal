//! A key file of a team file or an import that is not certainly on this computer is only opened
//! after the user agreed; "yes" is remembered per path, "no" leaves the key file out of the attempt.
//!
//! The tests use a relative path to a real key file (a relative path is never "certainly local": its folder is not
//! known) and, for the network case, a server name that does not exist. Nothing contacts another computer.

mod common;

use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::*;
use russh::keys::Algorithm;
use tangram_ssh::*;

/// Remembered answers in memory; counts what was approved.
#[derive(Default)]
struct Approvals(Mutex<Vec<PathBuf>>);

impl KeyApprovals for Approvals {
    fn is_approved(&self, path: &Path) -> bool {
        tangram_base::lock(&self.0).iter().any(|p| p == path)
    }
    fn approve(&self, path: &Path) {
        tangram_base::lock(&self.0).push(path.to_owned());
    }
}

/// `path` relative to the current folder of the test process; `None` on another drive.
fn relative(path: &Path) -> Option<PathBuf> {
    let cwd = std::env::current_dir().ok()?;
    let mut a = cwd.components().peekable();
    let mut b = path.components().peekable();
    if a.peek() != b.peek() || !matches!(a.peek(), Some(Component::Prefix(_) | Component::RootDir))
    {
        return None;
    }
    while a.peek().is_some() && a.peek() == b.peek() {
        a.next();
        b.next();
    }
    let mut out = PathBuf::new();
    for _ in a {
        out.push("..");
    }
    for c in b {
        out.push(c);
    }
    Some(out)
}

fn foreign(p: &mut HostParams, path: &Path, origin: KeyOrigin) {
    p.identity_files = vec![path.to_owned()];
    p.foreign_identity_files = vec![ForeignKeyFile {
        path: path.to_owned(),
        origin,
    }];
}

fn key_server(password: bool) -> (TestServer, russh::keys::PrivateKey) {
    let user_key = new_key(Algorithm::Ed25519);
    let mut cfg = ServerConfig::new();
    cfg.authorized = vec![user_key.public_key().clone()];
    if password {
        cfg.password = Some(PASSWORD.into());
    }
    (TestServer::start(cfg), user_key)
}

#[test]
fn yes_opens_the_key_file_and_is_remembered_for_that_path() {
    let (srv, user_key) = key_server(false);
    let dir = temp_dir("foreign-yes");
    trust(&dir, srv.port, &srv.host_key);
    let Some(key) = relative(&write_key(&dir, "id", &user_key, None)) else {
        eprintln!("temp folder on another drive: skipped");
        return;
    };
    let mut p = params(srv.port, &dir);
    foreign(&mut p, &key, KeyOrigin::TeamFile);
    let approvals = Arc::new(Approvals::default());
    let m = manager();
    m.set_key_approvals(Some(approvals.clone()));
    let conn = m.connect(&p, PromptPolicy::Interactive);
    let mut log = Vec::new();
    let pr = wait_prompt(&m, &mut log);
    match &pr.kind {
        PromptKind::ForeignKeyFile {
            key_file,
            origin,
            server,
        } => {
            assert_eq!(key_file, &key);
            assert_eq!(*origin, KeyOrigin::TeamFile);
            assert_eq!(*server, None);
        }
        other => panic!("expected the key file question, got {other:?}"),
    }
    pr.answer_key_file(true);
    assert_eq!(wait_state(&m, &conn, is_settled), ConnState::Connected);
    assert_eq!(*approvals.0.lock().unwrap(), std::slice::from_ref(&key));
    m.disconnect(&conn);

    // Next time: no question (`wait_state` fails on any prompt).
    let m = manager();
    m.set_key_approvals(Some(approvals.clone()));
    let conn = m.connect(&p, PromptPolicy::Interactive);
    assert_eq!(wait_state(&m, &conn, is_settled), ConnState::Connected);
    m.disconnect(&conn);

    // The same key file entered by the user himself never asks.
    let mut own = params(srv.port, &dir);
    own.identity_files = vec![key];
    let m = manager();
    let conn = m.connect(&own, PromptPolicy::Interactive);
    assert_eq!(wait_state(&m, &conn, is_settled), ConnState::Connected);
}

#[test]
fn no_leaves_the_key_file_out_and_the_other_ways_continue() {
    let (srv, user_key) = key_server(true);
    let dir = temp_dir("foreign-no");
    trust(&dir, srv.port, &srv.host_key);
    let Some(key) = relative(&write_key(&dir, "id", &user_key, None)) else {
        eprintln!("temp folder on another drive: skipped");
        return;
    };
    let mut p = params(srv.port, &dir);
    foreign(&mut p, &key, KeyOrigin::Import);
    let approvals = Arc::new(Approvals::default());
    let m = manager();
    m.set_key_approvals(Some(approvals.clone()));
    let conn = m.connect(&p, PromptPolicy::Interactive);
    let mut log = Vec::new();
    let pr = wait_prompt(&m, &mut log);
    assert!(matches!(
        pr.kind,
        PromptKind::ForeignKeyFile {
            origin: KeyOrigin::Import,
            ..
        }
    ));
    pr.answer_key_file(false);
    // The key would have signed in; the password question proves it was not used.
    let pr = wait_prompt(&m, &mut log);
    assert!(
        matches!(pr.kind, PromptKind::Password { .. }),
        "{:?}",
        pr.kind
    );
    pr.answer_secret(PASSWORD);
    assert_eq!(wait_state(&m, &conn, is_settled), ConnState::Connected);
    assert!(
        approvals.0.lock().unwrap().is_empty(),
        "no is not remembered"
    );
}

#[test]
fn a_network_key_file_is_asked_for_before_anything_touches_it() {
    let srv = {
        let mut cfg = ServerConfig::new();
        cfg.password = Some(PASSWORD.into());
        TestServer::start(cfg)
    };
    let dir = temp_dir("foreign-net");
    trust(&dir, srv.port, &srv.host_key);
    // Opening it would take seconds (name resolution, SMB) or fail; the question comes at once instead.
    let net = PathBuf::from(r"\\tangram-nonexistent-srv.invalid\share\k");
    let mut p = params(srv.port, &dir);
    foreign(&mut p, &net, KeyOrigin::TeamFile);

    // Without prompts: the key file is left out, the attempt ends asking for the confirmation first.
    let m = manager();
    let conn = m.connect(&p, PromptPolicy::NoPrompts);
    assert_eq!(
        wait_state(&m, &conn, is_settled),
        ConnState::NeedsInput(NeedsInput::ForeignKeyFile(net.clone()))
    );

    let m = manager();
    let start = Instant::now();
    m.connect(&p, PromptPolicy::Interactive);
    let mut log = Vec::new();
    let pr = wait_prompt(&m, &mut log);
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "{:?}",
        start.elapsed()
    );
    #[cfg(windows)]
    match &pr.kind {
        PromptKind::ForeignKeyFile { server, .. } => {
            assert_eq!(server.as_deref(), Some("tangram-nonexistent-srv.invalid"));
        }
        other => panic!("expected the key file question, got {other:?}"),
    }
    pr.answer_key_file(false);
    let pr = wait_prompt(&m, &mut log);
    assert!(
        matches!(pr.kind, PromptKind::Password { .. }),
        "{:?}",
        pr.kind
    );
    pr.cancel();
}
