//! Starting the helper as another user over `sudo` or `su`.
//!
//! [`Launcher::launch`] runs one exec channel on an existing SSH connection (no PTY) with a one-line script as the
//! login user:
//!
//! 1. Checks in stages with own exit codes and `TANGRAM-RUNAS-ERR` lines: helper of the login user present (92),
//!    `sudo`/`su` present (90), target user known (91, its uid is printed as `TANGRAM-RUNAS-UID`).
//! 2. Removes own `tangram-runas.*` folders older than a day, then copies the helper into a fresh
//!    `mktemp -d <dir>/tangram-runas.XXXXXXXX` (0711, helper 0755, launcher 0644; owned by the login user, so nobody
//!    else can swap the files) and tries the copy with `--version`, which catches `noexec`; the next candidate
//!    folder otherwise (93 if none works). A trap removes the folder when the script ends.
//! 3. Writes `TANGRAM-RUNAS-STAGE <nonce>` to **stderr** (so everything after it on stderr comes from sudo/su), then
//!    `sudo -n`, `sudo -S -p "TANGRAM-RUNAS-PW-<nonce>:"` or `su <target>` starts the launcher as the target.
//! 4. The launcher prints `TANGRAM-RUNAS-READY <nonce> <uid>`, reads one line that must be `TANGRAM-RUNAS-GO <nonce>`
//!    (exit 94 otherwise, nothing printed) and only then `exec`s `tangram-helper --run-as`.
//!
//! The password ([`Auth`]) leaves the program only as the answer to a prompt, once, in two writes (password and
//! line end), and is dropped (overwritten) right after: for sudo only when **our own** prompt appears after the
//! stage marker; a second one closes the channel at once (one failed attempt, not three). For su, whose prompt is
//! localised and not ours, a prompt is stderr output after the stage marker that does not end with a line end,
//! after which stderr stays quiet for [`SU_PROMPT_SETTLE`] while the channel is alive (so `su: must be run from a
//! terminal` and similar messages never get the password; see [`Machine`]). Without a password only `sudo -n` runs
//! (no PAM attempt); su is never started without one. Nothing is ever retried here: a new
//! attempt is a new call, made after a user action.
//!
//! Errors ([`RunAsError`]) are told from stage exit codes, our prompt and the ready line only, never from the
//! (localised) text of sudo/su. stderr is handed out as details for the user ([`LaunchError::details`]); it never
//! contains the password (sudo/su do not echo it, nothing else reads it).

use std::collections::HashSet;
use std::fmt;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use tangram_ssh::{ConnectionKey, Secret};

use crate::exec::{Channel, Exec, Exit};
use crate::script::HelperDir;

/// How to become the target user, with the password that belongs to the way.
///
/// The type makes the forbidden flows impossible to express: su always needs the **target's** password (an su
/// prompt left unanswered counts as a failed attempt), and there is no automatic way from sudo to
/// su (the sudo password must never be offered to su).
#[derive(Debug)]
pub enum Auth {
    /// `sudo -n`: without a password. Never asks, never counts as an attempt; ends with
    /// [`RunAsError::PasswordNeeded`] if sudo wants one. The first try for sudo.
    SudoNoPassword,
    /// `sudo -S` with the login user's password, sent only when sudo shows our own prompt (not at all for
    /// NOPASSWD rules or a valid time stamp).
    Sudo(Secret),
    /// `su` with the target user's password.
    Su(Secret),
}

impl Auth {
    fn mode(&self) -> Mode {
        match self {
            Auth::SudoNoPassword => Mode::SudoNoPassword,
            Auth::Sudo(_) => Mode::Sudo,
            Auth::Su(_) => Mode::Su,
        }
    }

    fn into_password(self) -> Option<Secret> {
        match self {
            Auth::SudoNoPassword => None,
            Auth::Sudo(p) | Auth::Su(p) => Some(p),
        }
    }
}

/// Options of a start.
#[derive(Debug, Clone)]
pub struct LaunchOptions {
    /// Folder of the login user's helper (the source of the copy).
    pub helper_dir: HelperDir,
    /// Folders tried in this order for the copy the target can execute (absolute, `[A-Za-z0-9/._+-]` only).
    pub exec_dirs: Vec<String>,
    /// The whole start (checks, copy, sudo/su, ready line) must finish within this time; else
    /// [`RunAsError::Timeout`].
    pub timeout: Duration,
    /// Command name of sudo/su instead of `sudo`/`su` (tests use one that does not exist).
    pub tool: Option<String>,
}

