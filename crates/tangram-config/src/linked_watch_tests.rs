use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::paths::testutil::TempDir;

/// File accesses that block on `slow` (like a network drive that does not answer) until released, and count how
/// many run at the same time there.
struct Slow {
    slow: PathBuf,
    released: Mutex<bool>,
    cv: Condvar,
    running: AtomicUsize,
    most: AtomicUsize,
    calls: AtomicUsize,
}

impl Slow {
    fn new(slow: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            slow,
            released: Mutex::new(false),
            cv: Condvar::new(),
            running: AtomicUsize::new(0),
            most: AtomicUsize::new(0),
            calls: AtomicUsize::new(0),
        })
    }

    fn block(&self, path: &Path) {
        if path != self.slow {
            return;
        }
        self.calls.fetch_add(1, Ordering::SeqCst);
        let now = self.running.fetch_add(1, Ordering::SeqCst) + 1;
        self.most.fetch_max(now, Ordering::SeqCst);
        let mut g = self.released.lock().unwrap();
        while !*g {
            g = self.cv.wait(g).unwrap();
        }
        self.running.fetch_sub(1, Ordering::SeqCst);
    }

    fn release(&self) {
        *self.released.lock().unwrap() = true;
        self.cv.notify_all();
    }
}

impl LinkedAccess for Slow {
    fn stat(&self, path: &Path) -> io::Result<Option<FileStamp>> {
        self.block(path);
        FsAccess.stat(path)
    }

    fn read(&self, path: &Path, max: u64) -> io::Result<Vec<u8>> {
        self.block(path);
        FsAccess.read(path, max)
    }
}

