//! Remote sources: the files and system data of an SSH machine, through the helper on
//! it.
//!
//! A remote [`Source`](tangram_layout::Source) gets a [`HelperLink`]: where the helper of that
//! connection stands (not connected, starting, ready, missing, failed), shown by the views while
//! it is not ready. The files and system data come from `tangram_remote::Helpers`, whose
//! file system and system objects stay valid across helper restarts and reconnects; the views
//! keep them in their workers. Path rules and the home folder never need a round trip.
//!
//! [`HubLink`] is the link of an SSH connection on the app's `Helpers`. It adds what the views
//! need on top: connecting the SSH connection when asked (a restored block without prompts,
//! "Verbinden" with prompts, like restored SSH terminals), starting an installed helper that
//! waits for its first use, and the generation the views reload on.
//!
//! A source that runs as another user has its own helper per (connection,
//! user) in the hub ([`HelperKey`]); its link shows the states of that helper's start (password
//! needed, sudo refused, ...) as placeholders. The password is asked for by a dialog.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use tangram_fs::{FileSystem, PathStyle};
use tangram_i18n::{Text, t};
use tangram_remote::{HelperKey, HelperState, Helpers, RunAsState};
use tangram_ssh::{ConnState, ConnectionKey};
use tangram_sys::SystemSource;

use super::source::Provider;

/// Where the link of a remote source stands (shown by the views while not [`Ready`]).
///
/// [`Ready`]: LinkState::Ready
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LinkState {
    /// The SSH connection is not up (never started, ended, or needs a password that a restored
    /// block does not ask for): "Nicht verbunden" with "Verbinden". The text says why, if known.
    NotConnected(Option<LinkWhy>),
    /// The SSH connection is being made (or waits for an answer in a dialog).
    Connecting,
    /// The helper is looked at or starts (first time).
    Starting,
    /// The helper ended while the connection stays; it starts again.
    Reconnecting,
    /// No helper (`update`: another version) on the target: "Installieren …".
    Missing { update: bool },
    /// The helper is being installed.
    Installing,
    /// The helper answers.
    Ready,
    /// Nothing the views can do (switched off for this machine, not Linux, not included).
    /// A text, no button.
    Unavailable(LinkWhy),
    /// Something failed (a text); "Try again".
    Failed(LinkWhy),
    /// As another user: logging in as that user.
    Authenticating(LinkWhy),
    /// As another user: waits for the user (password needed or refused, sudo refused: su
    /// instead?). The block offers the buttons, nothing pops up.
    NeedsUser(UserNeed, LinkWhy),
}

/// What a state says in words: the state it comes from, so the text follows the language at
/// the moment it is shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LinkWhy {
    /// The helper's state (switched off, not supported, failed).
    Helper(HelperState),
    /// The start as another user.
    RunAs(RunAsState, HelperKey),
    /// The SSH connection ended for this reason.
    SshLost(tangram_ssh::DisconnectReason),
    /// The SSH connection waits for this input.
    SshNeeds(tangram_ssh::NeedsInput),
    /// A ready text (data: shown as it is).
    Message(String),
}

impl LinkWhy {
    pub fn text(&self) -> Text {
        match self {
            LinkWhy::Helper(s) => crate::remote_text::helper_state(s),
            LinkWhy::RunAs(s, key) => crate::remote_text::run_as_state(s, key),
            LinkWhy::SshLost(r) => crate::conntext::reason_text(r),
            LinkWhy::SshNeeds(n) => crate::conntext::needs_text(n),
            LinkWhy::Message(m) => Text::data(m.as_str()),
        }
    }
}

impl From<&str> for LinkWhy {
    fn from(m: &str) -> Self {
        LinkWhy::Message(m.to_owned())
    }
}

/// What a block as another user waits for; the text of [`LinkState::NeedsUser`] says it
/// in words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UserNeed {
    /// No password yet (never asked, or none remembered): "Passwort eingeben".
    Password,
    /// The typed password was not accepted.
    WrongPassword,
    /// The remembered password was not accepted (never sent again; "vergessen" offered).
    StoredRejected,
    /// sudo refused: "mit su versuchen".
    Refused,
}

