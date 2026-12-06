//! Secret Service backend (the freedesktop.org Secret Service API over D-Bus, as offered by GNOME Keyring,
//! KWallet or KeePassXC). Linux only.
//!
//! Entries live in the default collection with the attributes `application=tangram` and `key=<target name>`
//! (the same target names and prefixes as on Windows); the label is the clear-text description.
//!
//! Nothing touches D-Bus before the first call. All D-Bus traffic runs on one worker thread with its own
//! Tokio runtime; callers wait for the answer with a deadline, so a hanging keyring never blocks them for
//! long, and after a timeout the store fails at once for a while. A locked collection is unlocked through
//! the desktop's prompt: only a *patient* store (see [`SecretServiceStore::patient`]) waits for the user to
//! answer it, every other caller gets [`SecretError::Locked`] at once while the prompt stays open.

use std::collections::HashMap;
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, UNIX_EPOCH};

use secret_service::{Collection, EncryptionType, SecretService};
use tokio::sync::mpsc;
use zbus::DBusError as _;
use zeroize::Zeroizing;

use crate::error::{Result, SecretError};
use crate::key::{SecretKey, check_test_prefix, default_prefix, validate_name};
use crate::store::{SecretEntry, SecretStore};

/// Value of the `application` attribute of every entry.
pub const APPLICATION: &str = "tangram";
const ATTR_APPLICATION: &str = "application";
const ATTR_KEY: &str = "key";
/// Content type of the stored values (as libsecret writes passwords).
const CONTENT_TYPE: &str = "text/plain; charset=utf8";

/// Time limits of the store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timeouts {
    /// Connecting: the bus, possibly starting the keyring (D-Bus activation), the key exchange.
    pub connect: Duration,
    /// One D-Bus call of an operation; longer means the keyring hangs.
    pub call: Duration,
    /// How long a caller that cannot wait (the UI thread) waits for an answer. The worker may go on
    /// (a slow first connection is then ready for the next call).
    pub wait: Duration,
    /// How long a patient caller waits for the user to answer the unlock prompt.
    pub prompt: Duration,
    /// How long calls fail at once after a timeout (the keyring hangs).
    pub cooldown: Duration,
    /// How long calls fail at once after the keyring was found missing.
    pub missing_cooldown: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(5),
            call: Duration::from_secs(3),
            wait: Duration::from_secs(4),
            prompt: Duration::from_secs(120),
            cooldown: Duration::from_secs(30),
            missing_cooldown: Duration::from_secs(10),
        }
    }
}

/// How long an unlock may take before a caller that cannot wait is told "locked" (an unlock without
/// a prompt answers well within this).
const QUICK_UNLOCK: Duration = Duration::from_millis(300);

/// Whether a session bus can be there, without any D-Bus traffic: `DBUS_SESSION_BUS_ADDRESS` (a
/// `unix:path=` socket must exist) or `$XDG_RUNTIME_DIR/bus`. `false` means no keyring can answer.
pub fn session_bus_present() -> bool {
    bus_present(
        std::env::var("DBUS_SESSION_BUS_ADDRESS").ok().as_deref(),
        std::env::var_os("XDG_RUNTIME_DIR").as_deref(),
    )
}

fn bus_present(address: Option<&str>, runtime_dir: Option<&std::ffi::OsStr>) -> bool {
    match address.map(str::trim).filter(|a| !a.is_empty()) {
        Some(a) => a.split(';').any(address_may_work),
        None => match runtime_dir.filter(|d| !d.is_empty()) {
            Some(d) => std::path::Path::new(d).join("bus").exists(),
            // Without a runtime dir the path is not known here: let the first call find out.
            None => true,
        },
    }
}

/// Only a plain `unix:path=` address can be checked without connecting; any other kind counts as usable.
fn address_may_work(address: &str) -> bool {
    let Some(params) = address.strip_prefix("unix:") else {
        return !address.is_empty();
    };
    match params.split(',').find_map(|kv| kv.strip_prefix("path=")) {
        Some(p) => std::path::Path::new(&unescape(p)).exists(),
        None => true,
    }
}

/// Undoes the `%XX` escapes of a D-Bus address value.
fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let Some(v) = s
                .get(i + 1..i + 3)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The attributes of an entry.
