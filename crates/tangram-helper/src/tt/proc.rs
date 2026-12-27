//! Processes, signals and folders of `tt sudo` / `tt su` (Linux: `/proc`, `sigtimedwait`, `pidfd`).
//!
//! Both waiting processes (`tt sudo` and `tt-shell`) keep their signals blocked and take them with
//! `sigtimedwait`: they sleep until a child changes or a signal arrives, without polling and without handlers.

use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus};
use std::time::{Duration, Instant, SystemTime};

use tangram_proto::switch::SwitchVia;

use super::unix::euid;

// ----- /proc -------------------------------------------------------------------------------------------------

/// State letter and parent from the text of `/proc/<pid>/stat` (the name in parentheses may contain anything).
fn parse_stat(stat: &str) -> Option<(char, u32)> {
    let mut f = stat.get(stat.rfind(')')? + 1..)?.split_whitespace();
    Some((f.next()?.chars().next()?, f.next()?.parse().ok()?))
}

fn stat_of(pid: u32) -> Option<(char, u32)> {
    parse_stat(&std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
}

/// The ancestors of `pid`, itself first, without PID 1.
fn ancestors(pid: u32) -> impl Iterator<Item = u32> {
    // Nested switches add about five processes each; the limit only stops a table that changes meanwhile.
    std::iter::successors(Some(pid), |p| stat_of(*p).map(|s| s.1).filter(|p| *p > 1)).take(1024)
}

/// Whether `pid` is `ancestor` or runs below it.
pub(crate) fn descends(pid: u32, ancestor: u32) -> bool {
    ancestor > 1 && ancestors(pid).any(|p| p == ancestor)
}

/// The outermost sudo or su between `ancestor` and `pid`. Only names the way to the user: whoever may run processes
/// there can also give them these names.
pub(crate) fn outermost_switch(pid: u32, ancestor: u32) -> Option<SwitchVia> {
    ancestors(pid)
        .take_while(|p| *p != ancestor)
        .filter_map(|p| {
            let name = std::fs::read(format!("/proc/{p}/comm")).ok()?;
            match name.trim_ascii_end() {
                b"sudo" => Some(SwitchVia::Sudo),
                b"su" => Some(SwitchVia::Su),
                _ => None,
            }
        })
        .last()
}

/// Whether this process runs in a durable session: below the session daemon.
pub(crate) fn in_durable_session() -> bool {
    ancestors(std::process::id()).skip(1).any(|p| {
        std::fs::read(format!("/proc/{p}/cmdline"))
            .is_ok_and(|c| c.split(|&b| b == 0).nth(1) == Some(b"session-daemon"))
    })
}

/// Whether `pid` is there and no zombie.
pub(crate) fn runs(pid: u32) -> bool {
    stat_of(pid).is_some_and(|(state, _)| !matches!(state, 'Z' | 'X'))
}

/// Whether processes of other users can be seen (no `hidepid`). `bridge` needs that for its check.
pub(crate) fn others_visible() -> bool {
    stat_of(1).is_some()
}

// ----- signals and waiting -------------------------------------------------------------------------------------

/// The signals of a waiting process, blocked in this and all later threads.
pub(crate) struct Signals {
    set: libc::sigset_t,
    /// The mask the programs started from here get back.
    before: libc::sigset_t,
}

impl Signals {
    /// Blocks them. Call it before the first thread starts.
    pub(crate) fn block() -> io::Result<Self> {
        // SAFETY: plain calls with valid, initialised sets. An ignored SIGCHLD (inherited) would reap children
        // before they are waited for.
        unsafe {
            let mut set: libc::sigset_t = std::mem::zeroed();
            let mut before: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            for s in [
                libc::SIGCHLD,
                libc::SIGCONT,
                libc::SIGHUP,
                libc::SIGTERM,
                // The terminal sends these to the whole group; they are for the program in front.
                libc::SIGINT,
                libc::SIGQUIT,
                // Writing the marker and handing the terminal over also work from the background.
                libc::SIGTTOU,
            ] {
                libc::sigaddset(&mut set, s);
            }
            libc::signal(libc::SIGCHLD, libc::SIG_DFL);
            let rc = libc::pthread_sigmask(libc::SIG_BLOCK, &set, &mut before);
            if rc != 0 {
                return Err(io::Error::from_raw_os_error(rc));
            }
            Ok(Self { set, before })
        }
    }

    /// A command that starts with the signal mask from before.
    pub(crate) fn command(&self, program: impl AsRef<std::ffi::OsStr>) -> Command {
        let mut cmd = Command::new(program);
        self.restore_in(&mut cmd);
        cmd
    }

    /// Gives `cmd` the signal mask from before.
    pub(crate) fn restore_in(&self, cmd: &mut Command) {
        let before = self.before;
        // SAFETY: pthread_sigmask is async-signal-safe; `before` is a copy owned by the closure.
        unsafe {
            cmd.pre_exec(move || {
                match libc::pthread_sigmask(libc::SIG_SETMASK, &before, std::ptr::null_mut()) {
                    0 => Ok(()),
                    e => Err(io::Error::from_raw_os_error(e)),
                }
            });
        }
    }

    /// The next signal; `None` after `limit` (or when the wait was interrupted).
    fn next(&self, limit: Option<Duration>) -> Option<libc::c_int> {
        let ts = limit.map(|d| libc::timespec {
            tv_sec: d.as_secs() as _,
            tv_nsec: d.subsec_nanos() as _,
        });
        let ts = ts.as_ref().map_or(std::ptr::null(), std::ptr::from_ref);
        // SAFETY: a valid set; the timeout is null (wait for ever) or points to a live value.
        let sig = unsafe { libc::sigtimedwait(&self.set, std::ptr::null_mut(), ts) };
        (sig > 0).then_some(sig)
    }
}

/// Which of the two waiting processes this is.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    /// `tt sudo`: the child is sudo or su, in the same process group.
    Front,
    /// `tt-shell`: the child is the shell of the target user, usually in a group of its own.
    Shell {
        /// PID of `tt sudo` / `tt su`.
        switch: u32,
    },
}

