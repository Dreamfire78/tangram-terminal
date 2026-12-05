//! `Helpers` as another user: the hub's state machine against a scripted start
//! ([`tangram_remote::run_as::Launch`]) and an in-process `tangram-helper` over pipes. The real start over sudo/su is
//! covered by `run_as` (unit tests) and the WSL tests.
//!
//! The passwords here are made-up test values ("pw-…"), never real ones.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{Cursor, PipeWriter, Write};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use tangram_remote::exec::{Channel, ChannelEnd, Exec, Exit, Io};
use tangram_remote::run_as::{Auth, Launch, LaunchError, LaunchOptions, Launched, RunAsError};
use tangram_remote::{
    Catalog, HelperBinary, HelperDir, HelperKey, HelperPolicy, HelperState, Helpers, InstallPolicy,
    Options, PasswordOutcome, RunAs, RunAsState, SubmitError, UpdatePolicy, Via, sha256_hex,
};
use tangram_secrets::{MemoryStore, SecretKey, SecretStore};
use tangram_ssh::{ConnectionKey, Secret};

// ----- the fake target: an installed helper -------------------------------------------------------------------

const BIN: &[u8] = b"helper-x64-v2";

fn catalog() -> &'static Catalog {
    Box::leak(Box::new(Catalog::new(vec![HelperBinary::new(
        "x86_64", BIN,
    )])))
}

#[derive(Default)]
struct ChanState {
    exit: Option<Exit>,
}

/// A channel; `close` ends the helper's output (the client sees the end).
#[derive(Default)]
struct FakeChannel {
    io: Mutex<Option<Io>>,
    st: Mutex<ChanState>,
    cv: Condvar,
    kill: Mutex<Option<Arc<Mutex<Option<PipeWriter>>>>>,
}

impl FakeChannel {
    fn end(&self, exit: Exit) {
        let mut s = self.st.lock().unwrap();
        if s.exit.is_none() {
            s.exit = Some(exit);
        }
        self.cv.notify_all();
    }
}

impl Channel for FakeChannel {
    fn take_io(&self) -> Option<Io> {
        self.io.lock().unwrap().take()
    }
    fn close(&self) {
        if let Some(k) = self.kill.lock().unwrap().take() {
            k.lock().unwrap().take();
        }
        self.end(Exit::Other(ChannelEnd::Closed));
    }
    fn wait_exit(&self, timeout: Duration) -> Option<Exit> {
        let deadline = Instant::now() + timeout;
        let mut s = self.st.lock().unwrap();
        loop {
            if let Some(e) = &s.exit {
                return Some(e.clone());
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            s = self.cv.wait_timeout(s, left).unwrap().0;
        }
    }
    fn stderr(&self) -> String {
        String::new()
    }
}

/// Answers the probe with an installed, current helper. Nothing else is expected (the login user's helper is
/// never started by these tests).
struct FakeExec;

impl Exec for FakeExec {
    fn exec(&self, _key: &ConnectionKey, cmd: &str) -> Arc<dyn Channel> {
        assert!(cmd.contains("TANGRAM-PROBE"), "unexpected command {cmd}");
        let chan = Arc::new(FakeChannel::default());
        let sha = sha256_hex(BIN);
        let out = format!(
            "TANGRAM-PROBE os Linux\nTANGRAM-PROBE arch x86_64\nTANGRAM-PROBE size {}\nTANGRAM-PROBE sha256 {sha}\n\
             TANGRAM-PROBE mark {sha}  tangram-helper\nTANGRAM-PROBE exec yes\nTANGRAM-PROBE end\n",
            BIN.len()
        );
        *chan.io.lock().unwrap() = Some((
            Box::new(Cursor::new(out.into_bytes())),
            Box::new(std::io::sink()),
        ));
        chan.end(Exit::Code(0));
        chan
    }
}

/// The helper's stdout; `kill` closes it.
struct KillableWriter(Arc<Mutex<Option<PipeWriter>>>);

impl Write for KillableWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self.0.lock().unwrap().as_mut() {
            Some(w) => w.write(buf),
            None => Err(std::io::ErrorKind::BrokenPipe.into()),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self.0.lock().unwrap().as_mut() {
            Some(w) => w.flush(),
            None => Err(std::io::ErrorKind::BrokenPipe.into()),
        }
    }
}