impl Default for LaunchOptions {
    fn default() -> Self {
        LaunchOptions {
            helper_dir: HelperDir::default(),
            exec_dirs: vec!["/tmp".into(), "/var/tmp".into(), "/dev/shm".into()],
            timeout: Duration::from_secs(20),
            tool: None,
        }
    }
}

/// Why a start as another user failed. Every class is decided without reading the text of sudo/su.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RunAsError {
    /// The target is not a plain user name, or an option is unusable. Nothing was run.
    InvalidRequest,
    /// A start for the same connection and target user is already running.
    Busy,
    /// The login user's helper is missing (stage exit 92).
    NoHelper,
    /// `sudo` or `su` is not installed (stage exit 90).
    NoTool,
    /// The target user does not exist (stage exit 91).
    NoSuchUser,
    /// No folder where the target may execute a copy of the helper (all `noexec`, full, ...; stage exit 93).
    NoExecDir,
    /// sudo needs a password ([`Auth::SudoNoPassword`] ended without starting). Nothing was tried, no attempt
    /// counted. Ask the user, then start again with [`Auth::Sudo`].
    PasswordNeeded,
    /// sudo asked again after our password: the password is wrong. Closed at once (one failed attempt).
    WrongPassword,
    /// sudo accepted the password but did not start: no sudo rights at all, or rules that allow other commands
    /// only (both look the same without parsing text). Offer su with the target's password.
    Refused,
    /// sudo ended without asking and without starting: `requiretty`, a NOPASSWD rule for other commands, a locked
    /// account, ... The password was not sent.
    RefusedWithoutPrompt,
    /// su asked, got the target's password and did not start: wrong password, or su not allowed (`pam_wheel`).
    AuthFailed,
    /// su ended without a prompt we could answer (it needs a terminal, or refused at once). The password was not
    /// sent (fail-closed).
    SuWithoutPrompt,
    /// The launcher did not get our go line (exit 94), or the ready line was not as expected.
    Unexpected,
    /// The launcher runs as another uid than the target's: nothing was started.
    WrongUser,
    /// Nothing conclusive within [`LaunchOptions::timeout`], e.g. a prompt that is not ours (2FA, expired
    /// password) or an su that waits for a terminal. Closed; the password was not sent unless asked for.
    Timeout,
    /// The channel ended without an exit code (connection lost, closed). Not retried.
    ChannelLost,
    /// The script ended in another way (exit code in [`LaunchError::code`]).
    Failed,
    /// The helper as the target user ended several times in a row (`Helpers`, not the launch script).
    CrashLoop,
}

impl RunAsError {
    /// Whether a password was refused (the program must not send a stored one again).
    pub fn password_rejected(self) -> bool {
        matches!(self, RunAsError::WrongPassword | RunAsError::AuthFailed)
    }
}

impl fmt::Display for RunAsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            RunAsError::InvalidRequest => "invalid target user or options",
            RunAsError::Busy => "a start as this user is already running",
            RunAsError::NoHelper => "helper not installed",
            RunAsError::NoTool => "sudo/su not installed",
            RunAsError::NoSuchUser => "no such user",
            RunAsError::NoExecDir => "no folder where the target user may run the helper",
            RunAsError::PasswordNeeded => "password needed",
            RunAsError::WrongPassword => "wrong password",
            RunAsError::Refused => "sudo refused (no rights, or rules for other commands only)",
            RunAsError::RefusedWithoutPrompt => "sudo refused without asking",
            RunAsError::AuthFailed => "su failed (wrong password or not allowed)",
            RunAsError::SuWithoutPrompt => "su cannot be used without a terminal",
            RunAsError::Unexpected => "unexpected course of the start",
            RunAsError::WrongUser => "started as another user than asked for",
            RunAsError::Timeout => "no result in time (unexpected question?)",
            RunAsError::ChannelLost => "channel ended",
            RunAsError::Failed => "start failed",
            RunAsError::CrashLoop => "the helper as the target user ended several times in a row",
        })
    }
}

/// A failed start: the class and what is useful to show in a details area.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchError {
    /// The class of the failure.
    pub kind: RunAsError,
    /// Exit code of the script, if it ended with one.
    pub code: Option<u32>,
    /// The last part of stderr (C locale), for a details area only; never evaluated, never the password.
    pub details: String,
}

