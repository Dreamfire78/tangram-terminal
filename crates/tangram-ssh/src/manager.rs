//! [`SshManager`]: owns the Tokio runtime and all connections, shares one connection per target
//! between shells, collects events for the app.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{mpsc, oneshot, watch};

use crate::connection::{ConnCmd, run_connection};
use crate::error::{DisconnectReason, NeedsInput, SshWarning, StartError};
use crate::exec::{ExecHandle, ExecOptions, new_exec};
use crate::params::HostParams;
use crate::prompt::{PromptAnswer, PromptId, PromptKind, PromptRequest, Remember};
use crate::shell::{OpenFailure, ShellExit, ShellHandle, ShellOptions, new_shell};
use tangram_secrets::SecretStore;

/// Callback that wakes the UI (e.g. `ctx.request_repaint()`). Called from runtime threads after
/// new events were queued or a shell changed its state.
pub use tangram_base::Waker;
use tangram_base::lock;

/// Identifies a connection target. Shells with the same key share one SSH connection.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ConnectionKey {
    /// Alias (connection name).
    pub name: String,
    /// Login name.
    pub user: String,
    /// Real host name.
    pub host: String,
    /// Port.
    pub port: u16,
}

impl ConnectionKey {
    /// Creates a key.
    pub fn new(
        name: impl Into<String>,
        user: impl Into<String>,
        host: impl Into<String>,
        port: u16,
    ) -> ConnectionKey {
        ConnectionKey {
            name: name.into(),
            user: user.into(),
            host: host.into(),
            port,
        }
    }

    /// Name of the target in texts: the alias, or the host name when there is no alias.
    pub fn display_name(&self) -> &str {
        if self.name.is_empty() {
            &self.host
        } else {
            &self.name
        }
    }

    /// Key for these parameters (alias, user, host name, port).
    pub fn of(params: &HostParams) -> ConnectionKey {
        ConnectionKey::new(
            params.alias.clone(),
            params.user.clone(),
            params.hostname.clone(),
            params.port,
        )
    }
}

impl fmt::Display for ConnectionKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.port == 22 {
            write!(f, "{}@{}", self.user, self.name)
        } else {
            write!(f, "{}@{}:{}", self.user, self.name, self.port)
        }
    }
}

/// Whether a connection attempt may ask the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromptPolicy {
    /// Ask via [`SshEvent::Prompt`] (normal case: the user opened the connection).
    Interactive,
    /// Never ask: if input is needed, the attempt ends with [`ConnState::NeedsInput`]
    /// (restoring blocks after a restart; the app then shows "Enter: verbinden").
    NoPrompts,
}

/// State of a connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnState {
    /// TCP, key exchange or authentication in progress.
    Connecting,
    /// A prompt is open and waits for the user.
    WaitingForInput,
    /// Authenticated; shells can be opened.
    Connected,
    /// Ended in [`PromptPolicy::NoPrompts`] mode because input is needed.
    NeedsInput(NeedsInput),
    /// Ended (or failed) with a reason.
    Disconnected(DisconnectReason),
}

impl ConnState {
    /// `true` while connecting, waiting for input or connected.
    pub fn is_live(&self) -> bool {
        matches!(
            self,
            ConnState::Connecting | ConnState::WaitingForInput | ConnState::Connected
        )
    }
}

/// Entry of [`SshManager::connections`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionInfo {
    /// Target.
    pub key: ConnectionKey,
    /// Current state.
    pub state: ConnState,
    /// Jump hosts (labels), first hop first.
    pub jumps: Vec<String>,
}