fn attributes(target: &str) -> HashMap<&str, &str> {
    HashMap::from([(ATTR_APPLICATION, APPLICATION), (ATTR_KEY, target)])
}

/// The label of an entry: the description, or the target name if there is none (keyring managers
/// show the label; an empty one would be a blank line).
fn label_for(description: &str, target: &str) -> String {
    if description.trim().is_empty() {
        target.to_owned()
    } else {
        description.to_owned()
    }
}

/// Reverse of [`label_for`].
fn description_from(label: String, target: &str) -> String {
    if label == target {
        String::new()
    } else {
        label
    }
}

/// The value of an item as text; the bytes are wiped whatever happens.
fn into_text(bytes: Vec<u8>) -> Zeroizing<String> {
    match String::from_utf8(bytes) {
        Ok(s) => Zeroizing::new(s),
        Err(e) => {
            let bytes = Zeroizing::new(e.into_bytes());
            Zeroizing::new(String::from_utf8_lossy(&bytes).into_owned())
        }
    }
}

/// [`SecretStore`] backed by the Secret Service of the session bus.
#[derive(Clone)]
pub struct SecretServiceStore {
    prefix: String,
    patient: bool,
    shared: Arc<Shared>,
}

impl std::fmt::Debug for SecretServiceStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretServiceStore")
            .field("prefix", &self.prefix)
            .field("patient", &self.patient)
            .finish_non_exhaustive()
    }
}

impl Default for SecretServiceStore {
    fn default() -> Self {
        Self::new()
    }
}

/// What all handles of one store share: the worker and its status.
struct Shared {
    /// Bus address; `None`: the session bus.
    address: Option<String>,
    timeouts: Timeouts,
    status: Arc<Status>,
    /// Sends to the worker; started on first use, restarted if it ended.
    sender: Mutex<Option<mpsc::UnboundedSender<Job>>>,
}

/// What the worker reports to the callers.
#[derive(Default)]
struct Status {
    inner: Mutex<StatusInner>,
}

#[derive(Default)]
struct StatusInner {
    /// When the worker started on the job it is doing.
    busy_since: Option<Instant>,
    /// The desktop asks the user to unlock the collection.
    prompting: bool,
    /// Until then every call fails at once with this error.
    cooldown: Option<(Instant, SecretError)>,
}

impl Status {
    fn lock(&self) -> MutexGuard<'_, StatusInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// One request to the worker.
struct Job {
    op: Op,
    prefix: String,
    patient: bool,
    /// After this the caller has given up: the job is not started (or not finished) any more.
    deadline: Instant,
    reply: std_mpsc::SyncSender<Result<Answer>>,
}

enum Op {
    Get(SecretKey),
    Set {
        key: SecretKey,
        value: Zeroizing<String>,
        description: String,
    },
    Delete(SecretKey),
    Rename {
        from: String,
        to: String,
    },
    List,
}

enum Answer {
    Value(Option<Zeroizing<String>>),
    Done,
    Entries(Vec<SecretEntry>),
}

impl SecretServiceStore {
    /// Store on the session bus with the default prefix (`tangram:` or the `TANGRAM_HOME`-derived dev
    /// prefix). Does not connect yet.
    pub fn new() -> Self {
        Self::build(None, default_prefix(), Timeouts::default())
    }

    /// Store with an explicit prefix, for tests. The production prefix `tangram:` is refused so that tests
    /// can never touch the user's entries.
    pub fn with_prefix(prefix: &str) -> Result<Self> {
        check_test_prefix(prefix)?;
        Ok(Self::build(None, prefix.to_owned(), Timeouts::default()))
    }

    /// Store on the bus at `address` (`None`: the session bus) with a test prefix and own time limits, for
    /// tests.
    pub fn with_bus(address: Option<&str>, prefix: &str, timeouts: Timeouts) -> Result<Self> {
        check_test_prefix(prefix)?;
        Ok(Self::build(
            address.map(str::to_owned),
            prefix.to_owned(),
            timeouts,
        ))
    }

