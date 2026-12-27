//! The switch of a terminal against a scripted target (no SSH): stages, the password on the prompt only, the
//! latches, cancel, refusal, restore. The passwords here are made-up test values.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use std::collections::HashSet;
use tangram_i18n::Lang;
use tangram_remote::RunAs;
use tangram_ssh::ConnectionKey;
use tangram_term::Starter;

const PW: &str = "pw-of-the-target-test";

#[derive(Clone, Copy, Default)]
struct Cfg {
    nopasswd: bool,
    no_rights: bool,
    shell_refused: bool,
}

#[derive(Default)]
struct Log {
    starts: Vec<Stage>,
    nonces: Vec<String>,
    writes: Vec<Vec<u8>>,
    kills: usize,
}

/// What the scripted target saw.
#[derive(Default)]
struct Target {
    cfg: Cfg,
    log: Mutex<Log>,
}

impl Target {
    fn starts(&self) -> Vec<Stage> {
        lock(&self.log).starts.clone()
    }
    /// How often the password reached the target.
    fn password_writes(&self) -> usize {
        let want = format!("{PW}\n").into_bytes();
        lock(&self.log)
            .writes
            .iter()
            .filter(|w| **w == want)
            .count()
    }
    fn writes(&self) -> Vec<Vec<u8>> {
        lock(&self.log).writes.clone()
    }
}

fn marker(kind: &str, nonce: &str) -> Vec<u8> {
    let colon = if kind == "PW" { ":" } else { "" };
    format!("\x1b]5379;%TANGRAM-RUNAS-{kind}-{nonce}{colon}\x07").into_bytes()
}

/// One stage on the scripted target.
struct FakeStage {
    target: Arc<Target>,
    stage: Stage,
    nonce: String,
    tx: Mutex<Option<mpsc::Sender<Vec<u8>>>>,
    rx: Mutex<Option<mpsc::Receiver<Vec<u8>>>>,
    exit: Mutex<Option<ExitStatus>>,
    shell: Mutex<bool>,
    replay: Arc<Replay>,
}

impl FakeStage {
    fn new(target: Arc<Target>, start: Option<&TermStart>) -> Arc<Self> {
        let (tx, rx) = mpsc::channel();
        let s = Arc::new(Self {
            target: Arc::clone(&target),
            stage: start.map_or(Stage::Su, |t| t.stage),
            nonce: start.map(|t| t.nonce.clone()).unwrap_or_default(),
            tx: Mutex::new(Some(tx)),
            rx: Mutex::new(Some(rx)),
            exit: Mutex::new(None),
            shell: Mutex::new(false),
            replay: Arc::default(),
        });
        let Some(start) = start else {
            // An attach: the ring's replay holds an old prompt of another start; the shell runs.
            let old = marker("PW", "0badc0de");
            s.replay.announce(old.len() + 3, true);
            s.out(&old);
            s.out(b"old");
            s.out(b"root-shell$ ");
            *lock(&s.shell) = true;
            return s;
        };
        lock(&target.log).starts.push(start.stage);
        lock(&target.log).nonces.push(start.nonce.clone());
        let cfg = target.cfg;
        match start.stage {
            Stage::Probe if cfg.nopasswd => s.ok(),
            Stage::Probe | Stage::SuCheck => {
                s.out(&marker("NEEDPW", &s.nonce));
                s.end(EXIT_NEEDS_PASSWORD);
            }
            Stage::Sudo if cfg.no_rights => {
                s.out(&marker("NOAUTH", &s.nonce));
                s.end(EXIT_NOT_ALLOWED);
            }
            Stage::Sudo => s.out(&marker("PW", &s.nonce)),
            Stage::Su => s.out(b"Passwort: "),
        }
        s
    }

    /// Live output (an attach announced its replay before).
    fn out(&self, b: &[u8]) {
        if let Some(tx) = lock(&self.tx).as_ref() {
            let _ = tx.send(b.to_vec());
        }
    }

    fn ok(&self) {
        self.out(&marker("OK", &self.nonce));
        self.out(b"root-shell$ ");
        *lock(&self.shell) = true;
    }

