//! `tt sudo [-u <user>]` / `tt su [<user>]`: starts sudo or su so that `tt` also works in the shell of the other user.
//!
//! ```text
//!   login shell ─ tt sudo ─ sudo/su ─ tangram-helper tt-shell (target user) ─ shell ─ tt view …
//! ```
//!
//! * This process copies the running binary into a folder the other user can reach, starts sudo or su as its child
//!   and removes the copy at the end. If it is killed, `tt-shell` notices and ends the shell.
//! * sudo asks for the password only in `sudo -v`, which never runs anything as the other user; the shell is then
//!   started with `sudo -n`. That also tells "refused" from "only certain commands allowed".
//! * In front of a password prompt stands a marker no terminal shows ([`tangram_proto::switch::password_marker`]).

use std::io::{self, IsTerminal, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, ExitStatus, Stdio};

use tangram_i18n::{Text, t};
use tangram_proto::switch::{FOLDERS, SwitchVia, password_marker};

use super::proc::{
    OwnDir, Role, Signals, TerminalState, exit_code, in_durable_session, others_visible,
    random_hex, supervise, sweep,
};
use super::unix::euid;
use super::{Cli, TtError};

/// Name prefix of the folder with the copy.
const COPY_PREFIX: &str = "tangram-tt.";
/// `tt-shell` writes into this file of the folder: the switch worked.
pub(super) const STARTED: &str = "started";
/// uid of the login user, for a switch inside a shell of another user: its bridge belongs to the login user too.
pub(super) const LOGIN_VAR: &str = "TANGRAM_TT_LOGIN_UID";

/// Why there is no shell of the other user.
#[derive(Debug, Clone, PartialEq, Eq)]
enum SwitchError {
    /// The question to the helper failed (not connected, too old …).
    Helper(TtError),
    NotDurable,
    NoTerminal,
    HiddenProcesses,
    NoFolder {
        detail: String,
    },
    NotStarted {
        program: String,
        detail: String,
    },
    SudoLimited {
        user: String,
    },
    SudoRefused,
    SuRefused,
    SuUnsupported,
    NoLoginShell {
        user: String,
    },
}

impl SwitchError {
    fn text(&self) -> Text {
        let d = |s: &str| Text::data(s);
        match self {
            Self::Helper(e) => e.text(),
            Self::NotDurable => t::tt_switch::not_durable(),
            Self::NoTerminal => t::tt_switch::no_terminal(),
            Self::HiddenProcesses => t::tt_switch::hidden_processes(),
            Self::NoFolder { detail } => t::tt_switch::no_folder(d(detail)),
            Self::NotStarted { program, detail } => {
                t::tt_switch::not_started(d(detail), d(program))
            }
            Self::SudoLimited { user } => t::tt_switch::sudo_limited(d(user)),
            Self::SudoRefused => t::tt_switch::sudo_refused(),
            Self::SuRefused => t::tt_switch::su_refused(),
            Self::SuUnsupported => t::tt_switch::su_unsupported(),
            Self::NoLoginShell { user } => t::tt_switch::no_login_shell(d(user)),
        }
    }
}

/// Runs the switch; the exit code is that of the other user's shell, 1 if it did not start.
pub(super) fn run(via: SwitchVia, target: &str) -> ExitCode {
    match switch(via, target) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("tt: {}", e.text().resolve());
            ExitCode::FAILURE
        }
    }
}

fn switch(via: SwitchVia, target: &str) -> Result<u8, SwitchError> {
    if !(io::stdin().is_terminal() && io::stdout().is_terminal()) {
        return Err(SwitchError::NoTerminal);
    }
    if !others_visible() {
        return Err(SwitchError::HiddenProcesses);
    }
    if !in_durable_session() {
        return Err(SwitchError::NotDurable);
    }
    super::unix::ask_switch().map_err(SwitchError::Helper)?;
    let not_started = |program: &str, e: &io::Error| SwitchError::NotStarted {
        program: program.to_owned(),
        detail: e.to_string(),
    };
    let signals = Signals::block().map_err(|e| not_started("tt", &e))?;
    let shell = shell_of(&signals, target);
    if shell.as_deref().is_some_and(refuses_login) {
        return Err(SwitchError::NoLoginShell {
            user: target.to_owned(),
        });
    }
    if via == SwitchVia::Su && !su_supported(&signals).map_err(|e| not_started("su", &e))? {
        return Err(SwitchError::SuUnsupported);
    }
    for base in FOLDERS {
        sweep(base, COPY_PREFIX);
    }
    let run = Run {
        copy: make_copy(&signals).map_err(|detail| SwitchError::NoFolder { detail })?,
        signals,
        target,
        terminal: TerminalState::save(),
    };
    match via {
        SwitchVia::Sudo => run.sudo(shell.as_deref().unwrap_or("/bin/sh")),
        SwitchVia::Su => run.su(),
    }
}

