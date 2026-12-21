//! Which block takes up which durable session.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use std::time::UNIX_EPOCH;

fn info(id: &str, attached: bool) -> SessionInfo {
    SessionInfo {
        id: id.into(),
        state: SessionState::Running,
        attached,
        pid: 10,
        command: "bash".into(),
        created: UNIX_EPOCH + Duration::from_secs(1_000),
        detached_since: None,
        cols: 80,
        rows: 24,
        written: 0,
        oldest: 0,
    }
}

fn ended(id: &str) -> SessionInfo {
    SessionInfo {
        state: SessionState::Exited {
            code: Some(0),
            signal: None,
        },
        ..info(id, false)
    }
}

/// Sessions whose ID starts with "root" run as root; all others as the login user.
fn user_of(s: &SessionInfo) -> Option<String> {
    s.id.starts_with("root").then(|| "root".to_owned())
}

fn none() -> HashSet<String> {
    HashSet::new()
}

#[test]
fn no_free_session_makes_a_new_one() {
    assert_eq!(decide(&[], None, &none(), None, user_of), Decision::New);
    // Attached by another program, ended, or shown by a block of this program: not free.
    let list = [info("a", true), ended("b"), info("c", false)];
    let held: HashSet<String> = ["c".to_owned()].into();
    assert_eq!(decide(&list, None, &held, None, user_of), Decision::New);
}

#[test]
fn exactly_one_free_session_of_the_same_user_is_taken() {
    let list = [info("a", true), info("b", false)];
    assert_eq!(
        decide(&list, None, &none(), None, user_of),
        Decision::Take("b".into())
    );
}

#[test]
fn several_free_sessions_or_another_user_bring_the_list() {
    let list = [info("a", false), info("b", false)];
    assert_eq!(
        decide(&list, None, &none(), None, user_of),
        Decision::Choose
    );
    // The only free one runs as root: nobody lands in it without a question.
    let list = [info("root1", false)];
    assert_eq!(
        decide(&list, None, &none(), None, user_of),
        Decision::Choose
    );
    // A block as root takes the root session at once.
    assert_eq!(
        decide(&list, None, &none(), Some("root"), user_of),
        Decision::Take("root1".into())
    );
}

#[test]
fn the_remembered_session_is_taken_if_free() {
    let list = [info("a", false), info("b", false), info("root1", false)];
    assert_eq!(
        decide(&list, Some("b"), &none(), None, user_of),
        Decision::Take("b".into())
    );
    // Also one of another user: the block showed it.
    assert_eq!(
        decide(&list, Some("root1"), &none(), None, user_of),
        Decision::Take("root1".into())
    );
    // Gone, open in a block, or attached elsewhere: the general rule.
    let held: HashSet<String> = ["b".to_owned()].into();
    assert_eq!(
        decide(&list, Some("b"), &held, None, user_of),
        Decision::Choose
    );
    let list = [info("a", false), info("b", true)];
    assert_eq!(
        decide(&list, Some("b"), &none(), None, user_of),
        Decision::Take("a".into())
    );
    assert_eq!(
        decide(&list, Some("gone"), &none(), None, user_of),
        Decision::Take("a".into())
    );
}

fn key(name: &str) -> ConnectionKey {
    ConnectionKey::new(name, "u", name, 22)
}

fn waiting(block: u64, k: &str, list: &[SessionInfo], hint: Option<&str>, age: u64) -> Waiting {
    Waiting {
        block: BlockId(block),
        key: key(k),
        offer: Offer {
            list: list.to_vec(),
            hint: hint.map(Into::into),
            since: Instant::now() - Duration::from_millis(age),
            keep: false,
        },
        user: None,
    }
}

#[test]
fn blocks_at_the_same_time_never_share_a_session() {
    let list = [info("a", false), info("b", false), info("c", false)];
    // Two blocks of a loaded tab remember a and b; a new block came first.
    let w = [
        waiting(3, "web", &list, None, 500),
        waiting(1, "web", &list, Some("a"), 10),
        waiting(2, "web", &list, Some("b"), 20),
    ];
    let mut held = none();
    let mut choosing = HashSet::new();
    let mut steps = schedule(
        &w,
        &mut held,
        &mut choosing,
        &HashSet::new(),
        Instant::now(),
        user_of,
    );
    // Those with a remembered session first, the new block last.
    assert_eq!(
        steps.last(),
        Some(&(BlockId(3), Step::Pick(Pick::Take("c".into()))))
    );
    steps.sort_by_key(|(b, _)| *b);
    assert_eq!(
        steps,
        vec![
            (BlockId(1), Step::Pick(Pick::Take("a".into()))),
            (BlockId(2), Step::Pick(Pick::Take("b".into()))),
            (BlockId(3), Step::Pick(Pick::Take("c".into()))),
        ]
    );
    // Two new blocks and one free session: the first takes it, the second makes a new one.
    let list = [info("a", false)];
    let w = [
        waiting(1, "web", &list, None, 20),
        waiting(2, "web", &list, None, 10),
    ];
    let steps = schedule(
        &w,
        &mut none(),
        &mut HashSet::new(),
        &HashSet::new(),
        Instant::now(),
        user_of,
    );
    assert_eq!(
        steps,
        vec![
            (BlockId(1), Step::Pick(Pick::Take("a".into()))),
            (BlockId(2), Step::Pick(Pick::New)),
        ]
    );
}