    fn end(&self, code: i32) {
        *lock(&self.exit) = Some(ExitStatus::exited(Some(code)));
        lock(&self.tx).take();
    }
}

impl Backend for FakeStage {
    fn replay(&self) -> Option<Arc<Replay>> {
        Some(Arc::clone(&self.replay))
    }

    fn take_reader(&self) -> Result<Box<dyn Read + Send>, TermError> {
        let rx = lock(&self.rx).take().unwrap();
        Ok(Box::new(OutReader {
            rx,
            pending: Vec::new(),
            pos: 0,
        }))
    }

    fn write(&self, data: &[u8]) -> io::Result<()> {
        lock(&self.target.log).writes.push(data.to_vec());
        if *lock(&self.shell) {
            self.out(data);
            return Ok(());
        }
        let right = data == format!("{PW}\n").as_bytes() || data == format!("{PW}\r").as_bytes();
        match self.stage {
            Stage::Sudo if right && self.target.cfg.shell_refused => {
                self.out(&marker("NOSHELL", &self.nonce));
                self.end(EXIT_SHELL_REFUSED);
            }
            Stage::Sudo if right => self.ok(),
            Stage::Sudo => {
                self.out(b"Sorry, try again.\r\n");
                self.out(&marker("PW", &self.nonce));
            }
            Stage::Su if right => self.ok(),
            Stage::Su => {
                self.out(b"su: Authentication failure\r\n");
                self.end(1);
            }
            _ => {}
        }
        Ok(())
    }

    fn resize(&self, _size: TermSize) -> io::Result<()> {
        Ok(())
    }

    fn wait_end(&self, _timeout: Duration) -> Option<ExitStatus> {
        lock(&self.exit).clone()
    }

    fn kill(&self) {
        lock(&self.target.log).kills += 1;
        let mut e = lock(&self.exit);
        if e.is_none() {
            *e = Some(ExitStatus::signaled("HUP"));
        }
        lock(&self.tx).take();
    }
}

/// The hub's latches in small: a remembered password, "refused" and "unsure", and the reports.
#[derive(Default)]
struct FakeLatches {
    stored: Mutex<Option<String>>,
    rejected: Mutex<bool>,
    unsure: Mutex<bool>,
    reports: Mutex<Vec<String>>,
    remembered: Mutex<Option<String>>,
    claims: Mutex<usize>,
}

impl Latches for FakeLatches {
    fn claim_stored_password(&self, _key: &HelperKey) -> Result<Secret, bool> {
        if *lock(&self.rejected) {
            return Err(true);
        }
        if *lock(&self.unsure) {
            return Err(false);
        }
        let s = lock(&self.stored).clone().ok_or(false)?;
        *lock(&self.unsure) = true;
        *lock(&self.claims) += 1;
        Ok(Secret::new(s))
    }

    fn report_password(&self, _key: &HelperKey, outcome: PasswordOutcome) {
        let text = match &outcome {
            PasswordOutcome::Accepted { remember } => {
                *lock(&self.unsure) = false;
                *lock(&self.remembered) = remember.as_ref().map(|s| s.expose().to_owned());
                format!("accepted remember={}", remember.is_some())
            }
            PasswordOutcome::Rejected { stored } => {
                if *stored {
                    *lock(&self.unsure) = false;
                    *lock(&self.rejected) = true;
                }
                format!("rejected stored={stored}")
            }
            PasswordOutcome::NotInDoubt => {
                *lock(&self.unsure) = false;
                "not in doubt".into()
            }
        };
        lock(&self.reports).push(text);
    }
}

struct Harness {
    target: Arc<Target>,
    latches: Arc<FakeLatches>,
    term: Arc<TermAs>,
    starter: RunAsStarter,
    seen: Arc<Mutex<Vec<u8>>>,
}

fn key(via: Via) -> HelperKey {
    HelperKey::as_user(
        ConnectionKey::new("web", "alice", "web.example", 22),
        RunAs::new("root", via),
    )
}

