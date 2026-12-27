//! Remote connections of terminal blocks: the SSH data source for `tangram-term`
//! ([`SshBackend`] / [`SshStarter`]), the conversion of a resolved host (`tangram-config`) into
//! connection parameters (`tangram-ssh`), the texts shown when a session ends, and [`Remote`],
//! the app's view of all SSH connections (manager, last known states, targets to remember).
//!
//! Nothing here blocks the UI thread: opening a shell returns at once, the connection is built
//! on the runtime of `tangram-ssh`; prompts arrive as events (`prompt.rs` shows them).

use std::collections::{BTreeMap, HashMap};
use std::io::{self, Read};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::sync::lock;
use tangram_config::{HostAppSettings, ResolvedHost};
use tangram_i18n::{Text, t};
use tangram_ssh::params::{DEFAULT_CONNECT_TIMEOUT, DEFAULT_KEEPALIVE_INTERVAL, alive_check_for};
use tangram_ssh::{
    AuthMethod, ConnState, ConnectionKey, DisconnectReason, HostParams, IdentityAgent,
    PromptPolicy, PtySize, ShellExit, ShellHandle, ShellOptions, ShellStatus, SshManager,
    StrictHostKeyChecking,
};
use tangram_term::{Backend, ExitStatus, TermError, TermSize, Waker};

/// Label of a connection in the block header and in texts: `ssh: web`, `wsl: Ubuntu`.
pub(crate) fn ssh_label(name: &str) -> String {
    // A session of PuTTY or SuperPuTTY shows its name, not its id.
    format!("ssh: {}", tangram_config::putty::display_name(name))
}

pub(crate) fn wsl_label(distro: &str) -> String {
    format!("wsl: {distro}")
}

// ----- parameters ---------------------------------------------------------------------------

/// Connection parameters for `tangram-ssh` from a host resolved by `tangram-config` (same field
/// names). `ssh_dir` is the folder with the default keys (`~/.ssh` of the configuration's home).
pub(crate) fn host_params(r: &ResolvedHost, ssh_dir: Option<&PathBuf>) -> HostParams {
    let mut p = HostParams::new(&r.hostname);
    // A typed (or remembered) `user@host:port` names user and port itself; as alias it would
    // show up twice in texts (`u@u@host:22:22`), so the host name is the alias then.
    p.alias = if r.alias.contains(['@', ':']) {
        r.hostname.clone()
    } else {
        r.alias.clone()
    };
    p.port = r.port;
    p.user = r.user.clone();
    p.identity_files = r.identity_files.clone();
    p.foreign_identity_files = r
        .foreign_identity_files
        .iter()
        .map(|f| tangram_ssh::ForeignKeyFile {
            path: f.path.clone(),
            origin: match f.origin {
                tangram_config::KeyOrigin::TeamFile => tangram_ssh::KeyOrigin::TeamFile,
                tangram_config::KeyOrigin::Import => tangram_ssh::KeyOrigin::Import,
            },
        })
        .collect();
    p.default_identity_dir = ssh_dir.cloned();
    p.identities_only = r.identities_only;
    p.identity_agent = match r.identity_agent.as_deref().map(str::trim) {
        None | Some("") => IdentityAgent::Default,
        Some(a) if a.eq_ignore_ascii_case("none") => IdentityAgent::None,
        // `SSH_AUTH_SOCK` names the environment variable, which is what the default does.
        Some("SSH_AUTH_SOCK") => IdentityAgent::Default,
        Some(path) => IdentityAgent::Path(path.to_owned()),
    };
    p.proxy_jump = r
        .proxy_jump
        .iter()
        .map(|j| host_params(j, ssh_dir))
        .collect();
    let methods: Vec<AuthMethod> = r
        .preferred_auth
        .iter()
        .filter_map(|m| AuthMethod::parse(m))
        .collect();
    if !methods.is_empty() {
        p.preferred_auth = methods;
    }
    p.pubkey_authentication = r.pubkey_auth;
    p.password_authentication = r.password_auth;
    p.kbd_interactive_authentication = r.kbd_interactive_auth;
    // Not configured: keepalive on (30 s), so that hanging connections are noticed.
    p.keepalive_interval = r.keepalive_interval.unwrap_or(DEFAULT_KEEPALIVE_INTERVAL);
    p.keepalive_count_max = r.keepalive_count_max;
    // The check after waking up: 30 s unless `ServerAliveInterval` is configured (then like OpenSSH; 0 = none).
    p.alive_check = alive_check_for(r.keepalive_interval, r.keepalive_count_max);
    p.connect_timeout = r.connect_timeout.unwrap_or(DEFAULT_CONNECT_TIMEOUT);
    p.user_known_hosts_files = r.user_known_hosts_files.clone();
    p.read_only_known_hosts_files = r.read_only_known_hosts_files.clone();
    p.strict_host_key_checking = match r.strict_host_key_checking {
        tangram_config::StrictHostKeyChecking::Ask => StrictHostKeyChecking::Ask,
        tangram_config::StrictHostKeyChecking::Yes => StrictHostKeyChecking::Yes,
        tangram_config::StrictHostKeyChecking::No => StrictHostKeyChecking::No,
        tangram_config::StrictHostKeyChecking::AcceptNew => StrictHostKeyChecking::AcceptNew,
    };
    // Named secrets of the connection; only names, never values.
    p.password_secret = r.app.password_secret.clone();
    p.passphrase_secret = r.app.passphrase_secret.clone();
    p
}