impl Role {
    /// How long the child may take to end after a hangup. `Front` waits longer, so that `tt-shell` cleans up first.
    fn grace(self) -> Duration {
        match self {
            Role::Front => Duration::from_secs(5),
            Role::Shell { .. } => Duration::from_secs(3),
        }
    }
}

fn kill(pid: libc::pid_t, sig: libc::c_int) {
    // SAFETY: plain signal; the caller's child, not reaped yet, so the PID is still its own.
    unsafe { libc::kill(pid, sig) };
}

/// Waits for `child`. SIGHUP and SIGTERM end it; when it stops (`suspend`), this process gives the terminal back and
/// stops too, so that whoever waits for it sees it, and later wakes the child. `None`: the child did not end in
/// time (only [`Role::Front`]; a shell is killed then).
pub(crate) fn supervise(child: &mut Child, role: Role, signals: &Signals) -> Option<ExitStatus> {
    supervise_with(child, role, signals, || {})
}

/// [`supervise`] calling `ending` when this process was asked to end (SIGHUP, SIGTERM), before it waits for the
/// child: `su` kills its command 2 s after such a signal, sooner than the child may take.
pub(crate) fn supervise_with(
    child: &mut Child,
    role: Role,
    signals: &Signals,
    ending: impl Fn(),
) -> Option<ExitStatus> {
    let pid = libc::pid_t::try_from(child.id()).ok()?;
    let mut until: Option<Instant> = None;
    loop {
        match child.try_wait() {
            Ok(Some(st)) => return Some(st),
            Ok(None) => {}
            Err(_) => return None,
        }
        if stopped(pid) {
            if until.is_some() || !stop_reaches_someone() {
                kill(pid, libc::SIGCONT);
            } else {
                suspend(pid, role);
            }
            continue;
        }
        let left = until.map(|u| u.saturating_duration_since(Instant::now()));
        if left == Some(Duration::ZERO) {
            if role == Role::Front {
                return None;
            }
            kill(pid, libc::SIGKILL);
            return child.wait().ok();
        }
        match signals.next(left) {
            Some(sig @ (libc::SIGHUP | libc::SIGTERM)) => {
                ending();
                if let Role::Shell { switch } = role
                    && !descends(std::process::id(), switch)
                {
                    end_at_once(pid);
                    return child.wait().ok();
                }
                // Interactive shells ignore SIGTERM. A stopped child has to run to see the signal.
                let sig = if matches!(role, Role::Shell { .. }) {
                    libc::SIGHUP
                } else {
                    sig
                };
                kill(pid, sig);
                kill(pid, libc::SIGCONT);
                until = until.or(Some(Instant::now() + role.grace()));
            }
            Some(libc::SIGCONT) if matches!(role, Role::Shell { .. }) => wake(pid),
            _ => {}
        }
    }
}

