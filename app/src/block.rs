//! A terminal block of the app: the `tangram-term` session plus the UI state that belongs to it
//! (title, connection, resize throttling, wheel remainder).

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use tangram_config::{Config, ShellProfile, Theme};
use tangram_i18n::{Text, t};
use tangram_ssh::{ConnectionKey, ShellStatus};
use tangram_term::{CommandSpec, History, Palette, Rgb, TermOptions, TermSize, Terminal, Waker};

use crate::remote::{BlockStyle, SshSlot, SshStarter};

/// Delay after Enter before the first look for a started program, and the pause before the
/// second (and last) attempt for a slowly starting one.
const LOOKUP_DELAY: Duration = Duration::from_millis(300);
const LOOKUP_RETRY: Duration = Duration::from_millis(900);
const LOOKUP_TRIES: u8 = 2;

/// Minimum time between two PTY resizes while the user drags a divider.
const RESIZE_INTERVAL: Duration = Duration::from_millis(60);

/// How the local programs of terminal blocks (shells, WSL) start: in a pseudo-terminal, or in tests in memory,
/// where no process runs.
#[derive(Clone, Default)]
pub enum LocalStart {
    #[default]
    Pty,
    /// Every start gets a fresh [`tangram_term::TestBackend`]; each is recorded with its command.
    #[cfg(test)]
    Memory(MemoryStarts),
}

/// The in-memory starts of [`LocalStart::Memory`], oldest first.
#[cfg(test)]
pub type MemoryStarts = Arc<std::sync::Mutex<Vec<(CommandSpec, Arc<tangram_term::TestBackend>)>>>;

impl LocalStart {
    fn terminal(
        &self,
        command: &CommandSpec,
        size: TermSize,
        options: TermOptions,
        waker: Waker,
        history: &History,
    ) -> Result<Terminal, tangram_term::TermError> {
        match self {
            Self::Pty => {
                Terminal::spawn_with_history(command.clone(), size, options, waker, history)
            }
            #[cfg(test)]
            Self::Memory(starts) => Terminal::with_backend(
                MemoryStarter {
                    command: command.clone(),
                    starts: Arc::clone(starts),
                },
                size,
                options,
                waker,
                history,
            ),
        }
    }
}

#[cfg(test)]
struct MemoryStarter {
    command: CommandSpec,
    starts: MemoryStarts,
}

#[cfg(test)]
impl tangram_term::Starter for MemoryStarter {
    fn start(
        &mut self,
        _size: TermSize,
    ) -> Result<Arc<dyn tangram_term::Backend>, tangram_term::TermError> {
        let backend = tangram_term::TestBackend::new(false);
        crate::sync::lock(&self.starts).push((self.command.clone(), Arc::clone(&backend)));
        Ok(backend)
    }

    fn command(&self) -> Option<&CommandSpec> {
        Some(&self.command)
    }
}

/// Colour scheme of the configuration as terminal palette.
pub fn palette(theme: &Theme) -> Palette {
    let c = |c: tangram_config::Rgb| Rgb::new(c.r, c.g, c.b);
    Palette {
        foreground: c(theme.foreground),
        background: c(theme.background),
        cursor: c(theme.cursor),
        selection: c(theme.selection_background),
        ansi: theme.ansi.map(c),
    }
}

/// Terminal options from the configuration.
pub fn term_options(config: &Config) -> TermOptions {
    term_options_for(config, &BlockStyle::default())
}

/// Terminal options for a block with its own look (colour scheme of a connection; an unknown
/// name falls back to the configured scheme).
pub fn term_options_for(config: &Config, style: &BlockStyle) -> TermOptions {
    let t = &config.settings.terminal;
    let theme = config.theme_for(style.theme.as_deref());
    TermOptions {
        palette: palette(theme),
        scrollback: usize::try_from(t.scrollback_lines).unwrap_or(usize::MAX),
        allow_osc52_write: false,
        cursor_shape: match t.cursor_shape {
            tangram_config::CursorShape::Block => tangram_term::CursorShape::Block,
            tangram_config::CursorShape::Underline => tangram_term::CursorShape::Underline,
            tangram_config::CursorShape::Beam => tangram_term::CursorShape::Beam,
        },
        cursor_blinking: t.cursor_blink,
    }
}