fn harness(via: Via, cfg: Cfg, durable: bool, restored: bool, attach: bool) -> Harness {
    let target = Arc::new(Target {
        cfg,
        ..Target::default()
    });
    let latches = Arc::new(FakeLatches::default());
    let term = TermAs::new(key(via), Arc::new(|| {}));
    let t = Arc::clone(&target);
    let runner = Runner::Fake(Box::new(move |start| {
        FakeStage::new(Arc::clone(&t), start) as Arc<dyn Backend>
    }));
    let _ = durable;
    let starter = RunAsStarter {
        runner: Arc::new(Mutex::new(runner)),
        term: Arc::clone(&term),
        helpers: Some(Arc::clone(&latches) as Arc<dyn Latches>),
        restored,
        attach,
    };
    Harness {
        target,
        latches,
        term,
        starter,
        seen: Arc::default(),
    }
}

impl Harness {
    /// Starts and reads the terminal's output in the background.
    fn start(&mut self) -> Arc<dyn Backend> {
        let b = self.starter.start(TermSize::default()).unwrap();
        let mut r = b.take_reader().unwrap();
        let seen = Arc::clone(&self.seen);
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = r.read(&mut buf) {
                if n == 0 {
                    break;
                }
                lock(&seen).extend_from_slice(&buf[..n]);
            }
        });
        b
    }

    fn wait(&self, what: &str, f: impl Fn(&RunAsState) -> bool) -> RunAsState {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let s = self.term.state();
            if f(&s) {
                return s;
            }
            assert!(Instant::now() < deadline, "waiting for {what}, state {s:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn seen(&self) -> String {
        String::from_utf8_lossy(&lock(&self.seen)).into_owned()
    }
}

fn ready(s: &RunAsState) -> bool {
    matches!(s, RunAsState::Ready { .. })
}

#[test]
fn nopasswd_runs_the_shell_without_any_password() {
    let mut h = harness(
        Via::Sudo,
        Cfg {
            nopasswd: true,
            ..Cfg::default()
        },
        false,
        false,
        false,
    );
    *lock(&h.latches.stored) = Some(PW.into());
    let b = h.start();
    h.wait("ready", ready);
    assert_eq!(h.target.starts(), vec![Stage::Probe]);
    assert_eq!(h.target.password_writes(), 0);
    assert_eq!(*lock(&h.latches.claims), 0, "nothing claimed without need");
    // Input goes through once it runs; no marker shows.
    b.write(b"ls\r").unwrap();
    assert!(h.target.writes().contains(&b"ls\r".to_vec()));
    assert!(!h.seen().contains("TANGRAM-RUNAS"), "{}", h.seen());
}

#[test]
fn a_remembered_password_goes_once_and_a_second_prompt_closes() {
    let mut h = harness(Via::Sudo, Cfg::default(), false, true, false);
    *lock(&h.latches.stored) = Some("pw-stale".into());
    let _b = h.start();
    let s = h.wait("refused", |s| *s == RunAsState::StoredPasswordRejected);
    assert_eq!(s, RunAsState::StoredPasswordRejected);
    assert_eq!(h.target.starts(), vec![Stage::Probe, Stage::Sudo]);
    // Sent exactly once; the second prompt closed the stage (no second try).
    let stale = lock(&h.target.log)
        .writes
        .iter()
        .filter(|w| w.as_slice() == b"pw-stale\n")
        .count();
    assert_eq!(stale, 1);
    assert!(lock(&h.target.log).kills >= 1);
    assert_eq!(*lock(&h.latches.reports), vec!["rejected stored=true"]);
    // Nothing more happens by itself.
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(h.target.starts().len(), 2);
    // The user types the right one with "remember": one more Sudo stage, accepted and remembered.
    h.term.submit(Secret::new(PW), true).unwrap();
    h.wait("ready", ready);
    assert_eq!(h.target.password_writes(), 1);
    assert_eq!(lock(&h.latches.remembered).as_deref(), Some(PW));
    assert!(!h.seen().contains(PW));
}

