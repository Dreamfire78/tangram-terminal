//! Terminal sessions over other data sources ([`Backend`]), driven by the in-memory
//! [`TestBackend`] through the public API. Every wait has a time limit.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tangram_term::{
    Backend, CommandSpec, ExitStatus, History, Key, Modifiers, PtyStarter, Starter, TermError,
    TermEvent, TermOptions, TermSize, Terminal, TestBackend, Waker,
};

const TIMEOUT: Duration = Duration::from_secs(10);

fn waker() -> Waker {
    Arc::new(|| {})
}

/// Polls until `pred` holds; panics with the content after the timeout.
fn wait_for(term: &Terminal, what: &str, pred: impl Fn(&Terminal) -> bool) {
    let deadline = Instant::now() + TIMEOUT;
    while !pred(term) {
        assert!(
            Instant::now() < deadline,
            "timeout waiting for {what}; content:\n{}",
            term.export_text(200)
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn wait_written(backend: &TestBackend, want: &[u8]) {
    let deadline = Instant::now() + TIMEOUT;
    let mut got = Vec::new();
    while got.len() < want.len() {
        got.extend(backend.take_written());
        assert!(Instant::now() < deadline, "written so far: {got:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(got, want);
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A starter that hands out a new [`TestBackend`] per start and keeps them for the test.
fn test_starter(absolute: bool) -> (impl Starter, Arc<Mutex<Vec<Arc<TestBackend>>>>) {
    let started: Arc<Mutex<Vec<Arc<TestBackend>>>> = Arc::default();
    let list = Arc::clone(&started);
    let starter = move |_size: TermSize| -> Result<Arc<dyn Backend>, TermError> {
        let b = TestBackend::new(absolute);
        lock(&list).push(Arc::clone(&b));
        Ok(b)
    };
    (starter, started)
}

fn nth(started: &Mutex<Vec<Arc<TestBackend>>>, i: usize) -> Arc<TestBackend> {
    Arc::clone(&lock(started)[i])
}

fn start(absolute: bool, rows: u16) -> (Terminal, Arc<Mutex<Vec<Arc<TestBackend>>>>) {
    let (starter, started) = test_starter(absolute);
    let term = Terminal::with_backend(
        starter,
        TermSize::new(rows, 40),
        TermOptions::default(),
        waker(),
        &History::default(),
    );
    match term {
        Ok(term) => (term, started),
        Err(e) => panic!("start: {e}"),
    }
}

#[test]
fn output_input_resize_and_exit() {
    let (mut term, started) = start(false, 5);
    let b = nth(&started, 0);
    assert!(term.command().is_none());
    assert_eq!(term.process_id(), None);
    assert!(!term.redraws_with_absolute_positions());

    b.output(b"remote$ ");
    wait_for(&term, "output", |t| t.export_text(10) == "remote$");
    // Answers to queries go back through the backend, like typed input.
    b.output(b"\x1b[6n");
    wait_written(&b, b"\x1b[1;9R");
    term.send_text("ls", false);
    assert!(term.send_key(Key::Enter, Modifiers::NONE));
    wait_written(&b, b"ls\r");

    term.resize(TermSize::new(7, 50));
    assert_eq!(b.sizes(), vec![TermSize::new(7, 50)]);

    b.output(b"\r\nbye\r\n");
    b.end(ExitStatus::exited(Some(2)));
    wait_for(&term, "exit", |t| !t.is_running());
    assert_eq!(term.exit_status(), Some(ExitStatus::exited(Some(2))));
    assert!(
        term.export_text(10)
            .ends_with("bye\n[Process ended, code 2]")
    );
    assert_eq!(term.drain_events(), vec![TermEvent::Exited(Some(2))]);
    // No input after the end.
    term.send_text("x", false);
    std::thread::sleep(Duration::from_millis(50));
    assert!(b.take_written().is_empty());
}

#[test]
fn disconnect_shows_the_reason_and_how_to_reconnect() {
    let (term, started) = start(false, 5);
    let b = nth(&started, 0);
    b.output(b"remote$ ");
    b.end(ExitStatus::disconnected(
        "Zeitüberschreitung (keine Antwort vom Server)",
    ));
    wait_for(&term, "end", |t| !t.is_running());
    let status = term.exit_status().expect("ended");
    assert!(status.is_disconnected());
    assert_eq!(status.code, None);
    assert_eq!(
        term.export_text(10),
        "remote$\n[Connection lost: Zeitüberschreitung (keine Antwort vom Server)] – Enter: reconnect"
    );
    assert_eq!(
        term.drain_events(),
        vec![TermEvent::Disconnected(
            "Zeitüberschreitung (keine Antwort vom Server)".into()
        )]
    );
}

#[test]
fn backend_texts_in_the_notice_are_plain_text() {
    let (term, started) = start(false, 5);
    // A reason with escape sequences and line breaks (e.g. from a server) cannot change a mode.
    nth(&started, 0).end(ExitStatus::disconnected("a\x1b[?1049h\r\nb\x07"));
    wait_for(&term, "end", |t| !t.is_running());
    assert_eq!(
        term.export_text(10),
        "[Connection lost: a[?1049h b] – Enter: reconnect"
    );
    assert!(!term.snapshot().alt_screen);

    let (term, started) = start(false, 5);
    nth(&started, 0).end(ExitStatus::disconnected(""));
    wait_for(&term, "end", |t| !t.is_running());
    assert_eq!(term.export_text(10), "[Connection lost] – Enter: reconnect");

    // A custom notice replaces the standard line (plain text too); the event stays.
    let (term, started) = start(false, 5);
    nth(&started, 0).end(
        ExitStatus::disconnected("Passwort nötig")
            .with_notice("Verbindung zu web – Enter: verbinden\x1b[31m"),
    );
    wait_for(&term, "end", |t| !t.is_running());
    assert_eq!(
        term.export_text(10),
        "Verbindung zu web – Enter: verbinden[31m"
    );
    assert_eq!(
        term.drain_events(),
        vec![TermEvent::Disconnected("Passwort nötig".into())]
    );

    let (term, started) = start(false, 5);
    nth(&started, 0).end(ExitStatus::signaled("TERM"));
    wait_for(&term, "end", |t| !t.is_running());
    assert_eq!(term.export_text(10), "[Process ended, signal TERM]");
    assert_eq!(term.drain_events(), vec![TermEvent::Exited(None)]);
}

#[test]
fn restart_starts_a_new_session_below_the_old_content() {
    let (mut term, started) = start(false, 5);
    let first = nth(&started, 0);
    first.output(b"one\r\nremote$ ");
    first.end(ExitStatus::disconnected("Verbindung abgebrochen"));
    wait_for(&term, "end", |t| !t.is_running());
    term.drain_events();

    term.restart().expect("restart");
    assert_eq!(started.lock().unwrap().len(), 2);
    assert!(term.is_running());
    // xterm-like: no move into the history, the new output continues below.
    assert!(!term.history_pinned());
    let second = nth(&started, 1);
    second.output(b"two$ ");
    wait_for(&term, "new output", |t| t.export_text(10).ends_with("two$"));
    assert_eq!(
        term.export_text(10),
        "one\nremote$\n[Connection lost: Verbindung abgebrochen] – Enter: reconnect\ntwo$"
    );
    let snap = term.snapshot();
    assert_eq!(snap.history_size, 0);
    assert_eq!(snap.line_text(snap.cursor.line), "two$");
    // Input goes to the new session only.
    term.send_text("x", false);
    wait_written(&second, b"x");
    assert!(first.take_written().is_empty());
}

#[test]
fn restart_with_absolute_redraw_starts_on_an_empty_screen() {
    let (mut term, started) = start(true, 5);
    assert!(term.redraws_with_absolute_positions());
    let first = nth(&started, 0);
    first.output(b"one\r\n");
    first.end(ExitStatus::exited(Some(0)));
    wait_for(&term, "end", |t| !t.is_running());

    term.restart().expect("restart");
    // ConPTY-like: the old content is in the history, the view pinned above the empty screen.
    assert!(term.history_pinned());
    let snap = term.snapshot();
    assert_eq!(snap.history_size, 2);
    assert_eq!((snap.cursor.line, snap.cursor.col), (2, 0));
    let second = nth(&started, 1);
    second.output(b"\x1b[6n");
    wait_written(&second, b"\x1b[1;1R");
}

#[test]
fn restart_while_running_ends_the_old_session_and_ignores_its_output() {
    let (mut term, started) = start(false, 5);
    let first = nth(&started, 0);
    first.output(b"old$ ");
    wait_for(&term, "output", |t| t.export_text(10) == "old$");
    term.restart().expect("restart");
    assert!(first.killed());
    // Late output of the old session is not shown, its end not reported.
    first.output(b"late");
    nth(&started, 1).output(b"new$ ");
    wait_for(&term, "new output", |t| t.export_text(10).ends_with("new$"));
    std::thread::sleep(Duration::from_millis(50));
    assert!(!term.export_text(10).contains("late"));
    assert!(!term.export_text(10).contains("beendet"));
    assert!(term.is_running());
    assert!(
        !term
            .drain_events()
            .iter()
            .any(|e| matches!(e, TermEvent::Exited(_)))
    );
}

#[test]
fn failed_starts_change_nothing() {
    // The first start fails: no terminal.
    let failing = |_size: TermSize| -> Result<Arc<dyn Backend>, TermError> {
        Err(TermError::Start("Host nicht erreichbar".into()))
    };
    let err = Terminal::with_backend(
        failing,
        TermSize::default(),
        TermOptions::default(),
        waker(),
        &History::default(),
    )
    .err()
    .expect("must fail");
    assert_eq!(err.to_string(), "Host nicht erreichbar");

    // A restart fails: the ended session stays as it was.
    let calls = Arc::new(Mutex::new(Vec::<Arc<TestBackend>>::new()));
    let list = Arc::clone(&calls);
    let starter = move |_size: TermSize| -> Result<Arc<dyn Backend>, TermError> {
        let mut list = list.lock().unwrap();
        if !list.is_empty() {
            return Err(TermError::Start("Anmeldung abgelehnt".into()));
        }
        let b = TestBackend::new(false);
        list.push(Arc::clone(&b));
        Ok(b)
    };
    let mut term = Terminal::with_backend(
        starter,
        TermSize::new(5, 40),
        TermOptions::default(),
        waker(),
        &History::default(),
    )
    .expect("start");
    nth(&calls, 0).end(ExitStatus::disconnected("weg"));
    wait_for(&term, "end", |t| !t.is_running());
    let before = term.export_text(10);
    let err = term.restart().expect_err("must fail");
    assert_eq!(err.to_string(), "Anmeldung abgelehnt");
    assert!(!term.is_running());
    assert_eq!(term.exit_status(), Some(ExitStatus::disconnected("weg")));
    assert_eq!(term.export_text(10), before);
}

#[test]
fn history_above_another_data_source() {
    let (starter, started) = test_starter(false);
    let term = Terminal::with_backend(
        starter,
        TermSize::new(5, 40),
        TermOptions::default(),
        waker(),
        &History::new("old", "-- sep --"),
    )
    .expect("start");
    assert!(term.history_pinned());
    nth(&started, 0).output(b"remote$ ");
    wait_for(&term, "output", |t| t.export_text(10).ends_with("remote$"));
    assert_eq!(term.export_text(10), "old\n-- sep --\nremote$");
}

#[test]
fn dropping_the_terminal_ends_the_session() {
    let (term, started) = start(false, 5);
    drop(term);
    assert!(nth(&started, 0).killed());
}

#[test]
fn pty_starter_knows_its_command() {
    let starter = PtyStarter::new(CommandSpec::new("tangram-x"));
    assert_eq!(
        starter.command().map(|c| c.program.clone()),
        Some("tangram-x".into())
    );
}
