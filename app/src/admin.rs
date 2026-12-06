//! Shells as administrator: a local terminal block whose shell runs behind the elevated helper
//! (`tangram --admin-host`, crate `tangram-admin`).
//!
//! - [`AdminState`] is what the block header shows: the red chip and the states "Adminrechte nötig" (before a UAC
//!   prompt: after a restart of the program and after a declined prompt) and "wartet auf UAC".
//! - [`AdminStarter`] starts a session per (re)start of the terminal: a worker runs the UAC prompt and the
//!   handshake (they block), the terminal gets a backend at once. Input before the shell runs is dropped.
//! - Tangram already elevated: the block starts its shell directly (no helper, no prompt), [`needs_uac`].
//! - Other systems have no admin shells yet: the block says so and starts nothing ([`supported`]).

use std::sync::{Arc, Mutex, MutexGuard};

use tangram_i18n::{Text, t};

use crate::style::Tone;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Where an admin block stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    /// Nothing started: waits for a click or Enter (restored block, declined prompt).
    NeedsRights,
    /// The UAC prompt is open or the helper is connecting.
    // Set only by the Windows session worker; other systems never start an admin session.
    #[cfg_attr(not(windows), allow(dead_code))]
    Asking,
    /// The shell runs (behind the helper, or directly when Tangram itself is elevated).
    Running,
    /// The session ended or could not be set up (the terminal says why; Enter starts again).
    #[cfg_attr(not(windows), allow(dead_code))]
    Ended,
    /// Not available on this system.
    Unsupported,
}

/// The admin side of a terminal block, shared with the worker of its session.
pub(crate) struct AdminState {
    phase: Mutex<Phase>,
}

impl AdminState {
    pub(crate) fn new(phase: Phase) -> Arc<Self> {
        Arc::new(Self {
            phase: Mutex::new(phase),
        })
    }

    pub(crate) fn phase(&self) -> Phase {
        *lock(&self.phase)
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    fn set(&self, p: Phase) {
        *lock(&self.phase) = p;
    }

    /// The status chip of the header for this phase (`None`: the terminal's normal status).
    pub(crate) fn status_chip(&self) -> Option<(Text, Tone)> {
        match self.phase() {
            Phase::NeedsRights => Some((t::admin::needs_rights(), Tone::Warn)),
            Phase::Asking => Some((t::admin::asking(), Tone::Warn)),
            Phase::Running | Phase::Ended | Phase::Unsupported => None,
        }
    }
}

/// The red chip of every admin block.
pub(crate) fn chip() -> (Text, Tone) {
    (t::admin::chip(), Tone::Err)
}

/// Whether this system has admin shells.
pub(crate) const fn supported() -> bool {
    tangram_admin::supported()
}

/// Whether an admin shell needs the helper and a UAC prompt (`false`: Tangram already runs elevated and starts it
/// directly). Asked once per run.
#[cfg(windows)]
pub(crate) fn needs_uac() -> bool {
    static ELEVATED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    !*ELEVATED.get_or_init(tangram_admin::win::is_elevated)
}

#[cfg(not(windows))]
pub(crate) fn needs_uac() -> bool {
    false
}

#[cfg(windows)]
pub(crate) use win::AdminStarter;

#[cfg(windows)]
mod win {
    use std::io::{self, Read};
    use std::path::PathBuf;
    use std::sync::mpsc;
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::Duration;

    use tangram_admin::proto::StartSpec;
    use tangram_admin::win::server::{self, AdminError, Launch, Link, LinkEvent};
    use tangram_i18n::{Text, t};
    use tangram_term::{
        Backend, ChannelReader, CommandSpec, ExitStatus, Starter, TermError, TermSize, Waker,
    };

    use super::{AdminState, Phase, lock};