impl LinkState {
    /// Text for the views (`host`: the machine's name); the reasons come from the connection
    /// layer and are shown as they are.
    pub fn text(&self, host: &str) -> Text {
        match self {
            LinkState::NotConnected(None) => t::blocks::link_not_connected(host),
            LinkState::NotConnected(Some(why)) => {
                t::blocks::link_not_connected_why(host, why.text())
            }
            LinkState::Connecting => t::blocks::link_connecting(host),
            LinkState::Starting => t::blocks::link_starting(host),
            LinkState::Reconnecting => t::blocks::link_reconnecting(),
            LinkState::Missing { update: false } => t::blocks::link_missing(host),
            LinkState::Missing { update: true } => t::blocks::link_missing_update(host),
            LinkState::Installing => t::blocks::link_installing(host),
            LinkState::Ready => Text::data(""),
            LinkState::Unavailable(why)
            | LinkState::Failed(why)
            | LinkState::Authenticating(why)
            | LinkState::NeedsUser(_, why) => why.text(),
        }
    }

    /// Whether something is under way (no button, the views wait).
    pub fn busy(&self) -> bool {
        matches!(
            self,
            LinkState::Connecting
                | LinkState::Starting
                | LinkState::Reconnecting
                | LinkState::Installing
                | LinkState::Authenticating(_)
        )
    }
}

/// What the views know of the target without a round trip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TargetInfo {
    pub style: PathStyle,
    pub home: Option<String>,
    /// PID of the helper, never offered for terminating (`None`: unknown; the helper refuses
    /// to terminate itself anyway).
    pub helper_pid: Option<u32>,
    /// Further processes of Tangram there, also never offered for terminating: the helper of the durable
    /// sessions and the session daemon.
    pub own_pids: Vec<u32>,
}

/// The helper of one remote source; all calls return at once (the UI thread calls them).
pub(crate) trait HelperLink: Send + Sync {
    /// The machine's name for texts and titles.
    fn host(&self) -> &str;
    fn state(&self) -> LinkState;
    /// Counts the starts of the helper: the views load again when it changes (reconnected).
    fn generation(&self) -> u64;
    /// The target as far as known.
    fn target(&self) -> Option<TargetInfo>;
    /// Drives the link (each frame while views use it).
    fn poll(&self);
    /// "Verbinden" / "Erneut versuchen" (`interactive`: password prompts allowed); also the
    /// first start of a restored block (without prompts).
    fn connect(&self, interactive: bool);
    /// Whether "Installieren …" is offered while the helper is missing.
    fn can_install(&self) -> bool;
    /// "Installieren …" (counts as the user's consent).
    fn install(&self);
    /// The SSH connection (dialogs of a connection attempt appear over the blocks using it).
    fn connection_key(&self) -> Option<ConnectionKey> {
        None
    }
    /// The helper in the hub (connection and user); `None`: no hub helper.
    fn helper_key(&self) -> Option<HelperKey> {
        None
    }
}

// ----- a link that cannot work (connection not configured) --------------------------------

/// A remote source whose connection cannot be used at all (e.g. no longer configured).
pub(crate) struct FailedLink {
    host: String,
    why: String,
}

impl FailedLink {
    pub fn new(host: impl Into<String>, why: impl Into<String>) -> Self {
        Self {
            host: host.into(),
            why: why.into(),
        }
    }
}

impl HelperLink for FailedLink {
    fn host(&self) -> &str {
        &self.host
    }
    fn state(&self) -> LinkState {
        LinkState::Unavailable(LinkWhy::Message(self.why.clone()))
    }
    fn generation(&self) -> u64 {
        0
    }
    fn target(&self) -> Option<TargetInfo> {
        None
    }
    fn poll(&self) {}
    fn connect(&self, _interactive: bool) {}
    fn can_install(&self) -> bool {
        false
    }
    fn install(&self) {}
}

// ----- the link of an SSH connection on the app's helpers ---------------------------------

/// The SSH connection of a link (the app's `SshManager` and the resolved host).
pub(crate) trait SshPort: Send + Sync {
    /// State of the connection (`None`: the manager does not know it).
    fn state(&self) -> Option<ConnState>;
    /// Starts connecting unless a live connection exists (`interactive`: prompts allowed).
    fn connect(&self, interactive: bool);
}