#[test]
fn one_list_per_connection_at_a_time() {
    let list = [info("a", false), info("b", false)];
    let w = [
        waiting(1, "web", &list, None, 20),
        waiting(2, "web", &list, None, 10),
        waiting(3, "db", &list, None, 10),
    ];
    let mut choosing = HashSet::new();
    let steps = schedule(
        &w,
        &mut none(),
        &mut choosing,
        &HashSet::new(),
        Instant::now(),
        user_of,
    );
    assert_eq!(
        steps,
        vec![(BlockId(1), Step::Show), (BlockId(3), Step::Show)]
    );
    // Block 2 waits while web shows a list.
    let steps = schedule(
        &w[1..2],
        &mut none(),
        &mut choosing,
        &HashSet::new(),
        Instant::now(),
        user_of,
    );
    assert!(steps.is_empty());
    // After "End session" the list comes back whatever it holds.
    let mut again = waiting(1, "web", &[], None, 0);
    again.offer.keep = true;
    let steps = schedule(
        &[again],
        &mut none(),
        &mut HashSet::new(),
        &HashSet::new(),
        Instant::now(),
        user_of,
    );
    assert_eq!(steps, vec![(BlockId(1), Step::Show)]);
}

#[test]
fn blocks_without_a_remembered_session_wait_for_those_with_one() {
    let list = [info("a", false)];
    let hints: HashSet<ConnectionKey> = [key("web")].into();
    let w = [waiting(1, "web", &list, None, 10)];
    let steps = schedule(
        &w,
        &mut none(),
        &mut HashSet::new(),
        &hints,
        Instant::now(),
        user_of,
    );
    assert!(
        steps.is_empty(),
        "waits for the block that remembers a session"
    );
    // Not forever.
    let late = HINT_WAIT.as_millis() as u64 + 100;
    let w = [waiting(1, "web", &list, None, late)];
    let steps = schedule(
        &w,
        &mut none(),
        &mut HashSet::new(),
        &hints,
        Instant::now(),
        user_of,
    );
    assert_eq!(
        steps,
        vec![(BlockId(1), Step::Pick(Pick::Take("a".into())))]
    );
    // Another connection does not wait.
    let w = [waiting(1, "db", &list, None, 10)];
    let steps = schedule(
        &w,
        &mut none(),
        &mut HashSet::new(),
        &hints,
        Instant::now(),
        user_of,
    );
    assert_eq!(steps.len(), 1);
}

#[test]
fn keys_of_the_list() {
    let mut p = PickUi::default();
    assert_eq!(p.key(egui::Key::ArrowDown, 3), None);
    assert_eq!(p.key(egui::Key::ArrowDown, 3), None);
    assert_eq!(p.key(egui::Key::ArrowDown, 3), None);
    assert_eq!(p.cursor, 2);
    assert_eq!(p.key(egui::Key::Enter, 3), Some(PickAct::Take));
    assert_eq!(p.key(egui::Key::N, 3), Some(PickAct::New));
    assert_eq!(p.key(egui::Key::A, 3), Some(PickAct::All));
    assert_eq!(p.key(egui::Key::Delete, 3), Some(PickAct::AskEnd));
    assert_eq!(p.key(egui::Key::Escape, 3), Some(PickAct::Cancel));
    // Nothing to take in an empty list (after ending the last one).
    assert_eq!(p.key(egui::Key::Enter, 0), None);
    assert_eq!(p.key(egui::Key::N, 0), Some(PickAct::New));
    // The question before ending: Enter ends, Esc goes back to the list.
    p.confirm = Some("a".into());
    assert_eq!(p.key(egui::Key::Enter, 3), Some(PickAct::End));
    assert_eq!(p.key(egui::Key::Escape, 3), Some(PickAct::KeepRunning));
    assert_eq!(p.key(egui::Key::N, 3), None);
}