/// The user's home folder (start folder of shells without their own).
pub fn home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    let var = "USERPROFILE";
    #[cfg(not(windows))]
    let var = "HOME";
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// The folder a new shell may start in, from a reported working directory (OSC 7, a saved
/// session): only a local path, judged by its text alone (on Windows also the stored target of
/// a junction or link in the path, `ipc::links`; never the target itself). So a
/// forged `\\server\share` in OSC 7 triggers no network access and cannot block the UI thread.
/// Network paths and anything `ipc::check_path` refuses give `None`: the shell then
/// starts in its own folder or the home folder, without asking. A local folder that does not
/// exist makes the start fail; the caller then starts again without it.
pub fn start_dir(cwd: &str, is_remote_drive: &dyn Fn(&str) -> bool) -> Option<PathBuf> {
    use crate::ipc::{PathKind, check_path, is_network};
    if check_path(cwd) != Ok(PathKind::Local) || is_network(cwd, is_remote_drive) {
        return None;
    }
    Some(PathBuf::from(cwd))
}

/// Where a new local shell starts, from a reported working directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartPlan {
    /// A local folder (not looked at on disk).
    Dir(PathBuf),
    /// A network folder (UNC path, network drive): the user is asked first, nothing touches it
    /// before. The path is in the normalized form for display and start.
    Ask(String),
    /// No usable folder: the profile's own folder or the home folder.
    Default,
}

/// The answer to the question of [`StartPlan::Ask`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartChoice {
    /// "Dort starten".
    There,
    /// "Im Home-Ordner starten".
    Home,
}

/// Decides, by the text of `cwd` alone (no disk access, no network access), where a shell
/// starts: a local folder at once, a network folder only after a question (the same rule as
/// the directory block, [`crate::ipc::needs_question`]: the text comes from OSC 7 or a saved
/// session, so it counts as reported by the shell), anything else in the default folder.
pub fn plan_start(cwd: Option<&str>, is_remote_drive: &dyn Fn(&str) -> bool) -> StartPlan {
    use crate::ipc::{Origin, is_network, needs_question, shell_dir};
    let Some(cwd) = cwd.filter(|c| !c.is_empty()) else {
        return StartPlan::Default;
    };
    if let Some(dir) = start_dir(cwd, is_remote_drive) {
        return StartPlan::Dir(dir);
    }
    match shell_dir(cwd) {
        Some(norm) if needs_question(Origin::ShellCwd, is_network(&norm, is_remote_drive)) => {
            StartPlan::Ask(norm)
        }
        _ => StartPlan::Default,
    }
}

/// What to do for a new shell: start (in `Some(folder)` or the default folder) or ask first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartDecision {
    Start(Option<PathBuf>),
    Ask(String),
}

/// [`plan_start`] with the answer so far: without one, a network folder asks; with one, it is
/// used (`There`) or dropped (`Home`). An answer never changes anything for other folders.
pub fn decide_start(
    cwd: Option<&str>,
    is_remote_drive: &dyn Fn(&str) -> bool,
    choice: Option<StartChoice>,
) -> StartDecision {
    match (plan_start(cwd, is_remote_drive), choice) {
        (StartPlan::Dir(d), _) => StartDecision::Start(Some(d)),
        (StartPlan::Default, _) | (StartPlan::Ask(_), Some(StartChoice::Home)) => {
            StartDecision::Start(None)
        }
        (StartPlan::Ask(p), Some(StartChoice::There)) => {
            StartDecision::Start(Some(PathBuf::from(p)))
        }
        (StartPlan::Ask(p), None) => StartDecision::Ask(p),
    }
}

/// What to start for a shell profile; `cwd` (e.g. from OSC 7) wins over the profile's folder
/// if [`start_dir`] accepts it (no disk access here).
pub fn command_for(
    profile: Option<&ShellProfile>,
    cwd: Option<&str>,
    is_remote_drive: &dyn Fn(&str) -> bool,
) -> CommandSpec {
    let mut spec = match profile {
        Some(p) => {
            let mut s = CommandSpec::new(&p.program);
            s.args = p.args.iter().map(Into::into).collect();
            s.env = p.env.iter().map(|(k, v)| (k.into(), v.into())).collect();
            s.cwd = p.cwd.clone();
            s
        }
        None => CommandSpec::default_shell(),
    };
    if let Some(dir) = cwd.and_then(|d| start_dir(d, is_remote_drive)) {
        spec.cwd = Some(dir);
    }
    if spec.cwd.is_none() {
        spec.cwd = home_dir();
    }
    spec
}

/// The SSH side of a block.
pub struct SshView {
    pub slot: Arc<SshSlot>,
    /// Connection name (alias or typed target).
    pub name: String,
    /// Working directory the remote shell reported (OSC 7), a path on the remote machine.
    /// Only kept here, never in the block's spec: switched to a local shell, the block must not
    /// start in it.
    pub cwd: Option<String>,
    /// A durable session runs the shell: its current state (replaced on every start).
    pub durable: Option<Arc<std::sync::Mutex<Option<Arc<crate::durable::Durable>>>>>,
    /// The shell runs as another user: the switch's state for the UI.
    pub run_as: Option<Arc<crate::run_as_term::TermAs>>,
}

