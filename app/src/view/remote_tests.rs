//! Tests of the remote sources: the state the views show, the link on the app's helpers, and
//! the views' file system and system data through a helper served in-process over pipes
//! (`tangram_helper::serve`), standing in for the helper management.

use super::*;
use std::io::{PipeWriter, Write};
use std::sync::mpsc::Sender;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use tangram_fs::{
    Appended, Chunk, Entry, ErrorKind, FileContent, FileInfo, FollowEvent, FollowHandle,
    FollowOptions, FsError, FsEvent, TextFormat, WatchHandle,
};
use tangram_proto::{Connection, RemoteFs, RemoteSystem};
use tangram_ssh::{DisconnectReason, NeedsInput};
use tangram_sys::{LocalSystem, ProcessInfo, Signal, SysError, SystemSample, TreeReport};

use crate::view::source::SourceHandle;
use crate::view::source::tests::FakeFs;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ----- the state the views show -----------------------------------------------------------

#[test]
fn the_views_show_the_helper_and_the_connection() {
    use HelperState as H;
    let up = Some(ConnState::Connected);
    let cases: Vec<(H, Option<ConnState>, bool, LinkState)> = vec![
        (H::NotConnected, None, false, LinkState::NotConnected(None)),
        (
            H::NotConnected,
            Some(ConnState::Connecting),
            false,
            LinkState::Connecting,
        ),
        (
            H::NotConnected,
            Some(ConnState::WaitingForInput),
            false,
            LinkState::Connecting,
        ),
        (H::NotConnected, up.clone(), false, LinkState::Starting),
        (H::Checking, up.clone(), false, LinkState::Starting),
        (H::Idle, up.clone(), false, LinkState::Starting),
        (H::Starting, up.clone(), true, LinkState::Reconnecting),
        (H::Installing, up.clone(), false, LinkState::Installing),
        (
            H::NeedsInstall { update: true },
            up.clone(),
            false,
            LinkState::Missing { update: true },
        ),
        (
            H::Ready { generation: 3 },
            up.clone(),
            true,
            LinkState::Ready,
        ),
        (
            H::Failed(tangram_remote::HelperFailure::NotStarted),
            up.clone(),
            false,
            LinkState::Failed(LinkWhy::Helper(H::Failed(
                tangram_remote::HelperFailure::NotStarted,
            ))),
        ),
        (
            H::Unsupported(tangram_remote::Unsupported::NotLinux { os: "plan9".into() }),
            up.clone(),
            false,
            LinkState::Unavailable(LinkWhy::Helper(H::Unsupported(
                tangram_remote::Unsupported::NotLinux { os: "plan9".into() },
            ))),
        ),
    ];
    for (h, ssh, was, want) in cases {
        assert_eq!(link_state(&h, ssh.as_ref(), was), want, "{h:?} {ssh:?}");
    }
    // Why the SSH connection is not up.
    let s = link_state(
        &H::NotConnected,
        Some(&ConnState::NeedsInput(NeedsInput::Password)),
        false,
    );
    assert!(matches!(&s, LinkState::NotConnected(Some(_))), "{s:?}");
    assert!(
        s.text("web")
            .resolve_in(tangram_i18n::Lang::De)
            .starts_with("Nicht verbunden mit web: ")
    );
    let s = link_state(
        &H::NotConnected,
        Some(&ConnState::Disconnected(DisconnectReason::ByUser)),
        true,
    );
    assert!(matches!(s, LinkState::NotConnected(Some(_))));
    // Switched off: a text without a button.
    assert!(matches!(
        link_state(&H::Off, up.as_ref(), false),
        LinkState::Unavailable(_)
    ));
    assert!(LinkState::Connecting.busy() && !LinkState::Missing { update: false }.busy());
    assert_eq!(
        LinkState::Reconnecting
            .text("web")
            .resolve_in(tangram_i18n::Lang::De),
        "Verbindung getrennt – verbinde neu …"
    );
}

