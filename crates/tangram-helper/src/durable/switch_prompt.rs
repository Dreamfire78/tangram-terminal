//! Whether the `tt sudo` / `tt su` of a session waits for a password right now (`SESSION_SWITCH_SECRET`).
//!
//! ```text
//!   shell of the session ─ … ─ tt sudo (this program, login user) ─ sudo … -v     (root, no child)
//!                              tt su                             ─ su - <target> (root, no child)
//! ```
//!
//! The daemon looks itself and believes no marker in the output.
//!
//! **In the login shell** the daemon sees everything it needs: the terminal reads a line without echo, and in front is
//! our own `tt` with exactly the asked kind and target. It and everything between it and the shell of the session
//! belong to the login user. Its only child is sudo or su as `tt` starts them for the question, running as root and
//! without a child. `sudo -v` never runs anything as the target; su starts the target's shell only after the right
//! password. So no file of the target (its `~/.profile`) can be what asks. What `/proc` does not tell counts as "no".
//!
//! **In the shell of another user** kind, target, the user who is asked and the state of sudo or su are checked the
//! same way. Two things are the word of that user, whose processes and terminal these are:
//!
//! * that the program in front is our `tt`: only its command line can be seen;
//! * with sudo's own terminal, that this one does not show its input ([`crate::tt::line`]):
//!
//! ```text
//!   session terminal (raw) ─ tt sudo ─ sudo ─ sudo ─ tt-shell ─ shell ─ tt su ─ su - <target>
//!                                                    └ says how the terminal inside reads
//! ```
//!
//! So the user of that shell could get the password meant for the target, and a wrong word could show it. It is never
//! one of the login user: a `sudo` that asks the login user there gets nothing, nor does a `su` to the login user.

use std::fmt::Display;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use tangram_proto::session::{SessionError, SessionErrorKind};
use tangram_proto::switch::SwitchVia;

use crate::tt::line::{self, Line};
use crate::tt::switch::{asks_for, switch_of};

/// Tells two processes with the same PID apart.
pub(super) type ProcessKey = (u32, u64);

/// Why nothing may be written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Refusal {
    /// Nothing asks (yet).
    NoPrompt(&'static str),
    /// It cannot be made sure who asks.
    Unverified(&'static str),
    /// Another kind or target.
    OtherSwitch,
    /// This switch got a password before.
    AlreadySent,
    /// sudo asks another user.
    OtherAsker,
}

impl Refusal {
    /// Whether waiting can help.
    pub(super) fn may_change(self) -> bool {
        matches!(self, Self::NoPrompt(_) | Self::Unverified(_))
    }

    pub(super) fn error(self) -> SessionError {
        let (kind, why) = match self {
            Self::NoPrompt(why) => (SessionErrorKind::NoPrompt, why),
            Self::Unverified(why) => (SessionErrorKind::Unverified, why),
            Self::OtherSwitch => (
                SessionErrorKind::OtherSwitch,
                "a switch of another kind or to another user waits",
            ),
            Self::AlreadySent => (
                SessionErrorKind::AlreadySent,
                "this switch got a password already",
            ),
            Self::OtherAsker => (
                SessionErrorKind::OtherAsker,
                "sudo asks for the password of another user",
            ),
        };
        SessionError::new(kind, why)
    }
}

/// What the check has to know about a process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Process {
    parent: u32,
    started: u64,
    /// The foreground group of its terminal.
    front: Option<u32>,
    /// Real and effective user.
    users: (u32, u32),
}

/// The password on offer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Offer<'a> {
    /// The kind of switch it is for.
    pub(super) via: SwitchVia,
    /// The target it is for, as in the command.
    pub(super) target: &'a str,
    /// For sudo: whose password it is.
    pub(super) asker: u32,
    /// For su: whether the target is the login user.
    pub(super) to_login: bool,
}