/// What a block runs: shown as a chip in the header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockKind {
    Local,
    Wsl,
    Ssh,
}

impl BlockKind {
    /// Text of the chip.
    pub fn label(self) -> Text {
        match self {
            BlockKind::Local => t::block::local(),
            BlockKind::Wsl => t::closing::kind_wsl(),
            BlockKind::Ssh => t::closing::kind_ssh(),
        }
    }
}

impl BlockKind {
    /// Colour of the chip: the one place that maps a location to a chip tone (terminal blocks and
    /// the blocks of directories, files, system and processes).
    pub(crate) fn tone(self) -> crate::style::Tone {
        use crate::style::Tone;
        match self {
            BlockKind::Local => Tone::Local,
            BlockKind::Wsl => Tone::Wsl,
            BlockKind::Ssh => Tone::Ssh,
        }
    }
}

/// Kind of a local block from its command (`None` = SSH).
pub fn kind_of_command(command: Option<&CommandSpec>) -> BlockKind {
    let Some(c) = command else {
        return BlockKind::Ssh;
    };
    let name = std::path::Path::new(&c.program)
        .file_stem()
        .map(|s| s.to_string_lossy().to_ascii_lowercase());
    if name.as_deref() == Some("wsl") {
        BlockKind::Wsl
    } else {
        BlockKind::Local
    }
}

/// The distribution a `wsl.exe` command line names (`-d` / `--distribution`).
fn wsl_distro(args: &[std::ffi::OsString]) -> Option<String> {
    let at = args
        .iter()
        .position(|a| a == "-d" || a == "--distribution")?;
    args.get(at + 1).map(|d| d.to_string_lossy().into_owned())
}

/// State of a remote block's link (small symbol in the header).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkState {
    Connecting,
    /// A question waits for the user.
    Waiting,
    Connected,
    Disconnected,
}

/// One terminal block.
pub struct BlockView {
    /// `None` if the program could not be started (`error` says why).
    pub term: Option<Terminal>,
    pub error: Option<Text>,
    /// A restored sidebar command block that waits for Enter (not an error).
    pub waiting_for_enter: bool,
    /// The question before a shell starts in a network folder; nothing runs until
    /// it is answered.
    pub net_ask: Option<crate::netstart::NetStartAsk>,
    /// Local program (shell profile or WSL); `None` for SSH.
    command: Option<CommandSpec>,
    /// Name of the shell profile or the connection (`ssh: web`); header title until the
    /// program sets one.
    pub profile_name: String,
    /// Set for SSH blocks.
    pub ssh: Option<SshView>,
    /// Own colour scheme / font of the connection.
    pub style: BlockStyle,
    /// Title set by the application (OSC 0/2), empty = none.
    pub title: String,
    /// Command line of the program running in the shell (`ssh host`), empty = none. Looked
    /// up only after the user pressed Enter (or the title became a program path), cleared
    /// when the OS reports the program's end; never polled.
    pub program_line: String,
    /// A lookup is due at this time, with this many attempts left.
    lookup: Option<(Instant, u8)>,
    /// The program in `program_line` is watched for its end.
    watching: bool,
    /// Set by the watcher thread when the watched program ended.
    program_ended: Arc<AtomicBool>,
    last_resize: Instant,
    /// Size the throttle is waiting to apply.
    wanted: Option<TermSize>,
    /// Fractional mouse-wheel lines not yet scrolled.
    pub wheel_accum: f32,
    /// Visible line of the cursor in the last drawn frame (`None`: hidden or not drawn); bars
    /// over the block (helper question) keep clear of it.
    pub cursor_line: Option<usize>,
    /// A local shell as administrator: its state for the header.
    pub admin: Option<Arc<crate::admin::AdminState>>,
    /// The user clicked into an admin block that waits for its UAC prompt, or into a loaded block that
    /// waits to connect (applied after painting).
    pub admin_start: bool,
    /// A block of a loaded workspace or tab that connects (SSH, WSL) only after a click or Enter
    /// (`saved.rs`); nothing runs yet.
    pub connect_on_click: bool,
    /// What the block will be once it connects (header chip while nothing runs).
    pending_kind: Option<BlockKind>,
}