/// The state the views show for a helper as another user: the connection's side as
/// [`link_state`], the start as that user from `run_as`.
pub(crate) fn run_as_link_state(
    run_as: &RunAsState,
    key: &HelperKey,
    ssh: Option<&ConnState>,
    was_ready: bool,
) -> LinkState {
    let why = || LinkWhy::RunAs(run_as.clone(), key.clone());
    match run_as {
        RunAsState::Login(h) => link_state(h, ssh, was_ready),
        RunAsState::Idle if was_ready => LinkState::Reconnecting,
        RunAsState::Idle => LinkState::Starting,
        RunAsState::Authenticating => LinkState::Authenticating(why()),
        RunAsState::Ready { .. } => LinkState::Ready,
        RunAsState::NeedsPassword => LinkState::NeedsUser(UserNeed::Password, why()),
        RunAsState::WrongPassword => LinkState::NeedsUser(UserNeed::WrongPassword, why()),
        RunAsState::StoredPasswordRejected => LinkState::NeedsUser(UserNeed::StoredRejected, why()),
        RunAsState::Refused { .. } => LinkState::NeedsUser(UserNeed::Refused, why()),
        RunAsState::Failed { .. } | RunAsState::Handshake(_) => LinkState::Failed(why()),
    }
}

/// The state the views show, from the helper's state and the SSH connection's.
/// `was_ready`: the helper ran before (a new start is a reconnect).
pub(crate) fn link_state(
    helper: &HelperState,
    ssh: Option<&ConnState>,
    was_ready: bool,
) -> LinkState {
    let starting = if was_ready {
        LinkState::Reconnecting
    } else {
        LinkState::Starting
    };
    match helper {
        HelperState::NotConnected => match ssh {
            Some(ConnState::Connecting | ConnState::WaitingForInput) => LinkState::Connecting,
            Some(ConnState::NeedsInput(n)) => {
                LinkState::NotConnected(Some(LinkWhy::SshNeeds(n.clone())))
            }
            Some(ConnState::Disconnected(r)) => {
                LinkState::NotConnected(Some(LinkWhy::SshLost(r.clone())))
            }
            // Connected, the helpers have not seen it yet.
            Some(ConnState::Connected) => starting,
            None => LinkState::NotConnected(None),
        },
        HelperState::Checking | HelperState::Starting | HelperState::Idle => starting,
        HelperState::Installing => LinkState::Installing,
        HelperState::NeedsInstall { update } => LinkState::Missing { update: *update },
        HelperState::Ready { .. } => LinkState::Ready,
        HelperState::Off | HelperState::Unsupported(_) => {
            LinkState::Unavailable(LinkWhy::Helper(helper.clone()))
        }
        HelperState::Failed(_) => LinkState::Failed(LinkWhy::Helper(helper.clone())),
    }
}

/// The link of a remote source on SSH connection `key` (see the module docs), as the login user
/// or as `hkey.run_as`.
pub(crate) struct HubLink {
    host: String,
    key: ConnectionKey,
    hkey: HelperKey,
    helpers: Helpers,
    ssh: Box<dyn SshPort>,
    /// The last generation seen ready (0: never).
    generation: AtomicU64,
}

impl HubLink {
    #[cfg(test)]
    pub fn new(
        host: impl Into<String>,
        key: ConnectionKey,
        helpers: Helpers,
        ssh: Box<dyn SshPort>,
    ) -> Self {
        Self::as_user(host, key, None, helpers, ssh)
    }

    /// The link as another user (`run_as`; `None`: the login user).
    pub fn as_user(
        host: impl Into<String>,
        key: ConnectionKey,
        run_as: Option<tangram_remote::RunAs>,
        helpers: Helpers,
        ssh: Box<dyn SshPort>,
    ) -> Self {
        Self {
            host: host.into(),
            hkey: HelperKey {
                conn: key.clone(),
                run_as,
            },
            key,
            helpers,
            ssh,
            generation: AtomicU64::new(0),
        }
    }

    fn note_generation(&self, h: &HelperState) -> u64 {
        if let HelperState::Ready { generation } = h {
            self.generation.store(*generation, Ordering::Release);
        }
        self.generation.load(Ordering::Acquire)
    }