/// Ends the target shell when `tt sudo` / `tt su` is gone. The shell behind has the terminal already: a shell that
/// ends by itself would take it back for a moment and change its settings, and the shell behind would be left
/// without echo. So it is killed, and its jobs get the hangup from here.
fn end_at_once(shell: libc::pid_t) {
    // SAFETY: plain calls without preconditions.
    let (own, group) = unsafe { (libc::getpgrp(), libc::getpgid(shell)) };
    let mut jobs: Vec<libc::pid_t> = std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok())
        .filter(|p| stat_of(*p).is_some_and(|(_, parent)| i64::from(parent) == i64::from(shell)))
        .filter_map(|p| libc::pid_t::try_from(p).ok())
        // SAFETY: as above.
        .map(|p| unsafe { libc::getpgid(p) })
        .filter(|g| *g > 1 && *g != own && *g != group)
        .collect();
    jobs.sort_unstable();
    jobs.dedup();
    kill(shell, libc::SIGKILL);
    for g in jobs {
        // SAFETY: plain signals to groups of processes started by the shell.
        unsafe {
            libc::killpg(g, libc::SIGHUP);
            libc::killpg(g, libc::SIGCONT);
        }
    }
}

/// Whether the child reported a stop and is still stopped a moment later: after `fg` the whole group is woken, and
/// this process may run before the child does.
fn stopped(pid: libc::pid_t) -> bool {
    // SAFETY: an all-zero siginfo is valid; only stop reports of the own child are taken, it stays waitable.
    let seen = unsafe {
        let mut info: libc::siginfo_t = std::mem::zeroed();
        let flags = libc::WSTOPPED | libc::WNOHANG;
        libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, flags) == 0 && info.si_pid() == pid
    };
    if !seen {
        return false;
    }
    std::thread::sleep(Duration::from_millis(20));
    u32::try_from(pid)
        .ok()
        .and_then(stat_of)
        .is_some_and(|(state, _)| state == 'T')
}

/// Whether someone in this terminal session waits for this process; else stopping would block the terminal for good.
fn stop_reaches_someone() -> bool {
    // SAFETY: plain calls without preconditions.
    unsafe { libc::getsid(libc::getppid()) == libc::getsid(0) }
}

fn suspend(pid: libc::pid_t, role: Role) {
    if matches!(role, Role::Shell { .. }) {
        // SAFETY: plain calls on the own terminal; SIGTTOU is blocked.
        unsafe {
            let own = libc::getpgrp();
            if libc::tcgetpgrp(0) != own {
                libc::tcsetpgrp(0, own);
            }
        }
    }
    // SAFETY: stops this process here until someone continues it.
    unsafe { libc::raise(libc::SIGSTOP) };
    match role {
        Role::Shell { .. } => wake(pid),
        Role::Front => kill(pid, libc::SIGCONT),
    }
}

/// Continues the shell; in the foreground it gets the terminal first.
fn wake(pid: libc::pid_t) {
    // SAFETY: plain calls on the own terminal and the own child, which is not reaped yet.
    unsafe {
        let own = libc::getpgrp();
        let group = libc::getpgid(pid);
        if group > 0 && group != own {
            if libc::tcgetpgrp(0) == own {
                libc::tcsetpgrp(0, group);
            }
            libc::killpg(group, libc::SIGCONT);
        }
    }
    kill(pid, libc::SIGCONT);
}

/// The exit code to pass on (128 + signal like a shell; 129 when it is not known).
pub(crate) fn exit_code(st: Option<ExitStatus>) -> u8 {
    st.and_then(|s| s.code().or_else(|| s.signal().map(|n| 128 + n)))
        .and_then(|c| u8::try_from(c).ok())
        .unwrap_or(129)
}

/// Makes this process get SIGTERM when `pid` ends, however it ends. An error: `pid` is not an ancestor (any more).
///
/// A process of its own watches, not a thread: a target shell that was suspended has stopped this process, and
/// whoever could wake it (`tt sudo`) may not send it signals. Call it before the first thread starts.
pub(crate) fn end_with(pid: u32) -> io::Result<()> {
    // First the descriptor, then the check: a PID used again is no ancestor.
    // SAFETY: plain system call; a new descriptor (close-on-exec by definition) or an error.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as libc::pid_t, 0) };
    let fd = libc::c_int::try_from(fd).ok().filter(|fd| *fd >= 0);
    // SAFETY: a descriptor just opened and owned by nobody else.
    let fd = fd.map(|fd| unsafe { OwnedFd::from_raw_fd(fd) });
    let own = std::process::id();
    if !descends(own, pid) {
        return Err(io::ErrorKind::NotFound.into());
    }
    // Its other end closes with this process, also when that is killed.
    let (alive, keep) = io::pipe()?;
    // SAFETY: this process has one thread only, so the copy may do anything; it never returns from here.
    match unsafe { libc::fork() } {
        -1 => Err(io::Error::last_os_error()),
        0 => {
            drop(keep);
            watch(pid, own, fd.as_ref(), &alive);
            // SAFETY: ends the copy without running anything of the original.
            unsafe { libc::_exit(0) }
        }
        _ => {
            // Open until this process ends.
            std::mem::forget(keep);
            Ok(())
        }
    }
}