impl BlockView {
    /// Starts `command`, with `history` (restored text) above its output. A start error is kept
    /// and shown in the block (restart retries). `start`: in a pseudo-terminal, or in memory in tests.
    pub fn spawn_in(
        start: &LocalStart,
        command: CommandSpec,
        profile_name: String,
        size: TermSize,
        options: TermOptions,
        waker: Waker,
        history: &History,
    ) -> Self {
        let started = start.terminal(&command, size, options, waker, history);
        let (term, error) = match started {
            Ok(t) => (Some(t), None),
            Err(e) => (None, Some(start_error(&command, &e))),
        };
        let mut view = Self::empty(profile_name);
        view.term = term;
        view.error = error;
        view.command = Some(command);
        view
    }

    /// Opens a shell channel on an SSH connection (returns at once; the connection is built
    /// in the background).
    pub fn ssh(
        starter: SshStarter,
        size: TermSize,
        options: TermOptions,
        waker: Waker,
        history: &History,
    ) -> Self {
        let mut view = Self::empty(crate::remote::ssh_label(&starter.name));
        view.ssh = Some(SshView {
            slot: Arc::clone(&starter.slot),
            name: starter.name.clone(),
            cwd: None,
            durable: None,
            run_as: None,
        });
        match Terminal::with_backend(starter, size, options, waker, history) {
            Ok(t) => view.term = Some(t),
            Err(e) => view.error = Some(t::block::error_retry(e)),
        }
        view
    }

    /// An SSH block whose shell runs as a durable session; `slot` is the block's connection.
    pub fn ssh_durable(
        starter: crate::durable::DurableStarter,
        slot: Arc<SshSlot>,
        size: TermSize,
        options: TermOptions,
        waker: Waker,
        history: &History,
    ) -> Self {
        let mut view = Self::empty(crate::remote::ssh_label(&starter.cfg.name));
        view.ssh = Some(SshView {
            slot,
            name: starter.cfg.name.clone(),
            cwd: None,
            durable: Some(Arc::clone(&starter.current)),
            run_as: None,
        });
        match Terminal::with_backend(starter, size, options, waker, history) {
            Ok(t) => view.term = Some(t),
            Err(e) => view.error = Some(t::block::error_retry(e)),
        }
        view
    }

    /// An SSH block whose shell runs as another user; `durable`: the stages' durable state when they run
    /// as durable sessions.
    #[allow(clippy::too_many_arguments)]
    pub fn ssh_run_as(
        starter: crate::run_as_term::RunAsStarter,
        name: String,
        slot: Arc<SshSlot>,
        durable: Option<Arc<std::sync::Mutex<Option<Arc<crate::durable::Durable>>>>>,
        size: TermSize,
        options: TermOptions,
        waker: Waker,
        history: &History,
    ) -> Self {
        let mut view = Self::empty(crate::remote::ssh_label(&name));
        view.ssh = Some(SshView {
            slot,
            name,
            cwd: None,
            durable,
            run_as: Some(Arc::clone(&starter.term)),
        });
        match Terminal::with_backend(starter, size, options, waker, history) {
            Ok(t) => view.term = Some(t),
            Err(e) => view.error = Some(t::block::error_retry(e)),
        }
        view
    }

    /// A local shell as administrator behind the elevated helper (Windows): the UAC prompt opens now.
    #[cfg(windows)]
    pub fn admin(
        starter: crate::admin::AdminStarter,
        state: Arc<crate::admin::AdminState>,
        profile_name: String,
        size: TermSize,
        options: TermOptions,
        waker: Waker,
        history: &History,
    ) -> Self {
        use tangram_term::Starter;
        let mut view = Self::empty(profile_name);
        view.command = starter.command().cloned();
        view.admin = Some(state);
        match Terminal::with_backend(starter, size, options, waker, history) {
            Ok(t) => view.term = Some(t),
            Err(e) => view.error = Some(t::block::error_retry(e)),
        }
        view
    }

    /// An admin block that starts nothing yet: after a restart of the program it waits for a click or Enter
    /// before the UAC prompt; on a system without admin shells it only says so.
    pub fn admin_waiting(profile_name: String, command: CommandSpec) -> Self {
        use crate::admin::{AdminState, Phase};
        let (phase, text) = if crate::admin::supported() {
            (Phase::NeedsRights, t::admin::waiting())
        } else {
            (Phase::Unsupported, t::admin::unsupported())
        };
        let mut view = Self::failed(profile_name, text);
        view.command = Some(command);
        view.admin = Some(AdminState::new(phase));
        view
    }

    /// Whether this is an admin block that waits for the user before its UAC prompt.
    pub fn admin_needs_rights(&self) -> bool {
        self.admin
            .as_ref()
            .is_some_and(|a| a.phase() == crate::admin::Phase::NeedsRights)
    }

    /// The switch to another user of an SSH block (`None`: the login user).
    pub fn run_as(&self) -> Option<Arc<crate::run_as_term::TermAs>> {
        self.ssh.as_ref()?.run_as.clone()
    }