/// The `shell` of a connection: the command that runs after signing in instead of the login shell.
/// `None` (not set or blank): the login shell.
pub(crate) fn shell_command(app: &HostAppSettings) -> Option<String> {
    app.shell
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Per-connection look of a block (`connections.toml`: `theme`, `font_size`, `font_family`).
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct BlockStyle {
    pub theme: Option<String>,
    pub font_size: Option<f32>,
    pub font_family: Option<String>,
}

impl BlockStyle {
    pub fn of(app: &HostAppSettings) -> Self {
        Self {
            theme: app.theme.clone().filter(|t| !t.trim().is_empty()),
            font_size: app
                .font_size
                .map(|s| s as f32)
                .filter(|s| s.is_finite() && *s >= 4.0),
            font_family: app.font_family.clone().filter(|f| !f.trim().is_empty()),
        }
    }
}

// ----- how a session ended -------------------------------------------------------------------

/// The end of a shell as terminal status, with the line shown in the block. `name` is the
/// connection name, `got_output`: the server sent something (the connection was up).
pub(crate) fn exit_status(exit: &ShellExit, name: &str, got_output: bool) -> ExitStatus {
    // PuTTY sessions are named as the user knows them, without the internal prefix.
    let name = tangram_config::putty::display_name(name);
    match exit {
        ShellExit::Code(c) => ExitStatus::exited(Some(*c as i32)),
        ShellExit::Signal { name: sig, .. } => ExitStatus::signaled(sig.clone()),
        ShellExit::Closed => {
            ExitStatus::exited(None).with_notice(t::term_end::session_ended().resolve())
        }
        ShellExit::OpenFailed(f) => ExitStatus::exited(None).with_notice(
            t::term_end::shell_start_failed(crate::remote_text::open_failure(f)).resolve(),
        ),
        ShellExit::Disconnected(reason) => disconnect_status(reason, name, got_output),
    }
}

fn disconnect_status(reason: &DisconnectReason, name: &str, got_output: bool) -> ExitStatus {
    match reason {
        // Restored without prompts: nothing failed, the user only has to connect.
        DisconnectReason::NeedsInput(n) => {
            let why = crate::remote_text::ssh_needs(n);
            ExitStatus::disconnected(why.resolve())
                .with_notice(t::term_end::needs_input(Text::data(name), why).resolve())
        }
        DisconnectReason::ByUser => ExitStatus::disconnected(""),
        DisconnectReason::Cancelled => {
            ExitStatus::disconnected(t::term_end::connect_canceled_reason().resolve())
                .with_notice(t::term_end::connect_canceled().resolve())
        }
        r if !got_output => {
            let text = crate::remote_text::ssh_reason(r);
            ExitStatus::disconnected(text.resolve())
                .with_notice(t::term_end::no_connection(Text::data(name), text).resolve())
        }
        r => ExitStatus::disconnected(crate::remote_text::ssh_reason(r).resolve()),
    }
}

// ----- data source ---------------------------------------------------------------------------

/// What a block's starter connects to; shared with the block view, which updates the
/// parameters (configuration changed) and reads the current shell (status, "end session").
pub(crate) struct SshSlot {
    target: Mutex<(HostParams, PromptPolicy)>,
    current: Mutex<Option<Arc<ShellHandle>>>,
}

impl SshSlot {
    pub fn new(params: HostParams, policy: PromptPolicy) -> Arc<Self> {
        Arc::new(Self {
            target: Mutex::new((params, policy)),
            current: Mutex::new(None),
        })
    }

    /// Parameters and prompt policy of the next start (durable blocks connect with them).
    pub fn params(&self) -> (HostParams, PromptPolicy) {
        lock(&self.target).clone()
    }

    /// New parameters for the next start (prompts allowed from now on).
    pub fn set_params(&self, params: HostParams) {
        *lock(&self.target) = (params, PromptPolicy::Interactive);
    }

    pub fn key(&self) -> ConnectionKey {
        ConnectionKey::of(&lock(&self.target).0)
    }

    /// Status of the current shell (`None` before the first start).
    pub fn status(&self) -> Option<ShellStatus> {
        lock(&self.current).as_ref().map(|s| s.status())
    }

    /// Prints the login banner of the server into the shell's terminal, if the shell still
    /// waits for the login. `text` is already sanitized (`tangram_ssh::sanitize_banner`).
    pub fn show_banner(&self, text: &str) {
        let guard = lock(&self.current);
        let Some(shell) = guard.as_ref() else { return };
        if shell.status() != ShellStatus::Opening || text.is_empty() {
            return;
        }
        shell.inject_output(banner_bytes(text));
    }

    /// Ends the current shell only (the connection stays).
    pub fn close_shell(&self) {
        if let Some(s) = lock(&self.current).as_ref() {
            s.close();
        }
    }
}

/// Starts a new shell channel on the (shared) connection for every start and restart.
pub(crate) struct SshStarter {
    pub mgr: Arc<SshManager>,
    pub slot: Arc<SshSlot>,
    /// Connection name for texts.
    pub name: String,
    /// Run this command instead of the login shell (sidebar `command` widget). A normal shell never gets `tt`
    /// (only durable sessions start through the helper's launcher).
    pub command: Option<String>,
    /// Lines shown dim at every start (a session of PuTTY or SuperPuTTY: what connecting to it leaves out).
    pub notes: Vec<Text>,
}

/// `notes` as dim terminal lines (CR LF after each).
pub(crate) fn note_lines(notes: &[Text]) -> String {
    notes
        .iter()
        .map(|n| format!("\x1b[2m{}\x1b[0m\r\n", n.resolve()))
        .collect()
}

impl tangram_term::Starter for SshStarter {
    fn start(&mut self, size: TermSize) -> Result<Arc<dyn Backend>, TermError> {
        let (params, policy) = {
            let mut t = lock(&self.slot.target);
            let out = (t.0.clone(), t.1);
            // A restart (Enter) is the user's wish to connect: prompts are allowed.
            t.1 = PromptPolicy::Interactive;
            out
        };
        let up = self.mgr.state(&ConnectionKey::of(&params)) == Some(ConnState::Connected);
        let mut opts = ShellOptions::new(pty_size(size));
        opts.command = self.command.clone();
        let shell = Arc::new(self.mgr.open_shell(&params, opts, policy));
        *lock(&self.slot.current) = Some(Arc::clone(&shell));
        let mut prefix = note_lines(&self.notes);
        if !up {
            // Dim line so the user sees what the block waits for.
            prefix.push_str(&format!(
                "\x1b[2m{}\x1b[0m\r\n",
                t::term_end::connecting(Text::data(tangram_config::putty::display_name(
                    &self.name
                )))
                .resolve()
            ));
        }
        let prefix = prefix.into_bytes();
        Ok(Arc::new(SshBackend::new(shell, prefix, self.name.clone())))
    }
}

/// Banner text as terminal output: CR LF line ends and a closing line break.
fn banner_bytes(text: &str) -> Vec<u8> {
    let mut out = text.replace('\n', "\r\n");
    if !out.ends_with('\n') {
        out.push_str("\r\n");
    }
    out.into_bytes()
}

fn pty_size(s: TermSize) -> PtySize {
    PtySize {
        rows: s.rows,
        cols: s.cols,
        pixel_width: s.cols.saturating_mul(s.cell_width),
        pixel_height: s.rows.saturating_mul(s.cell_height),
    }
}

/// One shell channel as data source of a terminal (xterm-like: no ConPTY quirks).
pub(crate) struct SshBackend {
    shell: Arc<ShellHandle>,
    reader: Mutex<Option<OutputReader>>,
    got_output: Arc<AtomicBool>,
    name: String,
}

impl SshBackend {
    fn new(shell: Arc<ShellHandle>, prefix: Vec<u8>, name: String) -> Self {
        let got_output = Arc::new(AtomicBool::new(false));
        let reader = shell.take_reader().map(|inner| OutputReader {
            prefix,
            pos: 0,
            inner: Box::new(inner),
            got_output: Arc::clone(&got_output),
        });
        Self {
            shell,
            reader: Mutex::new(reader),
            got_output,
            name,
        }
    }
}

/// The shell's output, after an optional status line of our own.
struct OutputReader {
    prefix: Vec<u8>,
    pos: usize,
    inner: Box<dyn Read + Send>,
    got_output: Arc<AtomicBool>,
}

impl Read for OutputReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos < self.prefix.len() {
            let n = buf.len().min(self.prefix.len() - self.pos);
            buf[..n].copy_from_slice(&self.prefix[self.pos..self.pos + n]);
            self.pos += n;
            return Ok(n);
        }
        let n = self.inner.read(buf)?;
        if n > 0 {
            self.got_output.store(true, Ordering::Release);
        }
        Ok(n)
    }
}