    fn build(address: Option<String>, prefix: String, timeouts: Timeouts) -> Self {
        Self {
            prefix,
            patient: false,
            shared: Arc::new(Shared {
                address,
                timeouts,
                status: Arc::default(),
                sender: Mutex::new(None),
            }),
        }
    }

    /// The same store for callers that may wait (not the UI thread): if the collection is locked, calls
    /// wait until the user answered the desktop's unlock prompt (at most [`Timeouts::prompt`]).
    pub fn patient(&self) -> Self {
        Self {
            patient: true,
            ..self.clone()
        }
    }

    /// The target-name prefix in use.
    pub fn prefix(&self) -> &str {
        &self.prefix
    }

    fn timeout_error(d: Duration) -> SecretError {
        SecretError::Timeout {
            secs: d.as_secs().max(1),
        }
    }

    /// How long a caller waits for its answer.
    fn patience(&self) -> Duration {
        let t = self.shared.timeouts;
        // Connecting and the operation itself; a patient caller also waits for the unlock prompt.
        if self.patient {
            t.connect + t.call * 4 + t.prompt
        } else {
            t.wait
        }
    }

    /// The error to report at once instead of asking the worker, if any.
    fn fail_fast(&self) -> Option<SecretError> {
        let t = self.shared.timeouts;
        let mut st = self.shared.status.lock();
        if let Some((until, err)) = &st.cooldown {
            if Instant::now() < *until {
                return Some(err.clone());
            }
            st.cooldown = None;
        }
        match st.busy_since {
            // The worker waits for the user: only a patient caller queues up behind it.
            Some(_) if st.prompting => (!self.patient).then_some(SecretError::Locked),
            // The worker hangs in a call (it gives up by itself soon).
            Some(since) if since.elapsed() > t.call => Some(Self::timeout_error(t.call)),
            _ => None,
        }
    }

    fn sender(&self) -> Result<mpsc::UnboundedSender<Job>> {
        let mut slot = self.shared.sender.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(s) = slot.as_ref().filter(|s| !s.is_closed()) {
            return Ok(s.clone());
        }
        let s = spawn_worker(
            self.shared.address.clone(),
            self.shared.timeouts,
            Arc::clone(&self.shared.status),
        )?;
        *slot = Some(s.clone());
        Ok(s)
    }