/// A fake SSH connection whose state the test sets.
#[derive(Clone, Default)]
pub(crate) struct FakeSsh {
    state: Arc<Mutex<Option<ConnState>>>,
    /// Calls of `connect`: (interactive?).
    pub connects: Arc<Mutex<Vec<bool>>>,
}

impl FakeSsh {
    pub fn set(&self, s: Option<ConnState>) {
        *lock(&self.state) = s;
    }
}

impl SshPort for FakeSsh {
    fn state(&self) -> Option<ConnState> {
        lock(&self.state).clone()
    }
    fn connect(&self, interactive: bool) {
        lock(&self.connects).push(interactive);
        self.set(Some(ConnState::Connecting));
    }
}

#[test]
fn a_restored_block_connects_without_prompts_and_verbinden_with() {
    // The app's helpers without any connection: the helper state is "not connected".
    let mgr = Arc::new(tangram_ssh::SshManager::new(Arc::new(|| {})).unwrap());
    let helpers = Helpers::new(mgr, Arc::new(|| {}));
    let ssh = FakeSsh::default();
    let key = ConnectionKey::new("web", "u", "web.example", 22);
    let link = HubLink::new("web", key.clone(), helpers, Box::new(ssh.clone()));
    assert_eq!(link.state(), LinkState::NotConnected(None));
    assert_eq!(link.connection_key(), Some(key));
    assert_eq!(link.generation(), 0);
    // A restored block: without prompts.
    link.connect(false);
    assert_eq!(*lock(&ssh.connects), [false]);
    assert_eq!(link.state(), LinkState::Connecting);
    // A password would be needed: the block says so and waits for "Verbinden".
    ssh.set(Some(ConnState::NeedsInput(NeedsInput::Password)));
    assert!(matches!(link.state(), LinkState::NotConnected(Some(_))));
    link.connect(true);
    assert_eq!(*lock(&ssh.connects), [false, true], "now with prompts");
    // Already connected: nothing to connect.
    ssh.set(Some(ConnState::Connected));
    link.connect(true);
    assert_eq!(lock(&ssh.connects).len(), 2);
    let t = link.target().unwrap();
    assert_eq!(t.style, PathStyle::Posix);
    assert!(t.home.is_none() && t.helper_pid.is_none());
    assert!(link.can_install());
}

// ----- a stand-in for the helper management: one helper over pipes -------------------------

/// The helper's output; dropping the pipe end makes the client see the end of the helper.
#[derive(Clone)]
struct KillableOut(Arc<Mutex<Option<PipeWriter>>>);

impl Write for KillableOut {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match lock(&self.0).as_mut() {
            Some(w) => w.write(buf),
            None => Err(std::io::ErrorKind::BrokenPipe.into()),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match lock(&self.0).as_mut() {
            Some(w) => w.flush(),
            None => Ok(()),
        }
    }
}

type MakeFs = Box<dyn Fn() -> Arc<dyn FileSystem> + Send + Sync>;

/// Serves the file system `fs` makes with `tangram_helper::serve` on a thread over pipes; `poll`
/// starts it again after it ended (like the hub).
pub(crate) struct PipeLink {
    fs: MakeFs,
    current: Mutex<Option<(Connection, KillableOut)>>,
    generation: AtomicU64,
    target: Mutex<Option<TargetInfo>>,
}

impl PipeLink {
    pub fn new(fs: impl Fn() -> Arc<dyn FileSystem> + Send + Sync + 'static) -> Arc<Self> {
        let l = Arc::new(Self {
            fs: Box::new(fs),
            current: Mutex::new(None),
            generation: AtomicU64::new(0),
            target: Mutex::new(None),
        });
        l.start();
        l
    }