    /// Starts admin sessions of one block: one helper (and one UAC prompt) per start.
    pub(crate) struct AdminStarter {
        command: CommandSpec,
        /// The folder to try when the wanted one does not exist in the elevated session (profile or home).
        alt_cwd: Option<PathBuf>,
        state: Arc<AdminState>,
        waker: Waker,
    }

    impl AdminStarter {
        pub(crate) fn new(
            command: CommandSpec,
            alt_cwd: Option<PathBuf>,
            state: Arc<AdminState>,
            waker: Waker,
        ) -> Self {
            Self {
                command,
                alt_cwd,
                state,
                waker,
            }
        }
    }

    impl Starter for AdminStarter {
        fn start(&mut self, size: TermSize) -> Result<Arc<dyn Backend>, TermError> {
            let exe = std::env::current_exe().map_err(|e| TermError::Spawn(e.into()))?;
            let how = launch_mode();
            let (tx, rx) = mpsc::channel();
            let shared = Arc::new(Shared {
                link: Mutex::new(None),
                end: Mutex::new(None),
                ended: Condvar::new(),
                size: Mutex::new(size),
                killed: Mutex::new(false),
            });
            self.state.set(Phase::Asking);
            let job = Job {
                exe,
                how,
                spec: start_spec(&self.command, self.alt_cwd.as_ref()),
                program: self.command.program.to_string_lossy().into_owned(),
                shared: Arc::clone(&shared),
                state: Arc::clone(&self.state),
                waker: Arc::clone(&self.waker),
            };
            std::thread::Builder::new()
                .name("tangram-admin".into())
                .spawn(move || job.run(&tx))
                .map_err(|e| TermError::Spawn(e.into()))?;
            Ok(Arc::new(AdminBackend {
                shared,
                reader: Mutex::new(Some(ChannelReader::new(rx))),
            }))
        }

        fn command(&self) -> Option<&CommandSpec> {
            Some(&self.command)
        }
    }

    /// How the helper starts: after a UAC prompt owned by the focused Tangram window. Debug builds only:
    /// `TANGRAM_ADMIN_TEST=direct` starts it without elevation, `decline` acts as if the prompt was declined (GUI
    /// checks without a real prompt). Release builds have no such switch.
    fn launch_mode() -> Mode {
        #[cfg(debug_assertions)]
        match std::env::var("TANGRAM_ADMIN_TEST").as_deref() {
            Ok("direct") => return Mode::Launch(Launch::Direct),
            Ok("decline") => return Mode::Decline,
            _ => {}
        }
        Mode::Launch(Launch::Elevated {
            hwnd: own_foreground_window(),
        })
    }

    #[derive(Debug, Clone, Copy)]
    enum Mode {
        Launch(Launch),
        /// Debug builds: the prompt counts as declined.
        #[cfg_attr(not(debug_assertions), allow(dead_code))]
        Decline,
    }

    /// The foreground window if it is one of Tangram's (owner of the UAC prompt), else none.
    fn own_foreground_window() -> isize {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetForegroundWindow, GetWindowThreadProcessId,
        };
        // SAFETY: plain calls; the window is only used as the owner of the prompt.
        unsafe {
            let w = GetForegroundWindow();
            let mut pid = 0u32;
            if w.is_null()
                || GetWindowThreadProcessId(w, &mut pid) == 0
                || pid != std::process::id()
            {
                return 0;
            }
            w as isize
        }
    }

    fn os(s: &std::ffi::OsStr) -> String {
        s.to_string_lossy().into_owned()
    }

    /// The message `START` from the block's command (the size is filled in when it is sent).
    fn start_spec(c: &CommandSpec, alt_cwd: Option<&PathBuf>) -> StartSpec {
        StartSpec {
            program: os(&c.program),
            args: c.args.iter().map(|a| os(a)).collect(),
            cwd: c.cwd.as_ref().map(|d| os(d.as_os_str())),
            alt_cwd: alt_cwd.map(|d| os(d.as_os_str())),
            env: c.env.iter().map(|(k, v)| (os(k), os(v))).collect(),
            rows: 0,
            cols: 0,
        }
    }