/// How often `wait_end` looks at the shell status.
const END_POLL: Duration = Duration::from_millis(10);

impl Backend for SshBackend {
    fn take_reader(&self) -> Result<Box<dyn Read + Send>, TermError> {
        lock(&self.reader)
            .take()
            .map(|r| Box::new(r) as Box<dyn Read + Send>)
            .ok_or_else(|| TermError::Start("SSH output was already taken".into()))
    }

    fn write(&self, data: &[u8]) -> io::Result<()> {
        if self.shell.write(data) {
            Ok(())
        } else {
            Err(io::Error::other("session ended"))
        }
    }

    fn resize(&self, size: TermSize) -> io::Result<()> {
        self.shell.resize(pty_size(size));
        Ok(())
    }

    fn wait_end(&self, timeout: Duration) -> Option<ExitStatus> {
        // tangram-ssh sets the status before the output ends, so this normally returns at once.
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(exit) = self.shell.exit() {
                return Some(exit_status(
                    &exit,
                    &self.name,
                    self.got_output.load(Ordering::Acquire),
                ));
            }
            if Instant::now() >= deadline {
                return Some(ExitStatus::disconnected(""));
            }
            std::thread::sleep(END_POLL);
        }
    }

    fn kill(&self) {
        self.shell.close();
    }
}