/// Event for the app; fetch with [`SshManager::drain_events`].
#[derive(Debug)]
pub enum SshEvent {
    /// A connection changed its state.
    State {
        /// The connection.
        connection: ConnectionKey,
        /// New state.
        state: ConnState,
        /// The attempt may ask the user: started with [`PromptPolicy::Interactive`] or joined
        /// by such a connect. Tells the app whether the user is waiting for this attempt
        /// (e.g. a changed host key is then shown as a dialog, not only in the block).
        prompts: bool,
    },
    /// The user must answer a question (no time limit).
    Prompt(PromptRequest),
    /// A prompt is obsolete (the attempt ended, e.g. by `disconnect`); close its dialog.
    PromptClosed {
        /// Id of the prompt.
        id: PromptId,
    },
    /// Banner text of the server, shown before login.
    Banner {
        /// The connection.
        connection: ConnectionKey,
        /// Host (differs for jump hosts).
        host: String,
        /// Text of the server.
        text: String,
    },
    /// Something went wrong without ending the connection (e.g. known_hosts not writable).
    Warning {
        /// The connection.
        connection: ConnectionKey,
        /// What happened.
        warning: SshWarning,
    },
}

struct ConnEntry {
    generation: u64,
    state: ConnState,
    cmd_tx: mpsc::UnboundedSender<ConnCmd>,
    allow_prompts: Arc<AtomicBool>,
    jumps: Vec<String>,
    /// [`HostParams::alive_check`] of the parameters the connection was made with.
    alive_check: Option<Duration>,
}

/// State shared between the manager and the runtime tasks.
pub(crate) struct Shared {
    events: Mutex<VecDeque<SshEvent>>,
    conns: Mutex<HashMap<ConnectionKey, ConnEntry>>,
    next_id: AtomicU64,
    pub(crate) waker: Waker,
    /// Store for named and remembered passwords/passphrases; `None`: none.
    secrets: Mutex<Option<Arc<dyn SecretStore>>>,
    key_approvals: Mutex<Option<Arc<dyn KeyApprovals>>>,
}

/// The key files on other computers the user agreed to open ([`crate::PromptKind::ForeignKeyFile`]). The app keeps
/// them in its configuration; the paths are compared in one spelling (`tangram_base::netpath::compare_key`).
pub trait KeyApprovals: Send + Sync {
    /// Whether the user agreed to open `path`.
    fn is_approved(&self, path: &std::path::Path) -> bool;
    /// Remembers that the user agreed to open `path` (called on the runtime of the manager; a failure to save only
    /// means the question comes again next time).
    fn approve(&self, path: &std::path::Path);
}

impl Shared {
    pub(crate) fn push_event(&self, ev: SshEvent) {
        lock(&self.events).push_back(ev);
        (self.waker)();
    }

    pub(crate) fn next_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Sets the state of connection `key` if it still belongs to attempt `generation`.
    pub(crate) fn set_state(&self, key: &ConnectionKey, generation: u64, state: ConnState) {
        let changed = {
            let mut conns = lock(&self.conns);
            match conns.get_mut(key) {
                // An ended attempt never comes back to life (late events of its tasks).
                Some(e) if e.generation == generation && e.state != state && e.state.is_live() => {
                    e.state = state.clone();
                    Some(e.allow_prompts.load(Ordering::SeqCst))
                }
                _ => None,
            }
        };
        if let Some(prompts) = changed {
            self.push_event(SshEvent::State {
                connection: key.clone(),
                state,
                prompts,
            });
        }
    }
}

/// Asks the user on behalf of one connection attempt.
#[derive(Clone)]
pub(crate) struct Prompter {
    pub(crate) shared: Arc<Shared>,
    pub(crate) key: ConnectionKey,
    pub(crate) generation: u64,
    pub(crate) allow: Arc<AtomicBool>,
    /// Set when the attempt ends: open prompts are withdrawn.
    pub(crate) cancel: Arc<watch::Sender<bool>>,
    /// Store for stored passwords/passphrases at the start of the attempt.
    pub(crate) secrets: Option<Arc<dyn SecretStore>>,
    /// Approved key files on other computers at the start of the attempt.
    pub(crate) key_approvals: Option<Arc<dyn KeyApprovals>>,
}

struct PromptGuard<'a> {
    shared: &'a Shared,
    id: PromptId,
    done: bool,
}

impl Drop for PromptGuard<'_> {
    fn drop(&mut self) {
        if !self.done {
            self.shared
                .push_event(SshEvent::PromptClosed { id: self.id });
        }
    }
}