    /// The durable session state of an SSH block (`None`: a normal shell block).
    pub fn durable(&self) -> Option<Arc<crate::durable::Durable>> {
        let d = self.ssh.as_ref()?.durable.as_ref()?;
        crate::sync::lock(d).clone()
    }

    /// A block whose start failed before anything ran (e.g. an SSH target that cannot be
    /// resolved); `error` is shown, Enter tries again.
    pub fn failed(profile_name: String, error: Text) -> Self {
        let mut view = Self::empty(profile_name);
        view.error = Some(error);
        view
    }

    /// A block that asks whether the shell may start in the network folder `path` (no
    /// program runs, nothing touches the path before the answer).
    pub fn asking(profile_name: String, path: String) -> Self {
        let mut view = Self::empty(profile_name);
        view.net_ask = Some(crate::netstart::NetStartAsk::new(path));
        // Only a local shell asks; this makes the header chip say "Lokal" (nothing is run).
        view.command = Some(CommandSpec::default_shell());
        view
    }

    fn empty(profile_name: String) -> Self {
        Self {
            term: None,
            error: None,
            waiting_for_enter: false,
            net_ask: None,
            command: None,
            profile_name,
            ssh: None,
            style: BlockStyle::default(),
            title: String::new(),
            program_line: String::new(),
            lookup: None,
            watching: false,
            program_ended: Arc::new(AtomicBool::new(false)),
            last_resize: Instant::now(),
            wanted: None,
            wheel_accum: 0.0,
            cursor_line: None,
            admin: None,
            admin_start: false,
            connect_on_click: false,
            pending_kind: None,
        }
    }

    /// A block of a loaded workspace or tab that connects only after a click or Enter: nothing runs, the
    /// body says so, the header shows `kind`.
    pub fn waits_to_connect(profile_name: String, kind: BlockKind) -> Self {
        let mut view = Self::failed(profile_name, t::saved::connect_hint());
        view.connect_on_click = true;
        view.pending_kind = Some(kind);
        view
    }

    /// Whether the program runs (input is only sent then).
    pub fn is_running(&self) -> bool {
        self.term.as_ref().is_some_and(Terminal::is_running)
    }

    /// Local, WSL or SSH.
    pub fn kind(&self) -> BlockKind {
        if self.ssh.is_some() {
            BlockKind::Ssh
        } else if let Some(k) = self.pending_kind {
            k
        } else {
            kind_of_command(self.command.as_ref())
        }
    }

    /// The name the location tooltip adds to the kind: the SSH connection, or the WSL distribution
    /// (`-d` / `--distribution`) when the command names one.
    pub fn location_name(&self) -> Option<String> {
        if let Some(s) = &self.ssh {
            return Some(s.slot.key().name.clone());
        }
        if self.kind() != BlockKind::Wsl {
            return None;
        }
        wsl_distro(&self.command.as_ref()?.args)
    }

    /// The SSH connection of this block.
    pub fn connection(&self) -> Option<ConnectionKey> {
        self.ssh.as_ref().map(|s| s.slot.key())
    }

    /// Link state of an SSH block (`waiting`: its connection waits for an answer).
    pub fn link_state(&self, waiting: bool) -> Option<LinkState> {
        let ssh = self.ssh.as_ref()?;
        if !self.is_running() {
            return Some(LinkState::Disconnected);
        }
        // As another user: between the stages no channel is open, the block waits for the user.
        if let Some(t) = self.run_as()
            && t.state().waits_for_user()
        {
            return Some(LinkState::Waiting);
        }
        if let Some(d) = self.durable() {
            use crate::durable::Phase;
            match d.phase() {
                Phase::Attached => return Some(LinkState::Connected),
                Phase::Disconnected { .. } | Phase::Lost | Phase::Ended | Phase::Failed(_) => {
                    return Some(LinkState::Disconnected);
                }
                Phase::Starting if waiting => return Some(LinkState::Waiting),
                Phase::Starting | Phase::Waiting(_) => return Some(LinkState::Connecting),
                // The question needs the connection.
                Phase::Asking | Phase::Choosing => return Some(LinkState::Connected),
                Phase::Plain(_) => {}
            }
        }
        Some(match ssh.slot.status() {
            Some(ShellStatus::Running) => LinkState::Connected,
            Some(ShellStatus::Opening) if waiting => LinkState::Waiting,
            Some(ShellStatus::Opening) => LinkState::Connecting,
            Some(ShellStatus::Exited(_)) | None => LinkState::Disconnected,
        })
    }

    /// The user pressed Enter: a program may have been started, look for it shortly (a program
    /// that is already known to run needs no lookup).
    pub fn note_enter(&mut self, now: Instant) {
        self.schedule_lookup(now);
    }