// ----- all connections -------------------------------------------------------------------------

/// The app's side of the SSH connections.
#[derive(Default)]
pub(crate) struct Remote {
    /// Created when the first SSH block starts (no runtime threads before).
    mgr: Option<Arc<SshManager>>,
    /// Last known state of every connection (from the manager's events).
    pub states: BTreeMap<ConnectionKey, ConnState>,
    /// Typed targets (`user@host:port`) to put into `connections.toml` once connected.
    pub remember: HashMap<ConnectionKey, String>,
    /// Since when a connection is connected (for the duration in the overview).
    pub since: BTreeMap<ConnectionKey, Instant>,
    /// Connections that are closed to connect again once they ended ("Neu verbinden").
    pub reconnect_after: std::collections::HashSet<ConnectionKey>,
    /// Connections that ended and are to be connected again: their blocks restart.
    pub reconnect_ready: Vec<ConnectionKey>,
    /// Connections a remote view block was told to connect (its "Verbinden" button, with prompts):
    /// their disconnected SSH terminal blocks connect again with it. Filled from the UI
    /// thread of the views, drained by the app.
    pub view_connects: Arc<std::sync::Mutex<Vec<ConnectionKey>>>,
    /// Stored passwords and passphrases.
    pub secrets: crate::secrets::AppSecrets,
    /// The remote helpers of the connections (`helpers.rs`), made with the manager.
    helpers: Option<tangram_remote::Helpers>,
    /// Durable sessions ended while offline, closed at the next connect.
    pub durable_close: crate::durable_ui::CloseLater,
    /// The passwords handed to `tt sudo` / `tt su` in durable sessions.
    pub tt_passwords: crate::tt_password::TtPasswords,
    /// Who durable sessions of this program run as, for the tree.
    pub durable_users: crate::sessusers::SessionUsers,
    /// Durable sessions no block shows, and the last known state of every connection.
    pub watch: crate::sesswatch::Watch,
    /// "End all" before quitting, while it works; `quit_runs` numbers them.
    pub quit_end: Option<crate::sessquit::Ending>,
    pub quit_runs: u64,
    /// Helper connections only for durable sessions, made with the helpers.
    sessions: Option<tangram_remote::SessionLinks>,
    /// Name of each connection in the configuration (the SSH block's connection, an entry of
    /// `connections.toml` or `~/.ssh/config`), for its helper settings.
    pub helper_names: HashMap<ConnectionKey, String>,
    /// Connections whose helper the user chose to install: their blocks show the progress.
    pub helper_asked: std::collections::HashSet<ConnectionKey>,
    /// Connections whose durable-session warning was shown (once per program run).
    pub durable_warned: std::collections::HashSet<ConnectionKey>,
    /// Whether the helper of each connection with durable blocks was usable in the last frame: when it becomes
    /// usable (installed, updated), their waiting blocks try at once.
    pub durable_helper_usable: HashMap<ConnectionKey, bool>,
    /// The tree of durable sessions and "Hilfsprogramm entfernen".
    pub tree: crate::sesstree::TreeState,
    /// Connections no block uses are closed.
    pub auto: crate::autodisc::AutoDisconnect,
    /// Approved key files on other computers (`keyapprove.rs`), handed to the manager when it starts.
    key_approvals: Option<Arc<dyn tangram_ssh::KeyApprovals>>,
}