impl LaunchError {
    fn new(kind: RunAsError) -> Self {
        LaunchError {
            kind,
            code: None,
            details: String::new(),
        }
    }
}

impl fmt::Display for LaunchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.kind, f)?;
        if let Some(c) = self.code {
            write!(f, " (exit {c})")?;
        }
        Ok(())
    }
}

impl std::error::Error for LaunchError {}

/// A helper started as the target user. The streams stand right before the helper's protocol magic: hand them to
/// `tangram_proto::Connection::connect_with` with [`crate::exec::ChannelCtl`] of `channel`.
pub struct Launched {
    /// Output of the launcher on the target.
    pub reader: Box<dyn Read + Send>,
    /// Input of the launcher on the target.
    pub writer: Box<dyn Write + Send>,
    /// The channel of the launcher; ends when the helper ends.
    pub channel: Arc<dyn Channel>,
    /// uid of the launcher, i.e. the user the helper runs as (checked against the target's).
    pub uid: u32,
    /// Whether a password was sent (sudo asked, or su).
    pub password_sent: bool,
}

impl fmt::Debug for Launched {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Launched")
            .field("uid", &self.uid)
            .field("password_sent", &self.password_sent)
            .finish_non_exhaustive()
    }
}

/// Starts helpers as other users on the connections of an [`Exec`]; at most one start per (connection, target
/// user) at a time (the caller lets further blocks wait for that one).
pub struct Launcher {
    exec: Arc<dyn Exec>,
    busy: Mutex<HashSet<(ConnectionKey, String)>>,
}

impl Launcher {
    /// A launcher that runs its commands with `exec`.
    pub fn new(exec: Arc<dyn Exec>) -> Launcher {
        Launcher {
            exec,
            busy: Mutex::new(HashSet::new()),
        }
    }

    /// Starts the helper as `target` on connection `key` (must be connected). Blocks up to
    /// [`LaunchOptions::timeout`] (plus a few seconds to collect the exit status); run it on a worker thread.
    /// Never retries: every error ends this attempt; [`RunAsError::Busy`] if another start for the same target
    /// runs.
    pub fn launch(
        &self,
        key: &ConnectionKey,
        target: &str,
        auth: Auth,
        opts: &LaunchOptions,
    ) -> Result<Launched, LaunchError> {
        let mode = auth.mode();
        let nonce = nonce();
        let command = command(mode, target, &nonce, opts)
            .ok_or_else(|| LaunchError::new(RunAsError::InvalidRequest))?;
        let slot = (key.clone(), target.to_owned());
        {
            let mut busy = tangram_base::lock(&self.busy);
            if !busy.insert(slot.clone()) {
                return Err(LaunchError::new(RunAsError::Busy));
            }
        }
        let _guard = BusyGuard {
            set: &self.busy,
            slot,
        };
        let ch = self.exec.exec(key, &command);
        drive(ch, mode, &nonce, auth.into_password(), opts.timeout)
    }
}

/// What starts a helper as another user: [`Launcher`]; tests of the hub script the outcomes.
pub trait Launch: Send + Sync {
    /// As [`Launcher::launch`].
    fn launch(
        &self,
        key: &ConnectionKey,
        target: &str,
        auth: Auth,
        opts: &LaunchOptions,
    ) -> Result<Launched, LaunchError>;
}

impl Launch for Launcher {
    fn launch(
        &self,
        key: &ConnectionKey,
        target: &str,
        auth: Auth,
        opts: &LaunchOptions,
    ) -> Result<Launched, LaunchError> {
        Launcher::launch(self, key, target, auth, opts)
    }
}

struct BusyGuard<'a> {
    set: &'a Mutex<HashSet<(ConnectionKey, String)>>,
    slot: (ConnectionKey, String),
}

impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        tangram_base::lock(self.set).remove(&self.slot);
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Script

/// How sudo/su is run by the script.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    SudoNoPassword,
    Sudo,
    Su,
}

/// Longest target user name accepted (directory users such as `first.last@corp.example.com`).
pub const MAX_USER_LEN: usize = 128;