    /// The title became a program path: a program started (or ended).
    pub fn note_title(&mut self, title: &str, now: Instant) {
        if is_program_path(title) {
            self.schedule_lookup(now);
        }
    }

    fn schedule_lookup(&mut self, now: Instant) {
        if !self.watching && self.lookup.is_none() {
            self.lookup = Some((now + LOOKUP_DELAY, LOOKUP_TRIES));
        }
    }

    /// Does the pending work of the program-title lookup (one process-table read per attempt,
    /// only after an Enter). Returns when to call again, if a lookup is still pending.
    pub fn update_program(&mut self, now: Instant, waker: &Waker) -> Option<Instant> {
        if self.program_ended.swap(false, Ordering::AcqRel) {
            self.program_line.clear();
            self.watching = false;
        }
        let (due, tries) = self.lookup?;
        if now < due {
            return Some(due);
        }
        self.lookup = None;
        let found = self
            .term
            .as_ref()
            .and_then(Terminal::process_id)
            .and_then(tangram_pty::running_program);
        match found {
            Some(p) => {
                self.program_line = p.command_line;
                let flag = Arc::clone(&self.program_ended);
                let waker = Arc::clone(waker);
                self.watching = tangram_pty::on_process_exit(p.pid, move || {
                    flag.store(true, Ordering::Release);
                    waker();
                });
            }
            None if tries > 1 => self.lookup = Some((now + LOOKUP_RETRY, tries - 1)),
            None => {}
        }
        self.lookup.map(|(t, _)| t)
    }

    /// Title for the header.
    pub fn header_title(&self) -> &str {
        display_title(&self.title, &self.program_line, &self.profile_name)
    }

    /// Starts the program again in the running terminal (local: the same command, SSH: a new
    /// channel). A block without terminal is started anew by the app.
    pub fn restart(&mut self) {
        if let Some(t) = &mut self.term
            && let Err(e) = t.restart()
        {
            let text = match &self.command {
                Some(c) => start_error(c, &e),
                None => t::block::error(e),
            };
            // Written into the terminal: stays in the language of this moment.
            t.show_message(&text.resolve());
        }
    }

    /// Requests a new size; applied now or after the throttle interval. Returns when the UI
    /// should look again (pending resize).
    pub fn request_size(&mut self, size: TermSize) -> Option<Duration> {
        let term = self.term.as_mut()?;
        let current = term.size();
        if size == current {
            self.wanted = None;
            return None;
        }
        let cells_same = size.rows == current.rows && size.cols == current.cols;
        let since = self.last_resize.elapsed();
        if !cells_same && since < RESIZE_INTERVAL {
            self.wanted = Some(size);
            return Some(RESIZE_INTERVAL - since);
        }
        if !cells_same {
            self.last_resize = Instant::now();
        }
        self.wanted = None;
        term.resize(size);
        None
    }
}

/// Whether `title` is just the path of a program (ConPTY sets the title to the full path of
/// a program when it starts).
fn is_program_path(title: &str) -> bool {
    let t = title.trim();
    std::path::Path::new(t).is_absolute() && t.to_ascii_lowercase().ends_with(".exe")
}

/// The title to show: the title set by the application (OSC 0/2); if there is none (or ConPTY
/// only set the program's path), the command line of the running program; else the profile
/// name.
fn display_title<'a>(title: &'a str, program_line: &'a str, profile_name: &'a str) -> &'a str {
    if !title.trim().is_empty() && !is_program_path(title) {
        return title;
    }
    if !program_line.is_empty() {
        return program_line;
    }
    if profile_name.is_empty() {
        title
    } else {
        profile_name
    }
}