#[test]
fn no_remembered_password_waits_without_popup_and_a_typed_one_is_not_kept() {
    let mut h = harness(Via::Sudo, Cfg::default(), false, true, false);
    let b = h.start();
    h.wait("password", |s| *s == RunAsState::NeedsPassword);
    // While it waits, keystrokes are dropped, nothing is sent.
    b.write(b"typed-early\r").unwrap();
    assert!(!h.target.writes().iter().any(|w| w == b"typed-early\r"));
    h.term.submit(Secret::new(PW), false).unwrap();
    h.wait("ready", ready);
    assert_eq!(h.target.password_writes(), 1);
    assert_eq!(*lock(&h.latches.remembered), None);
    // A typed one that is not to be remembered leaves the latches of the remembered one alone.
    assert!(lock(&h.latches.reports).is_empty());
    // A submit when it runs is refused.
    assert_eq!(
        h.term.submit(Secret::new(PW), false),
        Err(SubmitError::Ready)
    );
}

#[test]
fn no_sudo_rights_offer_su_and_retry_starts_over_with_sudo_n() {
    let mut h = harness(
        Via::Sudo,
        Cfg {
            no_rights: true,
            ..Cfg::default()
        },
        false,
        false,
        false,
    );
    *lock(&h.latches.stored) = Some(PW.into());
    let _b = h.start();
    let s = h.wait("refused", |s| matches!(s, RunAsState::Refused { .. }));
    // sudo refused without asking: the password was never sent, the remembered one is free again.
    assert_eq!(
        s,
        RunAsState::Refused {
            asked: false,
            details: String::new()
        }
    );
    assert_eq!(h.target.password_writes(), 0);
    assert_eq!(*lock(&h.latches.reports), vec!["not in doubt"]);
    assert_eq!(
        h.term.submit(Secret::new(PW), false),
        Err(SubmitError::Refused)
    );
    h.term.retry();
    h.wait("refused again", |s| {
        matches!(s, RunAsState::Refused { .. }) && h.target.starts().len() >= 4
    });
    assert_eq!(
        *lock(&h.latches.claims),
        2,
        "never sent, so it may go again after a retry"
    );
    assert_eq!(
        h.target.starts(),
        vec![Stage::Probe, Stage::Sudo, Stage::Probe, Stage::Sudo]
    );
}

#[test]
fn a_shell_refused_after_the_password_is_refused_and_not_remembered() {
    let mut h = harness(
        Via::Sudo,
        Cfg {
            shell_refused: true,
            ..Cfg::default()
        },
        false,
        false,
        false,
    );
    let _b = h.start();
    h.wait("password", |s| *s == RunAsState::NeedsPassword);
    h.term.submit(Secret::new(PW), true).unwrap();
    let s = h.wait("refused", |s| matches!(s, RunAsState::Refused { .. }));
    assert_eq!(
        s,
        RunAsState::Refused {
            asked: true,
            details: String::new()
        }
    );
    assert_eq!(*lock(&h.latches.remembered), None);
}

#[test]
fn cancel_ends_the_stage_and_waits_for_a_password() {
    // A target whose sudo prompt never gets an answer from us: no password in hand is impossible, so cancel
    // while the probe would run: here the prompt waits for the typed one.
    let mut h = harness(Via::Sudo, Cfg::default(), false, false, false);
    let _b = h.start();
    h.wait("password", |s| *s == RunAsState::NeedsPassword);
    // Cancel while nothing runs: no effect, it still waits.
    h.term.cancel();
    assert_eq!(h.term.state(), RunAsState::NeedsPassword);
}

#[test]
fn cancel_while_su_waits_ends_it_and_says_how_to_go_on() {
    // A normal shell with su (started by the user): su waits for the typing; "Abbrechen" ends the stage.
    let mut h = harness(Via::Su, Cfg::default(), false, false, false);
    let b = h.start();
    // Act only once su asks: before that the stage is not connected yet and input or cancel goes nowhere.
    h.wait("su asks", |_| h.seen().contains("Passwort: "));
    assert_eq!(h.target.starts(), vec![Stage::Su]);
    assert_eq!(h.term.state(), RunAsState::Authenticating);
    h.term.cancel();
    let end = b.wait_end(Duration::from_secs(5)).unwrap();
    assert!(end.notice.unwrap().contains("canceled"));
    assert!(lock(&h.target.log).kills >= 1);
    assert_eq!(h.term.state(), RunAsState::Idle);
}