/// One switch with everything prepared.
struct Run<'a> {
    copy: OwnDir,
    signals: Signals,
    target: &'a str,
    terminal: TerminalState,
}

impl Run<'_> {
    fn sudo(&self, shell: &str) -> Result<u8, SwitchError> {
        let mut asked = false;
        if !self.sudo_allows(shell) {
            self.sudo_password()?;
            asked = true;
            if !self.sudo_allows(shell) {
                return Err(SwitchError::SudoLimited {
                    user: self.target.to_owned(),
                });
            }
        }
        loop {
            let mut cmd = self.signals.command("sudo");
            cmd.args(["-n", "-i", "-u", self.target, "--"])
                .arg(self.helper())
                .args(self.shell_args());
            let status = self.wait("sudo", &mut cmd)?;
            if self.started() {
                return Ok(exit_code(status));
            }
            // Ended by a signal: nothing to explain.
            let Some(code) = status.and_then(|s| s.code()) else {
                return Ok(exit_code(status));
            };
            // A rule without a password for any command lets sudo answer the question above without one, also
            // when this shell needs it.
            if asked || code != 1 {
                return Err(SwitchError::NoLoginShell {
                    user: self.target.to_owned(),
                });
            }
            self.sudo_password()?;
            asked = true;
        }
    }

    /// Whether sudo lets the caller start a shell as the target, without asking for a password.
    fn sudo_allows(&self, shell: &str) -> bool {
        self.signals
            .command("sudo")
            .args(["-n", "-u", self.target, "-l", shell, "-c", "x"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    /// `sudo -v`: the only place where sudo asks. Nothing runs as the target yet.
    fn sudo_password(&self) -> Result<(), SwitchError> {
        let mut cmd = self.signals.command("sudo");
        cmd.args(sudo_question(
            &sudo_prompt(&nonce(), self.target),
            self.target,
        ));
        match self.wait("sudo", &mut cmd)? {
            Some(s) if s.success() => Ok(()),
            _ => Err(SwitchError::SudoRefused),
        }
    }

    fn su(&self) -> Result<u8, SwitchError> {
        if euid() != 0 {
            // su has no option for the prompt: the marker stands in front of it.
            let mut out = io::stdout().lock();
            let _ = out
                .write_all(password_marker(&nonce(), SwitchVia::Su, self.target).as_bytes())
                .and_then(|()| out.flush());
        }
        let args = self.shell_args().join(" ");
        let mut cmd = self.signals.command("su");
        // Only names made here: a fixed folder, hex digits, numbers.
        let command = format!("exec {} {args}", self.helper().display());
        cmd.args(su_question(self.target, &command));
        let status = self.wait("su", &mut cmd)?;
        if self.started() {
            Ok(exit_code(status))
        } else {
            Err(SwitchError::SuRefused)
        }
    }

    fn helper(&self) -> PathBuf {
        self.copy.path().join("tangram-helper")
    }

    /// The mode of the copy and what it has to know; nothing of it is secret.
    fn shell_args(&self) -> [String; 5] {
        let login = std::env::var(LOGIN_VAR)
            .ok()
            .and_then(|v| v.parse::<u32>().ok())
            .unwrap_or_else(euid);
        [
            "tt-shell".into(),
            "--login-uid".into(),
            login.to_string(),
            "--switch-pid".into(),
            std::process::id().to_string(),
        ]
    }

    fn wait(&self, program: &str, cmd: &mut Command) -> Result<Option<ExitStatus>, SwitchError> {
        let mut child = cmd.spawn().map_err(|e| SwitchError::NotStarted {
            program: program.to_owned(),
            detail: e.to_string(),
        })?;
        let status = supervise(&mut child, Role::Front, &self.signals);
        // Killed: sudo could not put the terminal back itself.
        if exit_code(status) > 128 {
            self.terminal.restore();
        }
        Ok(status)
    }

    fn started(&self) -> bool {
        std::fs::metadata(self.copy.path().join(STARTED)).is_ok_and(|m| m.len() > 0)
    }
}

/// The arguments of the sudo that asks for the password; [`asks_for`] knows them again.
fn sudo_question<'a>(prompt: &'a str, target: &'a str) -> [&'a str; 5] {
    ["-p", prompt, "-u", target, "-v"]
}

/// The arguments of su, which asks and then runs `command`; [`asks_for`] knows them again.
fn su_question<'a>(target: &'a str, command: &'a str) -> [&'a str; 4] {
    ["-", target, "--session-command", command]
}