/// Error text for a failed start.
fn start_error(command: &CommandSpec, e: &tangram_term::TermError) -> Text {
    t::block::start_failed(e, command.program.to_string_lossy())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn block_kinds() {
        assert_eq!(kind_of_command(None), BlockKind::Ssh);
        assert_eq!(
            kind_of_command(Some(&CommandSpec::new("wsl.exe"))),
            BlockKind::Wsl
        );
        assert_eq!(
            kind_of_command(Some(&CommandSpec::new("pwsh"))),
            BlockKind::Local
        );
        assert_eq!(
            BlockKind::Local.label().resolve_in(tangram_i18n::Lang::De),
            "Lokal"
        );
        assert_eq!(
            BlockKind::Local.label().resolve_in(tangram_i18n::Lang::En),
            "Local"
        );
    }

    #[test]
    fn wsl_distribution_from_the_arguments() {
        let a = |v: &[&str]| {
            v.iter()
                .map(Into::into)
                .collect::<Vec<std::ffi::OsString>>()
        };
        assert_eq!(
            wsl_distro(&a(&["-d", "Ubuntu", "--cd", "~"])),
            Some("Ubuntu".to_owned())
        );
        assert_eq!(
            wsl_distro(&a(&["--distribution", "Debian"])),
            Some("Debian".to_owned())
        );
        assert_eq!(wsl_distro(&a(&["--cd", "~"])), None);
        assert_eq!(wsl_distro(&a(&["-d"])), None);
    }

    #[test]
    fn titles() {
        #[cfg(windows)]
        let ps = r"C:\WINDOWS\System32\WindowsPowerShell\v1.0\powershell.exe";
        #[cfg(not(windows))]
        let ps = "/usr/bin/pwsh.exe";
        assert_eq!(display_title(ps, "", "PowerShell"), "PowerShell");
        assert_eq!(display_title("", "", "PowerShell"), "PowerShell");
        assert_eq!(
            display_title("vim notes.txt", "", "PowerShell"),
            "vim notes.txt"
        );
        let admin = r"Administrator: C:\x.exe";
        assert_eq!(display_title(admin, "", "cmd"), admin);
        assert_eq!(display_title(ps, "", ""), ps);

        // A program without its own title: its command line beats the profile name ...
        #[cfg(windows)]
        let ssh = r"C:\Windows\System32\OpenSSH\ssh.exe";
        #[cfg(not(windows))]
        let ssh = "/usr/bin/ssh.exe";
        assert_eq!(
            display_title(ssh, "ssh root@server1", "PowerShell"),
            "ssh root@server1"
        );
        assert_eq!(
            display_title("", "ping -n 30 x", "PowerShell"),
            "ping -n 30 x"
        );
        // ... but a title the program sets itself beats the command line.
        assert_eq!(
            display_title("root@server2", "ssh root@server2", "PowerShell"),
            "root@server2"
        );
        // Nothing running: profile name again.
        assert_eq!(display_title(ps, "", "PowerShell"), "PowerShell");
    }

    #[test]
    fn lookup_is_scheduled_by_enter_or_program_title_only() {
        let waker: Waker = Arc::new(|| {});
        let mut b = BlockView::spawn_in(
            &LocalStart::Pty,
            CommandSpec::new("tangram-no-such-program"),
            "X".into(),
            TermSize::default(),
            TermOptions::default(),
            Arc::clone(&waker),
            &History::default(),
        );
        let now = Instant::now();
        // Application titles do not trigger a lookup.
        b.note_title("user@host", now);
        assert!(b.update_program(now, &waker).is_none());
        // Enter does; nothing is found for a block without a program, after two attempts.
        b.note_enter(now);
        let t1 = b.update_program(now, &waker);
        assert_eq!(t1, Some(now + LOOKUP_DELAY));
        let t2 = b.update_program(now + LOOKUP_DELAY, &waker);
        assert_eq!(t2, Some(now + LOOKUP_DELAY + LOOKUP_RETRY));
        assert!(
            b.update_program(now + LOOKUP_DELAY + LOOKUP_RETRY, &waker)
                .is_none()
        );
        assert!(b.program_line.is_empty());
        // A program path as title does too.
        #[cfg(windows)]
        b.note_title(r"C:\x\a.exe", now);
        #[cfg(not(windows))]
        b.note_title("/x/a.exe", now);
        assert!(b.update_program(now, &waker).is_some());
    }

    #[test]
    fn theme_to_palette() {
        let themes = tangram_config::builtin_themes();
        let t = &themes[0];
        let p = palette(t);
        assert_eq!(
            p.foreground,
            Rgb::new(t.foreground.r, t.foreground.g, t.foreground.b)
        );
        assert_eq!(p.selection.r, t.selection_background.r);
        assert_eq!(p.ansi[9].g, t.ansi[9].g);
    }

    #[test]
    fn options_follow_settings() {
        let dir = std::env::temp_dir().join("tangram-app-test-options");
        let mut config = Config::defaults(&tangram_config::Paths::in_home(&dir));
        config.settings.terminal.scrollback_lines = 123;
        config.settings.terminal.cursor_shape = tangram_config::CursorShape::Beam;
        config.settings.terminal.cursor_blink = false;
        let o = term_options(&config);
        assert_eq!(o.scrollback, 123);
        assert_eq!(o.cursor_shape, tangram_term::CursorShape::Beam);
        assert!(!o.cursor_blinking);
        assert!(!o.allow_osc52_write);
    }

    #[test]
    fn profile_to_command() {
        let mut env = BTreeMap::new();
        env.insert("FOO".to_string(), "bar".to_string());
        let p = ShellProfile {
            id: "x".into(),
            name: "X".into(),
            program: "prog.exe".into(),
            args: vec!["-a".into(), "b c".into()],
            cwd: None,
            env,
            builtin: false,
            admin: false,
        };
        let local = |_: &str| false;
        let c = command_for(Some(&p), None, &local);
        assert_eq!(c.program, "prog.exe");
        assert_eq!(c.args, vec!["-a", "b c"]);
        assert_eq!(c.env, vec![("FOO".into(), "bar".into())]);
        assert_eq!(c.cwd, home_dir());

        // A reported local folder wins; it is not looked at on disk, so even one that
        // does not exist is passed on (the caller starts again without it if the start fails).
        let tmp = std::env::temp_dir();
        let c = command_for(Some(&p), tmp.to_str(), &local);
        assert_eq!(c.cwd.as_deref(), Some(tmp.as_path()));
        assert!(start_dir("relative/dir", &local).is_none());
        assert!(start_dir("", &local).is_none());

        // Without a profile: the platform default shell.
        assert_eq!(
            command_for(None, None, &local).program,
            CommandSpec::default_shell().program
        );
    }

    /// `decide_start` only gets the text of the path and an injected drive predicate,
    /// so nothing here (and nothing before the answer) touches the path.
    #[cfg(windows)]
    #[test]
    fn network_start_folders_ask_before_anything_starts() {
        use StartChoice::{Home, There};
        let drives = |d: &str| d.starts_with("Z:");
        let ask = |p: &str| StartDecision::Ask(p.to_owned());
        let some = |p: &str| StartDecision::Start(Some(PathBuf::from(p)));
        // Local folders and "no folder": no question, whatever the answer.
        for choice in [None, Some(There), Some(Home)] {
            assert_eq!(
                decide_start(Some(r"C:\work"), &drives, choice),
                some(r"C:\work")
            );
            assert_eq!(
                decide_start(None, &drives, choice),
                StartDecision::Start(None)
            );
            assert_eq!(
                decide_start(Some(""), &drives, choice),
                StartDecision::Start(None)
            );
            // Device paths, relative paths and a remote shell's path: never used, never asked.
            for bad in [r"\\.\pipe\x", "relative", "/home/x"] {
                assert_eq!(
                    decide_start(Some(bad), &drives, choice),
                    StartDecision::Start(None),
                    "{bad}"
                );
            }
        }
        // UNC (also in the forms OSC 7 delivers) and network drives: ask first.
        for (cwd, shown) in [
            (r"\\srv\share\x", r"\\srv\share\x"),
            ("//srv/share/x", r"\\srv\share\x"),
            ("///srv/share/x", r"\\srv\share\x"),
            (r"Z:\work", r"Z:\work"),
            ("Z:/work", r"Z:\work"),
        ] {
            assert_eq!(decide_start(Some(cwd), &drives, None), ask(shown), "{cwd}");
            // The answer decides: there, or the default folder.
            assert_eq!(
                decide_start(Some(cwd), &drives, Some(There)),
                some(shown),
                "{cwd}"
            );
            assert_eq!(
                decide_start(Some(cwd), &drives, Some(Home)),
                StartDecision::Start(None),
                "{cwd}"
            );
        }
    }

    #[test]
    fn a_blocks_question_view_runs_nothing() {
        let v = BlockView::asking("PowerShell".into(), r"\\srv\share".into());
        assert!(v.term.is_none() && v.error.is_none() && !v.is_running());
        assert_eq!(
            v.net_ask.as_ref().map(|a| a.path.as_str()),
            Some(r"\\srv\share")
        );
    }

    #[cfg(windows)]
    #[test]
    fn network_and_device_folders_are_never_used_as_start_folder() {
        let p = ShellProfile {
            id: "x".into(),
            name: "X".into(),
            program: "prog.exe".into(),
            args: vec![],
            cwd: None,
            env: Default::default(),
            builtin: false,
            admin: false,
        };
        let drives = |d: &str| d.starts_with("Z:");
        // UNC, mapped network drive and device paths: the profile's own folder or home.
        for bad in [
            r"\\srv\share\x",
            r"\\?\UNC\srv\share\x",
            r"Z:\work",
            r"\\.\pipe\x",
            "//srv/share/x",
        ] {
            assert_eq!(start_dir(bad, &drives), None, "{bad}");
            let c = command_for(Some(&p), Some(bad), &drives);
            assert_eq!(c.cwd, home_dir(), "{bad}");
        }
        // A path on a local drive passes untouched even if it does not exist.
        assert_eq!(
            start_dir(r"C:\does\not\exist", &drives),
            Some(PathBuf::from(r"C:\does\not\exist"))
        );
    }
}