impl Prompter {
    /// Asks and waits for the answer. `Err(NeedsInput)` without asking if prompts are not
    /// allowed; `Err(Cancelled)` if the user cancelled.
    pub(crate) async fn ask(
        &self,
        host: &str,
        kind: PromptKind,
        needs: NeedsInput,
        remember: Option<Remember>,
    ) -> Result<PromptAnswer, DisconnectReason> {
        if !self.allow.load(Ordering::SeqCst) {
            return Err(DisconnectReason::NeedsInput(needs));
        }
        let mut cancel = self.cancel.subscribe();
        if *cancel.borrow_and_update() {
            return Err(DisconnectReason::ByUser);
        }
        let id = self.shared.next_id();
        let (tx, rx) = oneshot::channel();
        let mut guard = PromptGuard {
            shared: &self.shared,
            id,
            done: false,
        };
        self.shared
            .set_state(&self.key, self.generation, ConnState::WaitingForInput);
        self.shared.push_event(SshEvent::Prompt(PromptRequest {
            id,
            connection: self.key.clone(),
            host: host.to_owned(),
            kind,
            remember,
            responder: Some(tx),
        }));
        let answer = tokio::select! {
            a = rx => a,
            _ = cancel.wait_for(|c| *c) => return Err(DisconnectReason::ByUser),
        };
        guard.done = true;
        self.shared
            .set_state(&self.key, self.generation, ConnState::Connecting);
        match answer {
            Ok(PromptAnswer::Cancel) | Err(_) => Err(DisconnectReason::Cancelled),
            Ok(a) => Ok(a),
        }
    }

    /// Withdraws open prompts of this attempt (and refuses new ones).
    pub(crate) fn cancel_prompts(&self) {
        self.cancel.send_replace(true);
    }

    pub(crate) fn warn(&self, warning: SshWarning) {
        self.shared.push_event(SshEvent::Warning {
            connection: self.key.clone(),
            warning,
        });
    }

    pub(crate) fn banner(&self, host: &str, text: &str) {
        self.shared.push_event(SshEvent::Banner {
            connection: self.key.clone(),
            host: host.to_owned(),
            text: crate::shell::sanitize_banner(text),
        });
    }
}

/// Owns all SSH connections. Create once (lazily, when the first SSH block is opened) and keep
/// it for the lifetime of the app. All methods return immediately.
pub struct SshManager {
    shared: Arc<Shared>,
    runtime: Option<tokio::runtime::Runtime>,
}

/// Number of runtime worker threads (SSH is I/O-bound; two are plenty).
const WORKER_THREADS: usize = 2;