/// A running in-process helper as if started as another user.
fn started(password_sent: bool) -> Launched {
    let (hin_r, hin_w) = std::io::pipe().unwrap();
    let (hout_r, hout_w) = std::io::pipe().unwrap();
    let kill = Arc::new(Mutex::new(Some(hout_w)));
    let chan = Arc::new(FakeChannel::default());
    *chan.kill.lock().unwrap() = Some(Arc::clone(&kill));
    let c2 = Arc::clone(&chan);
    let out = KillableWriter(kill);
    std::thread::spawn(move || {
        let _ = tangram_helper::serve(
            hin_r,
            out,
            Arc::new(tangram_fs::LocalFs::new()),
            Arc::new(tangram_sys::LocalSystem::new()),
            tangram_helper::ServeOptions::default(),
        );
        c2.end(Exit::Code(0));
    });
    Launched {
        reader: Box::new(hout_r),
        writer: Box::new(hin_w),
        channel: chan,
        uid: 0,
        password_sent,
    }
}

// ----- the scripted start ---------------------------------------------------------------------------------------

/// How a start was asked for (the password only as the test value it carried).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Call {
    SudoN(String),
    Sudo(String, String),
    Su(String, String),
}

/// The answer to a start: `Ok(password_sent)` or the error class.
type Answer = Result<bool, RunAsError>;

#[derive(Default)]
struct Script {
    calls: Vec<Call>,
    /// Answers in order; when empty: `default`.
    answers: std::collections::VecDeque<Answer>,
    default: Option<Answer>,
    /// While set, starts wait (to see who waits for whom).
    hold: bool,
    /// This call (0-based) waits while `hold_nth_on` is set.
    hold_nth: Option<usize>,
    hold_nth_on: bool,
    running: usize,
    max_running: usize,
    /// Answers by the kind of call instead of in order (starts that run at the same time).
    by_kind: Option<fn(&Call) -> Answer>,
}

#[derive(Default)]
struct FakeLaunch {
    s: Mutex<Script>,
    cv: Condvar,
}

impl FakeLaunch {
    fn answer(&self, a: Answer) {
        self.s.lock().unwrap().answers.push_back(a);
    }
    fn calls(&self) -> Vec<Call> {
        self.s.lock().unwrap().calls.clone()
    }
    fn hold(&self, on: bool) {
        self.s.lock().unwrap().hold = on;
        self.cv.notify_all();
    }
    fn max_running(&self) -> usize {
        self.s.lock().unwrap().max_running
    }
}

impl Launch for FakeLaunch {
    fn launch(
        &self,
        _key: &ConnectionKey,
        target: &str,
        auth: Auth,
        _opts: &LaunchOptions,
    ) -> Result<Launched, LaunchError> {
        let call = match &auth {
            Auth::SudoNoPassword => Call::SudoN(target.into()),
            Auth::Sudo(p) => Call::Sudo(target.into(), p.expose().into()),
            Auth::Su(p) => Call::Su(target.into(), p.expose().into()),
        };
        drop(auth);
        let mut s = self.s.lock().unwrap();
        s.calls.push(call);
        s.running += 1;
        s.max_running = s.max_running.max(s.running);
        let me = s.calls.len() - 1;
        while s.hold || (s.hold_nth == Some(me) && s.hold_nth_on) {
            s = self.cv.wait(s).unwrap();
        }
        s.running -= 1;
        let by_kind = s.by_kind.map(|f| f(&s.calls[me]));
        let a = by_kind
            .or_else(|| s.answers.pop_front())
            .or(s.default)
            .unwrap_or(Err(RunAsError::Failed));
        drop(s);
        match a {
            Ok(sent) => Ok(started(sent)),
            Err(kind) => Err(LaunchError {
                kind,
                code: Some(1),
                details: "sudo: details".into(),
            }),
        }
    }
}

// ----- helpers --------------------------------------------------------------------------------------------------

fn conn() -> ConnectionKey {
    ConnectionKey::new("web", "alice", "web.example", 22)
}

fn as_user(user: &str, via: Via) -> HelperKey {
    HelperKey::as_user(conn(), RunAs::new(user, via))
}

struct Env {
    h: Helpers,
    launch: Arc<FakeLaunch>,
    store: Arc<MemoryStore>,
}