/// The watching process: waits for the end of `pid`, then ends `helper` (its parent).
fn watch(pid: u32, helper: u32, fd: Option<&OwnedFd>, alive: &io::PipeReader) {
    // SAFETY: plain calls. A group of its own: signals and stops of the group of `helper` do not reach it. Without
    // the terminal it holds nothing open.
    unsafe {
        libc::setpgid(0, 0);
        for n in 0..=2 {
            libc::close(n);
        }
    }
    let mut p = [
        libc::pollfd {
            fd: alive.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        },
        libc::pollfd {
            // Negative ones are ignored.
            fd: fd.map_or(-1, AsRawFd::as_raw_fd),
            events: libc::POLLIN,
            revents: 0,
        },
    ];
    // Kernel before 5.3: without its parent, the chain up to `pid` is cut.
    let limit = if fd.is_some() { -1 } else { 1000 };
    loop {
        // SAFETY: two valid pollfds.
        let n = unsafe { libc::poll(p.as_mut_ptr(), 2, limit) };
        if n > 0 && p[0].revents != 0 {
            return;
        }
        if (n > 0 && p[1].revents != 0) || (n == 0 && !descends(helper, pid)) {
            break;
        }
    }
    // SAFETY: plain call.
    let parent = unsafe { libc::getppid() };
    if u32::try_from(parent) == Ok(helper) {
        kill(parent, libc::SIGTERM);
        kill(parent, libc::SIGCONT);
    }
}

/// Who gets the terminal when `tt sudo` / `tt su` was killed: the shell behind it.
///
/// That shell takes the terminal at once, but a job of the target shell may take it back while it ends. The shell
/// behind would read an end of file then, and end too.
pub(crate) struct ShellBehind(Option<libc::pid_t>);

impl ShellBehind {
    /// `switch`: the PID of `tt sudo` / `tt su`. Nobody if sudo made a terminal of its own.
    pub(crate) fn of(switch: u32) -> Self {
        // SAFETY: plain calls without preconditions.
        let (own, session) = unsafe { (libc::getpgrp(), libc::getsid(0)) };
        Self(
            ancestors(switch)
                .filter_map(|p| libc::pid_t::try_from(p).ok())
                // SAFETY: as above.
                .take_while(|p| unsafe { libc::getsid(*p) } == session)
                // SAFETY: as above.
                .map(|p| unsafe { libc::getpgid(p) })
                .find(|g| *g > 0 && *g != own),
        )
    }

    /// After the end of the target shell `shell`: gives the terminal back if that shell took it along.
    pub(crate) fn give_back(&self, switch: u32, shell: u32) {
        let Some(group) = self.0 else { return };
        if descends(std::process::id(), switch) {
            // Not killed: the shell behind takes the terminal when `tt` ends.
            return;
        }
        // SAFETY: plain calls on the own terminal; SIGTTOU is blocked. Fails for a group that is gone.
        unsafe {
            let front = libc::tcgetpgrp(0);
            if front == libc::getpgrp() || u32::try_from(front) == Ok(shell) {
                libc::tcsetpgrp(0, group);
            }
        }
    }
}

/// Settings of the terminal on standard input, to undo what a killed program left (sudo keeps it raw meanwhile).
pub(crate) struct TerminalState(Option<libc::termios>);

impl TerminalState {
    pub(crate) fn save() -> Self {
        // SAFETY: an all-zero termios is a valid out-parameter.
        unsafe {
            let mut t: libc::termios = std::mem::zeroed();
            Self((libc::tcgetattr(0, &mut t) == 0).then_some(t))
        }
    }

    pub(crate) fn restore(&self) {
        if let Some(t) = &self.0 {
            // SAFETY: settings read by `tcgetattr`; SIGTTOU is blocked.
            unsafe { libc::tcsetattr(0, libc::TCSANOW, t) };
        }
    }
}

// ----- folders --------------------------------------------------------------------------------------------------