/// The process table; `None`: gone, or not to be seen.
pub(super) trait Processes {
    fn own_user(&self) -> u32;
    fn process(&self, pid: u32) -> Option<Process>;
    fn args(&self, pid: u32) -> Option<Vec<String>>;
    fn children(&self, pid: u32) -> Option<Vec<u32>>;
    /// Whether it runs the program file of this daemon.
    fn is_helper(&self, pid: u32) -> bool;
    /// What the `tt-shell` with this PID and user says about its terminal.
    fn line(&self, pid: u32, uid: u32) -> Option<Line>;
}

/// Longest chain between `tt` and the shell of the session: shells in shells, about six processes for each switch.
const MAX_DEPTH: usize = 256;
/// Most terminals inside each other.
const MAX_TERMINALS: usize = 16;
/// Most processes between `tt sudo` and `tt-shell`: sudo, its watcher, the login shell.
const MAX_SUDO: usize = 5;

pub(super) const NO_PROMPT: Refusal = Refusal::NoPrompt("no password prompt");
const HIDDEN: Refusal = Refusal::Unverified("the processes of the session cannot be seen");

/// The foreground group that reads a password from what is written to the session, now that the terminal of the session
/// is in the state `line` with the group `front` in front. Through the terminals of `tt sudo` inside each other.
pub(super) fn reader(
    procs: &impl Processes,
    mut line: Line,
    mut front: u32,
) -> Result<u32, Refusal> {
    for _ in 0..MAX_TERMINALS {
        match line {
            Line::Quiet => return Ok(front),
            Line::Raw => {}
            Line::Shown => break,
        }
        let shell = shell_behind(procs, front).ok_or(NO_PROMPT)?;
        let p = procs.process(shell).ok_or(HIDDEN)?;
        let Some(inside) = p.front.filter(|f| *f != front) else {
            break;
        };
        line = procs.line(shell, p.users.1).ok_or(Refusal::Unverified(
            "the helper of the other user's shell does not answer",
        ))?;
        front = inside;
    }
    Err(NO_PROMPT)
}

/// The `tt-shell` behind the `tt sudo` that leads the group `front`.
fn shell_behind(procs: &impl Processes, front: u32) -> Option<u32> {
    let (via, _) = switch_of(&procs.args(front)?)?;
    let own = procs.process(front)?.users.1 == procs.own_user();
    if via != SwitchVia::Sudo || (own && !procs.is_helper(front)) {
        return None;
    }
    let mut pid = front;
    for _ in 0..MAX_SUDO {
        pid = match procs.children(pid)?[..] {
            [one] => one,
            _ => return None,
        };
        if procs.args(pid)?.get(1).is_some_and(|a| a == "tt-shell") {
            return Some(pid);
        }
    }
    None
}