/// Polls `f` until it holds (at most 10 s).
fn eventually(mut f: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

const ONE: &str = "[[ssh]]\nname = \"web\"\nhost = \"web.test\"\n";
const TWO: &str = "[[ssh]]\nname = \"web\"\nhost = \"web.test\"\n[[ssh]]\nname = \"db\"\n";

#[test]
fn without_linked_files_there_is_no_thread() {
    let mut w = LinkedWatcher::new(|| {});
    w.sync(Vec::new());
    assert_eq!(w.threads(), 0);
    assert!(!w.poll() && w.data().is_empty());
}

#[test]
fn a_file_that_does_not_answer_slows_down_nothing_else() {
    let dir = TempDir::new("linked-slow");
    let fast = dir.0.join("fast.toml");
    let slow = dir.0.join("slow.toml");
    std::fs::write(&fast, ONE).unwrap();
    std::fs::write(&slow, ONE).unwrap();
    let access = Slow::new(slow.clone());
    let mut w = LinkedWatcher::with_access(
        Arc::clone(&access) as Arc<dyn LinkedAccess>,
        Duration::from_millis(30),
        || {},
    )
    .with_hang_after(Duration::from_millis(100));

    // The start (and the own files) do not wait for any linked file.
    let t = Instant::now();
    w.sync(vec![
        ("slow".into(), slow.clone()),
        ("fast".into(), fast.clone()),
    ]);
    let paths = crate::paths::Paths::in_home(dir.0.join("app"));
    let own = crate::resolve::Connections::load(&paths, &crate::ssh_config::SshLocations::none());
    assert!(own.entries().is_empty());
    assert!(
        t.elapsed() < Duration::from_millis(500),
        "{:?}",
        t.elapsed()
    );

    // The other file is read meanwhile.
    assert!(eventually(|| {
        w.poll();
        w.data().iter().any(|(id, _)| id == "fast")
    }));
    assert_eq!(w.status("fast").unwrap().state, LinkedState::Loaded);
    assert_eq!(w.status("fast").unwrap().count, 1);
    // The slow one reports that it does not answer.
    assert!(eventually(
        || w.status("slow").unwrap().problem == Some(LinkedProblem::Hanging)
    ));
    assert_eq!(w.status("slow").unwrap().state, LinkedState::Unreachable);
    assert!(!w.first_read_pending("slow"));

    // Unlinked and linked again while it hangs: still one access, the same thread.
    w.sync(vec![("fast".into(), fast.clone())]);
    w.sync(vec![
        ("slow".into(), slow.clone()),
        ("fast".into(), fast.clone()),
    ]);
    w.sync(vec![("fast".into(), fast.clone())]);
    w.sync(vec![
        ("slow".into(), slow.clone()),
        ("fast".into(), fast.clone()),
    ]);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(access.most.load(Ordering::SeqCst), 1);
    assert_eq!(access.calls.load(Ordering::SeqCst), 1);
    assert_eq!(w.threads(), 2);

    // The drive answers again: the file is read.
    access.release();
    assert!(eventually(|| {
        w.poll();
        w.status("slow")
            .is_some_and(|s| s.state == LinkedState::Loaded)
    }));
    assert_eq!(w.data().len(), 2);
    // Order of the list.
    assert_eq!(w.data()[0].0, "slow");
}

#[test]
fn the_last_read_stays_when_the_file_goes_away_or_breaks() {
    let dir = TempDir::new("linked-stays");
    let file = dir.0.join("team.toml");
    std::fs::write(&file, ONE).unwrap();
    let mut w = LinkedWatcher::with_access(Arc::new(FsAccess), Duration::from_millis(20), || {});
    w.sync(vec![("t".into(), file.clone())]);
    let state = |w: &LinkedWatcher| w.status("t").unwrap().state;
    assert!(eventually(|| state(&w) == LinkedState::Loaded));
    let loaded = w.status("t").unwrap().loaded_at;

    std::fs::remove_file(&file).unwrap();
    assert!(eventually(|| state(&w) == LinkedState::Missing));
    assert_eq!(w.data()[0].1.ssh.len(), 1);
    assert_eq!(w.status("t").unwrap().loaded_at, loaded);

    std::fs::write(&file, "[[ssh]\nname = ").unwrap();
    assert!(eventually(|| state(&w) == LinkedState::Broken));
    assert!(matches!(
        w.status("t").unwrap().problem,
        Some(LinkedProblem::Syntax(_))
    ));
    assert_eq!(w.data()[0].1.ssh.len(), 1);

    std::fs::write(&file, TWO).unwrap();
    assert!(eventually(|| {
        w.status("t")
            .is_some_and(|s| s.state == LinkedState::Loaded && s.count == 2)
    }));
    assert!(w.poll());
    assert!(!w.poll());

    // Too large: not read, the last state stays.
    let big = format!("{TWO}#{}\n", "x".repeat(MAX_TEAM_FILE_SIZE as usize));
    std::fs::write(&file, big).unwrap();
    assert!(eventually(|| matches!(
        w.status("t").unwrap().problem,
        Some(LinkedProblem::TooLarge(_))
    )));
    assert_eq!(w.status("t").unwrap().count, 2);

    // Unlinked: the thread ends.
    w.sync(Vec::new());
    assert!(eventually(|| w.threads() == 0));
    assert!(w.status("t").is_none());
}

#[test]
fn a_file_that_stops_answering_is_reported_by_poll_at_the_announced_time() {
    let dir = TempDir::new("linked-hang-poll");
    let slow = dir.0.join("slow.toml");
    std::fs::write(&slow, ONE).unwrap();
    let access = Slow::new(slow.clone());
    let mut w = LinkedWatcher::with_access(
        Arc::clone(&access) as Arc<dyn LinkedAccess>,
        Duration::from_millis(30),
        || {},
    )
    .with_hang_after(Duration::from_millis(300));
    w.sync(vec![("slow".into(), slow.clone())]);
    // The access runs: the caller learns when to look again (no drawing in between).
    assert!(eventually(|| access.running.load(Ordering::SeqCst) == 1));
    let next = w.next_hang_check().expect("an access runs");
    assert!(next <= Duration::from_millis(300), "{next:?}");
    w.poll();
    assert_eq!(w.status("slow").unwrap().state, LinkedState::Reading);
    // Once that time has come, poll reports the change although no thread said anything.
    std::thread::sleep(next + Duration::from_millis(20));
    assert!(w.poll());
    assert_eq!(
        w.status("slow").unwrap().problem,
        Some(LinkedProblem::Hanging)
    );
    // Counted once; nothing more to wait for.
    assert!(!w.poll());
    assert_eq!(w.next_hang_check(), None);
    access.release();
}

#[test]
fn the_probe_reads_a_file_before_it_is_linked() {
    let dir = TempDir::new("linked-probe");
    let p = dir.0.join("team.toml");
    std::fs::write(&p, TWO).unwrap();
    assert_eq!(probe_team_file(&p).unwrap().len(), 2);
    assert_eq!(
        probe_team_file(&dir.0.join("missing.toml")).unwrap_err(),
        LinkedProblem::Missing
    );
    assert_eq!(
        probe_team_file(&dir.0).unwrap_err(),
        LinkedProblem::NotAFile
    );
    std::fs::write(&p, "[[ssh]\n").unwrap();
    assert!(matches!(
        probe_team_file(&p).unwrap_err(),
        LinkedProblem::Syntax(_)
    ));
}

/// File accesses that call every file write-protected (or not) without touching the disk.
struct Protected(bool);

impl LinkedAccess for Protected {
    fn stat(&self, path: &Path) -> io::Result<Option<FileStamp>> {
        FsAccess.stat(path)
    }

    fn read(&self, path: &Path, max: u64) -> io::Result<Vec<u8>> {
        FsAccess.read(path, max)
    }

    fn writable(&self, _path: &Path) -> bool {
        !self.0
    }
}

#[test]
fn write_protection_is_found_when_the_file_is_read() {
    let dir = TempDir::new("linked-protected");
    let file = dir.0.join("team.toml");
    std::fs::write(&file, ONE).unwrap();
    for protected in [true, false] {
        let mut w = LinkedWatcher::with_access(
            Arc::new(Protected(protected)),
            Duration::from_millis(30),
            || {},
        );
        w.sync(vec![("team".into(), file.clone())]);
        w.set_write_probe(std::slice::from_ref(&file));
        assert!(eventually(|| {
            w.poll();
            w.status("team")
                .is_some_and(|s| s.state == LinkedState::Loaded && s.writable.is_some())
        }));
        assert_eq!(w.status("team").unwrap().writable, Some(!protected));
        assert_eq!(
            w.write_protected(),
            if protected {
                vec!["team".to_owned()]
            } else {
                Vec::new()
            }
        );
    }
}

#[test]
fn the_read_only_attribute_counts_as_write_protected() {
    let dir = TempDir::new("linked-attr");
    let file = dir.0.join("team.toml");
    std::fs::write(&file, ONE).unwrap();
    assert!(FsAccess.writable(&file));
    let mut perm = std::fs::metadata(&file).unwrap().permissions();
    perm.set_readonly(true);
    std::fs::set_permissions(&file, perm.clone()).unwrap();
    assert!(!FsAccess.writable(&file));
    // A missing file is not "write-protected" (the problem is another one).
    assert!(FsAccess.writable(&dir.0.join("none.toml")));
    #[allow(clippy::permissions_set_readonly_false)]
    perm.set_readonly(false);
    std::fs::set_permissions(&file, perm).unwrap();
}

#[test]
fn a_file_that_is_not_there_has_no_write_state() {
    let dir = TempDir::new("linked-none");
    let mut w =
        LinkedWatcher::with_access(Arc::new(Protected(true)), Duration::from_millis(30), || {});
    w.sync(vec![("gone".into(), dir.0.join("none.toml"))]);
    assert!(eventually(|| {
        w.poll();
        w.status("gone")
            .is_some_and(|s| s.state == LinkedState::Missing)
    }));
    assert_eq!(w.status("gone").unwrap().writable, None);
    assert!(w.write_protected().is_empty());
}

/// Counts how often the write state is asked.
struct Counting(AtomicUsize);

impl LinkedAccess for Counting {
    fn stat(&self, path: &Path) -> io::Result<Option<FileStamp>> {
        FsAccess.stat(path)
    }

    fn read(&self, path: &Path, max: u64) -> io::Result<Vec<u8>> {
        FsAccess.read(path, max)
    }

    fn writable(&self, _path: &Path) -> bool {
        self.0.fetch_add(1, Ordering::SeqCst);
        false
    }
}

#[test]
fn files_are_only_probed_for_writing_when_changes_are_allowed() {
    let dir = TempDir::new("linked-probe");
    let file = dir.0.join("team.toml");
    std::fs::write(&file, ONE).unwrap();
    let access = Arc::new(Counting(AtomicUsize::new(0)));
    let mut w = LinkedWatcher::with_access(access.clone(), Duration::from_millis(30), || {});
    w.sync(vec![("team".into(), file.clone())]);
    assert!(eventually(|| {
        w.poll();
        w.status("team")
            .is_some_and(|s| s.state == LinkedState::Loaded)
    }));
    // Several rounds without the permission: never opened for writing, no write state.
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(access.0.load(Ordering::SeqCst), 0);
    assert_eq!(w.status("team").unwrap().writable, None);
    assert!(w.write_protected().is_empty());
    // Permission switched on: asked promptly (long before the periodic re-check).
    w.set_write_probe(std::slice::from_ref(&file));
    assert!(eventually(|| {
        w.poll();
        w.status("team").is_some_and(|s| s.writable == Some(false))
    }));
    assert_eq!(w.write_protected(), vec!["team".to_owned()]);
    // Switched off again: the state is forgotten and no further asking.
    w.set_write_probe(&[]);
    assert_eq!(w.status("team").unwrap().writable, None);
    let n = access.0.load(Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(access.0.load(Ordering::SeqCst), n);
}