/// A target user name that may be put into the script ([`user_word`]): ASCII letters (also upper
/// case), digits, `_`, `.`, `-`, and at most one `@` (`user@domain`, SSSD/winbind) or one `\`
/// (`DOMAIN\user`), never both. It starts with a letter or `_` (never `-`, which sudo/su would
/// read as an option, never `#`, which sudo reads as a uid, never a digit, which `id` may read as
/// a uid), the part after `@`/`\` is not empty and does not start with `-`. At most
/// [`MAX_USER_LEN`] bytes.
pub fn valid_user(name: &str) -> bool {
    let first_ok = name
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
    let seps = name.matches(['@', '\\']).count();
    let parts_ok = match name.split_once(['@', '\\']) {
        None => true,
        Some((a, b)) => !a.is_empty() && !b.is_empty() && !b.starts_with('-'),
    };
    first_ok
        && name.len() <= MAX_USER_LEN
        && seps <= 1
        && parts_ok
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_.-@\\".contains(c))
}

/// The shell word for a [`valid_user`] name inside the script (`sh -c '…'`): in double quotes, a
/// `\` doubled (the only character there that needs it; `"`, `$` and the backtick are not valid).
/// `None` for names that are not valid.
pub fn user_word(name: &str) -> Option<String> {
    valid_user(name).then(|| format!("\"{}\"", name.replace('\\', "\\\\")))
}

/// An absolute folder put into the script unquoted: no quotes, `$`, backslash, backtick, blanks, `..`.
fn safe_dir(p: &str) -> bool {
    p.starts_with('/')
        && p.len() > 1
        && p.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/._+-".contains(&b))
        && !p.split('/').any(|c| c == "..")
}

/// A command name for sudo/su: a plain word or an absolute path.
fn safe_tool(t: &str) -> bool {
    !t.is_empty()
        && !t.starts_with('-')
        && t.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b))
}

/// Ties our prompt and markers to one attempt (not a secret; random to avoid clashes with anything else).
pub(crate) fn nonce() -> String {
    let mut b = [0u8; 12];
    if getrandom::fill(&mut b).is_err() {
        use std::hash::{BuildHasher, Hasher};
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
        );
        b[..8].copy_from_slice(&h.finish().to_le_bytes());
    }
    tangram_base::hex::encode(&b)
}

/// The command line for the exec channel (`sh -c '<one line>'`), or `None` if a value is not safe to put into
/// it.
fn command(mode: Mode, target: &str, nonce: &str, opts: &LaunchOptions) -> Option<String> {
    let tool = opts.tool.as_deref().unwrap_or(match mode {
        Mode::SudoNoPassword | Mode::Sudo => "sudo",
        Mode::Su => "su",
    });
    let user = user_word(target)?;
    let ok = !nonce.is_empty()
        && nonce.bytes().all(|b| b.is_ascii_hexdigit())
        && safe_tool(tool)
        && !opts.exec_dirs.is_empty()
        && opts.exec_dirs.iter().all(|d| safe_dir(d));
    if !ok {
        return None;
    }
    let dirs = opts.exec_dirs.join(" ");
    let run = match mode {
        Mode::Sudo => {
            "\"$T\" -S -p \"TANGRAM-RUNAS-PW-$n:\" -u \"$t\" -- /bin/sh \"$D/launch\" \"$n\""
                .to_owned()
        }
        Mode::SudoNoPassword => "\"$T\" -n -u \"$t\" -- /bin/sh \"$D/launch\" \"$n\"".to_owned(),
        Mode::Su => "\"$T\" \"$t\" -c \"/bin/sh $D/launch $n\"".to_owned(),
    };
    // The launcher, one line per printf argument. In the double quotes of the script `\"` is `"`, `\$` is `$`
    // and `\\n` is `\n`; `$d` is put in when the file is written (a safe path from mktemp).
    let launcher = [
        r#""printf \"TANGRAM-RUNAS-READY %s %s\\n\" \"\$1\" \"\$(id -u)\"""#,
        r#""IFS= read -r l || exit 94""#,
        r#""[ \"\$l\" = \"TANGRAM-RUNAS-GO \$1\" ] || exit 94""#,
        r#""exec $d/tangram-helper --run-as""#,
    ]
    .join(" ");
    let statements = [
        // Removing the helper finds this script by its start and the stage marker.
        format!("{}{user}", crate::script::RUN_AS_SCRIPT_START),
        format!("n={nonce}"),
        format!("T={tool}"),
        format!("H={}/bin/tangram-helper", opts.helper_dir.word()),
        "[ -x \"$H\" ] || { echo TANGRAM-RUNAS-ERR no-helper; exit 92; }".to_owned(),
        "command -v \"$T\" >/dev/null 2>&1 || { echo TANGRAM-RUNAS-ERR no-tool; exit 90; }"
            .to_owned(),
        "u=$(id -u \"$t\" 2>/dev/null) || { echo TANGRAM-RUNAS-ERR no-user; exit 91; }".to_owned(),
        "echo \"TANGRAM-RUNAS-UID $u\"".to_owned(),
        // Own leftovers older than a day (a start that was killed before its trap ran).
        "me=$(id -u)".to_owned(),
        format!(
            "for b in {dirs}; do find \"$b\" -maxdepth 1 -type d -name \"tangram-runas.*\" -user \"$me\" -mtime +0 \
             -exec rm -rf {{}} + 2>/dev/null; done"
        ),
        format!(
            "D=; for b in {dirs}; do d=$(mktemp -d \"$b/tangram-runas.XXXXXXXX\" 2>/dev/null) || continue; \
             if chmod 711 \"$d\" && cp \"$H\" \"$d/tangram-helper\" && chmod 755 \"$d/tangram-helper\" \
             && \"$d/tangram-helper\" --version </dev/null >/dev/null 2>&1 \
             && printf \"%s\\n\" {launcher} > \"$d/launch\" && chmod 644 \"$d/launch\"; \
             then D=$d; break; fi; rm -rf \"$d\"; done"
        ),
        "[ -n \"$D\" ] || { echo TANGRAM-RUNAS-ERR no-exec-dir; exit 93; }".to_owned(),
        "trap \"rm -rf $D\" EXIT".to_owned(),
        "trap \"exit 129\" HUP INT TERM".to_owned(),
        "echo \"TANGRAM-RUNAS-STAGE $n\" >&2".to_owned(),
        run,
        "exit $?".to_owned(),
    ];
    Some(crate::script::sh(&statements))
}