/// Whether the group `front` ([`reader`]) of the session with the shell `shell` is the switch the password is for,
/// waiting for it. The switch, to remember it as `served`.
pub(super) fn check(
    procs: &impl Processes,
    shell: u32,
    front: u32,
    offer: Offer<'_>,
    served: Option<ProcessKey>,
) -> Result<ProcessKey, Refusal> {
    let login = procs.own_user();
    let tt = procs.process(front).ok_or(HIDDEN)?;
    let mut login_shell = true;
    let mut up = front;
    for depth in 0.. {
        let p = procs.process(up).ok_or(HIDDEN)?;
        if depth == MAX_DEPTH {
            return Err(HIDDEN);
        }
        login_shell &= p.users == (login, login);
        if up == shell {
            break;
        }
        up = p.parent;
    }
    let running = procs.args(front).ok_or(HIDDEN)?;
    // The program file of another user's process cannot be seen.
    let ours = || tt.users.1 != login || procs.is_helper(front);
    let Some(running) = switch_of(&running).filter(|_| ours()) else {
        return Err(Refusal::NoPrompt("no tt sudo or tt su in front"));
    };
    let asking = match procs.children(front).ok_or(HIDDEN)?[..] {
        [one] => one,
        _ => return Err(Refusal::NoPrompt("the switch does not ask")),
    };
    let asked = procs.args(asking).ok_or(HIDDEN)?;
    let Some(asked) = asks_for(&asked) else {
        return Err(Refusal::NoPrompt("the switch does not ask"));
    };
    if asked != (running.0, running.1.as_str()) {
        return Err(Refusal::Unverified("tt and sudo or su do not match"));
    }
    if asked != (offer.via, offer.target) {
        return Err(Refusal::OtherSwitch);
    }
    let of_login = match offer.via {
        SwitchVia::Sudo if tt.users.0 != offer.asker => return Err(Refusal::OtherAsker),
        SwitchVia::Sudo => offer.asker == login,
        SwitchVia::Su => offer.to_login,
    };
    if of_login && !login_shell {
        return Err(Refusal::Unverified(
            "a password of the login user in the shell of another user",
        ));
    }
    if procs.process(asking).ok_or(HIDDEN)?.users.1 != 0 {
        return Err(Refusal::Unverified("sudo or su does not run as root"));
    }
    if !procs.children(asking).ok_or(HIDDEN)?.is_empty() {
        return Err(Refusal::NoPrompt("the password was accepted already"));
    }
    let key = (front, tt.started);
    if served == Some(key) {
        return Err(Refusal::AlreadySent);
    }
    Ok(key)
}

/// `/proc`.
pub(super) struct Proc {
    /// This program on disk: after an update another file than the one the daemon runs, and the one `tt` runs.
    pub(super) on_disk: Option<std::path::PathBuf>,
}

fn read(pid: impl Display, name: &str) -> Option<String> {
    std::fs::read_to_string(format!("/proc/{pid}/{name}")).ok()
}

impl Processes for Proc {
    fn own_user(&self) -> u32 {
        // SAFETY: geteuid has no preconditions and cannot fail.
        unsafe { libc::geteuid() }
    }

    fn process(&self, pid: u32) -> Option<Process> {
        let (parent, front, started) = parse_stat(&read(pid, "stat")?)?;
        Some(Process {
            parent,
            started,
            front,
            users: parse_users(&read(pid, "status")?)?,
        })
    }

    fn args(&self, pid: u32) -> Option<Vec<String>> {
        let line = read(pid, "cmdline")?;
        Some(line.split_terminator('\0').map(str::to_owned).collect())
    }

    fn children(&self, pid: u32) -> Option<Vec<u32>> {
        let mut found = Vec::new();
        for task in std::fs::read_dir(format!("/proc/{pid}/task")).ok()? {
            let list = std::fs::read_to_string(task.ok()?.path().join("children")).ok()?;
            for child in list.split_whitespace() {
                found.push(child.parse().ok()?);
            }
        }
        Some(found)
    }

    fn is_helper(&self, pid: u32) -> bool {
        let file = |p: &Path| std::fs::metadata(p).ok().map(|m| (m.dev(), m.ino()));
        let theirs = file(Path::new(&format!("/proc/{pid}/exe")));
        theirs.is_some()
            && (theirs == file(Path::new("/proc/self/exe"))
                || theirs == self.on_disk.as_deref().and_then(file))
    }

    fn line(&self, pid: u32, uid: u32) -> Option<Line> {
        line::ask(pid, uid)
    }
}

/// Parent, foreground group of the terminal and start time from `/proc/<pid>/stat` (the name in parentheses may
/// contain anything).
fn parse_stat(stat: &str) -> Option<(u32, Option<u32>, u64)> {
    let mut f = stat.get(stat.rfind(')')? + 1..)?.split_whitespace();
    let parent = f.nth(1)?.parse().ok()?;
    let front: i64 = f.nth(3)?.parse().ok()?;
    let front = u32::try_from(front).ok().filter(|f| *f > 0);
    Some((parent, front, f.nth(13)?.parse().ok()?))
}