    fn note_run_as_generation(&self, s: &RunAsState) -> u64 {
        if let RunAsState::Ready { generation } = s {
            self.generation.store(*generation, Ordering::Release);
        }
        self.generation.load(Ordering::Acquire)
    }

    fn is_run_as(&self) -> bool {
        self.hkey.run_as.is_some()
    }
}

impl HelperLink for HubLink {
    fn host(&self) -> &str {
        &self.host
    }

    fn state(&self) -> LinkState {
        if self.is_run_as() {
            let s = self.helpers.run_as_state(&self.hkey);
            let was_ready = self.note_run_as_generation(&s) > 0;
            return run_as_link_state(&s, &self.hkey, self.ssh.state().as_ref(), was_ready);
        }
        let h = self.helpers.state(&self.key);
        let was_ready = self.note_generation(&h) > 0;
        link_state(&h, self.ssh.state().as_ref(), was_ready)
    }

    fn generation(&self) -> u64 {
        if self.is_run_as() {
            return self.note_run_as_generation(&self.helpers.run_as_state(&self.hkey));
        }
        self.note_generation(&self.helpers.state(&self.key))
    }

    fn target(&self) -> Option<TargetInfo> {
        Some(TargetInfo {
            style: PathStyle::Posix,
            home: self.helpers.home_of(&self.hkey),
            helper_pid: self.helpers.helper_pid_of(&self.hkey),
            own_pids: self.helpers.own_pids(&self.key),
        })
    }

    fn poll(&self) {
        if self.is_run_as() {
            let s = self.helpers.run_as_state(&self.hkey);
            self.note_run_as_generation(&s);
            // Waiting for its first use (or started again after it ended): the automatic start
            // only (`sudo -n`, a remembered password once); never a retry.
            if s == RunAsState::Idle {
                self.helpers.ensure_key(&self.hkey);
            }
            return;
        }
        let h = self.helpers.state(&self.key);
        self.note_generation(&h);
        // Installed and waiting for its first use: the views want it now.
        if h == HelperState::Idle {
            self.helpers.ensure(&self.key);
        }
    }

    fn connect(&self, interactive: bool) {
        if self.is_run_as() {
            match self.helpers.run_as_state(&self.hkey) {
                RunAsState::Idle => self.helpers.ensure_key(&self.hkey),
                // "Erneut versuchen" is the user's: never on the restore path.
                RunAsState::Failed { .. } | RunAsState::Handshake(_) if interactive => {
                    self.helpers.retry_run_as(&self.hkey)
                }
                RunAsState::Login(HelperState::Failed(_)) => self.helpers.retry(&self.key),
                RunAsState::Login(HelperState::NotConnected)
                    if self.ssh.state() != Some(ConnState::Connected) =>
                {
                    self.ssh.connect(interactive);
                }
                _ => {}
            }
            return;
        }
        match self.helpers.state(&self.key) {
            HelperState::Failed(_) => self.helpers.retry(&self.key),
            HelperState::Idle => self.helpers.ensure(&self.key),
            HelperState::NotConnected if self.ssh.state() != Some(ConnState::Connected) => {
                self.ssh.connect(interactive);
            }
            _ => {}
        }
    }

    fn can_install(&self) -> bool {
        true
    }

    fn install(&self) {
        self.helpers.install(&self.key);
    }

    fn connection_key(&self) -> Option<ConnectionKey> {
        Some(self.key.clone())
    }

    fn helper_key(&self) -> Option<HelperKey> {
        Some(self.hkey.clone())
    }
}

/// The parts of a remote source's views (`SourceHandle`).
pub(crate) struct HubProvider {
    link: Arc<HubLink>,
}

impl HubProvider {
    pub fn new(link: Arc<HubLink>) -> Self {
        Self { link }
    }
}

impl Provider for HubProvider {
    fn file_system(&self) -> Arc<dyn FileSystem> {
        self.link.helpers.file_system_of(&self.link.hkey)
    }

    fn system(&self) -> Arc<dyn SystemSource> {
        self.link.helpers.system_of(&self.link.hkey)
    }

    fn link(&self) -> Option<Arc<dyn HelperLink>> {
        Some(self.link.clone())
    }
}

/// A source that can only say why it is not there.
pub(crate) struct FailedProvider {
    link: Arc<FailedLink>,
}