impl SshManager {
    /// Starts the runtime (two worker threads named `tangram-ssh`). No network access happens here.
    pub fn new(waker: Waker) -> Result<SshManager, StartError> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(WORKER_THREADS)
            .thread_name("tangram-ssh")
            .enable_all()
            .build()
            .map_err(StartError)?;
        Ok(SshManager {
            shared: Arc::new(Shared {
                events: Mutex::new(VecDeque::new()),
                conns: Mutex::new(HashMap::new()),
                next_id: AtomicU64::new(0),
                waker,
                secrets: Mutex::new(None),
                key_approvals: Mutex::new(None),
            }),
            runtime: Some(runtime),
        })
    }

    /// Sets the store for passwords and passphrases. With a store, each login step
    /// first tries the named secret of the connection ([`HostParams::password_secret`] /
    /// [`HostParams::passphrase_secret`]), then the remembered entry, and only then asks;
    /// prompts offer the "merken" checkbox ([`crate::prompt::Remember`]) and accepted values
    /// are stored when it was ticked. Applies to connection attempts started afterwards.
    /// `None` (default): nothing is read or stored, prompts say that storing is unavailable.
    pub fn set_secret_store(&self, store: Option<Arc<dyn SecretStore>>) {
        *lock(&self.shared.secrets) = store;
    }

    /// Sets where approved key files on other computers are looked up and remembered
    /// ([`HostParams::foreign_identity_files`]). Applies to connection attempts started afterwards. `None`
    /// (default): nothing counts as approved, every such key file is asked for, a "yes" holds for that attempt.
    pub fn set_key_approvals(&self, approvals: Option<Arc<dyn KeyApprovals>>) {
        *lock(&self.shared.key_approvals) = approvals;
    }

    /// Starts connecting to `params` unless a live connection to the same target exists.
    /// With [`PromptPolicy::Interactive`], a running "no prompts" attempt may ask from now on.
    pub fn connect(&self, params: &HostParams, policy: PromptPolicy) -> ConnectionKey {
        self.ensure(params, policy).0
    }

    fn ensure(
        &self,
        params: &HostParams,
        policy: PromptPolicy,
    ) -> (ConnectionKey, mpsc::UnboundedSender<ConnCmd>) {
        let key = ConnectionKey::of(params);
        let mut conns = lock(&self.shared.conns);
        if let Some(e) = conns.get(&key)
            && e.state.is_live()
            && !e.cmd_tx.is_closed()
        {
            if policy == PromptPolicy::Interactive {
                e.allow_prompts.store(true, Ordering::SeqCst);
            }
            return (key, e.cmd_tx.clone());
        }
        let generation = self.shared.next_id();
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let allow = Arc::new(AtomicBool::new(policy == PromptPolicy::Interactive));
        conns.insert(
            key.clone(),
            ConnEntry {
                generation,
                state: ConnState::Connecting,
                cmd_tx: cmd_tx.clone(),
                allow_prompts: allow.clone(),
                jumps: params.proxy_jump.iter().map(HostParams::label).collect(),
                alive_check: params.alive_check,
            },
        );
        drop(conns);
        self.shared.push_event(SshEvent::State {
            connection: key.clone(),
            state: ConnState::Connecting,
            prompts: policy == PromptPolicy::Interactive,
        });
        let prompter = Prompter {
            shared: self.shared.clone(),
            key: key.clone(),
            generation,
            allow,
            cancel: Arc::new(watch::channel(false).0),
            secrets: lock(&self.shared.secrets).clone(),
            key_approvals: lock(&self.shared.key_approvals).clone(),
        };
        if let Some(rt) = &self.runtime {
            rt.spawn(run_connection(prompter, params.clone(), cmd_rx));
        }
        (key, cmd_tx)
    }

    /// Opens a shell (or runs `opts.command`) on the connection to `params`; connects first if
    /// needed. Returns at once; the shell reports its progress via [`ShellHandle::status`].
    pub fn open_shell(
        &self,
        params: &HostParams,
        opts: ShellOptions,
        policy: PromptPolicy,
    ) -> ShellHandle {
        let (handle, mut request) = new_shell(ConnectionKey::of(params), opts, &self.shared);
        for _ in 0..2 {
            let (_, tx) = self.ensure(params, policy);
            match tx.send(ConnCmd::OpenShell(request)) {
                Ok(()) => return handle,
                // The attempt ended just now; the next round starts a new one.
                Err(mpsc::error::SendError(ConnCmd::OpenShell(r))) => request = r,
                Err(_) => break,
            }
        }
        handle
    }

    /// Runs `opts.command` on an exec channel (no PTY, binary stdin/stdout, stderr apart) of the **existing**
    /// connection `key`; several channels share it with the shells. Never connects and never asks: if the
    /// connection is not [`ConnState::Connected`], the handle has ended at once
    /// ([`ShellExit::Disconnected`] with the reason, or [`ShellExit::OpenFailed`]).
    pub fn open_exec(&self, key: &ConnectionKey, opts: ExecOptions) -> ExecHandle {
        let (handle, request) = new_exec(key.clone(), opts, &self.shared);
        let target = {
            let conns = lock(&self.shared.conns);
            match conns.get(key) {
                Some(e) if e.state == ConnState::Connected && !e.cmd_tx.is_closed() => {
                    Ok(e.cmd_tx.clone())
                }
                Some(ConnEntry {
                    state: ConnState::Disconnected(r),
                    ..
                }) => Err(ShellExit::Disconnected(r.clone())),
                _ => Err(ShellExit::OpenFailed(OpenFailure::NoConnection)),
            }
        };
        match target {
            Ok(tx) => {
                if let Err(mpsc::error::SendError(ConnCmd::OpenExec(r))) =
                    tx.send(ConnCmd::OpenExec(request))
                {
                    // The connection ended just now.
                    let reason = match self.state(key) {
                        Some(ConnState::Disconnected(r)) => ShellExit::Disconnected(r),
                        _ => ShellExit::OpenFailed(OpenFailure::NoConnection),
                    };
                    r.fail(reason);
                }
            }
            Err(exit) => request.fail(exit),
        }
        handle
    }

    /// Current state of a connection.
    pub fn state(&self, key: &ConnectionKey) -> Option<ConnState> {
        lock(&self.shared.conns).get(key).map(|e| e.state.clone())
    }

    /// All known connections (also ended ones until [`SshManager::forget`]), sorted by key.
    pub fn connections(&self) -> Vec<ConnectionInfo> {
        let mut v: Vec<ConnectionInfo> = lock(&self.shared.conns)
            .iter()
            .map(|(k, e)| ConnectionInfo {
                key: k.clone(),
                state: e.state.clone(),
                jumps: e.jumps.clone(),
            })
            .collect();
        v.sort_by(|a, b| a.key.cmp(&b.key));
        v
    }

    /// Checks an established connection now (after waking up or a network change): the server is asked for
    /// an answer, and the connection ends with [`DisconnectReason::KeepaliveTimeout`] when nothing at all arrives
    /// from it `within` this time (any data counts, not just the answer). A check while one runs starts it again
    /// from now. Does nothing for a connection that is not [`ConnState::Connected`]: it never connects or asks.
    pub fn probe(&self, key: &ConnectionKey, within: Duration) {
        if let Some(e) = lock(&self.shared.conns).get(key)
            && e.state == ConnState::Connected
        {
            let _ = e.cmd_tx.send(ConnCmd::Probe(within));
        }
    }

    /// [`Self::probe`] with the connection's own time ([`HostParams::alive_check`]). Returns whether a check
    /// started: not for a connection that is not [`ConnState::Connected`] nor for one without a check
    /// (`ServerAliveInterval 0`).
    pub fn check_alive(&self, key: &ConnectionKey) -> bool {
        if let Some(e) = lock(&self.shared.conns).get(key)
            && e.state == ConnState::Connected
            && let Some(within) = e.alive_check
        {
            let _ = e.cmd_tx.send(ConnCmd::Probe(within));
            return true;
        }
        false
    }

    /// Closes the connection (all its shells end with [`DisconnectReason::ByUser`]); also
    /// cancels a running attempt and its open prompt.
    pub fn disconnect(&self, key: &ConnectionKey) {
        if let Some(e) = lock(&self.shared.conns).get(key) {
            let _ = e.cmd_tx.send(ConnCmd::Disconnect);
        }
    }

    /// Closes all connections.
    pub fn disconnect_all(&self) {
        for e in lock(&self.shared.conns).values() {
            let _ = e.cmd_tx.send(ConnCmd::Disconnect);
        }
    }

    /// Removes an ended connection from [`SshManager::connections`]. Live connections stay.
    pub fn forget(&self, key: &ConnectionKey) {
        let mut conns = lock(&self.shared.conns);
        if conns.get(key).is_some_and(|e| !e.state.is_live()) {
            conns.remove(key);
        }
    }

    /// Takes all queued events.
    pub fn drain_events(&self) -> Vec<SshEvent> {
        lock(&self.shared.events).drain(..).collect()
    }
}

impl Drop for SshManager {
    fn drop(&mut self) {
        self.disconnect_all();
        if let Some(rt) = self.runtime.take() {
            // Never block the UI thread on network shutdown.
            rt.shutdown_background();
        }
    }
}