    fn start(&self) {
        let (c_read, s_write) = std::io::pipe().unwrap();
        let (s_read, c_write) = std::io::pipe().unwrap();
        let out = KillableOut(Arc::new(Mutex::new(Some(s_write))));
        let fs = (self.fs)();
        let server_out = out.clone();
        std::thread::spawn(move || {
            let sys: Arc<dyn SystemSource> = Arc::new(LocalSystem::new());
            let opts = tangram_helper::ServeOptions::default();
            let _ = tangram_helper::serve(s_read, server_out, fs, sys, opts);
        });
        let conn =
            Connection::connect(c_read, c_write, tangram_proto::ClientOptions::default()).unwrap();
        let w = conn.welcome();
        *lock(&self.target) = Some(TargetInfo {
            style: w.path_style,
            home: w.home.clone(),
            helper_pid: Some(w.pid),
            own_pids: Vec::new(),
        });
        *lock(&self.current) = Some((conn, out));
        self.generation.fetch_add(1, Ordering::AcqRel);
    }

    /// Ends the running helper (as if its process died).
    pub fn kill(&self) {
        if let Some((_, out)) = lock(&self.current).as_ref() {
            lock(&out.0).take();
        }
        let until = Instant::now() + Duration::from_secs(10);
        while self.conn().is_some() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn conn(&self) -> Option<Connection> {
        lock(&self.current)
            .as_ref()
            .map(|(c, _)| c.clone())
            .filter(|c| !c.is_closed())
    }
}

impl HelperLink for PipeLink {
    fn host(&self) -> &str {
        "web"
    }
    fn state(&self) -> LinkState {
        if self.conn().is_some() {
            LinkState::Ready
        } else {
            LinkState::Reconnecting
        }
    }
    fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }
    fn target(&self) -> Option<TargetInfo> {
        lock(&self.target).clone()
    }
    fn poll(&self) {
        if self.conn().is_none() {
            self.start();
        }
    }
    fn connect(&self, _interactive: bool) {}
    fn can_install(&self) -> bool {
        false
    }
    fn install(&self) {}
}

/// Every call of the views goes to the current helper connection (like `HelperFs`).
struct ProxyFs(Arc<PipeLink>);

impl ProxyFs {
    fn fs(&self, path: &str) -> tangram_fs::Result<RemoteFs> {
        self.0
            .conn()
            .map(RemoteFs::new)
            .ok_or_else(|| FsError::new(ErrorKind::Disconnected, path, "not connected"))
    }
}

impl FileSystem for ProxyFs {
    fn normalize(&self, input: &str, base: Option<&str>) -> tangram_fs::Result<String> {
        let home = self.home_dir();
        self.path_style().normalize(input, base, home.as_deref())
    }
    fn home_dir(&self) -> Option<String> {
        self.0.target().and_then(|t| t.home)
    }
    fn path_style(&self) -> PathStyle {
        self.0.target().map_or(PathStyle::Posix, |t| t.style)
    }
    fn is_local(&self) -> bool {
        false
    }
    fn list_dir(&self, path: &str) -> tangram_fs::Result<Vec<Entry>> {
        self.fs(path)?.list_dir(path)
    }
    fn stat(&self, path: &str) -> tangram_fs::Result<Entry> {
        self.fs(path)?.stat(path)
    }
    fn create_dir(&self, path: &str) -> tangram_fs::Result<()> {
        self.fs(path)?.create_dir(path)
    }
    fn create_file(&self, path: &str) -> tangram_fs::Result<()> {
        self.fs(path)?.create_file(path)
    }
    fn rename(&self, from: &str, to: &str) -> tangram_fs::Result<()> {
        self.fs(from)?.rename(from, to)
    }
    fn trash(&self, path: &str) -> tangram_fs::Result<()> {
        self.fs(path)?.trash(path)
    }
    fn remove(&self, path: &str) -> tangram_fs::Result<()> {
        self.fs(path)?.remove(path)
    }
    fn file_info(&self, path: &str) -> tangram_fs::Result<FileInfo> {
        self.fs(path)?.file_info(path)
    }
    fn read_file(&self, path: &str, max: u64) -> tangram_fs::Result<FileContent> {
        self.fs(path)?.read_file(path, max)
    }
    fn read_file_as(
        &self,
        path: &str,
        max: u64,
        enc: tangram_fs::Encoding,
        raw: bool,
    ) -> tangram_fs::Result<FileContent> {
        self.fs(path)?.read_file_as(path, max, enc, raw)
    }
    fn read_bytes(&self, path: &str, max: u64) -> tangram_fs::Result<Vec<u8>> {
        self.fs(path)?.read_bytes(path, max)
    }
    fn write_file(
        &self,
        path: &str,
        text: &str,
        format: TextFormat,
        expected: Option<SystemTime>,
    ) -> tangram_fs::Result<FileInfo> {
        self.fs(path)?.write_file(path, text, format, expected)
    }
    fn watch(&self, path: &str, tx: Sender<FsEvent>) -> tangram_fs::Result<WatchHandle> {
        self.fs(path)?.watch(path, tx)
    }
    fn read_tail(&self, path: &str, lines: usize, max: u64) -> tangram_fs::Result<Chunk> {
        self.fs(path)?.read_tail(path, lines, max)
    }
    fn read_appended(&self, path: &str, offset: u64, max: u64) -> tangram_fs::Result<Appended> {
        self.fs(path)?.read_appended(path, offset, max)
    }
    fn follow(
        &self,
        path: &str,
        opts: FollowOptions,
        tx: Sender<FollowEvent>,
    ) -> tangram_fs::Result<FollowHandle> {
        self.fs(path)?.follow(path, opts, tx)
    }
}

