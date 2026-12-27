//! SSH terminals as another user: the shell runs as the login user (a normal shell
//! channel or a durable session of the login user's daemon) and switches with `sudo -i` / `su -`
//! (`tangram_remote::term_as` has the scripts and the marker filter).
//!
//! A [`RunAsStarter`] wraps the block's normal starter: per start a worker runs the stages one after the other on
//! fresh channels/sessions and hands their output (markers removed) to one [`RunAsBackend`]; the terminal sees one
//! continuous output. The same rules hold here as for the views:
//! - A password is only ever on its way while a prompt waits for it: sudo first without a password (`sudo -n`,
//!   no PAM run); su never starts without one, except a normal shell where the user types it into su's own
//!   prompt (started only by the user: a new block or Enter, never on restore).
//! - A remembered password is taken once under the hub's latches (`Helpers::claim_stored_password`) and its
//!   outcome reported; a refused one is never sent again, one without a clear result neither (until the user
//!   acts). A typed password with "remember" is stored only after it worked.
//! - A second sudo prompt closes the terminal at once (one failed attempt). Nothing is ever repeated by itself.
//! - Durable sessions hand the password to the daemon (`SESSION_SECRET`), which writes it only at a quiet prompt
//!   of the session's own process (works for su's localized prompt); a normal shell writes it after sudo's own
//!   prompt (sudo switches echo off before it prints the prompt).
//! - A restored durable block attaches to its session as it is (no stages, markers only removed): the session
//!   runs, no password is needed.
//!
//! The UI reads [`TermAs`] (state as [`RunAsState`], so the password question and its buttons work
//! unchanged) and calls [`TermAs::submit`], [`TermAs::cancel`], [`TermAs::retry`].

use std::io::{self, Read};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use tangram_i18n::{Text, t};
use tangram_remote::term_as::{
    EXIT_NEEDS_PASSWORD, EXIT_NOT_ALLOWED, EXIT_SHELL_REFUSED, Marker, MarkerFilter, Stage,
    TermStart,
};
use tangram_remote::{HelperKey, Helpers, PasswordOutcome, RunAsState, SubmitError, Via};
use tangram_ssh::Secret;
use tangram_term::{Backend, ExitStatus, Replay, TermError, TermSize, Waker, split_replay};

use crate::durable::{Durable, DurableStarter, SecretSent};
use crate::remote::{SshSlot, SshStarter};
use crate::remote_text;
use crate::sync::lock;

/// How long the daemon waits for su's prompt with the password.
const SU_SECRET_WAIT: Duration = Duration::from_secs(20);
/// How long it waits for sudo's (it is there already when the marker arrives).
const SUDO_SECRET_WAIT: Duration = Duration::from_secs(5);
/// The bar "Meldet sich an …" shows only when the switch takes longer than this.
pub(crate) const SHOW_BUSY_AFTER: Duration = Duration::from_millis(700);
/// Output chunks queued for the terminal.
const OUT_QUEUE: usize = 64;

/// What the user did while the worker waited.
enum UserAct {
    Typed(Secret, bool),
    Retry,
    Stop,
}

#[derive(Default)]
struct St {
    state: Option<RunAsState>,
    since: Option<Instant>,
    /// A line for the bar in addition to the state (e.g. "type the password in the terminal").
    hint: Option<Text>,
    typed: Option<(Secret, bool)>,
    retry: bool,
    /// "Abbrechen" while a stage runs: it is ended, the block waits for a password.
    cancel: bool,
    stop: bool,
    /// Keystrokes are not sent while the program handles the switch (they could mix with the password).
    hold_input: bool,
    /// The stage running now (to end it on "Abbrechen").
    cur: Option<Arc<dyn Backend>>,
    cur_durable: Option<Arc<Durable>>,
}

/// The switch of one terminal block (shared by its worker and the UI). Never holds a password longer than one
/// attempt.
pub(crate) struct TermAs {
    pub key: HelperKey,
    st: Mutex<St>,
    cv: Condvar,
    waker: Waker,
}

impl TermAs {
    pub fn new(key: HelperKey, waker: Waker) -> Arc<Self> {
        Arc::new(Self {
            key,
            st: Mutex::new(St {
                state: Some(RunAsState::Authenticating),
                since: Some(Instant::now()),
                ..St::default()
            }),
            cv: Condvar::new(),
            waker,
        })
    }

    fn update(&self, f: impl FnOnce(&mut St)) {
        f(&mut lock(&self.st));
        self.cv.notify_all();
        (self.waker)();
    }

    fn set_state(&self, s: RunAsState, hint: Option<Text>) {
        self.update(|st| {
            if st.state.as_ref() != Some(&s) {
                st.since = Some(Instant::now());
            }
            st.state = Some(s);
            st.hint = hint;
        });
    }

    /// Where the switch stands (never blocks).
    pub fn state(&self) -> RunAsState {
        lock(&self.st)
            .state
            .clone()
            .unwrap_or(RunAsState::Authenticating)
    }