    struct Shared {
        link: Mutex<Option<Arc<Link>>>,
        end: Mutex<Option<ExitStatus>>,
        ended: Condvar,
        /// The latest size (sent with `START`, then on every change).
        size: Mutex<TermSize>,
        killed: Mutex<bool>,
    }

    impl Shared {
        fn link(&self) -> Option<Arc<Link>> {
            lock(&self.link).clone()
        }

        fn finish(&self, status: ExitStatus) {
            *lock(&self.end) = Some(status);
            self.ended.notify_all();
        }
    }

    /// One session, run on its own thread.
    struct Job {
        exe: PathBuf,
        how: Mode,
        spec: StartSpec,
        program: String,
        shared: Arc<Shared>,
        state: Arc<AdminState>,
        waker: Waker,
    }

    impl Job {
        fn run(self, tx: &mpsc::Sender<Vec<u8>>) {
            let status = self.session(tx);
            self.shared.finish(status);
            // Dropping `tx` (the caller's) ends the output; the terminal then asks for the status.
            (self.waker)();
        }

        fn session(&self, tx: &mpsc::Sender<Vec<u8>>) -> ExitStatus {
            let opened = match self.how {
                Mode::Decline => Err(AdminError::Declined),
                Mode::Launch(how) => server::open(&self.exe, how, || {
                    let size = *lock(&self.shared.size);
                    StartSpec {
                        rows: size.rows.max(1),
                        cols: size.cols.max(2),
                        ..self.spec.clone()
                    }
                }),
            };
            let link = match opened {
                Ok(l) => Arc::new(l),
                Err(e) => {
                    let declined = e == AdminError::Declined;
                    self.state.set(if declined {
                        Phase::NeedsRights
                    } else {
                        Phase::Ended
                    });
                    // Written into the terminal: stays in the language of this moment.
                    let line = failure_text(&e, &self.program).resolve();
                    return ExitStatus::exited(None).with_notice(line);
                }
            };
            *lock(&self.shared.link) = Some(Arc::clone(&link));
            self.state.set(Phase::Running);
            (self.waker)();
            if *lock(&self.shared.killed) {
                link.kill();
            }
            // The block may have changed its size during the prompt.
            let size = *lock(&self.shared.size);
            link.resize(size.rows.max(1), size.cols.max(2));
            let status = loop {
                match link.next_event() {
                    LinkEvent::Output(d) => {
                        if tx.send(d).is_err() {
                            link.kill();
                        }
                    }
                    LinkEvent::Exit(code) => {
                        break ExitStatus::exited(code.map(|c| c as i32));
                    }
                    LinkEvent::Lost => {
                        break ExitStatus::exited(None).with_notice(t::admin::lost().resolve());
                    }
                }
            };
            self.state.set(Phase::Ended);
            *lock(&self.shared.link) = None;
            status
        }
    }

    /// The line in the terminal when no admin shell came about.
    pub(super) fn failure_text(e: &AdminError, program: &str) -> Text {
        let reason = |r: Text| t::admin::launch_failed(r);
        match e {
            AdminError::Declined => t::admin::declined(),
            AdminError::Shell(why) => t::admin::shell_failed(Text::data(why.as_str()), program),
            AdminError::Launch(code) => reason(t::admin::reason_code(code)),
            AdminError::HelperEnded(Some(code)) => reason(t::admin::reason_ended_code(code)),
            AdminError::HelperEnded(None) | AdminError::Lost(_) => reason(t::admin::reason_ended()),
            AdminError::TimedOut => reason(t::admin::reason_timeout()),
            AdminError::Refused => reason(t::admin::reason_refused()),
            AdminError::Pipe(code) => reason(t::admin::reason_pipe(code)),
            AdminError::Random => reason(t::admin::reason_random()),
        }
    }