/// For the session daemon: kind and target if `args` (a whole command line) is a sudo or su started here that asks for
/// a password. Not whether it is still asking.
pub(crate) fn asks_for(args: &[String]) -> Option<(SwitchVia, &str)> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        ["sudo", "-p", _, "-u", target, "-v"] => Some((SwitchVia::Sudo, target)),
        ["su", "-", target, "--session-command", _] => Some((SwitchVia::Su, target)),
        _ => None,
    }
}

/// For the session daemon: kind and target if `args` (a whole command line of this program) is `tt sudo` / `tt su`.
pub(crate) fn switch_of(args: &[String]) -> Option<(SwitchVia, String)> {
    let args = args.get(1..)?;
    let args = match args.split_first() {
        Some((first, rest)) if first == "tt" => rest,
        _ => args,
    };
    match super::parse_args(args) {
        Cli::Switch { via, target } => Some((via, target)),
        _ => None,
    }
}

/// Tells two prompts apart; not secret.
fn nonce() -> String {
    random_hex(8).unwrap_or_default()
}

/// The argument of `sudo -p`: the marker and the usual words. sudo replaces `%p` by the user it asks for and `%%`
/// by `%`, so the marker as printed is on no command line.
fn sudo_prompt(nonce: &str, target: &str) -> String {
    format!(
        "{}{} ",
        password_marker(nonce, SwitchVia::Sudo, target).replace('%', "%%"),
        t::tt_switch::sudo_prompt(Text::data("%p")).resolve()
    )
}

/// The login shell of `user` (what `sudo -i` and `su -` start); `None`: not known.
fn shell_of(signals: &Signals, user: &str) -> Option<String> {
    // sudo takes `#<uid>` as well.
    let user = user.strip_prefix('#').unwrap_or(user);
    let out = signals
        .command("getent")
        .args(["passwd", user])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    let line = match out {
        Ok(o) => String::from_utf8(o.stdout).ok()?,
        // No getent (small systems): then there are only local users.
        Err(_) => std::fs::read_to_string("/etc/passwd")
            .ok()?
            .lines()
            .find(|l| l.split(':').next() == Some(user))?
            .to_owned(),
    };
    shell_field(&line)
}

/// The shell in a line of the user database.
fn shell_field(line: &str) -> Option<String> {
    let shell = line.trim_end().splitn(7, ':').nth(6)?;
    (!shell.is_empty()).then(|| shell.to_owned())
}

/// Shells that only say "no".
fn refuses_login(shell: &str) -> bool {
    matches!(
        Path::new(shell).file_name().and_then(|n| n.to_str()),
        Some("nologin" | "false")
    )
}

/// Whether `su` can start a command without taking the terminal away from it (util-linux).
fn su_supported(signals: &Signals) -> io::Result<bool> {
    let o = signals
        .command("su")
        .arg("--help")
        .stdin(Stdio::null())
        .output()?;
    Ok([o.stdout, o.stderr]
        .iter()
        .any(|b| String::from_utf8_lossy(b).contains("--session-command")))
}

/// The running binary in a fresh folder, tried once (`noexec`). The reasons of all folders if none works.
fn make_copy(signals: &Signals) -> Result<OwnDir, String> {
    let mut why = Vec::new();
    for base in FOLDERS {
        match copy_to(base, signals) {
            Ok(dir) => return Ok(dir),
            Err(e) => why.push(format!("{base}: {e}")),
        }
    }
    Err(why.join("; "))
}