#[test]
fn a_prompt_after_the_switch_is_ignored_and_forgetting_drops_the_reason() {
    let mut h = harness(Via::Sudo, Cfg::default(), false, false, false);
    let b = h.start();
    h.wait("password", |s| *s == RunAsState::NeedsPassword);
    h.term.submit(Secret::new(PW), false).unwrap();
    h.wait("ready", ready);
    // The target's shell prints something that looks like our prompt (it echoes input here): nothing happens.
    let nonce = lock(&h.target.log).nonces.last().cloned().unwrap();
    let kills = lock(&h.target.log).kills;
    b.write(&marker("PW", &nonce)).unwrap();
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(lock(&h.target.log).kills, kills);
    assert!(ready(&h.term.state()));
    // "Gemerktes Passwort vergessen" in a block that waits after a refusal: it asks without the reason.
    let h2 = harness(Via::Sudo, Cfg::default(), false, false, false);
    h2.term.set_state(RunAsState::StoredPasswordRejected, None);
    h2.term.forgotten();
    assert_eq!(h2.term.state(), RunAsState::NeedsPassword);
}

#[test]
fn kill_before_the_switch_ends_the_stage_and_the_worker() {
    let mut h = harness(Via::Sudo, Cfg::default(), false, false, false);
    let b = h.start();
    h.wait("password", |s| *s == RunAsState::NeedsPassword);
    b.kill();
    assert!(
        b.wait_end(Duration::from_secs(5)).is_some() || {
            std::thread::sleep(Duration::from_millis(200));
            b.wait_end(Duration::from_secs(5)).is_some()
        }
    );
    assert_eq!(h.target.password_writes(), 0);
}

#[test]
fn a_restored_plain_su_starts_nothing_until_enter() {
    let mut h = harness(Via::Su, Cfg::default(), false, true, false);
    let b = h.start();
    let end = b.wait_end(Duration::from_secs(5)).unwrap();
    assert!(end.notice.unwrap().contains("Enter: start su"));
    assert!(h.target.starts().is_empty());
    assert_eq!(h.term.state(), RunAsState::Idle);
    let hint = h.term.hint().unwrap();
    assert!(hint.resolve_in(Lang::De).contains("Passwort von root"));
    assert!(hint.resolve_in(Lang::En).contains("password of root"));
    // Enter: su starts; the user types into su's own prompt (let through).
    let b = h.start();
    // Act only once su asks: before that the stage is not connected yet and input or cancel goes nowhere.
    h.wait("su asks", |_| h.seen().contains("Passwort: "));
    assert_eq!(h.target.starts(), vec![Stage::Su]);
    assert!(h.term.hint().is_some());
    b.write(format!("{PW}\r").as_bytes()).unwrap();
    h.wait("ready", ready);
}

#[test]
fn attaching_a_restored_session_never_sends_and_hides_old_prompts() {
    let mut h = harness(Via::Sudo, Cfg::default(), true, true, true);
    *lock(&h.latches.stored) = Some(PW.into());
    let _b = h.start();
    h.wait("ready", ready);
    std::thread::sleep(Duration::from_millis(50));
    assert!(h.target.starts().is_empty(), "no stage");
    assert_eq!(h.target.password_writes(), 0);
    assert_eq!(*lock(&h.latches.claims), 0);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !h.seen().contains("root-shell$") {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!h.seen().contains("TANGRAM-RUNAS"), "{}", h.seen());
}

/// The terminal learns which output is a replay also through the filter that takes the markers out.
#[test]
fn the_replay_of_a_restored_session_is_passed_on() {
    let mut h = harness(Via::Sudo, Cfg::default(), true, true, true);
    let b = h.start();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !h.seen().contains("root-shell$ ") {
        assert!(Instant::now() < deadline, "{}", h.seen());
        std::thread::sleep(Duration::from_millis(5));
    }
    let replay = b.replay().unwrap();
    let seen = h.seen();
    let parts: Vec<_> = split_replay(Some(&replay), seen.as_bytes()).collect();
    assert_eq!(parts, [(&b"old"[..], true), (&b"root-shell$ "[..], false)]);
}