impl Remote {
    /// No connections yet; approved key files on other computers are looked up in `key_approvals`.
    pub fn with_key_approvals(key_approvals: Arc<dyn tangram_ssh::KeyApprovals>) -> Self {
        Self {
            key_approvals: Some(key_approvals),
            ..Self::default()
        }
    }

    /// The manager, started on first use.
    pub fn manager(&mut self, waker: &Waker) -> Result<Arc<SshManager>, String> {
        if let Some(m) = &self.mgr {
            return Ok(Arc::clone(m));
        }
        let m = Arc::new(SshManager::new(Arc::clone(waker)).map_err(|e| e.to_string())?);
        m.set_secret_store(self.secrets.background_store());
        m.set_key_approvals(self.key_approvals.clone());
        let helpers = tangram_remote::Helpers::new(Arc::clone(&m), Arc::clone(waker));
        // Remembered sudo/su passwords.
        helpers.set_secret_store(self.secrets.background_store());
        self.sessions = Some(tangram_remote::SessionLinks::new(helpers.clone()));
        self.helpers = Some(helpers);
        self.mgr = Some(Arc::clone(&m));
        Ok(m)
    }

    /// The helpers of all SSH connections (for the views). Starts the SSH
    /// manager if needed.
    #[allow(dead_code)] // The remote views take their sources from here.
    pub fn helpers(&mut self, waker: &Waker) -> Result<tangram_remote::Helpers, String> {
        self.manager(waker)?;
        self.helpers
            .clone()
            .ok_or_else(|| "helpers not available".to_owned())
    }

    /// The session links if the SSH manager runs already.
    pub fn sessions_if_running(&self) -> Option<&tangram_remote::SessionLinks> {
        self.sessions.as_ref()
    }

    /// The helpers if the SSH manager runs already (no threads are started).
    pub fn helpers_if_running(&self) -> Option<&tangram_remote::Helpers> {
        self.helpers.as_ref()
    }

    /// Takes the queued events of the manager.
    pub fn drain(&self) -> Vec<tangram_ssh::SshEvent> {
        self.mgr
            .as_ref()
            .map(|m| m.drain_events())
            .unwrap_or_default()
    }