fn setup() -> Env {
    let opts = Options {
        start_wait: Duration::from_secs(10),
        ..Options::default()
    };
    let h = Helpers::with(
        Arc::new(FakeExec),
        Arc::new(|| {}),
        catalog(),
        HelperDir::default(),
        opts,
    );
    let launch = Arc::new(FakeLaunch::default());
    h.set_launch(launch.clone());
    let store = Arc::new(MemoryStore::new());
    let s: Arc<dyn SecretStore> = store.clone();
    h.set_secret_store(Some(s));
    h.connected(
        &conn(),
        HelperPolicy {
            install: InstallPolicy::Allowed,
            update: UpdatePolicy::Auto,
        },
    );
    wait_until(|| h.state(&conn()) == HelperState::Idle);
    Env { h, launch, store }
}

fn wait_until(mut f: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !f() {
        assert!(Instant::now() < deadline, "timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Waits until the key's state is not busy and returns it.
fn settle(h: &Helpers, key: &HelperKey) -> RunAsState {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let s = h.run_as_state(key);
        if !s.is_busy() || Instant::now() > deadline {
            return s;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn sudo_key() -> SecretKey {
    SecretKey::SudoPassword {
        login: "alice".into(),
        host: "web.example".into(),
        port: 22,
    }
}

fn su_key(target: &str) -> SecretKey {
    SecretKey::SuPassword {
        target: target.into(),
        host: "web.example".into(),
        port: 22,
        login: "alice".into(),
    }
}

fn stored(e: &Env, k: &SecretKey) -> Option<String> {
    e.store.get(k).unwrap().map(|v| v.as_str().to_owned())
}

fn tmp() -> String {
    std::env::temp_dir().to_string_lossy().into_owned()
}

/// Nothing in what the program shows or logs of the states contains `pw`.
fn assert_no_password(e: &Env, keys: &[HelperKey], pw: &str) {
    for k in keys {
        let s = e.h.run_as_state(k);
        let shown = format!("{s:?} {s} {k:?}");
        assert!(!shown.contains(pw), "{shown}");
    }
}

// ----- tests ----------------------------------------------------------------------------------------------------

#[test]
fn sudo_without_password_starts_once_for_all_blocks() {
    let e = setup();
    let root = as_user("root", Via::Sudo);
    e.launch.answer(Ok(false));
    // Two blocks of the same key: one helper.
    let a = e.h.file_system_of(&root);
    let b = e.h.file_system_of(&root);
    assert!(a.list_dir(&tmp()).is_ok());
    assert!(b.list_dir(&tmp()).is_ok());
    assert!(e.h.run_as_state(&root).is_ready());
    assert_eq!(e.launch.calls(), vec![Call::SudoN("root".into())]);
    // Its pid is never offered for terminating; the home is the helper's.
    let pid = e.h.helper_pid_of(&root).unwrap();
    assert!(e.h.own_pids(&conn()).contains(&pid));
    assert!(e.h.home_of(&root).is_some());
    // The login user's helper was not needed.
    assert_eq!(e.h.state(&conn()), HelperState::Idle);
}

#[test]
fn password_needed_rests_without_retrying_and_a_typed_one_is_remembered_after_success() {
    let e = setup();
    let root = as_user("root", Via::Sudo);
    e.launch.answer(Err(RunAsError::PasswordNeeded));
    let fs = e.h.file_system_of(&root);
    let err = fs.list_dir(&tmp()).unwrap_err();
    assert!(err.to_string().contains("password needed"), "{err}");
    assert_eq!(settle(&e.h, &root), RunAsState::NeedsPassword);
    // Using the block again, `ensure` every frame: nothing new is tried.
    for _ in 0..3 {
        e.h.ensure_key(&root);
        assert!(fs.list_dir(&tmp()).is_err());
    }
    assert_eq!(e.launch.calls(), vec![Call::SudoN("root".into())]);

    e.launch.answer(Ok(true));
    e.h.submit_password(&root, "pw-typed".into(), true).unwrap();
    assert!(settle(&e.h, &root).is_ready());
    assert_eq!(
        e.launch.calls()[1],
        Call::Sudo("root".into(), "pw-typed".into())
    );
    assert_eq!(stored(&e, &sudo_key()).as_deref(), Some("pw-typed"));
    assert_eq!(
        stored(
            &e,
            &SecretKey::SshPassword {
                user: "alice".into(),
                host: "web.example".into(),
                port: 22,
            }
        ),
        None,
        "never the SSH password's entry"
    );
    assert!(fs.list_dir(&tmp()).is_ok());
    assert_no_password(&e, &[root], "pw-typed");
}

#[test]
fn a_remembered_password_is_sent_once_and_never_again_once_refused() {
    let e = setup();
    e.store.set(&sudo_key(), "pw-old", "").unwrap();
    let root = as_user("root", Via::Sudo);
    e.launch.answer(Err(RunAsError::PasswordNeeded));
    e.launch.answer(Err(RunAsError::WrongPassword));
    e.h.ensure_key(&root);
    assert_eq!(settle(&e.h, &root), RunAsState::StoredPasswordRejected);
    assert_eq!(
        e.launch.calls(),
        vec![
            Call::SudoN("root".into()),
            Call::Sudo("root".into(), "pw-old".into())
        ]
    );
    assert!(e.h.stored_password_rejected(&root));
    assert_eq!(
        stored(&e, &sudo_key()).as_deref(),
        Some("pw-old"),
        "kept until replaced"
    );

    // Not after a reconnect, not for another target of the same login, not on "Erneut versuchen".
    e.h.disconnected(&conn());
    e.h.connected(
        &conn(),
        HelperPolicy {
            install: InstallPolicy::Allowed,
            update: UpdatePolicy::Auto,
        },
    );
    wait_until(|| e.h.state(&conn()) == HelperState::Idle);
    let other = as_user("tangramtarget", Via::Sudo);
    e.launch.s.lock().unwrap().default = Some(Err(RunAsError::PasswordNeeded));
    e.h.ensure_key(&root);
    e.h.ensure_key(&other);
    assert_eq!(settle(&e.h, &root), RunAsState::StoredPasswordRejected);
    assert_eq!(settle(&e.h, &other), RunAsState::StoredPasswordRejected);
    e.h.retry_run_as(&root);
    assert_eq!(settle(&e.h, &root), RunAsState::StoredPasswordRejected);
    let sent: Vec<_> = e
        .launch
        .calls()
        .into_iter()
        .filter(|c| matches!(c, Call::Sudo(..)))
        .collect();
    assert_eq!(sent.len(), 1, "the refused password went out once");

    // A new password with "remember" that works replaces the entry and lifts the latch.
    e.launch.answer(Ok(true));
    e.h.submit_password(&root, "pw-new".into(), true).unwrap();
    assert!(settle(&e.h, &root).is_ready());
    assert_eq!(stored(&e, &sudo_key()).as_deref(), Some("pw-new"));
    assert!(!e.h.stored_password_rejected(&root));
    assert_no_password(&e, &[root, other], "pw-");
}

#[test]
fn an_unclear_attempt_with_the_remembered_password_is_not_repeated_after_reconnecting() {
    let e = setup();
    e.store.set(&sudo_key(), "pw-stored", "").unwrap();
    let root = as_user("root", Via::Sudo);
    e.launch.answer(Err(RunAsError::PasswordNeeded));
    e.launch.answer(Err(RunAsError::ChannelLost));
    e.h.ensure_key(&root);
    assert!(matches!(
        settle(&e.h, &root),
        RunAsState::Failed {
            error: RunAsError::ChannelLost,
            ..
        }
    ));
    e.h.disconnected(&conn());
    e.h.connected(
        &conn(),
        HelperPolicy {
            install: InstallPolicy::Allowed,
            update: UpdatePolicy::Auto,
        },
    );
    wait_until(|| e.h.state(&conn()) == HelperState::Idle);
    e.h.ensure_key(&root);
    let s = settle(&e.h, &root);
    assert!(
        matches!(s, RunAsState::Failed { .. }),
        "waits for the user: {s:?}"
    );
    assert_eq!(e.launch.calls().len(), 2);

    // "Erneut versuchen" is a user action: once more, with the remembered password.
    e.launch.answer(Err(RunAsError::PasswordNeeded));
    e.launch.answer(Ok(true));
    e.h.retry_run_as(&root);
    assert!(settle(&e.h, &root).is_ready());
    assert_eq!(
        e.launch.calls()[2..],
        [
            Call::SudoN("root".into()),
            Call::Sudo("root".into(), "pw-stored".into())
        ]
    );
}

#[test]
fn a_dropped_connection_during_a_password_attempt_is_not_resent() {
    let e = setup();
    e.store.set(&sudo_key(), "pw-stored", "").unwrap();
    let root = as_user("root", Via::Sudo);
    e.launch.answer(Err(RunAsError::PasswordNeeded));
    e.launch.answer(Err(RunAsError::ChannelLost));
    {
        let mut s = e.launch.s.lock().unwrap();
        s.hold_nth = Some(1);
        s.hold_nth_on = true;
    }
    e.h.ensure_key(&root);
    // The remembered password is out (the second start waits) when the connection drops.
    wait_until(|| e.launch.calls().len() == 2);
    assert_eq!(e.h.run_as_state(&root), RunAsState::Authenticating);
    e.h.disconnected(&conn());
    e.h.connected(
        &conn(),
        HelperPolicy {
            install: InstallPolicy::Allowed,
            update: UpdatePolicy::Auto,
        },
    );
    wait_until(|| e.h.state(&conn()) == HelperState::Idle);
    e.launch.s.lock().unwrap().default = Some(Err(RunAsError::PasswordNeeded));
    // The new start waits for the old attempt (one per user at a time) ...
    e.h.ensure_key(&root);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(e.launch.calls().len(), 2);
    // ... which ends without a clear result: the new one does not send the password again.
    e.launch.s.lock().unwrap().hold_nth_on = false;
    e.launch.cv.notify_all();
    assert_eq!(settle(&e.h, &root), RunAsState::NeedsPassword);
    assert_eq!(e.launch.calls().len(), 3);
    let with_pw = e
        .launch
        .calls()
        .iter()
        .filter(|c| matches!(c, Call::Sudo(..)))
        .count();
    assert_eq!(with_pw, 1, "{:?}", e.launch.calls());
}

#[test]
fn su_never_starts_without_a_password_and_uses_only_the_targets() {
    let e = setup();
    e.store.set(&sudo_key(), "pw-sudo", "").unwrap();
    let su = as_user("tangramtarget", Via::Su);
    e.h.ensure_key(&su);
    assert_eq!(settle(&e.h, &su), RunAsState::NeedsPassword);
    assert!(
        e.launch.calls().is_empty(),
        "su is never started without a password"
    );

    // With a remembered su password: that one, once.
    e.store.set(&su_key("tangramtarget"), "pw-su", "").unwrap();
    e.launch.answer(Ok(true));
    e.h.retry_run_as(&su);
    assert!(settle(&e.h, &su).is_ready());
    assert_eq!(
        e.launch.calls(),
        vec![Call::Su("tangramtarget".into(), "pw-su".into())]
    );
}

#[test]
fn refused_sudo_offers_su_with_a_new_password_and_remembers_nothing() {
    let e = setup();
    let root = as_user("root", Via::Sudo);
    e.launch.answer(Err(RunAsError::PasswordNeeded));
    e.h.ensure_key(&root);
    assert_eq!(settle(&e.h, &root), RunAsState::NeedsPassword);
    e.launch.answer(Err(RunAsError::Refused));
    e.h.submit_password(&root, "pw-login".into(), true).unwrap();
    let s = settle(&e.h, &root);
    assert!(
        matches!(s, RunAsState::Refused { asked: true, .. }),
        "{s:?}"
    );

    assert_eq!(stored(&e, &sudo_key()), None, "refused: nothing remembered");
    // Another sudo password does not help.
    assert_eq!(
        e.h.submit_password(&root, "pw-login".into(), false),
        Err(SubmitError::Refused)
    );

    // The way out is a source with su: it asks for the target's password, nothing is forwarded.
    let su = as_user("root", Via::Su);
    e.h.ensure_key(&su);
    assert_eq!(settle(&e.h, &su), RunAsState::NeedsPassword);
    e.launch.answer(Ok(true));
    e.h.submit_password(&su, "pw-root".into(), false).unwrap();
    assert!(settle(&e.h, &su).is_ready());
    let calls = e.launch.calls();
    assert_eq!(
        calls.last(),
        Some(&Call::Su("root".into(), "pw-root".into()))
    );
    assert!(
        !calls
            .iter()
            .any(|c| matches!(c, Call::Su(_, p) if p == "pw-login")),
        "{calls:?}"
    );
    assert_eq!(stored(&e, &su_key("root")), None, "not asked to remember");
}

#[test]
fn a_password_that_was_not_asked_for_is_not_remembered() {
    let e = setup();
    let root = as_user("root", Via::Sudo);
    e.launch.answer(Err(RunAsError::PasswordNeeded));
    e.h.ensure_key(&root);
    assert_eq!(settle(&e.h, &root), RunAsState::NeedsPassword);
    // sudo started without asking (a time stamp, NOPASSWD): the password is unchecked.
    e.launch.answer(Ok(false));
    e.h.submit_password(&root, "pw-unchecked".into(), true)
        .unwrap();
    assert!(settle(&e.h, &root).is_ready());
    assert_eq!(stored(&e, &sudo_key()), None);
}

#[test]
fn a_wrong_typed_password_waits_for_another() {
    let e = setup();
    let root = as_user("root", Via::Sudo);
    e.launch.answer(Err(RunAsError::PasswordNeeded));
    e.h.ensure_key(&root);
    settle(&e.h, &root);
    e.launch.answer(Err(RunAsError::WrongPassword));
    e.h.submit_password(&root, "pw-wrong".into(), true).unwrap();
    assert_eq!(settle(&e.h, &root), RunAsState::WrongPassword);
    assert_eq!(stored(&e, &sudo_key()), None);
    for _ in 0..3 {
        e.h.ensure_key(&root);
    }
    assert_eq!(e.launch.calls().len(), 2, "never repeated by itself");
    assert_no_password(&e, &[root], "pw-wrong");
}

#[test]
fn one_attempt_per_target_user_at_a_time_and_blocks_wait_for_it() {
    let e = setup();
    e.store.set(&su_key("root"), "pw-su", "").unwrap();
    let sudo = as_user("root", Via::Sudo);
    let su = as_user("root", Via::Su);
    e.launch.hold(true);
    e.launch.s.lock().unwrap().default = Some(Ok(false));
    // Three blocks of the sudo key and one of the su key, at the same time.
    let mut threads = Vec::new();
    for k in [&sudo, &sudo, &sudo, &su] {
        let fs = e.h.file_system_of(k);
        threads.push(std::thread::spawn(move || fs.list_dir(&tmp()).is_ok()));
    }
    wait_until(|| !e.launch.calls().is_empty());
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(
        e.launch.calls().len(),
        1,
        "the other way waits for the first"
    );
    assert_eq!(
        e.h.submit_password(&sudo, "pw-x".into(), false),
        Err(SubmitError::Busy)
    );
    e.launch.hold(false);
    for t in threads {
        assert!(t.join().unwrap(), "all blocks got the helper");
    }
    assert_eq!(e.launch.max_running(), 1);
    let calls = e.launch.calls();
    assert_eq!(calls.len(), 2, "one start per key: {calls:?}");
}

#[test]
fn cancel_drops_a_running_attempt() {
    let e = setup();
    let root = as_user("root", Via::Sudo);
    e.launch.hold(true);
    e.launch.answer(Ok(false));
    e.h.ensure_key(&root);
    wait_until(|| e.launch.calls().len() == 1);
    assert_eq!(e.h.run_as_state(&root), RunAsState::Authenticating);
    e.h.cancel(&root);
    assert_eq!(e.h.run_as_state(&root), RunAsState::NeedsPassword);
    e.launch.hold(false);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(e.h.run_as_state(&root), RunAsState::NeedsPassword);
    assert_eq!(e.h.helper_pid_of(&root), None);
}

#[test]
fn forgetting_deletes_the_entry_and_lifts_the_latch() {
    let e = setup();
    e.store.set(&sudo_key(), "pw-old", "").unwrap();
    let root = as_user("root", Via::Sudo);
    e.launch.answer(Err(RunAsError::PasswordNeeded));
    e.launch.answer(Err(RunAsError::WrongPassword));
    e.h.ensure_key(&root);
    assert_eq!(settle(&e.h, &root), RunAsState::StoredPasswordRejected);
    e.h.forget_password(&root).unwrap();
    assert_eq!(stored(&e, &sudo_key()), None);
    assert!(!e.h.stored_password_rejected(&root));
}

/// A terminal takes a remembered password at most once under the helpers' latches.
#[test]
fn a_terminal_claims_a_remembered_password_once_and_shares_the_latches() {
    let e = setup();
    let root = as_user("root", Via::Sudo);
    assert_eq!(
        e.h.claim_stored_password(&root).err(),
        Some(false),
        "none stored"
    );
    e.store.set(&sudo_key(), "pw-term", "").unwrap();
    let pw = e.h.claim_stored_password(&root).unwrap();
    assert_eq!(pw.expose(), "pw-term");
    // On its way (no result yet): not handed out again, neither to a terminal nor to a view's helper.
    assert_eq!(e.h.claim_stored_password(&root).err(), Some(false));
    e.launch.answer(Err(RunAsError::PasswordNeeded));
    e.h.ensure_key(&root);
    assert_eq!(settle(&e.h, &root), RunAsState::NeedsPassword);
    assert_eq!(e.launch.calls().len(), 1, "only sudo -n, no password");
    // Refused: never again, also not for another target of the same login.
    e.h.report_password(&root, PasswordOutcome::Rejected { stored: true });
    assert!(e.h.stored_password_rejected(&root));
    let web = as_user("www", Via::Sudo);
    assert_eq!(e.h.claim_stored_password(&web).err(), Some(true));
    // A typed one that worked, with "remember": replaces the entry and lifts the latch.
    e.h.report_password(
        &root,
        PasswordOutcome::Accepted {
            remember: Some(Secret::new("pw-new")),
        },
    );
    assert_eq!(stored(&e, &sudo_key()).as_deref(), Some("pw-new"));
    assert_eq!(e.h.claim_stored_password(&web).unwrap().expose(), "pw-new");
    // Not in doubt (sudo refused for other reasons): free again; accepted without remembering: entry stays.
    e.h.report_password(&web, PasswordOutcome::NotInDoubt);
    let again = e.h.claim_stored_password(&root).unwrap();
    e.h.report_password(&root, PasswordOutcome::Accepted { remember: None });
    assert_eq!(again.expose(), "pw-new");
    assert_eq!(stored(&e, &sudo_key()).as_deref(), Some("pw-new"));
    // su: the target's own entry, never the sudo password.
    let su = as_user("tangramtarget", Via::Su);
    assert_eq!(e.h.claim_stored_password(&su).err(), Some(false));
    e.store.set(&su_key("tangramtarget"), "pw-su", "").unwrap();
    assert_eq!(e.h.claim_stored_password(&su).unwrap().expose(), "pw-su");
    // A typed password that was refused leaves a remembered one alone.
    e.h.report_password(&su, PasswordOutcome::Rejected { stored: false });
    assert!(!e.h.stored_password_rejected(&su));
    // The login user's key has nothing to claim.
    assert_eq!(
        e.h.claim_stored_password(&HelperKey::login(conn())).err(),
        Some(false)
    );
}

#[test]
fn without_the_login_users_helper_nothing_is_tried() {
    let opts = Options::default();
    let h = Helpers::with(
        Arc::new(FakeExec),
        Arc::new(|| {}),
        catalog(),
        HelperDir::default(),
        opts,
    );
    let launch = Arc::new(FakeLaunch::default());
    h.set_launch(launch.clone());
    let root = as_user("root", Via::Sudo);
    assert_eq!(
        h.run_as_state(&root),
        RunAsState::Login(HelperState::NotConnected)
    );
    h.ensure_key(&root);
    assert!(h.file_system_of(&root).list_dir(&tmp()).is_err());
    // Switched off for this machine.
    h.connected(
        &conn(),
        HelperPolicy {
            install: InstallPolicy::Never,
            update: UpdatePolicy::Auto,
        },
    );
    h.ensure_key(&root);
    assert_eq!(h.run_as_state(&root), RunAsState::Login(HelperState::Off));
    assert!(
        h.submit_password(&root, "pw-x".into(), false).is_err(),
        "nothing to start on"
    );
    assert!(launch.calls().is_empty());
}

#[test]
fn a_helper_that_ended_starts_again_by_itself_with_the_same_rules() {
    let e = setup();
    let root = as_user("root", Via::Sudo);
    e.launch.answer(Ok(false));
    let fs = e.h.file_system_of(&root);
    assert!(fs.list_dir(&tmp()).is_ok());
    // The connection drops and comes back: sudo -n again, nothing else.
    e.h.disconnected(&conn());
    e.h.connected(
        &conn(),
        HelperPolicy {
            install: InstallPolicy::Allowed,
            update: UpdatePolicy::Auto,
        },
    );
    wait_until(|| e.h.state(&conn()) == HelperState::Idle);
    e.launch.answer(Ok(false));
    assert!(fs.list_dir(&tmp()).is_ok());
    assert_eq!(
        e.launch.calls(),
        vec![Call::SudoN("root".into()), Call::SudoN("root".into())]
    );
}

#[test]
fn reconnecting_often_is_not_a_crashing_helper() {
    let e = setup();
    let root = as_user("root", Via::Sudo);
    e.launch.s.lock().unwrap().default = Some(Ok(false));
    let fs = e.h.file_system_of(&root);
    for _ in 0..5 {
        assert!(fs.list_dir(&tmp()).is_ok(), "{:?}", e.h.run_as_state(&root));
        e.h.disconnected(&conn());
        e.h.connected(
            &conn(),
            HelperPolicy {
                install: InstallPolicy::Allowed,
                update: UpdatePolicy::Auto,
            },
        );
        wait_until(|| e.h.state(&conn()) == HelperState::Idle);
    }
    assert!(fs.list_dir(&tmp()).is_ok());
}

#[test]
fn a_wrong_remembered_sudo_password_costs_one_attempt_for_all_targets() {
    let e = setup();
    e.store.set(&sudo_key(), "pw-old", "").unwrap();
    // Every `sudo -n` wants a password, every password is wrong; several targets start at once.
    e.launch.s.lock().unwrap().by_kind = Some(|c| match c {
        Call::SudoN(_) => Err(RunAsError::PasswordNeeded),
        _ => Err(RunAsError::WrongPassword),
    });
    let keys: Vec<HelperKey> = ["root", "tangramtarget", "www-data"]
        .iter()
        .map(|u| as_user(u, Via::Sudo))
        .collect();
    for k in &keys {
        e.h.ensure_key(k);
    }
    for k in &keys {
        assert_eq!(settle(&e.h, k), RunAsState::StoredPasswordRejected, "{k:?}");
    }
    let sent = e
        .launch
        .calls()
        .into_iter()
        .filter(|c| matches!(c, Call::Sudo(..)))
        .count();
    assert_eq!(sent, 1, "{:?}", e.launch.calls());
}

#[test]
fn retry_on_another_target_does_not_release_a_password_on_its_way() {
    let e = setup();
    e.store.set(&sudo_key(), "pw-stored", "").unwrap();
    let root = as_user("root", Via::Sudo);
    let other = as_user("tangramtarget", Via::Sudo);
    // `other` waits for the user after an unclear attempt ...
    e.launch.answer(Err(RunAsError::PasswordNeeded));
    e.launch.answer(Err(RunAsError::Timeout));
    e.h.ensure_key(&other);
    assert!(matches!(settle(&e.h, &other), RunAsState::Failed { .. }));
    // ... "Erneut versuchen" there sends the password once more, which again ends unclear (held, then lost).
    e.launch.answer(Err(RunAsError::PasswordNeeded));
    e.launch.answer(Err(RunAsError::ChannelLost));
    {
        let mut s = e.launch.s.lock().unwrap();
        s.hold_nth = Some(3);
        s.hold_nth_on = true;
    }
    e.h.retry_run_as(&other);
    wait_until(|| e.launch.calls().len() == 4);
    // A retry for `root` meanwhile (it never ran: nothing to retry) must not lift the latch.
    e.h.retry_run_as(&root);
    e.launch.s.lock().unwrap().hold_nth_on = false;
    e.launch.cv.notify_all();
    assert!(matches!(settle(&e.h, &other), RunAsState::Failed { .. }));
    // The automatic start of `root` does not send it.
    e.launch.s.lock().unwrap().default = Some(Err(RunAsError::PasswordNeeded));
    e.h.ensure_key(&root);
    assert_eq!(settle(&e.h, &root), RunAsState::NeedsPassword);
    let sent = e
        .launch
        .calls()
        .into_iter()
        .filter(|c| matches!(c, Call::Sudo(..)))
        .count();
    assert_eq!(sent, 2, "{:?}", e.launch.calls());
}