    /// Since when the state is what it is.
    pub fn since(&self) -> Instant {
        lock(&self.st).since.unwrap_or_else(Instant::now)
    }

    /// An extra line for the bar.
    pub fn hint(&self) -> Option<Text> {
        lock(&self.st).hint.clone()
    }

    /// The password the user typed (sudo: the login user's, su: the target's), with "remember". Only while the
    /// block waits for one.
    pub fn submit(&self, password: Secret, remember: bool) -> Result<(), SubmitError> {
        let mut st = lock(&self.st);
        match st.state.as_ref() {
            Some(
                RunAsState::NeedsPassword
                | RunAsState::WrongPassword
                | RunAsState::StoredPasswordRejected,
            ) => {}
            Some(RunAsState::Ready { .. }) => return Err(SubmitError::Ready),
            Some(RunAsState::Refused { .. }) => return Err(SubmitError::Refused),
            _ => return Err(SubmitError::Busy),
        }
        st.typed = Some((password, remember));
        drop(st);
        self.cv.notify_all();
        Ok(())
    }

    /// "Abbrechen": a running stage ends (no password goes out any more), the block waits for a password.
    pub fn cancel(&self) {
        let (cur, d) = {
            let mut st = lock(&self.st);
            if !matches!(st.state, Some(RunAsState::Authenticating)) {
                return;
            }
            st.cancel = true;
            (st.cur.clone(), st.cur_durable.clone())
        };
        end_stage(cur.as_ref(), d.as_ref());
        self.cv.notify_all();
    }

    /// The remembered password was deleted ("Gemerktes Passwort vergessen"): the block asks without the reason.
    pub fn forgotten(&self) {
        self.update(|st| {
            if matches!(st.state, Some(RunAsState::StoredPasswordRejected)) {
                st.state = Some(RunAsState::NeedsPassword);
            }
        });
    }

    /// "Erneut versuchen" after sudo refused: starts again with `sudo -n`.
    pub fn retry(&self) {
        self.update(|st| st.retry = true);
    }

    /// Whether keystrokes are held back now.
    fn holds_input(&self) -> bool {
        lock(&self.st).hold_input
    }

    fn set_hold(&self, hold: bool) {
        lock(&self.st).hold_input = hold;
    }

    fn stopping(&self) -> bool {
        lock(&self.st).stop
    }

    fn take_cancel(&self) -> bool {
        std::mem::take(&mut lock(&self.st).cancel)
    }