    /// The connections that are up or coming up (from the manager, not the events of the last frame).
    pub fn live_keys(&self) -> std::collections::BTreeSet<ConnectionKey> {
        self.mgr
            .as_ref()
            .map(|m| {
                m.connections()
                    .into_iter()
                    .filter(|c| c.state.is_live())
                    .map(|c| c.key)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Closes a connection (all its shells end).
    pub fn disconnect(&self, key: &ConnectionKey) {
        if let Some(m) = &self.mgr {
            m.disconnect(key);
        }
    }

    /// Back from sleep or on a new network: checks every established SSH connection now instead of waiting for the
    /// SSH keepalive. Only connections that are up and have a check (its time follows `ServerAliveInterval` ×
    /// `ServerAliveCountMax`, 30 s when not configured, none with `ServerAliveInterval 0`); nothing is connected or
    /// asked (unused connections are closed by `autodisc` as before; RDP is not affected). Returns how many were
    /// checked.
    pub fn probe_connected(&self) -> usize {
        let Some(m) = &self.mgr else {
            return 0;
        };
        m.connections()
            .into_iter()
            .filter(|c| c.state == ConnState::Connected && m.check_alive(&c.key))
            .count()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn notes_are_dim_lines() {
        use tangram_i18n::Text;
        assert_eq!(super::note_lines(&[]), "");
        assert_eq!(
            super::note_lines(&[Text::data("a".to_owned()), Text::data("b".to_owned())]),
            "\x1b[2ma\x1b[0m\r\n\x1b[2mb\x1b[0m\r\n"
        );
    }

    #[test]
    fn banner_gets_terminal_line_ends() {
        assert_eq!(super::banner_bytes("a\nb\n"), b"a\r\nb\r\n");
        assert_eq!(super::banner_bytes("x"), b"x\r\n");
    }

    use super::*;
    use tangram_ssh::NeedsInput;

    fn resolved() -> ResolvedHost {
        ResolvedHost {
            alias: "web".into(),
            hostname: "10.0.0.5".into(),
            port: 2222,
            user: "alice".into(),
            identity_files: vec![PathBuf::from("k1")],
            foreign_identity_files: vec![tangram_config::ForeignKeyFile {
                path: PathBuf::from("k1"),
                origin: tangram_config::KeyOrigin::TeamFile,
            }],
            identities_only: true,
            identity_agent: Some("none".into()),
            proxy_jump: Vec::new(),
            preferred_auth: vec!["password".into(), "publickey".into(), "gssapi".into()],
            pubkey_auth: true,
            password_auth: false,
            kbd_interactive_auth: true,
            keepalive_interval: None,
            keepalive_count_max: 5,
            connect_timeout: Some(Duration::from_secs(3)),
            user_known_hosts_files: vec![PathBuf::from("kh")],
            read_only_known_hosts_files: vec![PathBuf::from("shared")],
            strict_host_key_checking: tangram_config::StrictHostKeyChecking::AcceptNew,
            add_keys_to_agent: None,
            source: tangram_config::ConnectionSource::Own,
            app: HostAppSettings::default(),
        }
    }

    #[test]
    fn shell_setting_replaces_the_login_shell_only_when_set() {
        let mut app = HostAppSettings::default();
        assert_eq!(shell_command(&app), None);
        app.shell = Some("   ".into());
        assert_eq!(shell_command(&app), None);
        app.shell = Some(" bash -l ".into());
        assert_eq!(shell_command(&app).as_deref(), Some("bash -l"));
        // Durable sessions run it through the login shell like sshd, the command as an argument.
        let argv = tangram_remote::shell_session_argv("bash -l");
        assert_eq!(argv[0], "/bin/sh");
        assert_eq!(argv.last().map(String::as_str), Some("bash -l"));
        assert!(!argv[2].contains("bash -l"));
    }

    #[test]
    fn resolved_host_to_params() {
        let mut r = resolved();
        let mut jump = resolved();
        jump.alias = "jump".into();
        jump.identity_agent = Some(r"\\.\pipe\my-agent".into());
        r.proxy_jump = vec![jump];
        let dir = PathBuf::from("home").join(".ssh");
        let p = host_params(&r, Some(&dir));
        assert_eq!(p.alias, "web");
        assert_eq!(p.hostname, "10.0.0.5");
        assert_eq!(p.port, 2222);
        assert_eq!(p.user, "alice");
        assert_eq!(p.identity_files, vec![PathBuf::from("k1")]);
        // Who wrote the key file goes along, so `tangram-ssh` can ask before it opens it.
        assert_eq!(
            p.foreign_identity_files,
            [tangram_ssh::ForeignKeyFile {
                path: PathBuf::from("k1"),
                origin: tangram_ssh::KeyOrigin::TeamFile,
            }]
        );
        assert_eq!(p.default_identity_dir.as_ref(), Some(&dir));
        assert_eq!(p.user_known_hosts_files, vec![PathBuf::from("kh")]);
        assert_eq!(p.read_only_known_hosts_files, vec![PathBuf::from("shared")]);
        assert!(p.identities_only);
        assert_eq!(p.identity_agent, IdentityAgent::None);
        assert_eq!(
            p.preferred_auth,
            vec![AuthMethod::Password, AuthMethod::PublicKey]
        );
        assert!(!p.password_authentication);
        assert_eq!(p.keepalive_interval, DEFAULT_KEEPALIVE_INTERVAL);
        r.keepalive_interval = Some(Duration::ZERO);
        assert_eq!(
            host_params(&r, None).keepalive_interval,
            Duration::ZERO,
            "ServerAliveInterval 0 must switch keepalives off"
        );
        assert_eq!(p.keepalive_count_max, 5);
        // The check after waking up: 30 s while `ServerAliveInterval` is not configured, else interval × count.
        assert_eq!(p.alive_check, Some(Duration::from_secs(30)));
        r.keepalive_interval = Some(Duration::from_secs(10));
        assert_eq!(
            host_params(&r, None).alive_check,
            Some(Duration::from_secs(50))
        );
        r.keepalive_interval = Some(Duration::ZERO);
        assert_eq!(host_params(&r, None).alive_check, None);
        assert_eq!(p.connect_timeout, Duration::from_secs(3));
        assert_eq!(p.user_known_hosts_files, vec![PathBuf::from("kh")]);
        assert_eq!(p.strict_host_key_checking, StrictHostKeyChecking::AcceptNew);
        assert_eq!(p.proxy_jump.len(), 1);
        assert_eq!(
            p.proxy_jump[0].identity_agent,
            IdentityAgent::Path(r"\\.\pipe\my-agent".into())
        );
        assert_eq!(ConnectionKey::of(&p).to_string(), "alice@web:2222");

        // A typed target: the host name is the alias.
        let mut typed = resolved();
        typed.alias = "alice@10.0.0.5:2222".into();
        let p = host_params(&typed, None);
        assert_eq!(ConnectionKey::of(&p).to_string(), "alice@10.0.0.5:2222");

        // Unknown methods only: the defaults stay.
        r.preferred_auth = vec!["gssapi-with-mic".into()];
        r.identity_agent = None;
        let p = host_params(&r, None);
        assert_eq!(p.preferred_auth.len(), 3);
        assert_eq!(p.identity_agent, IdentityAgent::Default);
    }

    #[test]
    fn end_texts() {
        use tangram_i18n::Lang;
        tangram_i18n::with_language(Lang::De, || end_texts_in(Lang::De));
        tangram_i18n::with_language(Lang::En, || end_texts_in(Lang::En));
    }

    fn end_texts_in(lang: tangram_i18n::Lang) {
        let de = lang == tangram_i18n::Lang::De;
        let notice = |e: &ExitStatus| e.notice.clone().unwrap_or_default();
        let s = exit_status(
            &ShellExit::Disconnected(DisconnectReason::NeedsInput(NeedsInput::Password)),
            "web",
            false,
        );
        assert!(s.is_disconnected());
        // The reason itself comes from tangram-ssh.
        assert!(notice(&s).starts_with(if de {
            "Verbindung zu web – Enter: verbinden ("
        } else {
            "Connection to web – Enter: connect ("
        }));
        let s = exit_status(
            &ShellExit::Disconnected(DisconnectReason::ByUser),
            "web",
            true,
        );
        assert_eq!(s, ExitStatus::disconnected(""));
        let lost = DisconnectReason::KeepaliveTimeout {
            after: Duration::from_secs(90),
        };
        let s = exit_status(&ShellExit::Disconnected(lost.clone()), "web", true);
        assert_eq!(
            s,
            ExitStatus::disconnected(crate::remote_text::ssh_reason(&lost).resolve())
        );
        let s = exit_status(&ShellExit::Disconnected(lost.clone()), "web", false);
        assert!(notice(&s).starts_with(if de {
            "[Keine Verbindung zu web: "
        } else {
            "[No connection to web: "
        }));
        assert!(notice(&s).ends_with(if de {
            "– Enter: neu verbinden"
        } else {
            "– Enter: reconnect"
        }));
        let s = exit_status(
            &ShellExit::Disconnected(DisconnectReason::Cancelled),
            "web",
            false,
        );
        assert_eq!(
            notice(&s),
            if de {
                "[Verbindungsaufbau abgebrochen] – Enter: neu verbinden"
            } else {
                "[Connecting canceled] – Enter: reconnect"
            }
        );
        assert_eq!(
            exit_status(&ShellExit::Code(3), "web", true),
            ExitStatus::exited(Some(3))
        );
        assert_eq!(
            notice(&exit_status(&ShellExit::Closed, "web", true)),
            if de {
                "[Sitzung beendet] – Enter: neue Sitzung"
            } else {
                "[Session ended] – Enter: new session"
            }
        );
    }

    #[test]
    fn style_ignores_empty_values() {
        let s = BlockStyle::of(&HostAppSettings {
            theme: Some(" ".into()),
            font_size: Some(1.0),
            font_family: Some("Consolas".into()),
            ..HostAppSettings::default()
        });
        assert_eq!(s.theme, None);
        assert_eq!(s.font_size, None);
        assert_eq!(s.font_family.as_deref(), Some("Consolas"));
    }

    /// Restored blocks connect without prompts; Enter (restart) allows them. Only a closed port
    /// on 127.0.0.1 is contacted (connection refused).
    #[test]
    fn restore_connects_without_prompts_and_enter_with_prompts() {
        use tangram_term::{History, TermOptions, Terminal};
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let dir = tangram_testutil::TestDir::new("rs-remote-test");
        let mut params = HostParams::new("127.0.0.1");
        params.alias = "test".into();
        params.user = "u".into();
        params.port = port;
        params.identity_agent = IdentityAgent::None;
        params.default_identity_dir = Some(dir.to_path_buf());
        params.user_known_hosts_files = vec![dir.join("known_hosts")];
        params.global_known_hosts_files = Vec::new();
        let waker: Waker = Arc::new(|| {});
        let mgr = Arc::new(SshManager::new(Arc::clone(&waker)).unwrap());
        let slot = SshSlot::new(params, PromptPolicy::NoPrompts);
        let starter = SshStarter {
            mgr: Arc::clone(&mgr),
            slot: Arc::clone(&slot),
            name: "test".into(),
            command: None,
            notes: Vec::new(),
        };
        // Whether the attempt that ended could ask the user (the app's dialogs depend on it).
        let ended_with_prompts = || {
            mgr.drain_events().into_iter().find_map(|e| match e {
                tangram_ssh::SshEvent::State {
                    state: tangram_ssh::ConnState::Disconnected(_),
                    prompts,
                    ..
                } => Some(prompts),
                _ => None,
            })
        };
        let mut term = Terminal::with_backend(
            starter,
            TermSize::new(5, 100),
            TermOptions::default(),
            waker,
            &History::default(),
        )
        .unwrap();
        let wait_end = |term: &Terminal| {
            let t0 = Instant::now();
            while term.is_running() {
                assert!(t0.elapsed() < Duration::from_secs(20), "no end");
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        wait_end(&term);
        let text = term.export_text(20);
        // Written by the shell's worker thread, in the program's language.
        let connecting = t::term_end::connecting(Text::data("test")).resolve();
        assert!(text.contains(&connecting), "{text}");
        let prefix = t::term_end::no_connection(Text::data("test"), Text::data("@"))
            .resolve()
            .split('@')
            .next()
            .unwrap_or_default()
            .to_owned();
        assert!(text.contains(&prefix), "{text}");
        assert!(text.contains(&format!("127.0.0.1:{port}")), "{text}");
        assert!(term.exit_status().is_some_and(|s| s.is_disconnected()));
        assert!(matches!(
            slot.status(),
            Some(ShellStatus::Exited(ShellExit::Disconnected(_)))
        ));
        assert_eq!(ended_with_prompts(), Some(false));

        // Enter: a new channel, now with prompts.
        term.restart().unwrap();
        wait_end(&term);
        assert_eq!(ended_with_prompts(), Some(true));
        assert_eq!(slot.key().to_string(), format!("u@test:{port}"));
    }

    #[test]
    fn output_reader_puts_the_status_line_first() {
        let flag = Arc::new(AtomicBool::new(false));
        let mut r = OutputReader {
            prefix: b"pre\r\n".to_vec(),
            pos: 0,
            inner: Box::new(io::Cursor::new(b"remote".to_vec())),
            got_output: Arc::clone(&flag),
        };
        let mut out = Vec::new();
        r.read_to_end(&mut out).unwrap();
        assert_eq!(out, b"pre\r\nremote");
        assert!(flag.load(Ordering::Acquire));
    }
}