    fn call(&self, op: Op) -> Result<Answer> {
        if let Some(e) = self.fail_fast() {
            return Err(e);
        }
        let patience = self.patience();
        let (tx, rx) = std_mpsc::sync_channel(1);
        let job = Job {
            op,
            prefix: self.prefix.clone(),
            patient: self.patient,
            deadline: Instant::now() + patience,
            reply: tx,
        };
        if self.sender()?.send(job).is_err() {
            return Err(worker_gone());
        }
        match rx.recv_timeout(patience) {
            Ok(r) => r,
            Err(std_mpsc::RecvTimeoutError::Timeout) => {
                if self.shared.status.lock().prompting {
                    Err(SecretError::Locked)
                } else {
                    Err(Self::timeout_error(patience))
                }
            }
            Err(std_mpsc::RecvTimeoutError::Disconnected) => Err(worker_gone()),
        }
    }
}

fn worker_gone() -> SecretError {
    SecretError::Internal {
        what: "the D-Bus worker of the secret store ended",
    }
}

impl SecretStore for SecretServiceStore {
    fn get(&self, key: &SecretKey) -> Result<Option<Zeroizing<String>>> {
        match self.call(Op::Get(key.clone())) {
            Ok(Answer::Value(v)) => Ok(v),
            Ok(_) => Err(unexpected()),
            // Without a keyring nothing is remembered; only a named secret the user referred to is an error.
            Err(SecretError::NoService) if !matches!(key, SecretKey::Named(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn set(&self, key: &SecretKey, value: &str, description: &str) -> Result<()> {
        key.validate(&self.prefix)?;
        self.call(Op::Set {
            key: key.clone(),
            value: Zeroizing::new(value.to_owned()),
            description: description.to_owned(),
        })
        .map(|_| ())
    }

    fn delete(&self, key: &SecretKey) -> Result<()> {
        match self.call(Op::Delete(key.clone())) {
            Ok(_) | Err(SecretError::NoService) => Ok(()),
            Err(e) => Err(e),
        }
    }

    fn rename(&self, from: &str, to: &str) -> Result<()> {
        validate_name(to)?;
        self.call(Op::Rename {
            from: from.to_owned(),
            to: to.to_owned(),
        })
        .map(|_| ())
    }

    fn list(&self) -> Result<Vec<SecretEntry>> {
        match self.call(Op::List)? {
            Answer::Entries(l) => Ok(l),
            _ => Err(unexpected()),
        }
    }
}

fn unexpected() -> SecretError {
    SecretError::Internal {
        what: "unexpected answer of the D-Bus worker",
    }
}

// --- worker -----------------------------------------------------------------------------------------

fn spawn_worker(
    address: Option<String>,
    timeouts: Timeouts,
    status: Arc<Status>,
) -> Result<mpsc::UnboundedSender<Job>> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| SecretError::Internal {
            what: "cannot start the D-Bus runtime",
        })?;
    let (tx, rx) = mpsc::unbounded_channel();
    let worker = Worker {
        address,
        timeouts,
        status,
    };
    std::thread::Builder::new()
        .name("secret-service".to_owned())
        .spawn(move || runtime.block_on(worker.run(rx)))
        .map_err(|_| SecretError::Internal {
            what: "cannot start the D-Bus thread",
        })?;
    Ok(tx)
}

struct Worker {
    address: Option<String>,
    timeouts: Timeouts,
    status: Arc<Status>,
}

/// How an unlock ended.
enum Unlocked {
    /// Before the caller was answered: go on with its request.
    InTime,
    /// After the caller was told "locked" (it could not wait).
    AfterAnswer,
}

/// Outcome of one attempt: the answer, or a reason to reconnect and try once more.
enum Attempt {
    Final(Result<Answer>),
    Retry(SecretError),
}

impl Worker {
    async fn run(self, mut rx: mpsc::UnboundedReceiver<Job>) {
        let mut service: Option<SecretService<'static>> = None;
        while let Some(job) = rx.recv().await {
            if Instant::now() >= job.deadline {
                // The caller has given up already (it waited behind a hanging call or a prompt).
                continue;
            }
            self.status.lock().busy_since = Some(Instant::now());
            let result = self.handle(&mut service, &job).await;
            {
                let mut st = self.status.lock();
                st.busy_since = None;
                st.prompting = false;
                let cooldown = match &result {
                    Err(e @ SecretError::Timeout { .. }) => Some((self.timeouts.cooldown, e)),
                    Err(e @ SecretError::NoService) => Some((self.timeouts.missing_cooldown, e)),
                    _ => None,
                };
                if let Some((d, e)) = cooldown {
                    st.cooldown = Some((Instant::now() + d, e.clone()));
                }
            }
            if matches!(result, Err(SecretError::Timeout { .. })) {
                // A hanging keyring: start afresh next time.
                service = None;
            }
            // The caller may be gone (or already answered "locked"); that is fine.
            let _ = job.reply.try_send(result);
        }
    }

    async fn handle(
        &self,
        service: &mut Option<SecretService<'static>>,
        job: &Job,
    ) -> Result<Answer> {
        for attempt in 0..2 {
            if service.is_none() {
                *service = Some(self.connect().await?);
            }
            let Some(ss) = service.as_ref() else {
                return Err(worker_gone());
            };
            match self.perform(ss, job).await {
                Attempt::Final(r) => return r,
                Attempt::Retry(e) => {
                    // The connection or the session may be stale (the keyring restarted): reconnect once.
                    *service = None;
                    if attempt == 1 {
                        return Err(e);
                    }
                }
            }
        }
        Err(worker_gone())
    }

    async fn connect(&self) -> Result<SecretService<'static>> {
        let limit = self.timeouts.connect;
        let connect = async {
            let builder = match &self.address {
                Some(a) => zbus::connection::Builder::address(a.as_str()),
                None => zbus::connection::Builder::session(),
            };
            let conn = builder
                .method_timeout(self.timeouts.call)
                .build()
                .await
                .map_err(|e| self.retimed(connect_error(e)))?;
            SecretService::connect_with_existing(EncryptionType::Dh, conn)
                .await
                .map_err(|e| self.mapped(&e))
        };
        match tokio::time::timeout(limit, connect).await {
            Ok(r) => r,
            Err(_) => Err(SecretServiceStore::timeout_error(limit)),
        }
    }

    /// Runs `fut` with the call time limit and maps its error.
    async fn step<T>(
        &self,
        fut: impl Future<Output = std::result::Result<T, secret_service::Error>>,
    ) -> Result<T> {
        match tokio::time::timeout(self.timeouts.call, fut).await {
            Ok(r) => r.map_err(|e| self.mapped(&e)),
            Err(_) => Err(SecretServiceStore::timeout_error(self.timeouts.call)),
        }
    }

    async fn perform(&self, ss: &SecretService<'_>, job: &Job) -> Attempt {
        let collection = match self.step(ss.get_default_collection()).await {
            Ok(c) => c,
            Err(SecretError::Internal { what: NO_RESULT }) => {
                return Attempt::Final(Err(SecretError::NoDefaultCollection));
            }
            Err(e) => return attempt_from(Err(e)),
        };
        let locked = match self.step(collection.is_locked()).await {
            Ok(l) => l,
            Err(e) => return attempt_from(Err(e)),
        };
        if let Op::List = job.op {
            // Listing never asks the user (the UI lists every few seconds); a locked collection may not
            // show its entries.
            return match self.list(&collection, &job.prefix).await {
                Err(SecretError::Service { .. }) if locked => {
                    Attempt::Final(Err(SecretError::Locked))
                }
                r => attempt_from(r),
            };
        }
        if locked {
            match self.unlock(&collection, job).await {
                Ok(Unlocked::InTime) => {}
                // The caller was told "locked" already: it must not find the change done after all.
                Ok(Unlocked::AfterAnswer) => return Attempt::Final(Err(SecretError::Locked)),
                Err(e) => return Attempt::Final(Err(e)),
            }
        }
        if Instant::now() >= job.deadline {
            // The caller was told "locked" or has given up: do not change anything behind its back.
            return Attempt::Final(Err(SecretError::Locked));
        }
        attempt_from(self.operate(&collection, job).await)
    }

    /// Unlocks the collection; the desktop may ask the user. A caller that cannot wait is answered
    /// "locked" as soon as a prompt is needed; the prompt stays open, so a later call finds the collection
    /// unlocked.
    async fn unlock(&self, collection: &Collection<'_>, job: &Job) -> Result<Unlocked> {
        let mut unlock = std::pin::pin!(collection.unlock());
        let mut answered = false;
        if !job.patient {
            if let Ok(r) = tokio::time::timeout(QUICK_UNLOCK, &mut unlock).await {
                return r.map(|()| Unlocked::InTime).map_err(|e| self.mapped(&e));
            }
            let _ = job.reply.try_send(Err(SecretError::Locked));
            answered = true;
        }
        self.status.lock().prompting = true;
        let r = tokio::time::timeout(self.timeouts.prompt, &mut unlock).await;
        self.status.lock().prompting = false;
        match r {
            Ok(Ok(())) if answered => Ok(Unlocked::AfterAnswer),
            Ok(Ok(())) => Ok(Unlocked::InTime),
            Ok(Err(e)) => Err(self.mapped(&e)),
            // Nobody answered the prompt: the collection stays locked (the keyring itself does not hang).
            Err(_) => Err(SecretError::Locked),
        }
    }

    /// Maps an error of the crate; a timeout of a D-Bus call reports the call time limit.
    fn mapped(&self, e: &secret_service::Error) -> SecretError {
        self.retimed(map_error(e))
    }

    fn retimed(&self, e: SecretError) -> SecretError {
        match e {
            SecretError::Timeout { .. } => SecretServiceStore::timeout_error(self.timeouts.call),
            e => e,
        }
    }

    async fn operate(&self, collection: &Collection<'_>, job: &Job) -> Result<Answer> {
        let prefix = job.prefix.as_str();
        match &job.op {
            Op::Get(key) => {
                let target = key.target_name(prefix);
                let items = self
                    .step(collection.search_items(attributes(&target)))
                    .await?;
                let Some(item) = items.first() else {
                    return Ok(Answer::Value(None));
                };
                let bytes = self.step(item.get_secret()).await?;
                Ok(Answer::Value(Some(into_text(bytes))))
            }
            Op::Set {
                key,
                value,
                description,
            } => {
                let target = key.target_name(prefix);
                let label = label_for(description, &target);
                // `replace` matches on the attributes, which name exactly this entry.
                self.step(collection.create_item(
                    &label,
                    attributes(&target),
                    value.as_bytes(),
                    true,
                    CONTENT_TYPE,
                ))
                .await?;
                Ok(Answer::Done)
            }
            Op::Delete(key) => {
                let target = key.target_name(prefix);
                let items = self
                    .step(collection.search_items(attributes(&target)))
                    .await?;
                // Every copy (another program may have written a duplicate).
                for item in &items {
                    self.step(item.delete()).await?;
                }
                Ok(Answer::Done)
            }
            Op::Rename { from, to } => {
                let from_target = SecretKey::Named(from.clone()).target_name(prefix);
                let to_target = SecretKey::Named(to.clone()).target_name(prefix);
                let items = self
                    .step(collection.search_items(attributes(&from_target)))
                    .await?;
                if items.is_empty() {
                    return Err(SecretError::NotFound);
                }
                if from == to {
                    return Ok(Answer::Done);
                }
                let existing = self
                    .step(collection.search_items(attributes(&to_target)))
                    .await?;
                if !existing.is_empty() {
                    return Err(SecretError::AlreadyExists);
                }
                // The value never leaves the keyring: only the attributes change.
                for item in &items {
                    self.step(item.set_attributes(attributes(&to_target)))
                        .await?;
                }
                Ok(Answer::Done)
            }
            Op::List => self.list(collection, prefix).await,
        }
    }

    async fn list(&self, collection: &Collection<'_>, prefix: &str) -> Result<Answer> {
        let items = self
            .step(collection.search_items(HashMap::from([(ATTR_APPLICATION, APPLICATION)])))
            .await?;
        let mut out: Vec<SecretEntry> = Vec::new();
        for item in &items {
            let attrs = self.step(item.get_attributes()).await?;
            let Some(target) = attrs.get(ATTR_KEY) else {
                continue;
            };
            let Some(key) = SecretKey::parse_target(prefix, target) else {
                continue;
            };
            if out.iter().any(|e| e.key == key) {
                continue;
            }
            let label = self.step(item.get_label()).await?;
            let modified = self
                .step(item.get_modified())
                .await
                .ok()
                .filter(|s| *s > 0)
                .map(|s| UNIX_EPOCH + Duration::from_secs(s));
            out.push(SecretEntry {
                key,
                description: description_from(label, target),
                modified,
            });
        }
        out.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(Answer::Entries(out))
    }
}

/// Errors that a fresh connection cannot change are final; anything else is worth one more try.
fn attempt_from(r: Result<Answer>) -> Attempt {
    match r {
        Err(e @ SecretError::Service { .. }) => Attempt::Retry(e),
        r => Attempt::Final(r),
    }
}

/// Detail text of [`secret_service::Error::NoResult`] (no default collection when asking for it).
const NO_RESULT: &str = "no result";

fn connect_error(e: zbus::Error) -> SecretError {
    match &e {
        zbus::Error::Address(_) | zbus::Error::InterfaceNotFound => SecretError::NoService,
        zbus::Error::InputOutput(io) | zbus::Error::Connection(io, _) => match io.kind() {
            std::io::ErrorKind::NotFound
            | std::io::ErrorKind::ConnectionRefused
            | std::io::ErrorKind::PermissionDenied => SecretError::NoService,
            std::io::ErrorKind::TimedOut => SecretServiceStore::timeout_error(Duration::ZERO),
            _ => SecretError::Service {
                detail: e.to_string(),
            },
        },
        _ => zbus_error(&e),
    }
}

fn map_error(e: &secret_service::Error) -> SecretError {
    use secret_service::Error as E;
    match e {
        E::Unavailable => SecretError::NoService,
        E::Locked | E::Prompt | E::PromptDisconnected => SecretError::Locked,
        E::NoResult => SecretError::Internal { what: NO_RESULT },
        E::Zbus(z) => zbus_error(z),
        E::ZbusFdo(f) => by_name(f.name().as_str()).unwrap_or_else(|| SecretError::Service {
            detail: f.to_string(),
        }),
        other => SecretError::Service {
            detail: other.to_string(),
        },
    }
}

fn zbus_error(e: &zbus::Error) -> SecretError {
    let named = match e {
        zbus::Error::MethodError(name, _, _) => by_name(name.as_str()),
        zbus::Error::FDO(f) => by_name(f.name().as_str()),
        zbus::Error::InputOutput(io) if io.kind() == std::io::ErrorKind::TimedOut => {
            Some(SecretServiceStore::timeout_error(Duration::ZERO))
        }
        _ => None,
    };
    named.unwrap_or_else(|| SecretError::Service {
        detail: e.to_string(),
    })
}

/// The kinds a D-Bus error name stands for.
fn by_name(name: &str) -> Option<SecretError> {
    match name {
        "org.freedesktop.DBus.Error.ServiceUnknown"
        | "org.freedesktop.DBus.Error.NameHasNoOwner" => Some(SecretError::NoService),
        n if n.starts_with("org.freedesktop.DBus.Error.Spawn.") => Some(SecretError::NoService),
        "org.freedesktop.DBus.Error.NoReply"
        | "org.freedesktop.DBus.Error.Timeout"
        | "org.freedesktop.DBus.Error.TimedOut" => {
            Some(SecretServiceStore::timeout_error(Duration::ZERO))
        }
        "org.freedesktop.Secret.Error.IsLocked" => Some(SecretError::Locked),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: &str = "tangram-test:";

    #[test]
    fn attributes_name_the_entry_with_the_windows_target_name() {
        let key = SecretKey::SshPassword {
            user: "u".into(),
            host: "h".into(),
            port: 22,
        };
        let target = key.target_name("tangram:");
        assert_eq!(target, "tangram:ssh-password:u@h:22");
        let a = attributes(&target);
        assert_eq!(a.len(), 2);
        assert_eq!(a["application"], "tangram");
        assert_eq!(a["key"], "tangram:ssh-password:u@h:22");
        // The dev prefix of TANGRAM_HOME ends up in the key attribute as well.
        let dev = crate::key::prefix_for_home(Some("/tmp/x".as_ref()));
        assert!(dev.starts_with("tangram-dev-"));
        let a2 = SecretKey::Named("db".into()).target_name(&dev);
        assert_eq!(attributes(&a2)["key"], format!("{dev}secret:db"));
        assert_eq!(attributes(&a2)["application"], APPLICATION);
    }

    #[test]
    fn label_is_the_description_or_the_target() {
        assert_eq!(label_for("SSH u@h", "t:x"), "SSH u@h");
        assert_eq!(label_for("  ", "t:x"), "t:x");
        assert_eq!(description_from("t:x".into(), "t:x"), "");
        assert_eq!(description_from("SSH u@h".into(), "t:x"), "SSH u@h");
    }

    #[test]
    fn values_become_text_and_invalid_utf8_is_replaced() {
        assert_eq!(into_text(b"pw".to_vec()).as_str(), "pw");
        assert_eq!(into_text(vec![b'a', 0xff]).as_str(), "a\u{fffd}");
    }

    #[test]
    fn bus_detection_without_dbus_traffic() {
        let dir = std::env::temp_dir().join(format!("tangram-bus-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("bus");
        std::fs::write(&sock, b"").unwrap();
        let present = format!("unix:path={}", sock.display());
        assert!(bus_present(Some(&present), None));
        assert!(!bus_present(
            Some("unix:path=/nonexistent/tangram/bus"),
            None
        ));
        // One usable address of several is enough; other kinds cannot be checked.
        assert!(bus_present(
            Some(&format!("unix:path=/nonexistent/x;{present}")),
            None
        ));
        assert!(bus_present(Some("unix:abstract=/tmp/dbus-x"), None));
        assert!(bus_present(Some("tcp:host=localhost,port=1"), None));
        // Without an address: the socket in the runtime dir.
        assert!(bus_present(None, Some(dir.as_os_str())));
        assert!(!bus_present(None, Some("/nonexistent/tangram".as_ref())));
        assert!(bus_present(Some("  "), Some(dir.as_os_str())));
        assert_eq!(unescape("/tmp/a%20b"), "/tmp/a b");
        assert_eq!(unescape("/tmp/a%2"), "/tmp/a%2");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn error_names_map_to_kinds() {
        assert_eq!(
            by_name("org.freedesktop.DBus.Error.ServiceUnknown"),
            Some(SecretError::NoService)
        );
        assert_eq!(
            by_name("org.freedesktop.DBus.Error.Spawn.ChildExited"),
            Some(SecretError::NoService)
        );
        assert_eq!(
            by_name("org.freedesktop.Secret.Error.IsLocked"),
            Some(SecretError::Locked)
        );
        assert!(matches!(
            by_name("org.freedesktop.DBus.Error.NoReply"),
            Some(SecretError::Timeout { .. })
        ));
        assert_eq!(by_name("org.example.Other"), None);
        assert_eq!(
            map_error(&secret_service::Error::Prompt),
            SecretError::Locked
        );
        assert_eq!(
            map_error(&secret_service::Error::Unavailable),
            SecretError::NoService
        );
    }

    #[test]
    fn production_prefix_is_refused_for_tests() {
        assert!(SecretServiceStore::with_prefix("tangram:").is_err());
        assert!(SecretServiceStore::with_prefix("").is_err());
        let s = SecretServiceStore::with_prefix(P).unwrap();
        assert_eq!(s.prefix(), P);
        assert!(!s.patient);
        assert!(s.patient().patient);
    }

    fn quick() -> Timeouts {
        Timeouts {
            connect: Duration::from_millis(300),
            call: Duration::from_millis(300),
            wait: Duration::from_millis(600),
            prompt: Duration::from_secs(5),
            cooldown: Duration::from_secs(30),
            missing_cooldown: Duration::from_secs(30),
        }
    }

    #[test]
    fn without_a_bus_remembered_entries_are_absent_and_storing_fails() {
        let s =
            SecretServiceStore::with_bus(Some("unix:path=/nonexistent/tangram/bus"), P, quick())
                .unwrap();
        let start = Instant::now();
        let remembered = SecretKey::SshPassword {
            user: "u".into(),
            host: "h".into(),
            port: 22,
        };
        assert_eq!(s.get(&remembered), Ok(None));
        assert_eq!(
            s.get(&SecretKey::Named("n".into())),
            Err(SecretError::NoService)
        );
        assert_eq!(s.set(&remembered, "x", ""), Err(SecretError::NoService));
        assert_eq!(s.delete(&remembered), Ok(()));
        assert_eq!(s.list(), Err(SecretError::NoService));
        assert_eq!(s.rename("a", "b"), Err(SecretError::NoService));
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "fast without a bus"
        );
    }

    /// A bus that accepts the connection and then never answers: the first call times out after its
    /// deadline, later calls fail at once instead of blocking again.
    #[test]
    fn a_hanging_bus_never_blocks_long() {
        let dir = std::env::temp_dir().join(format!("tangram-hang-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bus");
        let _ = std::fs::remove_file(&path);
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let hold = std::thread::spawn(move || {
            // Accept and keep the streams open without ever writing.
            let mut held = Vec::new();
            for s in listener.incoming().take(4) {
                match s {
                    Ok(s) => held.push(s),
                    Err(_) => break,
                }
            }
            std::thread::sleep(Duration::from_secs(3));
            drop(held);
        });
        let s = SecretServiceStore::with_bus(
            Some(&format!("unix:path={}", path.display())),
            P,
            quick(),
        )
        .unwrap();
        let key = SecretKey::Named("n".into());
        let start = Instant::now();
        assert!(matches!(s.get(&key), Err(SecretError::Timeout { .. })));
        let first = start.elapsed();
        assert!(first < Duration::from_secs(2), "first call took {first:?}");
        let start = Instant::now();
        assert!(matches!(s.list(), Err(SecretError::Timeout { .. })));
        assert!(matches!(
            s.set(&key, "x", ""),
            Err(SecretError::Timeout { .. })
        ));
        assert!(
            start.elapsed() < Duration::from_millis(100),
            "later calls fail at once"
        );
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir_all(&dir);
        drop(hold);
    }
}