/// The system data of the current helper connection.
struct ProxySys(Arc<PipeLink>);

impl ProxySys {
    fn sys(&self) -> tangram_sys::Result<RemoteSystem> {
        match self.0.conn() {
            Some(c) => RemoteSystem::new(c),
            None => Err(SysError::new(
                tangram_sys::ErrorKind::Disconnected,
                "not connected",
            )),
        }
    }
}

impl SystemSource for ProxySys {
    fn sample(&self) -> tangram_sys::Result<SystemSample> {
        self.sys()?.sample()
    }
    fn processes(&self) -> tangram_sys::Result<Vec<ProcessInfo>> {
        self.sys()?.processes()
    }
    fn terminate(&self, pid: u32, signal: Signal) -> tangram_sys::Result<()> {
        self.sys()?.terminate(pid, signal)
    }
    fn terminate_tree(&self, pid: u32, signal: Signal) -> tangram_sys::Result<TreeReport> {
        self.sys()?.terminate_tree(pid, signal)
    }
}

struct PipeProvider(Arc<PipeLink>);

impl Provider for PipeProvider {
    fn file_system(&self) -> Arc<dyn FileSystem> {
        Arc::new(ProxyFs(self.0.clone()))
    }
    fn system(&self) -> Arc<dyn SystemSource> {
        Arc::new(ProxySys(self.0.clone()))
    }
    fn link(&self) -> Option<Arc<dyn HelperLink>> {
        Some(self.0.clone())
    }
}