// ---------------------------------------------------------------------------------------------------------------
// State machine

/// How long su's stderr must stay quiet after a possible prompt before the password is sent.
pub const SU_PROMPT_SETTLE: Duration = Duration::from_millis(150);

/// What the script found missing before sudo/su ran (`TANGRAM-RUNAS-ERR no-…`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StageError {
    Helper,
    Tool,
    User,
    ExecDir,
}

impl StageError {
    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "no-helper" => StageError::Helper,
            "no-tool" => StageError::Tool,
            "no-user" => StageError::User,
            "no-exec-dir" => StageError::ExecDir,
            _ => return None,
        })
    }
}

/// How the channel ended (after stdout and stderr ended).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    Code(u32),
    /// No exit code: closed, killed, connection lost.
    NoCode,
}

/// Inputs of the state machine (in the order they were observed per stream).
#[derive(Debug)]
enum Event<'a> {
    StageError(StageError),
    TargetUid(u32),
    Stderr(&'a [u8]),
    /// The launcher's ready line (`None`: the uid was not a number).
    Ready(Option<u32>),
    /// stdout ended without the ready line: sudo/su are gone, nothing more is answered.
    StdoutEnd,
    /// Both streams ended without the ready line.
    End(End),
    /// Time passed.
    Tick,
}

/// What the driver must do.
#[derive(Debug, PartialEq, Eq)]
enum Action {
    Nothing,
    SendPassword,
    /// Send the go line: the helper starts. Success.
    SendGo(u32),
    /// Close the channel: failed.
    Fail(RunAsError, Option<u32>),
}

/// Finds a marker in a byte stream fed in chunks (also across chunk borders), counting each occurrence once.
struct Matcher {
    needle: Vec<u8>,
    tail: Vec<u8>,
}

impl Matcher {
    fn new(needle: impl Into<Vec<u8>>) -> Self {
        Matcher {
            needle: needle.into(),
            tail: Vec::new(),
        }
    }

    /// Feeds a chunk; returns for every occurrence that ends in it the index in `chunk` right after it.
    fn feed(&mut self, chunk: &[u8]) -> Vec<usize> {
        let n = self.needle.len();
        let pre = self.tail.len();
        let mut hay = std::mem::take(&mut self.tail);
        hay.extend_from_slice(chunk);
        let mut ends = Vec::new();
        let mut i = 0;
        let mut after_last = 0;
        while n > 0 && i + n <= hay.len() {
            if hay[i..i + n] == self.needle[..] {
                // The tail is shorter than the needle, so every match ends inside `chunk`.
                ends.push(i + n - pre);
                i += n;
                after_last = i;
            } else {
                i += 1;
            }
        }
        let keep = hay
            .len()
            .saturating_sub(n.saturating_sub(1))
            .max(after_last);
        self.tail = hay[keep..].to_vec();
        ends
    }
}

