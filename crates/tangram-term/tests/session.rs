//! Integration tests with a real program in a pseudo-terminal. Every wait has
//! a time limit.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use tangram_term::{
    CommandSpec, Key, Modifiers, TermEvent, TermOptions, TermSize, Terminal, Waker,
};

const TIMEOUT: Duration = Duration::from_secs(20);

#[cfg(windows)]
fn echo(text: &str) -> CommandSpec {
    CommandSpec::new("cmd.exe")
        .arg("/c")
        .arg(format!("echo {text}"))
}
#[cfg(unix)]
fn echo(text: &str) -> CommandSpec {
    CommandSpec::new("sh").arg("-c").arg(format!("echo {text}"))
}

#[cfg(windows)]
fn interactive_shell() -> CommandSpec {
    CommandSpec::new("cmd.exe")
}
#[cfg(unix)]
fn interactive_shell() -> CommandSpec {
    CommandSpec::new("sh")
}

fn counting_waker() -> (Waker, Arc<AtomicUsize>) {
    let count = Arc::new(AtomicUsize::new(0));
    let c = Arc::clone(&count);
    (
        Arc::new(move || {
            c.fetch_add(1, Ordering::Relaxed);
        }),
        count,
    )
}

/// Polls until `pred` holds; panics with the screen content after the timeout.
fn wait_for(term: &Terminal, what: &str, pred: impl Fn(&Terminal) -> bool) {
    let deadline = Instant::now() + TIMEOUT;
    while !pred(term) {
        if Instant::now() > deadline {
            panic!(
                "timeout waiting for {what}; screen:\n{}",
                term.export_text(200)
            );
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn screen_contains(term: &Terminal, needle: &str) -> bool {
    term.export_text(500).contains(needle)
}

#[test]
fn echo_output_exit_event_and_notice() {
    let (waker, wakes) = counting_waker();
    let term = Terminal::spawn(
        echo("tangram-hello"),
        TermSize::new(24, 80),
        TermOptions::default(),
        waker,
    )
    .expect("spawn");
    wait_for(&term, "exit", |t| t.exit_status().is_some());
    assert_eq!(term.exit_status().and_then(|s| s.code), Some(0));
    assert!(!term.is_running());
    let text = term.export_text(100);
    assert!(text.contains("tangram-hello"), "{text}");
    assert!(text.contains("[Process ended, code 0]"), "{text}");
    let events = term.drain_events();
    assert!(events.contains(&TermEvent::Exited(Some(0))), "{events:?}");
    assert!(wakes.load(Ordering::Relaxed) > 0);
    // The snapshot shows the same.
    let snap = term.snapshot();
    let lines: Vec<String> = (0..snap.lines).map(|l| snap.line_text(l)).collect();
    assert!(
        lines.iter().any(|l| l.contains("tangram-hello")),
        "{lines:?}"
    );
    // Input after the end is ignored.
    assert!(!term.send_key(Key::Enter, Modifiers::NONE));
}

#[test]
fn interactive_input_and_exit_code() {
    let (waker, _) = counting_waker();
    let term = Terminal::spawn(
        interactive_shell(),
        TermSize::new(24, 100),
        TermOptions::default(),
        waker,
    )
    .expect("spawn");
    // The marker only appears if the shell really ran the command (the echoed
    // command line shows the unexpanded form).
    #[cfg(windows)]
    let (cmd, marker) = ("echo tangram-%OS%", "tangram-Windows_NT");
    #[cfg(unix)]
    let (cmd, marker) = ("echo tangram-$((40+2))", "tangram-42");
    term.send_text(cmd, false);
    assert!(term.send_key(Key::Enter, Modifiers::NONE));
    wait_for(&term, "echo output", |t| screen_contains(t, marker));
    term.send_text("exit 3", false);
    assert!(term.send_key(Key::Enter, Modifiers::NONE));
    wait_for(&term, "exit", |t| t.exit_status().is_some());
    assert_eq!(term.exit_status().and_then(|s| s.code), Some(3));
    assert!(term.drain_events().contains(&TermEvent::Exited(Some(3))));
    assert!(screen_contains(&term, "[Process ended, code 3]"));
}

#[test]
fn restart_continues_below() {
    let (waker, _) = counting_waker();
    let mut term = Terminal::spawn(
        echo("tangram-run"),
        TermSize::new(24, 80),
        TermOptions::default(),
        waker,
    )
    .expect("spawn");
    wait_for(&term, "first exit", |t| t.exit_status().is_some());
    term.drain_events();
    term.restart().expect("restart");
    wait_for(&term, "second exit", |t| {
        t.export_text(500)
            .matches("[Process ended, code 0]")
            .count()
            == 2
    });
    let text = term.export_text(500);
    assert_eq!(text.matches("tangram-run").count(), 2, "{text}");
    // The second run's output comes after the first notice.
    let first_notice = text.find("[Process ended").unwrap_or(usize::MAX);
    let second_output = text.rfind("tangram-run").unwrap_or(0);
    assert!(second_output > first_notice, "{text}");
    assert_eq!(term.drain_events(), vec![TermEvent::Exited(Some(0))]);
}

#[test]
fn resize_while_running() {
    let (waker, _) = counting_waker();
    let mut term = Terminal::spawn(
        interactive_shell(),
        TermSize::new(24, 80),
        TermOptions::default(),
        waker,
    )
    .expect("spawn");
    term.resize(TermSize::new(30, 120));
    let snap = term.snapshot();
    assert_eq!((snap.lines, snap.cols), (30, 120));
    #[cfg(windows)]
    {
        // cmd reports the console width it sees.
        term.send_text("mode con", false);
        term.send_key(Key::Enter, Modifiers::NONE);
        wait_for(&term, "mode output", |t| {
            let text = t.export_text(200);
            text.contains("120")
        });
    }
    drop(term);
}

#[test]
fn missing_program_is_an_error() {
    let (waker, _) = counting_waker();
    let err = Terminal::spawn(
        CommandSpec::new("tangram-no-such-program-xyz"),
        TermSize::default(),
        TermOptions::default(),
        waker,
    )
    .err()
    .expect("must fail");
    assert!(
        err.to_string().contains("tangram-no-such-program-xyz"),
        "{err}"
    );
}

#[test]
fn history_stays_above_the_shell_output_and_survives_resizes() {
    let (waker, _) = counting_waker();
    let history = tangram_term::History::new("old-1\nold-2\nold-3", "-- restored --");
    let mut term = Terminal::spawn_with_history(
        interactive_shell(),
        TermSize::new(24, 80),
        TermOptions::default(),
        waker,
        &history,
    )
    .expect("spawn");
    #[cfg(windows)]
    let (cmd, marker) = ("echo tangram-%OS%", "tangram-Windows_NT");
    #[cfg(unix)]
    let (cmd, marker) = ("echo tangram-$((40+2))", "tangram-42");
    // Shrink and grow while the shell runs (ConPTY repaints after a resize).
    term.resize(TermSize::new(15, 60));
    term.resize(TermSize::new(30, 100));
    term.send_text(cmd, false);
    assert!(term.send_key(Key::Enter, Modifiers::NONE));
    wait_for(&term, "echo output", |t| screen_contains(t, marker));
    term.resize(TermSize::new(40, 100));
    std::thread::sleep(Duration::from_millis(300));
    let text = term.export_text(500);
    assert!(
        text.starts_with("old-1\nold-2\nold-3\n-- restored --\n"),
        "{text}"
    );
    assert!(text.contains(marker), "{text}");
    assert_eq!(text.matches("old-").count(), 3, "{text}");
}

/// Text after the last exit notice (the output of the current run).
#[cfg(windows)]
fn after_last_notice(term: &Terminal) -> String {
    let text = term.export_text(500);
    match text.rfind("[Process ended") {
        Some(i) => text[i..].split_once('\n').map_or("", |(_, r)| r).to_owned(),
        None => text,
    }
}

/// The rows of the screen itself (not the view, which may show history above it).
#[cfg(windows)]
fn screen_rows(term: &Terminal) -> Vec<String> {
    term.scroll_to_bottom();
    let snap = term.snapshot();
    (0..snap.lines).map(|l| snap.line_text(l)).collect()
}

/// After a restart, the old content is in the scrollback and the new shell has the screen to
/// itself: ConPTY's repaints (resize, `cls`) neither overwrite the old content nor leave parts of
/// it on the screen.
#[cfg(windows)]
#[test]
fn restart_starts_on_a_clean_screen() {
    let (waker, _) = counting_waker();
    let mut term = Terminal::spawn(
        interactive_shell(),
        TermSize::new(24, 80),
        TermOptions::default(),
        waker,
    )
    .expect("spawn");
    // Fill about half of the screen.
    for i in 0..5 {
        term.send_text(&format!("echo old-{i}-%OS%"), false);
        assert!(term.send_key(Key::Enter, Modifiers::NONE));
        wait_for(&term, "old output", |t| {
            screen_contains(t, &format!("old-{i}-Windows_NT"))
        });
    }
    term.send_text("exit", false);
    assert!(term.send_key(Key::Enter, Modifiers::NONE));
    wait_for(&term, "exit", |t| t.exit_status().is_some());

    term.restart().expect("restart");
    // The old content shows right above the new (still empty) screen.
    assert!(term.history_pinned());
    let snap = term.snapshot();
    assert!(snap.history_size > 0 && snap.cursor.col == 0);
    assert_eq!(snap.display_offset, snap.history_size.min(snap.lines - 1));
    assert_eq!(snap.cursor.line, snap.display_offset);
    let above = snap.line_text(snap.cursor.line - 1);
    assert!(above.contains("[Process ended, code 0]"), "{above}");
    wait_for(&term, "new prompt", |t| after_last_notice(t).contains('>'));
    term.send_text("echo new-%OS%", false);
    assert!(term.send_key(Key::Enter, Modifiers::NONE));
    wait_for(&term, "new output", |t| {
        after_last_notice(t).contains("new-Windows_NT")
    });
    // ConPTY repaints its whole screen after a resize.
    term.resize(TermSize::new(20, 80));
    term.resize(TermSize::new(30, 80));
    std::thread::sleep(Duration::from_millis(300));
    // The old content is untouched, once and in order, above the new output; the screen holds
    // only the new run.
    let text = term.export_text(500);
    for i in 0..5 {
        let out = format!("old-{i}-Windows_NT");
        assert_eq!(text.matches(&out).count(), 1, "{text}");
    }
    assert_eq!(text.matches("[Process ended").count(), 1, "{text}");
    let notice = text.find("[Process ended, code 0]").unwrap_or(usize::MAX);
    assert!(
        text.find("old-4-Windows_NT").unwrap_or(usize::MAX) < notice,
        "{text}"
    );
    assert!(text.rfind("new-Windows_NT").unwrap_or(0) > notice, "{text}");
    let rows = screen_rows(&term);
    assert!(
        rows.iter()
            .all(|r| !r.contains("old-") && !r.contains("[Prozess")),
        "{rows:#?}"
    );

    // `cls` leaves nothing of the old content on the screen. (ConPTY also sends `ESC[3J` for it,
    // which clears the scrollback, as in any other terminal.)
    term.send_text("cls", false);
    assert!(term.send_key(Key::Enter, Modifiers::NONE));
    term.send_text("echo after-cls-%OS%", false);
    assert!(term.send_key(Key::Enter, Modifiers::NONE));
    wait_for(&term, "output after cls", |t| {
        t.export_text(500).contains("after-cls-Windows_NT")
    });
    std::thread::sleep(Duration::from_millis(300));
    let rows = screen_rows(&term);
    assert!(
        rows.iter()
            .all(|r| !r.contains("old-") && !r.contains("[Prozess") && !r.contains("new-")),
        "{rows:#?}"
    );
    // The cleared screen starts at the top (cmd puts an empty line above its prompt).
    assert!(
        rows[..2].iter().any(|r| r.contains("echo after-cls-")),
        "{rows:#?}"
    );
}