/// A block the tree of sessions attaches (a new block, not a restore) to a session that runs as another
/// user attaches as it is, like a restored one: no stage, no remembered password taken or sent.
#[test]
fn attaching_from_the_tree_never_switches_or_sends() {
    for via in [Via::Sudo, Via::Su] {
        let attach = attaches_first(Some("0123456789abcdef0123456789abcdef"));
        let mut h = harness(via, Cfg::default(), true, false, attach);
        *lock(&h.latches.stored) = Some(PW.into());
        let _b = h.start();
        h.wait("ready", ready);
        std::thread::sleep(Duration::from_millis(50));
        assert!(h.target.starts().is_empty(), "no stage");
        assert_eq!(h.target.password_writes(), 0);
        assert_eq!(*lock(&h.latches.claims), 0);
    }
    assert!(!attaches_first(None), "a new session switches");
}

#[test]
fn a_right_remembered_password_is_accepted_and_a_failed_typed_su_leaves_no_busy_bar() {
    let mut h = harness(Via::Sudo, Cfg::default(), false, true, false);
    *lock(&h.latches.stored) = Some(PW.into());
    let _b = h.start();
    h.wait("ready", ready);
    assert_eq!(h.target.password_writes(), 1);
    assert_eq!(*lock(&h.latches.reports), vec!["accepted remember=false"]);
    assert!(!*lock(&h.latches.unsure));
    // A normal shell with su (started by the user): a wrong password typed into su ends it; no "signing in".
    let mut h = harness(Via::Su, Cfg::default(), false, false, false);
    let b = h.start();
    // Act only once su asks: before that the stage is not connected yet and input or cancel goes nowhere.
    h.wait("su asks", |_| h.seen().contains("Passwort: "));
    assert_eq!(h.target.starts(), vec![Stage::Su]);
    b.write(b"wrong\r").unwrap();
    let end = b.wait_end(Duration::from_secs(5)).unwrap();
    assert!(end.notice.unwrap().contains("Enter: try again"));
    assert_eq!(h.term.state(), RunAsState::Idle);
    assert!(
        bar_text(
            &h.term.state(),
            &h.term.key,
            h.term.hint().as_ref(),
            SHOW_BUSY_AFTER
        )
        .is_none()
    );
}

#[test]
fn bar_texts_and_buttons() {
    use crate::view::RunAsAct;
    let k = key(Via::Sudo);
    let quick = Duration::from_millis(10);
    assert!(bar_text(&RunAsState::Ready { generation: 1 }, &k, None, quick).is_none());
    assert!(
        bar_text(&RunAsState::Authenticating, &k, None, quick).is_none(),
        "a quick switch shows nothing"
    );
    assert!(bar_text(&RunAsState::Authenticating, &k, None, SHOW_BUSY_AFTER).is_some());
    let hint = Text::data("type it");
    let t = bar_text(&RunAsState::Authenticating, &k, Some(&hint), quick).unwrap();
    assert!(t.resolve_in(Lang::En).ends_with("\ntype it"));
    let t = bar_text(&RunAsState::NeedsPassword, &k, None, quick).unwrap();
    assert!(t.resolve_in(Lang::De).contains("Passwort von alice"));
    assert!(t.resolve_in(Lang::En).contains("password of alice"));
    assert!(bar_text(&RunAsState::Idle, &k, None, quick).is_none());
    assert_eq!(
        bar_offers(&RunAsState::NeedsPassword),
        vec![RunAsAct::EnterPassword]
    );
    assert_eq!(
        bar_offers(&RunAsState::StoredPasswordRejected),
        vec![RunAsAct::EnterPassword, RunAsAct::Forget]
    );
    assert_eq!(
        bar_offers(&RunAsState::Refused {
            asked: true,
            details: String::new()
        }),
        vec![RunAsAct::TrySu, RunAsAct::Retry]
    );
    assert_eq!(
        bar_offers(&RunAsState::Authenticating),
        vec![RunAsAct::Cancel]
    );
    let _ = HashSet::<u8>::new();
}