/// The start as a state machine without I/O (unit tested); [`drive`] feeds it from the channel.
struct Machine {
    mode: Mode,
    stage: Matcher,
    staged: bool,
    prompt: Matcher,
    prompts: usize,
    /// stderr bytes after the stage marker (count) and the last one.
    after_stage: usize,
    last_byte: Option<u8>,
    last_stderr_at: Option<Instant>,
    password_sent: bool,
    target_uid: Option<u32>,
    stage_error: Option<StageError>,
    ended: bool,
}

impl Machine {
    fn new(mode: Mode, nonce: &str) -> Self {
        Machine {
            mode,
            stage: Matcher::new(format!("TANGRAM-RUNAS-STAGE {nonce}\n")),
            staged: false,
            prompt: Matcher::new(format!("TANGRAM-RUNAS-PW-{nonce}:")),
            prompts: 0,
            after_stage: 0,
            last_byte: None,
            last_stderr_at: None,
            password_sent: false,
            target_uid: None,
            stage_error: None,
            ended: false,
        }
    }

    /// When the machine wants a [`Event::Tick`] at the latest (su prompt settling).
    fn next_tick(&self) -> Option<Instant> {
        self.su_waiting()
            .then(|| self.last_stderr_at.map(|t| t + SU_PROMPT_SETTLE))
            .flatten()
    }

    /// su wrote something after the stage marker that may be its prompt, not answered yet.
    fn su_waiting(&self) -> bool {
        self.mode == Mode::Su
            && self.staged
            && !self.password_sent
            && !self.ended
            && self.after_stage > 0
            && self.last_byte != Some(b'\n')
    }

    fn feed(&mut self, ev: Event<'_>, now: Instant) -> Action {
        match ev {
            Event::StageError(e) => {
                self.stage_error = Some(e);
                Action::Nothing
            }
            Event::TargetUid(u) => {
                self.target_uid = Some(u);
                Action::Nothing
            }
            Event::Stderr(bytes) => self.stderr(bytes, now),
            Event::Ready(uid) => {
                self.ended = true;
                match (uid, self.target_uid) {
                    (Some(u), Some(t)) if u == t => Action::SendGo(u),
                    (Some(_), Some(_)) => Action::Fail(RunAsError::WrongUser, None),
                    _ => Action::Fail(RunAsError::Unexpected, None),
                }
            }
            Event::StdoutEnd => {
                self.ended = true;
                Action::Nothing
            }
            Event::End(end) => {
                self.ended = true;
                let (kind, code) = self.classify(end);
                Action::Fail(kind, code)
            }
            Event::Tick => self.su_check(now),
        }
    }

    fn stderr(&mut self, bytes: &[u8], now: Instant) -> Action {
        let mut after = bytes;
        if !self.staged {
            match self.stage.feed(bytes).first() {
                Some(&end) => {
                    self.staged = true;
                    after = &bytes[end..];
                }
                None => return Action::Nothing,
            }
        }
        if after.is_empty() {
            return Action::Nothing;
        }
        self.after_stage += after.len();
        self.last_byte = after.last().copied();
        self.last_stderr_at = Some(now);
        match self.mode {
            Mode::Sudo => {
                self.prompts += self.prompt.feed(after).len();
                if self.prompts >= 2 {
                    // Asked again: the password was wrong. Close before sudo reads anything else (another line
                    // would be a second counted attempt). Two prompts before any answer: not ours.
                    let kind = if self.password_sent {
                        RunAsError::WrongPassword
                    } else {
                        RunAsError::Unexpected
                    };
                    return Action::Fail(kind, None);
                }
                if self.prompts == 1 && !self.password_sent && !self.ended {
                    self.password_sent = true;
                    return Action::SendPassword;
                }
                Action::Nothing
            }
            Mode::SudoNoPassword => Action::Nothing,
            Mode::Su => self.su_check(now),
        }
    }

    /// su: answer once stderr after the stage looks like a prompt (no line end at the end) and stayed quiet.
    fn su_check(&mut self, now: Instant) -> Action {
        if self.su_waiting() && self.next_tick().is_some_and(|t| now >= t) {
            self.password_sent = true;
            return Action::SendPassword;
        }
        Action::Nothing
    }