/// Polls until `done` or 10 s.
pub(crate) fn poll_until(link: &dyn HelperLink, done: impl Fn(&LinkState) -> bool) -> LinkState {
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        link.poll();
        let s = link.state();
        if done(&s) || Instant::now() > until {
            return s;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn handle_on(link: Arc<PipeLink>) -> Arc<SourceHandle> {
    Arc::new(SourceHandle::new(
        tangram_layout::Source::remote("web"),
        Box::new(PipeProvider(link)),
        Arc::new(|| {}),
    ))
}

/// A remote source "web" on the POSIX fake helper, ready (for view tests).
pub(crate) fn remote_handle() -> (Arc<SourceHandle>, Arc<PipeLink>) {
    let link = PipeLink::new(|| Arc::new(FakeFs::posix()));
    (handle_on(link.clone()), link)
}

/// A remote source on a helper that serves this machine's files (host paths), ready.
pub(crate) fn local_helper() -> (Arc<SourceHandle>, Arc<PipeLink>) {
    let link = PipeLink::new(|| Arc::new(tangram_fs::LocalFs::new()));
    (handle_on(link.clone()), link)
}

/// A folder of its own under the temp folder.
fn temp_dir(name: &str) -> tangram_testutil::TestDir {
    tangram_testutil::TestDir::new(&format!("remote-{name}"))
}

#[test]
fn a_remote_source_has_the_targets_rules_and_names_its_machine() {
    let (h, link) = remote_handle();
    assert!(!h.is_local());
    assert_eq!(h.style(), PathStyle::Posix);
    assert_eq!(h.home_dir(), "/home/u");
    assert_eq!(h.host(), Some("web"));
    assert_eq!(h.state(), LinkState::Ready);
    assert_eq!(h.generation(), 1);
    assert_eq!(
        h.own_pid(),
        Some(std::process::id()),
        "the helper (in-process)"
    );
    // The session link's helper and the session daemon are Tangram too.
    if let Some(t) = lock(&link.target).as_mut() {
        t.own_pids = vec![7, 8];
    }
    assert_eq!(h.own_pids(), vec![std::process::id(), 7, 8]);
    link.kill();
    assert_eq!(h.state(), LinkState::Reconnecting);
    // Rules and home stay known while disconnected.
    assert_eq!(h.style(), PathStyle::Posix);
    assert_eq!(h.home_dir(), "/home/u");
    poll_until(&*link, |s| *s == LinkState::Ready);
    assert_eq!(h.generation(), 2);
}

#[test]
fn files_are_written_and_logs_followed_through_the_helper() {
    let dir = temp_dir("write");
    let (h, _link) = local_helper();
    let fs = h.fs().fs();
    let file = dir.join("a.txt").to_string_lossy().into_owned();
    // Save as the editor does (new file, then a change with the time seen when reading).
    let info = fs
        .write_file(&file, "eins\n", TextFormat::default(), None)
        .unwrap();
    let again = fs
        .write_file(&file, "eins\nzwei\n", TextFormat::default(), info.modified)
        .unwrap();
    assert_eq!(again.size, 10);
    match fs.read_file(&file, 1 << 20).unwrap() {
        FileContent::Text { text, .. } => assert_eq!(text, "eins\nzwei\n"),
        other => panic!("{other:?}"),
    }
    // A log followed through the helper sees what is appended.
    let log = dir.join("app.log");
    std::fs::write(&log, "start\n").unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let opts = FollowOptions {
        initial_lines: 10,
        interval: Duration::from_millis(20),
        ..FollowOptions::default()
    };
    let handle = fs.follow(&log.to_string_lossy(), opts, tx).unwrap();
    let mut seen = String::new();
    let until = Instant::now() + Duration::from_secs(10);
    let mut appended = false;
    while !seen.contains("weiter") && Instant::now() < until {
        if let Ok(FollowEvent::Data(c)) = rx.recv_timeout(Duration::from_millis(50)) {
            seen.push_str(&c.text);
        }
        if seen.contains("start") && !appended {
            let mut f = std::fs::OpenOptions::new().append(true).open(&log).unwrap();
            f.write_all(b"weiter\n").unwrap();
            appended = true;
        }
    }
    assert!(
        seen.contains("start\n") && seen.contains("weiter\n"),
        "{seen:?}"
    );
    drop(handle);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn own_processes_are_listed_and_terminated_through_the_helper() {
    // A child of this test that waits for its input.
    #[cfg(windows)]
    let mut cmd = {
        let mut c = std::process::Command::new("findstr");
        c.arg("x");
        c
    };
    #[cfg(unix)]
    let mut cmd = std::process::Command::new("cat");
    let mut child = cmd
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let pid = child.id();
    let (h, _link) = local_helper();
    let job = h.sys().run(|s| s.processes());
    // Only a stuck helper may trip this: a process list took half a minute on a fully loaded machine (debug
    // build), so the limit is far above any slowness and the test does not depend on the machine's load.
    let until = Instant::now() + Duration::from_secs(120);
    let list = loop {
        if let Some(r) = job.try_take() {
            break r.unwrap();
        }
        assert!(Instant::now() < until, "process list");
        std::thread::sleep(Duration::from_millis(5));
    };
    assert!(list.iter().any(|p| p.pid == pid));
    let sys = ProxySys(_link.clone());
    sys.terminate(pid, Signal::Kill).unwrap();
    let until = Instant::now() + Duration::from_secs(60);
    while child.try_wait().unwrap().is_none() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(child.try_wait().unwrap().is_some(), "terminated");
    // The helper itself is protected (tangram-sys rules).
    assert!(sys.terminate(std::process::id(), Signal::Kill).is_err());
}

// ----- as another user ------------------------------------------------------------

#[test]
fn the_views_show_the_start_as_another_user_without_buttons_for_the_password() {
    use super::super::remote_ui::{Offer, offers};
    use tangram_remote::run_as::RunAsError;
    let key = HelperKey::as_user(
        ConnectionKey::new("web", "alice", "web.example", 22),
        tangram_remote::RunAs::new("root", tangram_remote::Via::Sudo),
    );
    let st = |s: RunAsState| run_as_link_state(&s, &key, Some(&ConnState::Connected), false);
    // The connection's side as for the login user.
    assert_eq!(
        st(RunAsState::Login(HelperState::NeedsInstall {
            update: false
        })),
        LinkState::Missing { update: false }
    );
    assert_eq!(st(RunAsState::Idle), LinkState::Starting);
    let auth = st(RunAsState::Authenticating);
    assert!(
        auth.busy()
            && auth
                .text("web")
                .resolve_in(tangram_i18n::Lang::De)
                .contains("als root"),
        "{auth:?}"
    );
    assert_eq!(st(RunAsState::Ready { generation: 1 }), LinkState::Ready);
    // Waiting for the user: a text and buttons, nothing pops up.
    for s in [
        RunAsState::NeedsPassword,
        RunAsState::WrongPassword,
        RunAsState::StoredPasswordRejected,
        RunAsState::Refused {
            asked: true,
            details: String::new(),
        },
    ] {
        let l = st(s.clone());
        assert!(matches!(l, LinkState::NeedsUser(..)), "{s:?}: {l:?}");
        assert!(!l.busy());
        assert!(!offers(&l, true).is_empty(), "{s:?}");
    }
    assert!(
        st(RunAsState::NeedsPassword)
            .text("web")
            .resolve_in(tangram_i18n::Lang::De)
            .contains("Passwort nötig")
    );
    // Other failures: "Erneut versuchen".
    let f = st(RunAsState::Failed {
        error: RunAsError::NoSuchUser,
        details: String::new(),
    });
    assert_eq!(offers(&f, true), vec![Offer::Retry]);
    assert!(
        f.text("web")
            .resolve_in(tangram_i18n::Lang::De)
            .contains("root"),
        "{f:?}"
    );
}

#[test]
fn a_restored_block_as_another_user_connects_without_prompts_and_never_retries() {
    let mgr = Arc::new(tangram_ssh::SshManager::new(Arc::new(|| {})).unwrap());
    let helpers = Helpers::new(mgr, Arc::new(|| {}));
    let ssh = FakeSsh::default();
    let key = ConnectionKey::new("web", "u", "web.example", 22);
    let root = tangram_remote::RunAs::new("root", tangram_remote::Via::Sudo);
    let link = HubLink::as_user(
        "web",
        key.clone(),
        Some(root.clone()),
        helpers,
        Box::new(ssh.clone()),
    );
    assert_eq!(
        link.helper_key(),
        Some(HelperKey::as_user(key.clone(), root))
    );
    assert_eq!(link.connection_key(), Some(key));
    assert_eq!(link.state(), LinkState::NotConnected(None));
    link.connect(false);
    assert_eq!(
        *lock(&ssh.connects),
        [false],
        "a restored block: without prompts"
    );
    link.poll();
    let t = link.target().unwrap();
    assert!(t.home.is_none() && t.helper_pid.is_none());
}