    /// The terminal's side of one admin session.
    struct AdminBackend {
        shared: Arc<Shared>,
        reader: Mutex<Option<ChannelReader>>,
    }

    impl Backend for AdminBackend {
        fn take_reader(&self) -> Result<Box<dyn Read + Send>, TermError> {
            match lock(&self.reader).take() {
                Some(r) => Ok(Box::new(r)),
                None => Err(TermError::Spawn(tangram_pty::PtyError::ReaderTaken)),
            }
        }

        fn write(&self, data: &[u8]) -> io::Result<()> {
            // Before the shell runs, input is dropped: nothing typed ahead lands in an admin shell.
            if let Some(link) = self.shared.link() {
                link.input(data);
            }
            Ok(())
        }

        fn resize(&self, size: TermSize) -> io::Result<()> {
            *lock(&self.shared.size) = size;
            if let Some(link) = self.shared.link() {
                link.resize(size.rows.max(1), size.cols.max(2));
            }
            Ok(())
        }

        fn wait_end(&self, timeout: Duration) -> Option<ExitStatus> {
            let g = lock(&self.shared.end);
            let (g, _) = self
                .shared
                .ended
                .wait_timeout_while(g, timeout, |e| e.is_none())
                .unwrap_or_else(|e| e.into_inner());
            g.clone()
        }

        fn kill(&self) {
            *lock(&self.shared.killed) = true;
            if let Some(link) = self.shared.link() {
                link.kill();
            }
        }

        fn process_id(&self) -> Option<u32> {
            self.shared.link().map(|l| l.shell_pid())
        }

        fn redraws_with_absolute_positions(&self) -> bool {
            // ConPTY, as for every local shell on Windows.
            true
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use tangram_i18n::Lang;

        #[test]
        fn the_start_message_carries_the_command_and_both_folders() {
            let mut c = CommandSpec::new("pwsh.exe");
            c.args = vec!["-NoLogo".into()];
            c.cwd = Some(PathBuf::from(r"Z:\share"));
            c.env = vec![("TANGRAM_X".into(), "1".into())];
            let s = start_spec(&c, Some(&PathBuf::from(r"C:\Users\me")));
            assert_eq!(s.program, "pwsh.exe");
            assert_eq!(s.args, ["-NoLogo"]);
            assert_eq!(s.cwd.as_deref(), Some(r"Z:\share"));
            assert_eq!(s.alt_cwd.as_deref(), Some(r"C:\Users\me"));
            assert_eq!(s.env, [("TANGRAM_X".to_owned(), "1".to_owned())]);
        }

        #[test]
        fn every_failure_has_its_own_line() {
            let all = [
                AdminError::Declined,
                AdminError::Shell("no such file".into()),
                AdminError::Launch(5),
                AdminError::HelperEnded(Some(4)),
                AdminError::HelperEnded(None),
                AdminError::TimedOut,
                AdminError::Refused,
                AdminError::Pipe(231),
                AdminError::Random,
            ];
            let lines: Vec<String> = all
                .iter()
                .map(|e| failure_text(e, "cmd.exe").resolve_in(Lang::De))
                .collect();
            assert!(lines[0].contains("UAC"), "{lines:?}");
            assert!(lines[1].contains("cmd.exe") && lines[1].contains("no such file"));
            assert!(lines[2].contains('5'));
            let unique: std::collections::BTreeSet<&String> = lines.iter().collect();
            assert_eq!(unique.len(), lines.len(), "{lines:?}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_states_before_a_shell_have_a_status_chip() {
        let s = AdminState::new(Phase::NeedsRights);
        assert!(s.status_chip().is_some());
        for p in [Phase::Running, Phase::Ended, Phase::Unsupported] {
            assert!(AdminState::new(p).status_chip().is_none());
        }
        assert!(AdminState::new(Phase::Asking).status_chip().is_some());
        assert!(matches!(chip().1, Tone::Err));
    }
}