impl FailedProvider {
    pub fn new(link: FailedLink) -> Self {
        Self {
            link: Arc::new(link),
        }
    }
}

impl Provider for FailedProvider {
    fn file_system(&self) -> Arc<dyn FileSystem> {
        Arc::new(NoFs(self.link.why.clone()))
    }

    fn system(&self) -> Arc<dyn SystemSource> {
        Arc::new(NoSys(self.link.why.clone()))
    }

    fn link(&self) -> Option<Arc<dyn HelperLink>> {
        Some(self.link.clone())
    }
}

/// Files of a source that is not there (never asked: its views wait in the placeholder).
struct NoFs(String);
/// System data of a source that is not there.
struct NoSys(String);

mod none {
    use std::sync::mpsc::Sender;
    use std::time::SystemTime;

    use tangram_fs::{
        Appended, Chunk, Entry, ErrorKind, FileContent, FileInfo, FileSystem, FollowEvent,
        FollowHandle, FollowOptions, FsError, FsEvent, PathStyle, Result, TextFormat, WatchHandle,
    };
    use tangram_sys::{ProcessInfo, Signal, SysError, SystemSample, SystemSource, TreeReport};

    use super::{NoFs, NoSys};

    impl NoFs {
        fn err<T>(&self, path: &str) -> Result<T> {
            Err(FsError::new(ErrorKind::Unsupported, path, self.0.clone()))
        }
    }

    impl FileSystem for NoFs {
        fn normalize(&self, input: &str, base: Option<&str>) -> Result<String> {
            PathStyle::Posix.normalize(input, base, None)
        }
        fn home_dir(&self) -> Option<String> {
            None
        }
        fn path_style(&self) -> PathStyle {
            PathStyle::Posix
        }
        fn is_local(&self) -> bool {
            false
        }
        fn list_dir(&self, path: &str) -> Result<Vec<Entry>> {
            self.err(path)
        }
        fn stat(&self, path: &str) -> Result<Entry> {
            self.err(path)
        }
        fn create_dir(&self, path: &str) -> Result<()> {
            self.err(path)
        }
        fn create_file(&self, path: &str) -> Result<()> {
            self.err(path)
        }
        fn rename(&self, from: &str, _to: &str) -> Result<()> {
            self.err(from)
        }
        fn trash(&self, path: &str) -> Result<()> {
            self.err(path)
        }
        fn remove(&self, path: &str) -> Result<()> {
            self.err(path)
        }
        fn file_info(&self, path: &str) -> Result<FileInfo> {
            self.err(path)
        }
        fn read_file(&self, path: &str, _max: u64) -> Result<FileContent> {
            self.err(path)
        }
        fn write_file(
            &self,
            path: &str,
            _text: &str,
            _format: TextFormat,
            _expected: Option<SystemTime>,
        ) -> Result<FileInfo> {
            self.err(path)
        }
        fn watch(&self, path: &str, _tx: Sender<FsEvent>) -> Result<WatchHandle> {
            self.err(path)
        }
        fn read_tail(&self, path: &str, _lines: usize, _max: u64) -> Result<Chunk> {
            self.err(path)
        }
        fn read_appended(&self, path: &str, _offset: u64, _max: u64) -> Result<Appended> {
            self.err(path)
        }
        fn follow(
            &self,
            path: &str,
            _opts: FollowOptions,
            _tx: Sender<FollowEvent>,
        ) -> Result<FollowHandle> {
            self.err(path)
        }
    }

    impl NoSys {
        fn err<T>(&self) -> tangram_sys::Result<T> {
            Err(SysError::new(
                tangram_sys::ErrorKind::Unsupported,
                self.0.clone(),
            ))
        }
    }

    impl SystemSource for NoSys {
        fn sample(&self) -> tangram_sys::Result<SystemSample> {
            self.err()
        }
        fn processes(&self) -> tangram_sys::Result<Vec<ProcessInfo>> {
            self.err()
        }
        fn terminate(&self, _pid: u32, _signal: Signal) -> tangram_sys::Result<()> {
            self.err()
        }
        fn terminate_tree(&self, _pid: u32, _signal: Signal) -> tangram_sys::Result<TreeReport> {
            self.err()
        }
    }
}

#[cfg(test)]
#[path = "remote_tests.rs"]
pub(crate) mod tests;