/// `bytes` random bytes as hex.
pub(crate) fn random_hex(bytes: usize) -> io::Result<String> {
    let mut b = vec![0u8; bytes];
    File::open("/dev/urandom")?.read_exact(&mut b)?;
    let s = tangram_base::hex::encode(&b);
    b.fill(0);
    Ok(s)
}

/// A folder of this process with an unpredictable name, removed on drop. A lock on the folder itself says that its
/// owner lives: it ends with the process, however that ends, and systemd-tmpfiles leaves locked folders alone.
pub(crate) struct OwnDir {
    path: PathBuf,
    _lock: File,
}

/// Younger folders are never swept: their owner may not have locked them yet.
const SWEEP_AGE: Duration = Duration::from_secs(5);

/// Opens a folder of this user (no link) and locks it; `None`: someone holds the lock or it is not ours.
fn lock_dir(path: &Path) -> Option<File> {
    let f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
        .ok()?;
    if f.metadata().ok()?.uid() != euid() {
        return None;
    }
    // SAFETY: plain call on an open descriptor.
    (unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0).then_some(f)
}

impl OwnDir {
    /// `<base>/<prefix><16 hex digits>`: others may enter it, but not list it.
    pub(crate) fn create(base: &str, prefix: &str) -> io::Result<Self> {
        let path = Path::new(base).join(format!("{prefix}{}", random_hex(8)?));
        std::fs::DirBuilder::new().mode(0o700).create(&path)?;
        let Some(lock) = lock_dir(&path) else {
            let _ = std::fs::remove_dir(&path);
            return Err(io::Error::other("cannot be locked"));
        };
        let dir = Self { path, _lock: lock };
        std::fs::set_permissions(&dir.path, std::fs::Permissions::from_mode(0o711))?;
        Ok(dir)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for OwnDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Removes the folders `<base>/<prefix>*` of this user whose owner was killed.
pub(crate) fn sweep(base: &str, prefix: &str) {
    let Ok(entries) = std::fs::read_dir(base) else {
        return;
    };
    for e in entries.flatten() {
        if !e.file_name().to_string_lossy().starts_with(prefix) {
            continue;
        }
        let Some(lock) = lock_dir(&e.path()) else {
            continue;
        };
        let old = lock
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| SystemTime::now().duration_since(t).unwrap_or_default() >= SWEEP_AGE);
        if old {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn the_name_in_stat_may_contain_anything() {
        assert_eq!(parse_stat("12 (a) S 7 12 0"), Some(('S', 7)));
        assert_eq!(parse_stat("12 (x) R 1 (y) T 34 1"), Some(('T', 34)));
        assert_eq!(parse_stat("12 (x"), None);
        assert_eq!(parse_stat(""), None);
    }

    #[test]
    fn a_child_descends_from_this_process_and_not_the_other_way_round() {
        let mut c = Command::new("sleep").arg("30").spawn().unwrap();
        let own = std::process::id();
        assert!(descends(c.id(), own));
        assert!(descends(own, own));
        assert!(!descends(own, c.id()));
        // PID 1 is everybody's ancestor: it proves nothing.
        assert!(!descends(own, 1));
        assert!(!descends(own, 0));
        c.kill().unwrap();
        c.wait().unwrap();
        assert!(end_with(c.id()).is_err());
    }

    #[test]
    fn only_folders_without_a_living_owner_are_swept() {
        let t = tangram_testutil::TestDir::new("tt-sweep");
        let base = t.path().to_str().unwrap();
        let alive = OwnDir::create(base, "x.").unwrap();
        assert_eq!(
            std::fs::metadata(alive.path()).unwrap().mode() & 0o777,
            0o711
        );
        let (dead, fresh, foreign) = (
            t.path().join("x.dead"),
            t.path().join("x.fresh"),
            t.path().join("y.dead"),
        );
        for d in [&dead, &fresh, &foreign] {
            std::fs::create_dir(d).unwrap();
            std::fs::write(d.join("f"), "x").unwrap();
        }
        let old = SystemTime::now() - Duration::from_secs(60);
        for d in [alive.path(), &dead, &foreign] {
            File::open(d).unwrap().set_modified(old).unwrap();
        }
        // A link is never followed.
        std::os::unix::fs::symlink(&foreign, t.path().join("x.link")).unwrap();
        sweep(base, "x.");
        assert!(alive.path().exists());
        assert!(!dead.exists());
        assert!(fresh.exists());
        assert!(foreign.join("f").exists());
        let p = alive.path().to_path_buf();
        drop(alive);
        assert!(!p.exists());
    }
}