/// Real and effective user from `/proc/<pid>/status`.
fn parse_users(status: &str) -> Option<(u32, u32)> {
    let mut f = status
        .lines()
        .find_map(|l| l.strip_prefix("Uid:"))?
        .split_whitespace();
    Some((f.next()?.parse().ok()?, f.next()?.parse().ok()?))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use std::collections::HashMap;

    const LOGIN: u32 = 1000;
    const TARGET: u32 = 1001;
    const SUDO: Offer<'_> = Offer {
        via: SwitchVia::Sudo,
        target: "oracle",
        asker: LOGIN,
        to_login: false,
    };
    const SU: Offer<'_> = Offer {
        via: SwitchVia::Su,
        ..SUDO
    };

    /// Parent, users, command line, helper binary.
    type Row = (u32, (u32, u32), Vec<String>, bool);
    /// By PID; then the terminals of the `tt-shell`s: PID, foreground group, what it says.
    struct Table(HashMap<u32, Row>, Vec<(u32, u32, Option<Line>)>);

    impl Table {
        fn set(&mut self, pid: u32, parent: u32, users: (u32, u32), args: &str, helper: bool) {
            let args = args.split('|').map(str::to_owned).collect();
            self.0.insert(pid, (parent, users, args, helper));
        }
        fn check(&self, asked: Offer<'_>) -> Result<ProcessKey, Refusal> {
            check(self, 10, 30, asked, None)
        }
        fn kind(&self, asked: Offer<'_>) -> SessionErrorKind {
            self.check(asked).unwrap_err().error().kind
        }
    }

    impl Processes for Table {
        fn own_user(&self) -> u32 {
            LOGIN
        }
        fn process(&self, pid: u32) -> Option<Process> {
            self.0.get(&pid).map(|p| Process {
                parent: p.0,
                started: 7,
                front: self.1.iter().find(|t| t.0 == pid).map(|t| t.1),
                users: p.1,
            })
        }
        fn args(&self, pid: u32) -> Option<Vec<String>> {
            self.0.get(&pid).map(|p| p.2.clone())
        }
        fn children(&self, pid: u32) -> Option<Vec<u32>> {
            self.0.get(&pid)?;
            Some(
                self.0
                    .iter()
                    .filter(|(_, p)| p.0 == pid)
                    .map(|(c, _)| *c)
                    .collect(),
            )
        }
        fn is_helper(&self, pid: u32) -> bool {
            self.0.get(&pid).is_some_and(|p| p.3)
        }
        fn line(&self, pid: u32, uid: u32) -> Option<Line> {
            assert_eq!(self.0[&pid].1.1, uid);
            self.1.iter().find(|t| t.0 == pid)?.2
        }
    }

    const OWN: (u32, u32) = (LOGIN, LOGIN);
    const SUID: (u32, u32) = (LOGIN, 0);

    /// 10 login shell, 30 `tt`, 40 sudo or su at its prompt.
    fn waiting(asked: Offer<'_>) -> Table {
        let mut t = Table(HashMap::new(), Vec::new());
        t.set(10, 1, OWN, "-bash", false);
        if asked.via == SwitchVia::Sudo {
            t.set(30, 10, OWN, "tt|sudo|-u|oracle", true);
            t.set(40, 30, (0, 0), "sudo|-p|prompt|-u|oracle|-v", false);
        } else {
            t.set(30, 10, OWN, "tt|su|oracle", true);
            t.set(
                40,
                30,
                SUID,
                "su|-|oracle|--session-command|exec /tmp/x tt-shell",
                false,
            );
        }
        t
    }

    #[test]
    fn a_waiting_switch_gets_the_password_for_its_kind_and_target_once() {
        for asked in [SUDO, SU] {
            let t = waiting(asked);
            assert_eq!(t.check(asked), Ok((30, 7)));
            assert_eq!(
                check(&t, 10, 30, asked, Some((30, 7))),
                Err(Refusal::AlreadySent)
            );
            // The same PID, used again.
            assert!(check(&t, 10, 30, asked, Some((30, 6))).is_ok());
            let other = if asked == SUDO { SU } else { SUDO };
            let to = |target| Offer { target, ..asked };
            for wrong in [other, to("root"), to("")] {
                assert_eq!(t.check(wrong), Err(Refusal::OtherSwitch), "{wrong:?}");
            }
        }
    }

    #[test]
    fn a_login_shell_in_a_login_shell_is_still_the_login_users() {
        let mut t = waiting(SUDO);
        t.set(20, 10, OWN, "bash", false);
        t.set(30, 20, OWN, "tt|sudo|-u|oracle", true);
        assert!(t.check(SUDO).is_ok());
    }

    #[test]
    fn nothing_once_the_target_can_run_anything() {
        // sudo starts the shell, or its question before; su has started the shell.
        for args in [
            "sudo|-n|-i|-u|oracle|--|/tmp/x|tt-shell",
            "sudo|-n|-u|oracle|-l|/bin/sh|-c|x",
            "tt|sudo|-u|oracle",
        ] {
            let mut t = waiting(SUDO);
            t.set(40, 30, (0, 0), args, false);
            assert_eq!(t.kind(SUDO), SessionErrorKind::NoPrompt, "{args}");
        }
        for asked in [SUDO, SU] {
            let mut t = waiting(asked);
            t.set(50, 40, (TARGET, TARGET), "-bash", false);
            assert_eq!(t.kind(asked), SessionErrorKind::NoPrompt);
            let mut t = waiting(asked);
            t.0.remove(&40);
            assert_eq!(t.kind(asked), SessionErrorKind::NoPrompt);
            let mut t = waiting(asked);
            t.set(41, 30, OWN, "cat", false);
            assert_eq!(t.kind(asked), SessionErrorKind::NoPrompt);
        }
    }

    #[test]
    fn nothing_for_other_programs() {
        // The shell of the session itself reads without echo.
        let t = waiting(SUDO);
        assert_eq!(
            check(&t, 10, 10, SUDO, None).unwrap_err().error().kind,
            SessionErrorKind::NoPrompt
        );
        for (args, helper) in [
            ("tt|sudo|-u|oracle", false),
            ("bash", false),
            ("tt|view|--|sudo|-p|prompt|-u|oracle|-v", true),
        ] {
            let mut t = waiting(SUDO);
            t.set(30, 10, OWN, args, helper);
            assert_eq!(t.kind(SUDO), SessionErrorKind::NoPrompt, "{args}");
        }
        // A `sudo` of the user's own, and one that asks for somebody else than `tt` says.
        let mut t = waiting(SUDO);
        t.set(40, 30, OWN, "sudo|-p|prompt|-u|oracle|-v", false);
        assert_eq!(t.kind(SUDO), SessionErrorKind::Unverified);
        let mut t = waiting(SUDO);
        t.set(40, 30, (0, 0), "sudo|-p|prompt|-u|root|-v", false);
        assert_eq!(t.kind(SUDO), SessionErrorKind::Unverified);
        assert_eq!(
            t.kind(Offer {
                target: "root",
                ..SUDO
            }),
            SessionErrorKind::Unverified
        );
    }

    /// The same switch, called by `oracle` (or whoever `caller` is) in a shell of that user, to `web`.
    fn in_target_shell(via: SwitchVia, caller: (u32, u32)) -> Table {
        let mut t = waiting(SUDO);
        t.set(
            40,
            30,
            (0, 0),
            "sudo|-n|-i|-u|oracle|--|/tmp/x|tt-shell",
            false,
        );
        t.set(
            41,
            40,
            (0, 0),
            "sudo|-n|-i|-u|oracle|--|/tmp/x|tt-shell",
            false,
        );
        let target = (TARGET, TARGET);
        t.set(50, 41, target, "/tmp/x|tt-shell|--login-uid|1000", false);
        t.set(60, 50, target, "-bash", false);
        if via == SwitchVia::Sudo {
            t.set(70, 60, caller, "tt|sudo|-u|web", caller.0 == LOGIN);
            t.set(80, 70, (0, 0), "sudo|-p|prompt|-u|web|-v", false);
        } else {
            t.set(70, 60, caller, "tt|su|web", caller.0 == LOGIN);
            let su = "su|-|web|--session-command|exec /tmp/y tt-shell";
            t.set(80, 70, (caller.0, 0), su, false);
        }
        t
    }

    const FROM_TARGET: Offer<'_> = Offer {
        via: SwitchVia::Sudo,
        target: "web",
        asker: TARGET,
        to_login: false,
    };

    #[test]
    fn in_the_shell_of_another_user_kind_target_and_asker_must_match() {
        let target = (TARGET, TARGET);
        for via in [SwitchVia::Sudo, SwitchVia::Su] {
            let offer = Offer { via, ..FROM_TARGET };
            let t = in_target_shell(via, target);
            let ask = |o| check(&t, 10, 70, o, None);
            assert_eq!(ask(offer), Ok((70, 7)));
            assert_eq!(
                check(&t, 10, 70, offer, Some((70, 7))),
                Err(Refusal::AlreadySent)
            );
            let to = Offer {
                target: "root",
                ..offer
            };
            let other = if via == SwitchVia::Su {
                SwitchVia::Sudo
            } else {
                SwitchVia::Su
            };
            for wrong in [
                to,
                Offer {
                    via: other,
                    ..offer
                },
            ] {
                assert_eq!(ask(wrong), Err(Refusal::OtherSwitch));
            }
            // Below another session, or accepted already.
            assert!(check(&t, 11, 70, offer, None).is_err());
            let mut t = in_target_shell(via, target);
            t.set(90, 80, (0, 0), "x", false);
            assert!(matches!(
                check(&t, 10, 70, offer, None),
                Err(Refusal::NoPrompt(_))
            ));
            // Not a sudo or su with the rights of root.
            let mut t = in_target_shell(via, target);
            let args = t.0[&80].2.join("|");
            t.set(80, 70, target, &args, false);
            assert!(matches!(
                check(&t, 10, 70, offer, None),
                Err(Refusal::Unverified(_))
            ));
            // The target's shell itself reads.
            assert!(matches!(
                check(&t, 10, 60, offer, None),
                Err(Refusal::NoPrompt(_))
            ));
        }
    }

    #[test]
    fn no_password_of_the_login_user_in_the_shell_of_another_user() {
        let of_login = Offer {
            asker: LOGIN,
            ..FROM_TARGET
        };
        // The login user's own password for the sudo of the target.
        let t = in_target_shell(SwitchVia::Sudo, (TARGET, TARGET));
        assert_eq!(check(&t, 10, 70, of_login, None), Err(Refusal::OtherAsker));
        // Back to the login user, below the shell of the target.
        let t = in_target_shell(SwitchVia::Sudo, OWN);
        let r = check(&t, 10, 70, of_login, None);
        assert!(matches!(r, Err(Refusal::Unverified(_))), "{r:?}");
        let t = in_target_shell(SwitchVia::Su, (TARGET, TARGET));
        let to_login = Offer {
            via: SwitchVia::Su,
            to_login: true,
            ..FROM_TARGET
        };
        let r = check(&t, 10, 70, to_login, None);
        assert!(matches!(r, Err(Refusal::Unverified(_))), "{r:?}");
        // The other way round: the target's password in the login shell.
        let of_target = Offer {
            asker: TARGET,
            ..SUDO
        };
        assert_eq!(waiting(SUDO).check(of_target), Err(Refusal::OtherAsker));
        // A process of the login user must be our program there, too.
        let mut t = in_target_shell(SwitchVia::Su, OWN);
        let su = Offer {
            via: SwitchVia::Su,
            ..FROM_TARGET
        };
        assert!(check(&t, 10, 70, su, None).is_ok());
        t.set(70, 60, OWN, "tt|su|web", false);
        assert!(check(&t, 10, 70, su, None).is_err());
    }

    #[test]
    fn the_reader_is_found_through_the_terminals_of_sudo() {
        let mut t = in_target_shell(SwitchVia::Su, (TARGET, TARGET));
        // The session's own terminal reads the password: nobody else is asked.
        assert_eq!(reader(&t, Line::Quiet, 70), Ok(70));
        assert_eq!(reader(&t, Line::Shown, 70), Err(NO_PROMPT));
        // Nobody answers for the terminal inside.
        t.1 = vec![(50, 70, None)];
        let r = reader(&t, Line::Raw, 30);
        assert!(matches!(r, Err(Refusal::Unverified(_))), "{r:?}");
        t.1 = vec![(50, 70, Some(Line::Quiet))];
        assert_eq!(reader(&t, Line::Raw, 30), Ok(70));
        // A line that is shown, a shell with line editing.
        for (front, line) in [(70, Line::Shown), (60, Line::Raw), (30, Line::Raw)] {
            t.1 = vec![(50, front, Some(line))];
            assert_eq!(reader(&t, Line::Raw, 30), Err(NO_PROMPT), "{line:?}");
        }
        // A third user behind another sudo.
        let web = (1002, 1002);
        t.set(70, 60, (TARGET, TARGET), "tt|sudo|-u|web", false);
        t.set(
            80,
            70,
            (0, 0),
            "sudo|-n|-i|-u|web|--|/tmp/y|tt-shell",
            false,
        );
        t.set(85, 80, web, "/tmp/y|tt-shell|--login-uid|1000", false);
        t.1 = vec![(50, 70, Some(Line::Raw)), (85, 99, Some(Line::Quiet))];
        assert_eq!(reader(&t, Line::Raw, 30), Ok(99));
        // Terminals that lead in a circle.
        t.1 = vec![(50, 70, Some(Line::Raw)), (85, 30, Some(Line::Raw))];
        assert_eq!(reader(&t, Line::Raw, 30), Err(NO_PROMPT));
        // Another program in front, and one that only looks like ours.
        t.set(30, 10, OWN, "vim", false);
        assert_eq!(reader(&t, Line::Raw, 30), Err(NO_PROMPT));
        t.set(30, 10, OWN, "tt|sudo", false);
        assert_eq!(reader(&t, Line::Raw, 30), Err(NO_PROMPT));
    }

    #[test]
    fn proc_files_are_read() {
        let mut stat = "42 (a) (b) S 10 42 42 34816 50 4194304".to_owned();
        for n in 10..=30 {
            stat.push_str(&format!(" {}", n * 100));
        }
        assert_eq!(parse_stat(&stat), Some((10, Some(50), 2200)));
        let none = stat.replace(" 34816 50 ", " 0 -1 ");
        assert_eq!(parse_stat(&none), Some((10, None, 2200)));
        assert_eq!(parse_stat("42 (x) S 10"), None);
        assert_eq!(
            parse_users("Name:\tsu\nUid:\t1000\t0\t0\t0\nGid:\t5\t5\t5\t5\n"),
            Some((1000, 0))
        );
        assert_eq!(parse_users("Name:\tsu\n"), None);
        // This process: consistent with what the standard library says.
        let p = Proc { on_disk: None };
        let own = p.process(std::process::id()).unwrap();
        assert_eq!(own.parent, std::os::unix::process::parent_id());
        assert_eq!(own.users, (p.own_user(), p.own_user()));
        assert!(p.is_helper(std::process::id()));
        assert!(!p.is_helper(own.parent));
        assert_eq!(
            p.args(std::process::id()).unwrap(),
            std::env::args().collect::<Vec<_>>()
        );
    }
}