    /// Blocks the worker until the user gives a password, retries, or the block lets go.
    fn wait_user(&self) -> UserAct {
        let mut st = lock(&self.st);
        loop {
            if st.stop {
                return UserAct::Stop;
            }
            if let Some((pw, remember)) = st.typed.take() {
                return UserAct::Typed(pw, remember);
            }
            if std::mem::take(&mut st.retry) {
                return UserAct::Retry;
            }
            st = self
                .cv
                .wait_timeout(st, Duration::from_secs(3600))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
}

/// The bar over a terminal as another user (`None`: nothing to show): the state's text, an extra line, and only
/// after [`SHOW_BUSY_AFTER`] while it signs in (a quick switch shows nothing).
pub(crate) fn bar_text(
    state: &RunAsState,
    key: &HelperKey,
    hint: Option<&Text>,
    busy_for: Duration,
) -> Option<Text> {
    let text = match state {
        RunAsState::Ready { .. } => return None,
        RunAsState::Idle => return hint.cloned(),
        RunAsState::Authenticating if hint.is_none() && busy_for < SHOW_BUSY_AFTER => {
            return None;
        }
        s => remote_text::run_as_state(s, key),
    };
    Some(match hint {
        Some(h) => crate::closing::join_lines([text, h.clone()]),
        None => text,
    })
}

/// The buttons of that bar (the same steps as in a view's placeholder).
pub(crate) fn bar_offers(state: &RunAsState) -> Vec<crate::view::RunAsAct> {
    use crate::view::RunAsAct;
    match state {
        // Also while the user types into su's prompt: "Abbrechen" ends su.
        RunAsState::Authenticating => vec![RunAsAct::Cancel],
        RunAsState::NeedsPassword | RunAsState::WrongPassword => vec![RunAsAct::EnterPassword],
        RunAsState::StoredPasswordRejected => {
            vec![RunAsAct::EnterPassword, RunAsAct::Forget]
        }
        RunAsState::Refused { .. } => vec![RunAsAct::TrySu, RunAsAct::Retry],
        RunAsState::Idle
        | RunAsState::Ready { .. }
        | RunAsState::Failed { .. }
        | RunAsState::Handshake(_)
        | RunAsState::Login(_) => Vec::new(),
    }
}

/// Where remembered passwords come from and their outcomes go: the hub's latches (`Helpers`), shared with the
/// views' helpers (a fake in tests).
pub(crate) trait Latches: Send + Sync {
    /// The remembered password for one automatic send (`Err(true)`: refused in this run; `Err(false)`: none, or
    /// one is on its way). Latched "unsure" on `Ok`.
    fn claim_stored_password(&self, key: &HelperKey) -> Result<Secret, bool>;
    fn report_password(&self, key: &HelperKey, outcome: PasswordOutcome);
}

impl Latches for Helpers {
    fn claim_stored_password(&self, key: &HelperKey) -> Result<Secret, bool> {
        Helpers::claim_stored_password(self, key)
    }
    fn report_password(&self, key: &HelperKey, outcome: PasswordOutcome) {
        Helpers::report_password(self, key, outcome);
    }
}

/// Ends a stage: a durable session is closed (not only detached: a prompt must not wait without an answer), a
/// shell channel closed.
fn end_stage(cur: Option<&Arc<dyn Backend>>, d: Option<&Arc<Durable>>) {
    match d {
        Some(d) if !d.is_plain() => d.close_session(),
        _ => {
            if let Some(b) = cur {
                b.kill();
            }
        }
    }
}

/// A started stage: the terminal's backend and, for a durable session, its state.
type Started = (Arc<dyn Backend>, Option<Arc<Durable>>);
/// What a stage does on a marker (the stage's backend and durable state at hand).
type OnMarker<'a> = dyn FnMut(Marker, &Arc<dyn Backend>, Option<&Arc<Durable>>) + 'a;
/// Tests: makes the backend of a stage of a scripted target.
#[cfg(test)]
type FakeStart = dyn FnMut(Option<&TermStart>) -> Arc<dyn Backend> + Send;

/// Starts the stages: on a shell channel, or as durable sessions.
pub(crate) enum Runner {
    Plain {
        mgr: Arc<tangram_ssh::SshManager>,
        slot: Arc<SshSlot>,
        name: String,
    },
    Durable(Box<DurableStarter>),
    /// Tests: a scripted target.
    #[cfg(test)]
    Fake(Box<FakeStart>),
}

impl Runner {
    /// Starts `start` (`None`: attach to the durable session the starter was made with).
    fn start(&mut self, start: Option<&TermStart>, size: TermSize) -> Result<Started, TermError> {
        match self {
            Runner::Plain { mgr, slot, name } => {
                let command = start
                    .and_then(TermStart::channel_command)
                    .ok_or_else(|| TermError::Start("invalid user name".into()))?;
                let mut s = SshStarter {
                    mgr: Arc::clone(mgr),
                    slot: Arc::clone(slot),
                    name: name.clone(),
                    command: Some(command),
                    notes: Vec::new(),
                };
                Ok((tangram_term::Starter::start(&mut s, size)?, None))
            }
            Runner::Durable(s) => {
                if let Some(t) = start {
                    s.cfg.command = t.session_argv();
                    s.cfg.plain_command = t.channel_command();
                    s.cfg.id = None;
                }
                let b = tangram_term::Starter::start(&mut **s, size)?;
                let d = lock(&s.current).clone();
                Ok((b, d))
            }
            #[cfg(test)]
            Runner::Fake(f) => Ok((f(start), None)),
        }
    }

    fn durable(&self) -> bool {
        matches!(self, Runner::Durable(_))
    }
}

/// Whether a terminal as another user starts by attaching to its durable session as it is (no stages, no
/// password): whenever its spec names a session, i.e. restored and attached from the tree of sessions.
pub(crate) fn attaches_first(durable_id: Option<&str>) -> bool {
    durable_id.is_some()
}

/// Starts a terminal as another user (first start and Enter after the end).
pub(crate) struct RunAsStarter {
    pub runner: Arc<Mutex<Runner>>,
    pub term: Arc<TermAs>,
    /// The hub, for remembered passwords and their latches (`None`: nothing is remembered).
    pub helpers: Option<Arc<dyn Latches>>,
    /// The first start is a restore (no questions; a normal su waits for Enter).
    pub restored: bool,
    /// The first start attaches to this durable session (restored block): no stages.
    pub attach: bool,
}

impl tangram_term::Starter for RunAsStarter {
    fn start(&mut self, size: TermSize) -> Result<Arc<dyn Backend>, TermError> {
        let restored = std::mem::take(&mut self.restored);
        let attach = std::mem::take(&mut self.attach);
        {
            let mut st = lock(&self.term.st);
            st.stop = false;
            st.cancel = false;
            st.retry = false;
            st.typed = None;
            st.hold_input = false;
        }
        let (tx, rx) = mpsc::sync_channel(OUT_QUEUE);
        let replay = Arc::new(Replay::default());
        let shared = Arc::new(Shared {
            exit: Mutex::new(None),
            cv: Condvar::new(),
            size: Mutex::new(size),
        });
        let ctx = Ctx {
            runner: Arc::clone(&self.runner),
            term: Arc::clone(&self.term),
            helpers: self.helpers.clone(),
            shared: Arc::clone(&shared),
            out: Out {
                tx,
                replay: Arc::clone(&replay),
                term: Arc::clone(&self.term),
            },
        };
        std::thread::Builder::new()
            .name("tangram-run-as-term".into())
            .spawn(move || {
                let end = if attach {
                    attach_only(&ctx)
                } else {
                    run(&ctx, restored)
                };
                ctx.term.set_hold(false);
                // A switch that ended without working does not say "signing in" any more.
                if matches!(ctx.term.state(), RunAsState::Authenticating) {
                    ctx.term.set_state(RunAsState::Idle, None);
                }
                *lock(&ctx.shared.exit) = Some(end);
                ctx.shared.cv.notify_all();
                // `ctx.out` drops here: the terminal sees the end of the output.
            })
            .map_err(|e| TermError::Start(Box::new(e)))?;
        Ok(Arc::new(RunAsBackend {
            term: Arc::clone(&self.term),
            shared,
            reader: Mutex::new(Some(OutReader {
                rx,
                pending: Vec::new(),
                pos: 0,
            })),
            replay,
        }))
    }
}

struct Shared {
    exit: Mutex<Option<ExitStatus>>,
    cv: Condvar,
    size: Mutex<TermSize>,
}

struct Ctx {
    runner: Arc<Mutex<Runner>>,
    term: Arc<TermAs>,
    helpers: Option<Arc<dyn Latches>>,
    shared: Arc<Shared>,
    out: Out,
}

/// Output towards the terminal (bounded).
struct Out {
    tx: SyncSender<Vec<u8>>,
    /// Told about every piece before it is sent (the terminal answers no queries of a replay).
    replay: Arc<Replay>,
    term: Arc<TermAs>,
}

impl Out {
    /// Live output, or a line of the program.
    fn send(&self, bytes: Vec<u8>) -> bool {
        self.send_as(bytes, false)
    }

    /// `replayed`: old output of the session played again.
    fn send_as(&self, mut bytes: Vec<u8>, replayed: bool) -> bool {
        if bytes.is_empty() {
            return true;
        }
        self.replay.announce(bytes.len(), replayed);
        loop {
            match self.tx.try_send(bytes) {
                Ok(()) => return true,
                Err(TrySendError::Disconnected(_)) => return false,
                Err(TrySendError::Full(b)) => {
                    if self.term.stopping() {
                        return false;
                    }
                    bytes = b;
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
        }
    }

    /// A dim line of text in the terminal (written once, in the language of this moment).
    fn line(&self, text: &Text) -> bool {
        self.send(format!("\r\n\x1b[2m{}\x1b[0m\r\n", text.resolve()).into_bytes())
    }
}

/// A password for one attempt. Dropped (overwritten) as soon as it is not needed any more: after it was sent,
/// unless a typed one is to be remembered once the switch worked.
struct Pw {
    secret: Secret,
    /// The remembered one (claimed under the latches).
    stored: bool,
    remember: bool,
}

/// How one stage ended.
#[derive(Default)]
struct StageEnd {
    prompts: usize,
    ok: bool,
    needs_password: bool,
    not_allowed: bool,
    shell_refused: bool,
    /// A password was in hand for this stage, and whether it was the remembered one.
    had_password: bool,
    stored: bool,
    /// The password reached the prompt (or may have: `unclear`).
    sent: bool,
    unclear: bool,
    /// The stage ran as a normal shell (no daemon to hand a password to).
    plain: bool,
    exit: Option<ExitStatus>,
}

impl StageEnd {
    fn code(&self) -> Option<i32> {
        self.exit.as_ref().and_then(|e| e.code)
    }
}

/// A restored durable block: attach to the session as it is.
fn attach_only(ctx: &Ctx) -> ExitStatus {
    let size = *lock(&ctx.shared.size);
    let started = lock(&ctx.runner).start(None, size);
    let (backend, d) = match started {
        Ok(x) => x,
        Err(e) => {
            return ExitStatus::exited(None).with_notice(
                t::term_end::shell_start_failed_plain(Text::data(e.to_string())).resolve(),
            );
        }
    };
    {
        let mut st = lock(&ctx.term.st);
        st.cur = Some(Arc::clone(&backend));
        st.cur_durable = d.clone();
    }
    ctx.term
        .set_state(RunAsState::Ready { generation: 1 }, None);
    let mut filter = MarkerFilter::new(None);
    pump(ctx, &backend, &mut filter, &mut |_, _, _| {});
    backend
        .wait_end(Duration::from_secs(2))
        .unwrap_or_else(|| ExitStatus::exited(None))
}

/// A user action while the worker waits: a new password, a retry, or the end.
enum Next {
    Password(Pw),
    Retry,
    Stop,
}

fn next_of(act: UserAct) -> Next {
    match act {
        UserAct::Typed(secret, remember) => Next::Password(Pw {
            secret,
            stored: false,
            remember,
        }),
        UserAct::Retry => Next::Retry,
        UserAct::Stop => Next::Stop,
    }
}

/// The stages of one start. Returns how the output ends.
fn run(ctx: &Ctx, restored: bool) -> ExitStatus {
    let term = &ctx.term;
    let Some(run_as) = term.key.run_as.clone() else {
        return ExitStatus::exited(None).with_notice(t::run_as_term::no_switch().resolve());
    };
    let user = run_as.user.clone();
    let durable = lock(&ctx.runner).durable();
    // su: a durable session takes a password through the daemon; a normal shell lets the user type it into su's
    // prompt. Which one it is settles first (the durable question, a missing helper), before any password.
    let mut su_typing = run_as.via == Via::Su && !durable;
    if run_as.via == Via::Su && durable {
        term.set_hold(true);
        let end = run_stage(ctx, Stage::SuCheck, &user, None);
        if term.stopping() {
            return ExitStatus::exited(None);
        }
        if !(end.needs_password && end.code() == Some(EXIT_NEEDS_PASSWORD)) {
            return end_as_is(end, &user);
        }
        su_typing = end.plain;
    }
    // A normal shell with su starts only on a user action (never on restore).
    if su_typing && restored {
        term.set_state(
            RunAsState::Idle,
            Some(t::run_as_term::su_start_hint(Text::data(user.as_str()))),
        );
        return ExitStatus::exited(None)
            .with_notice(t::run_as_term::su_restored(Text::data(user.as_str())).resolve());
    }
    let first = match run_as.via {
        Via::Sudo => Stage::Probe,
        Via::Su => Stage::Su,
    };
    let mut stage = first;
    let mut pw: Option<Pw> = None;
    // The remembered password at most once per start; after that only the user's.
    let mut auto = true;
    loop {
        if term.stopping() {
            return ExitStatus::exited(None);
        }
        let needs = stage == Stage::Sudo || (stage == Stage::Su && !su_typing);
        if needs && pw.is_none() {
            pw = match acquire(ctx, auto) {
                Some(p) => Some(p),
                None => return ExitStatus::exited(None),
            };
            auto = false;
        }
        let typing = stage == Stage::Su && su_typing;
        let end = run_stage(ctx, stage, &user, pw.take());
        report_failure(ctx, stage, &end);
        if end.ok {
            return end.exit.unwrap_or_else(|| ExitStatus::exited(None));
        }
        if term.stopping() {
            return ExitStatus::exited(None);
        }
        term.set_hold(false);
        let cancelled = term.take_cancel();
        if cancelled && typing {
            return ExitStatus::exited(None)
                .with_notice(t::run_as_term::canceled(Text::data(user.as_str())).resolve());
        }
        let rest = if cancelled {
            Some(RunAsState::NeedsPassword)
        } else {
            match stage {
                Stage::Probe if end.needs_password && end.code() == Some(EXIT_NEEDS_PASSWORD) => {
                    stage = Stage::Sudo;
                    continue;
                }
                Stage::Sudo if end.prompts >= 2 => {
                    let _ = ctx.out.line(&t::run_as_term::password_not_accepted());
                    Some(rejected_state(end.stored))
                }
                Stage::Sudo
                    if (end.not_allowed && end.code() == Some(EXIT_NOT_ALLOWED))
                        || (end.shell_refused && end.code() == Some(EXIT_SHELL_REFUSED)) =>
                {
                    Some(RunAsState::Refused {
                        asked: end.prompts > 0,
                        details: String::new(),
                    })
                }
                Stage::Su if !typing && end.sent && !end.unclear && su_failed(&end) => {
                    let _ = ctx.out.line(&t::run_as_term::sign_in_failed());
                    Some(rejected_state(end.stored))
                }
                _ => None,
            }
        };
        // Anything else (connection lost, su without a prompt, an unexpected end): the end as it is; Enter
        // starts again (a user action).
        let Some(rest) = rest else {
            return end_as_is(end, &user);
        };
        let refused = matches!(rest, RunAsState::Refused { .. });
        term.set_state(rest, None);
        match next_of(term.wait_user()) {
            Next::Password(p) if !refused => {
                pw = Some(p);
                if stage == Stage::Probe {
                    stage = Stage::Sudo;
                }
            }
            // After sudo refused, only "Erneut versuchen" (or su, a new start of the block) goes on.
            Next::Password(_) => {}
            // A user action: the remembered password may go once more (the latches still decide).
            Next::Retry => {
                stage = first;
                auto = true;
            }
            Next::Stop => return ExitStatus::exited(None),
        }
    }
}

fn rejected_state(stored: bool) -> RunAsState {
    if stored {
        RunAsState::StoredPasswordRejected
    } else {
        RunAsState::WrongPassword
    }
}

/// The end of a stage that leads nowhere else, with a line saying how to go on.
fn end_as_is(end: StageEnd, user: &str) -> ExitStatus {
    let exit = end.exit.unwrap_or_else(|| ExitStatus::exited(None));
    if exit.notice.is_some() || exit.disconnected.is_some() {
        exit
    } else {
        exit.with_notice(t::run_as_term::ended(Text::data(user)).resolve())
    }
}

/// A password for the next stage: the remembered one once (if `auto` and the latches allow), else the user's.
/// `None`: the block let go.
fn acquire(ctx: &Ctx, auto: bool) -> Option<Pw> {
    let term = &ctx.term;
    let mut rejected = false;
    if auto && let Some(h) = &ctx.helpers {
        match h.claim_stored_password(&term.key) {
            Ok(secret) => {
                return Some(Pw {
                    secret,
                    stored: true,
                    remember: false,
                });
            }
            Err(r) => rejected = r,
        }
    }
    let state = if rejected {
        RunAsState::StoredPasswordRejected
    } else {
        RunAsState::NeedsPassword
    };
    term.set_state(state, None);
    loop {
        match next_of(term.wait_user()) {
            Next::Password(p) => return Some(p),
            // Nothing to retry while a password is wanted.
            Next::Retry => {}
            Next::Stop => return None,
        }
    }
}

/// Tells the hub what became of the stage's password when the switch did not work.
/// Success is reported at the OK marker.
fn report_failure(ctx: &Ctx, stage: Stage, end: &StageEnd) {
    let Some(h) = &ctx.helpers else { return };
    if end.ok || !end.had_password {
        return;
    }
    let key = &ctx.term.key;
    if !end.sent {
        // Never on its way: a remembered one is free again; a typed one is gone.
        if end.stored {
            h.report_password(key, PasswordOutcome::NotInDoubt);
        }
        return;
    }
    if end.unclear {
        // No clear result: a remembered one stays latched until the user acts.
        return;
    }
    let refused = match stage {
        Stage::Sudo if end.prompts >= 2 => Some(true),
        // sudo refused after the password: the password is not in doubt.
        Stage::Sudo if end.not_allowed || end.shell_refused => Some(false),
        // su ended with an exit code after it got the password: refused (wrong, or su not allowed).
        Stage::Su if su_failed(end) => Some(true),
        _ => None,
    };
    match refused {
        Some(true) => h.report_password(key, PasswordOutcome::Rejected { stored: end.stored }),
        Some(false) if end.stored => h.report_password(key, PasswordOutcome::NotInDoubt),
        // Anything else (connection lost, closed): no clear result, a remembered one stays latched.
        _ => {}
    }
}

/// su ended by itself with an exit code (not a lost connection) after it got the password.
fn su_failed(end: &StageEnd) -> bool {
    end.exit
        .as_ref()
        .is_some_and(|e| e.code.is_some() && e.disconnected.is_none())
}

/// What a password request to the daemon did, as flags of the stage.
fn settle(end: &mut StageEnd, r: SecretSent) {
    match r {
        SecretSent::Written => end.sent = true,
        SecretSent::Unclear => {
            end.sent = true;
            end.unclear = true;
        }
        SecretSent::Unsupported | SecretSent::NotWritten => {}
    }
}

/// The hub learns that the switch worked with `pw` (`sent`: it was asked for; else it is unchecked).
/// `stored`: the stage's password was the remembered one; `keep`: a typed one still held to be remembered.
fn report_ok(
    helpers: Option<&Arc<dyn Latches>>,
    key: &HelperKey,
    (had, stored): (bool, bool),
    keep: Option<&Pw>,
    sent: bool,
) {
    let Some(h) = helpers.filter(|_| had) else {
        return;
    };
    if sent && stored {
        h.report_password(key, PasswordOutcome::Accepted { remember: None });
    } else if sent {
        // A typed one: stored (and the latches lifted) only with "remember"; else the remembered one's latches
        // stay as they are.
        if let Some(p) = keep.filter(|p| p.remember && !p.stored) {
            let remember = Some(Secret::new(p.secret.expose()));
            h.report_password(key, PasswordOutcome::Accepted { remember });
        }
    } else if stored {
        // Not asked for (NOPASSWD, a time stamp, su without a prompt): unchecked, free again, not remembered.
        h.report_password(key, PasswordOutcome::NotInDoubt);
    }
}

/// The password line for the terminal (overwritten when dropped).
fn line_of(p: &Pw) -> tangram_proto::SecretBytes {
    let mut b = p.secret.expose().as_bytes().to_vec();
    b.push(b'\n');
    tangram_proto::SecretBytes::new(b)
}

/// Runs one stage to its end: output to the terminal (markers removed), the password on the prompt; success is
/// reported to the hub at the OK marker (a typed password with "remember" is stored then).
fn run_stage(ctx: &Ctx, stage: Stage, user: &str, pw: Option<Pw>) -> StageEnd {
    let term = &ctx.term;
    let mut end = StageEnd {
        had_password: pw.is_some(),
        stored: pw.as_ref().is_some_and(|p| p.stored),
        ..StageEnd::default()
    };
    let Some(start) = TermStart::new(stage, user) else {
        end.exit = Some(
            ExitStatus::exited(None)
                .with_notice(t::run_as_term::invalid_user(Text::data(user)).resolve()),
        );
        return end;
    };
    let typing = stage == Stage::Su && pw.is_none();
    let hint = typing.then(|| t::run_as_term::su_typing_hint(Text::data(user)));
    term.set_state(RunAsState::Authenticating, hint);
    term.set_hold(!typing);
    let size = *lock(&ctx.shared.size);
    let started = lock(&ctx.runner).start(Some(&start), size);
    let (backend, d) = match started {
        Ok(x) => x,
        Err(e) => {
            end.exit = Some(ExitStatus::exited(None).with_notice(
                t::term_end::shell_start_failed_plain(Text::data(e.to_string())).resolve(),
            ));
            return end;
        }
    };
    {
        let mut st = lock(&term.st);
        st.cur = Some(Arc::clone(&backend));
        st.cur_durable = d.clone();
    }
    let mut pw = pw;
    // su in a durable session: the daemon waits for su's prompt (its wording does not matter). Only the line goes
    // to the thread; the password stays here only if it is to be remembered.
    let mut su_secret = match (stage, d.as_ref(), pw.as_ref()) {
        (Stage::Su, Some(d), Some(p)) => {
            let h = spawn_secret(Arc::clone(d), Arc::clone(term), line_of(p));
            if !(p.remember && !p.stored) {
                pw = pw.map(|p| Pw {
                    secret: Secret::new(""),
                    ..p
                });
            }
            Some(h)
        }
        _ => None,
    };
    let mut filter = start.filter();
    let mut on_marker = |m: Marker, backend: &Arc<dyn Backend>, d: Option<&Arc<Durable>>| match m {
        // After the switch worked, a marker is no business of ours any more (the target's shell runs).
        Marker::Prompt if end.ok => {}
        Marker::Prompt => {
            end.prompts += 1;
            let first = end.prompts == 1;
            let Some(p) = pw.as_ref().filter(|_| first) else {
                // A second prompt: wrong, close now, never a second try. Or no
                // password in hand (not for our stages): nothing is sent.
                end_stage(Some(backend), d);
                return;
            };
            let line = line_of(p);
            match d {
                Some(d) if !d.is_plain() => match d.send_secret(line.clone(), SUDO_SECRET_WAIT) {
                    // sudo switches echo off before it prints its prompt, so typing it is safe here. An older
                    // daemon, or a prompt the daemon does not take for one (`pwfeedback`: sudo reads without
                    // `ICANON`), gets it as input after sudo's own prompt.
                    SecretSent::Unsupported | SecretSent::NotWritten => {
                        end.sent = backend.write(line.expose()).is_ok();
                    }
                    r => settle(&mut end, r),
                },
                _ => end.sent = backend.write(line.expose()).is_ok(),
            }
            // Not needed any more unless a typed one is to be remembered after the switch worked.
            if !(p.remember && !p.stored) {
                pw = None;
            }
        }
        Marker::Ok => {
            end.ok = true;
            let flags = (end.had_password, end.stored);
            match su_secret.take() {
                // The daemon's answer may still be on its way: it is reported when it comes (never waited for
                // here, the output goes on).
                Some(h) if !h.is_finished() => {
                    let helpers = ctx.helpers.clone();
                    let key = term.key.clone();
                    let p = pw.take();
                    std::thread::spawn(move || {
                        let mut e = StageEnd::default();
                        settle(&mut e, h.join().unwrap_or(SecretSent::Unclear));
                        report_ok(helpers.as_ref(), &key, flags, p.as_ref(), e.sent);
                    });
                }
                Some(h) => {
                    settle(&mut end, h.join().unwrap_or(SecretSent::Unclear));
                    report_ok(
                        ctx.helpers.as_ref(),
                        &term.key,
                        flags,
                        pw.as_ref(),
                        end.sent,
                    );
                }
                None => report_ok(
                    ctx.helpers.as_ref(),
                    &term.key,
                    flags,
                    pw.as_ref(),
                    end.sent,
                ),
            }
            pw = None;
            term.set_hold(false);
            term.set_state(RunAsState::Ready { generation: 1 }, None);
        }
        Marker::NeedsPassword => end.needs_password = true,
        Marker::NotAllowed => end.not_allowed = true,
        Marker::ShellRefused => end.shell_refused = true,
    };
    pump(ctx, &backend, &mut filter, &mut on_marker);
    end.exit = backend.wait_end(Duration::from_secs(2));
    end.plain = d.as_ref().is_none_or(|d| d.is_plain());
    if let Some(h) = su_secret.take() {
        settle(&mut end, h.join().unwrap_or(SecretSent::Unclear));
    }
    drop(pw);
    let mut st = lock(&term.st);
    st.cur = None;
    st.cur_durable = None;
    end
}

/// Hands su's password line to the daemon once the session is attached. When it cannot (the answer "Normal" made
/// it a plain shell, or the daemon is older), the user types it into su's prompt: input is let through. When no
/// prompt came in time and the switch is not done, the stage ends (su must not wait without an answer).
fn spawn_secret(
    d: Arc<Durable>,
    term: Arc<TermAs>,
    line: tangram_proto::SecretBytes,
) -> std::thread::JoinHandle<SecretSent> {
    std::thread::spawn(move || {
        let deadline = Instant::now() + SU_SECRET_WAIT;
        let r = loop {
            match d.phase() {
                crate::durable::Phase::Attached => break d.send_secret(line, SU_SECRET_WAIT),
                crate::durable::Phase::Starting
                | crate::durable::Phase::Asking
                | crate::durable::Phase::Waiting(_)
                | crate::durable::Phase::Disconnected { .. }
                    if Instant::now() < deadline && !term.stopping() =>
                {
                    std::thread::sleep(Duration::from_millis(20));
                }
                crate::durable::Phase::Plain(_) => break SecretSent::Unsupported,
                _ => break SecretSent::NotWritten,
            }
        };
        let pending = matches!(term.state(), RunAsState::Authenticating);
        match r {
            SecretSent::Unsupported if pending => {
                term.set_hold(false);
                let user = term
                    .key
                    .run_as
                    .as_ref()
                    .map(|r| r.user.clone())
                    .unwrap_or_default();
                term.set_state(
                    RunAsState::Authenticating,
                    Some(t::run_as_term::su_typing_hint(Text::data(user))),
                );
            }
            SecretSent::NotWritten if pending && !term.stopping() => {
                let (cur, cd) = {
                    let st = lock(&term.st);
                    (st.cur.clone(), st.cur_durable.clone())
                };
                end_stage(cur.as_ref(), cd.as_ref());
            }
            _ => {}
        }
        r
    })
}

/// Copies a stage's output to the terminal through `filter` until it ends; markers go to `on`. When the
/// terminal lets go, the stage is let go as well (a durable session is detached, not closed).
fn pump(ctx: &Ctx, backend: &Arc<dyn Backend>, filter: &mut MarkerFilter, on: &mut OnMarker<'_>) {
    let mut reader = match backend.take_reader() {
        Ok(r) => r,
        Err(_) => return,
    };
    let d = lock(&ctx.term.st).cur_durable.clone();
    // A durable stage says what it plays again; that is passed on to the terminal.
    let replay = backend.replay();
    let mut buf = vec![0u8; 32 * 1024];
    'output: loop {
        match reader.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                for (piece, replayed) in split_replay(replay.as_deref(), &buf[..n]) {
                    let (out, found) = filter.feed(piece);
                    if !ctx.out.send_as(out, replayed) {
                        backend.kill();
                        break 'output;
                    }
                    for m in found {
                        on(m, backend, d.as_ref());
                    }
                }
            }
        }
    }
    let _ = ctx.out.send(filter.finish());
}

/// The terminal's side.
pub(crate) struct RunAsBackend {
    term: Arc<TermAs>,
    shared: Arc<Shared>,
    reader: Mutex<Option<OutReader>>,
    replay: Arc<Replay>,
}

struct OutReader {
    rx: Receiver<Vec<u8>>,
    pending: Vec<u8>,
    pos: usize,
}

impl Read for OutReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        while self.pos >= self.pending.len() {
            match self.rx.recv() {
                Ok(c) => {
                    self.pending = c;
                    self.pos = 0;
                }
                Err(_) => return Ok(0),
            }
        }
        let n = buf.len().min(self.pending.len() - self.pos);
        buf[..n].copy_from_slice(&self.pending[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

impl RunAsBackend {
    fn current(&self) -> Option<Arc<dyn Backend>> {
        lock(&self.term.st).cur.clone()
    }
}

impl Backend for RunAsBackend {
    fn replay(&self) -> Option<Arc<Replay>> {
        Some(Arc::clone(&self.replay))
    }

    fn take_reader(&self) -> Result<Box<dyn Read + Send>, TermError> {
        lock(&self.reader)
            .take()
            .map(|r| Box::new(r) as Box<dyn Read + Send>)
            .ok_or_else(|| TermError::Start("output was already taken".into()))
    }

    fn write(&self, data: &[u8]) -> io::Result<()> {
        // While the program handles the password, keystrokes are dropped (they could end up in it).
        if self.term.holds_input() {
            return Ok(());
        }
        match self.current() {
            Some(b) => b.write(data),
            None => Ok(()),
        }
    }

    fn resize(&self, size: TermSize) -> io::Result<()> {
        *lock(&self.shared.size) = size;
        match self.current() {
            Some(b) => b.resize(size),
            None => Ok(()),
        }
    }

    fn wait_end(&self, timeout: Duration) -> Option<ExitStatus> {
        let deadline = Instant::now() + timeout;
        let mut e = lock(&self.shared.exit);
        loop {
            if let Some(x) = e.as_ref() {
                return Some(x.clone());
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            e = self
                .shared
                .cv
                .wait_timeout(e, left)
                .unwrap_or_else(|x| x.into_inner())
                .0;
        }
    }

    /// The block lets go: a durable target shell stays (detached); a switch that is not done yet is ended (a
    /// prompt must never wait without an answer).
    fn kill(&self) {
        let (cur, d, ready) = {
            let mut st = lock(&self.term.st);
            st.stop = true;
            (
                st.cur.clone(),
                st.cur_durable.clone(),
                matches!(st.state, Some(RunAsState::Ready { .. })),
            )
        };
        self.term.cv.notify_all();
        if ready {
            if let Some(b) = cur {
                b.kill();
            }
        } else {
            end_stage(cur.as_ref(), d.as_ref());
        }
    }
}

#[cfg(test)]
#[path = "run_as_term_tests.rs"]
mod tests;