fn copy_to(base: &str, signals: &Signals) -> io::Result<OwnDir> {
    let dir = OwnDir::create(base, COPY_PREFIX)?;
    let file = |name: &str, content: &mut dyn io::Read, mode: u32| -> io::Result<PathBuf> {
        let path = dir.path().join(name);
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        io::copy(content, &mut f)?;
        f.set_permissions(std::fs::Permissions::from_mode(mode))?;
        Ok(path)
    };
    // Written by the target user, who has no other right here.
    file(STARTED, &mut io::empty(), 0o622)?;
    let mut exe = std::fs::File::open("/proc/self/exe")?;
    let copy = file("tangram-helper", &mut exe, 0o755)?;
    let ok = signals
        .command(&copy)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?
        .success();
    if ok {
        Ok(dir)
    } else {
        Err(io::ErrorKind::PermissionDenied.into())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use tangram_i18n::{Lang, with_language};
    use tangram_proto::switch::MARKER;

    #[test]
    fn the_prompt_marker_is_not_on_the_command_line_as_printed() {
        for lang in [Lang::En, Lang::De] {
            let p = with_language(lang, || sudo_prompt("00ff", "a%b"));
            assert!(!p.contains(MARKER), "{p:?}");
            let printed = p.replace("%%", "%");
            assert!(
                printed.starts_with(&password_marker("00ff", SwitchVia::Sudo, "a%b")),
                "{p:?}"
            );
            assert!(p.ends_with("%p: "), "{p:?}");
            // sudo knows no other escapes in these texts.
            assert_eq!(p.replace("%%", "").matches('%').count(), 1, "{p:?}");
        }
    }

    #[test]
    fn the_daemon_knows_the_command_lines_again() {
        let line = |program: &str, args: &[&str]| -> Vec<String> {
            std::iter::once(program)
                .chain(args.iter().copied())
                .map(str::to_owned)
                .collect()
        };
        let sudo = line(
            "sudo",
            &sudo_question(&sudo_prompt("00", "oracle"), "oracle"),
        );
        assert_eq!(asks_for(&sudo), Some((SwitchVia::Sudo, "oracle")));
        let su = line("su", &su_question("oracle", "exec /tmp/x tt-shell"));
        assert_eq!(asks_for(&su), Some((SwitchVia::Su, "oracle")));
        // The other calls of sudo: none of them asks.
        for args in [
            &["-n", "-i", "-u", "oracle", "--", "/tmp/x", "tt-shell"][..],
            &["-n", "-u", "oracle", "-l", "/bin/sh", "-c", "x"],
            &["-v"],
            &[],
        ] {
            assert_eq!(asks_for(&line("sudo", args)), None, "{args:?}");
        }
        assert_eq!(asks_for(&line("su", &["--help"])), None);

        let sudo = Some((SwitchVia::Sudo, "root".to_owned()));
        assert_eq!(switch_of(&line("tt", &["sudo"])), sudo);
        assert_eq!(switch_of(&line("/x/tangram-helper", &["tt", "sudo"])), sudo);
        assert_eq!(
            switch_of(&line("tt", &["su", "oracle"])),
            Some((SwitchVia::Su, "oracle".to_owned()))
        );
        for args in [&["view", "sudo"][..], &["view", "--", "sudo"], &[]] {
            assert_eq!(switch_of(&line("tt", args)), None, "{args:?}");
        }
        assert_eq!(switch_of(&[]), None);
    }

    #[test]
    fn login_shells_are_read_from_the_user_database() {
        assert_eq!(
            shell_field("oracle:x:54321:54321:Oracle, DB:/home/oracle:/bin/ksh\n").as_deref(),
            Some("/bin/ksh")
        );
        assert_eq!(shell_field("x:x:1:1::/:"), None);
        assert_eq!(shell_field(""), None);
        assert!(refuses_login("/usr/sbin/nologin"));
        assert!(refuses_login("/bin/false"));
        assert!(!refuses_login("/bin/bash"));
    }

    #[test]
    fn every_error_has_words_in_both_languages() {
        let s = || "x".to_owned();
        for e in [
            SwitchError::Helper(TtError::ProgramTooOld),
            SwitchError::NotDurable,
            SwitchError::NoTerminal,
            SwitchError::HiddenProcesses,
            SwitchError::NoFolder { detail: s() },
            SwitchError::NotStarted {
                program: s(),
                detail: s(),
            },
            SwitchError::SudoLimited { user: s() },
            SwitchError::SudoRefused,
            SwitchError::SuRefused,
            SwitchError::SuUnsupported,
            SwitchError::NoLoginShell { user: s() },
        ] {
            assert_ne!(
                e.text().resolve_in(Lang::En),
                e.text().resolve_in(Lang::De),
                "{e:?}"
            );
        }
    }

    #[test]
    fn the_copy_runs_and_leaves_nothing() {
        // The test binary knows `--version` as little as any other: only the way it fails counts here.
        let t = tangram_testutil::TestDir::new("tt-copy");
        let signals = Signals::block().unwrap();
        assert!(copy_to(t.path().to_str().unwrap(), &signals).is_err());
        assert_eq!(std::fs::read_dir(t.path()).unwrap().count(), 0);
    }
}