    /// The channel ended without the ready line.
    fn classify(&self, end: End) -> (RunAsError, Option<u32>) {
        let code = match end {
            End::Code(c) => Some(c),
            End::NoCode => None,
        };
        let stage = match (code, self.stage_error) {
            (Some(92), Some(StageError::Helper)) => Some(RunAsError::NoHelper),
            (Some(90), Some(StageError::Tool)) => Some(RunAsError::NoTool),
            (Some(91), Some(StageError::User)) => Some(RunAsError::NoSuchUser),
            (Some(93), Some(StageError::ExecDir)) => Some(RunAsError::NoExecDir),
            _ => None,
        };
        if let Some(kind) = stage {
            return (kind, code);
        }
        if code.is_none() {
            return (RunAsError::ChannelLost, None);
        }
        if !self.staged {
            return (RunAsError::Failed, code);
        }
        if code == Some(94) {
            return (RunAsError::Unexpected, code);
        }
        let kind = match self.mode {
            Mode::SudoNoPassword => RunAsError::PasswordNeeded,
            Mode::Sudo if self.prompts == 0 => RunAsError::RefusedWithoutPrompt,
            Mode::Sudo => RunAsError::Refused,
            Mode::Su if self.password_sent => RunAsError::AuthFailed,
            Mode::Su => RunAsError::SuWithoutPrompt,
        };
        (kind, code)
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Driver

/// Messages of the stream threads.
enum Msg {
    StageError(StageError),
    TargetUid(u32),
    Ready(Option<u32>, Box<dyn Read + Send>),
    StdoutEnd,
    Stderr(Vec<u8>),
    StderrEnd,
}

/// Most stdout read before the ready line (login scripts that print without end).
const STDOUT_MAX: usize = 64 * 1024;
/// stderr kept for the details.
const DETAILS_MAX: usize = 2048;
/// How often the stderr thread looks whether it should stop (after success or failure).
const STDERR_STOP_CHECK: Duration = Duration::from_millis(100);
/// Wait for the exit status after both streams ended.
const EXIT_WAIT: Duration = Duration::from_secs(5);

/// Reads stdout byte by byte up to the ready line (nothing after it is consumed: the helper's magic follows).
fn read_stdout(mut r: Box<dyn Read + Send>, nonce: &str, tx: &mpsc::Sender<Msg>) {
    let ready = format!("TANGRAM-RUNAS-READY {nonce} ");
    let mut line = Vec::new();
    let mut total = 0usize;
    let mut b = [0u8; 1];
    while let Ok(1) = r.read(&mut b) {
        total += 1;
        if total > STDOUT_MAX {
            break;
        }
        if b[0] != b'\n' {
            if line.len() < 4096 {
                line.push(b[0]);
            }
            continue;
        }
        let text = String::from_utf8_lossy(&line).into_owned();
        line.clear();
        if let Some(uid) = text.strip_prefix(&ready) {
            let _ = tx.send(Msg::Ready(uid.parse().ok(), r));
            return;
        } else if let Some(u) = text.strip_prefix("TANGRAM-RUNAS-UID ") {
            if let Ok(u) = u.parse() {
                let _ = tx.send(Msg::TargetUid(u));
            }
        } else if let Some(e) = text
            .strip_prefix("TANGRAM-RUNAS-ERR ")
            .and_then(StageError::parse)
        {
            let _ = tx.send(Msg::StageError(e));
        }
        // Other lines (login scripts) are ignored.
    }
    let _ = tx.send(Msg::StdoutEnd);
}

/// Forwards new stderr bytes until the channel ends or `stop` is set.
fn forward_stderr(ch: &Arc<dyn Channel>, stop: &AtomicBool, tx: &mpsc::Sender<Msg>) {
    let mut seen = 0u64;
    while !stop.load(Ordering::Relaxed) {
        let u = ch.wait_stderr(seen, STDERR_STOP_CHECK);
        seen = u.total;
        if !u.bytes.is_empty() && tx.send(Msg::Stderr(u.bytes)).is_err() {
            return;
        }
        if u.ended {
            let _ = tx.send(Msg::StderrEnd);
            return;
        }
    }
}

/// Stops the stderr thread when the start is over (either way).
struct StopOnDrop(Arc<AtomicBool>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

fn drive(
    ch: Arc<dyn Channel>,
    mode: Mode,
    nonce: &str,
    mut password: Option<Secret>,
    timeout: Duration,
) -> Result<Launched, LaunchError> {
    let deadline = Instant::now() + timeout;
    let Some((reader, mut writer)) = ch.take_io() else {
        ch.close();
        return Err(LaunchError::new(RunAsError::ChannelLost));
    };
    let (tx, rx) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let _stop = StopOnDrop(Arc::clone(&stop));
    let spawned = {
        let tx = tx.clone();
        let nonce = nonce.to_owned();
        std::thread::Builder::new()
            .name("tangram-runas-stdout".into())
            .spawn(move || read_stdout(reader, &nonce, &tx))
            .is_ok()
    } && {
        let ch = Arc::clone(&ch);
        let stop = Arc::clone(&stop);
        std::thread::Builder::new()
            .name("tangram-runas-stderr".into())
            .spawn(move || forward_stderr(&ch, &stop, &tx))
            .is_ok()
    };
    if !spawned {
        ch.close();
        return Err(LaunchError::new(RunAsError::Failed));
    }

    let mut m = Machine::new(mode, nonce);
    let mut details: Vec<u8> = Vec::new();
    let mut stdout_ended = false;
    let mut stderr_ended = false;
    let fail = |kind: RunAsError, code: Option<u32>, details: &[u8]| {
        ch.close();
        let tail = &details[details.len().saturating_sub(DETAILS_MAX)..];
        Err(LaunchError {
            kind,
            code,
            details: String::from_utf8_lossy(tail).trim().to_owned(),
        })
    };
    loop {
        let now = Instant::now();
        if now >= deadline {
            return fail(RunAsError::Timeout, None, &details);
        }
        let wake = m.next_tick().map_or(deadline, |t| t.min(deadline));
        let msg = match rx.recv_timeout(wake.saturating_duration_since(now)) {
            Ok(msg) => Some(msg),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return fail(RunAsError::ChannelLost, None, &details);
            }
        };
        let now = Instant::now();
        let mut ready_reader = None;
        let action = match msg {
            None => m.feed(Event::Tick, now),
            Some(Msg::StageError(e)) => m.feed(Event::StageError(e), now),
            Some(Msg::TargetUid(u)) => m.feed(Event::TargetUid(u), now),
            Some(Msg::Stderr(bytes)) => {
                details.extend_from_slice(&bytes);
                if details.len() > 2 * DETAILS_MAX {
                    details.drain(..details.len() - DETAILS_MAX);
                }
                m.feed(Event::Stderr(&bytes), now)
            }
            Some(Msg::Ready(uid, r)) => {
                ready_reader = Some(r);
                m.feed(Event::Ready(uid), now)
            }
            Some(Msg::StdoutEnd) => {
                stdout_ended = true;
                m.feed(Event::StdoutEnd, now)
            }
            Some(Msg::StderrEnd) => {
                stderr_ended = true;
                Action::Nothing
            }
        };
        match action {
            Action::Nothing => {}
            Action::SendPassword => {
                let Some(pw) = password.take() else {
                    return fail(RunAsError::Unexpected, None, &details);
                };
                // Two writes: no extra copy of the password with the line end. `pw` is overwritten when dropped.
                let sent = writer
                    .write_all(pw.expose().as_bytes())
                    .and_then(|()| writer.write_all(b"\n"))
                    .and_then(|()| writer.flush());
                drop(pw);
                if sent.is_err() {
                    return fail(RunAsError::ChannelLost, None, &details);
                }
            }
            Action::SendGo(uid) => {
                let Some(reader) = ready_reader else {
                    return fail(RunAsError::Unexpected, None, &details);
                };
                if writer
                    .write_all(format!("TANGRAM-RUNAS-GO {nonce}\n").as_bytes())
                    .and_then(|()| writer.flush())
                    .is_err()
                {
                    return fail(RunAsError::ChannelLost, None, &details);
                }
                return Ok(Launched {
                    reader,
                    writer,
                    channel: ch,
                    uid,
                    password_sent: m.password_sent,
                });
            }
            Action::Fail(kind, code) => return fail(kind, code, &details),
        }
        if stdout_ended && stderr_ended {
            // Both streams are over; the stderr thread sends its end after the last bytes, so all of stderr was
            // fed (prompts counted). Classify by the exit status.
            let end = match ch.wait_exit(EXIT_WAIT) {
                Some(Exit::Code(c)) => End::Code(c),
                _ => End::NoCode,
            };
            if let Action::Fail(kind, code) = m.feed(Event::End(end), Instant::now()) {
                return fail(kind, code, &details);
            }
            return fail(RunAsError::Unexpected, None, &details);
        }
    }
}

#[cfg(test)]
mod tests;
