//! Where the views of a block get their files and system data: the block's
//! [`Source`] (this machine; in M5 a remote machine over an SSH connection).
//!
//! Every view of a source holds an `Arc<SourceHandle>`. The handle makes its parts on first
//! use — the file worker threads (`tangram_fs::FsWorker`), the job thread for process lists and
//! terminating (`tangram_sys::SysWorker`) and the measuring thread of the "System" blocks
//! (`tangram_sys::Sampler`) — so a directory block starts no system threads and a "System" block
//! no file threads. All blocks of one source share one handle ([`Sources`]); when the last
//! view of a source goes, its handle and threads go too. This machine's handle stays for the
//! whole run (it was a single app-wide worker before).

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::{Arc, OnceLock, Weak};

use tangram_fs::{FileSystem, FsWorker, LocalFs, PathStyle};
use tangram_layout::Source;
use tangram_sys::{LocalSystem, Sampler, SamplerConfig, SysWorker, SystemSource};

use super::remote::{HelperLink, LinkState};

/// Wakes the window (a job is done, a new sample is there).
pub(crate) type Waker = Arc<dyn Fn() + Send + Sync>;

/// Worker threads for file access (a hanging network drive blocks only one of them).
const FS_THREADS: usize = 4;

/// Makes the connections to a source's data; asked once per part, on first use.
pub(crate) trait Provider: Send + Sync {
    fn file_system(&self) -> Arc<dyn FileSystem>;
    /// Called once for the job thread and once for the sampler: each keeps its own instance
    /// (CPU and network values are differences to the previous call of the same instance).
    fn system(&self) -> Arc<dyn SystemSource>;
    /// The helper link of a remote source; `None`: always there (this machine).
    fn link(&self) -> Option<Arc<dyn HelperLink>> {
        None
    }
}

/// This machine.
struct LocalProvider;

impl Provider for LocalProvider {
    fn file_system(&self) -> Arc<dyn FileSystem> {
        Arc::new(LocalFs::new())
    }

    fn system(&self) -> Arc<dyn SystemSource> {
        Arc::new(LocalSystem::new())
    }
}

/// The parts of one source, made on first use and shared by all its views.
pub(crate) struct SourceHandle {
    source: Source,
    link: Option<Arc<dyn HelperLink>>,
    provider: Box<dyn Provider>,
    waker: Waker,
    fs: OnceLock<FsWorker>,
    sys: OnceLock<SysWorker>,
    sampler: OnceLock<Sampler>,
}

impl SourceHandle {
    pub fn new(source: Source, provider: Box<dyn Provider>, waker: Waker) -> Self {
        Self {
            source,
            link: provider.link(),
            provider,
            waker,
            fs: OnceLock::new(),
            sys: OnceLock::new(),
            sampler: OnceLock::new(),
        }
    }

    /// What the views write into the block's spec.
    pub fn source(&self) -> &Source {
        &self.source
    }

    /// The helper link of a remote source (`None`: this machine, always there).
    pub fn link(&self) -> Option<&Arc<dyn HelperLink>> {
        self.link.as_ref()
    }

    /// The SSH connection of a remote source (`None`: this machine or not over SSH).
    pub fn connection_key(&self) -> Option<tangram_ssh::ConnectionKey> {
        self.link.as_ref()?.connection_key()
    }

    /// Where the source stands ([`LinkState::Ready`] for this machine).
    pub fn state(&self) -> LinkState {
        self.link.as_ref().map_or(LinkState::Ready, |l| l.state())
    }

    /// Counts the ready connections of a remote source (0 for this machine).
    pub fn generation(&self) -> u64 {
        self.link.as_ref().map_or(0, |l| l.generation())
    }

    /// The machine's name in titles: `None` for this machine.
    pub fn host(&self) -> Option<&str> {
        self.link.as_ref().map(|l| l.host())
    }

    /// The PID that must never be offered for terminating on this source (the helper on a
    /// remote machine, this program here).
    pub fn own_pid(&self) -> Option<u32> {
        match &self.link {
            None => Some(std::process::id()),
            Some(l) => l.target().and_then(|t| t.helper_pid),
        }
    }

    /// All PIDs that are never offered for terminating: [`Self::own_pid`] and, on a remote machine, the
    /// helper of the durable sessions and the session daemon.
    pub fn own_pids(&self) -> Vec<u32> {
        let mut v: Vec<u32> = self.own_pid().into_iter().collect();
        if let Some(t) = self.link.as_ref().and_then(|l| l.target()) {
            v.extend(t.own_pids);
        }
        v
    }

    pub fn waker(&self) -> Waker {
        self.waker.clone()
    }

    /// The worker threads for file access (started on first use).
    pub fn fs(&self) -> &FsWorker {
        self.fs.get_or_init(|| {
            let w = FsWorker::new(self.provider.file_system(), FS_THREADS);
            let waker = self.waker.clone();
            w.set_waker(move || waker());
            w
        })
    }

    /// Path rules of the source's file system.
    pub fn style(&self) -> PathStyle {
        self.fs().fs().path_style()
    }

    /// Whether the files are on this machine (host-bound actions are only offered then).
    pub fn is_local(&self) -> bool {
        self.fs().fs().is_local()
    }

    /// The home folder of the source (empty if unknown; no round trip).
    pub fn home_dir(&self) -> String {
        self.fs().fs().home_dir().unwrap_or_default()
    }

    /// The job thread for process lists and terminating (started on first use).
    pub fn sys(&self) -> &SysWorker {
        self.sys.get_or_init(|| {
            let w = SysWorker::new(self.provider.system());
            w.set_waker(Some(self.waker.clone()));
            w
        })
    }

    /// The measuring thread of the "System" blocks. Created on first use; it measures only
    /// while a block holds a subscription.
    pub fn sampler(&self) -> &Sampler {
        self.sampler.get_or_init(|| {
            let s = Sampler::new(self.provider.system(), SamplerConfig::default());
            s.set_waker(Some(self.waker.clone()));
            s
        })
    }

    /// Which parts exist (file, system, sampler), for tests.
    #[cfg(test)]
    fn made(&self) -> (bool, bool, bool) {
        (
            self.fs.get().is_some(),
            self.sys.get().is_some(),
            self.sampler.get().is_some(),
        )
    }
}

/// Shared values by key that live as long as someone holds them: the first `get` makes the
/// value, later ones share it, and once every holder dropped it the next `get` makes a new one.
pub(crate) struct Registry<K, V> {
    live: HashMap<K, Weak<V>>,
}

impl<K: Eq + Hash + Clone, V> Registry<K, V> {
    pub fn new() -> Self {
        Self {
            live: HashMap::new(),
        }
    }

    /// The value for `key`; `make` runs only if no one holds one (`None`: not available).
    pub fn get(&mut self, key: &K, make: impl FnOnce() -> Option<V>) -> Option<Arc<V>> {
        if let Some(v) = self.live.get(key).and_then(Weak::upgrade) {
            return Some(v);
        }
        self.live.retain(|_, w| w.strong_count() > 0);
        let v = Arc::new(make()?);
        self.live.insert(key.clone(), Arc::downgrade(&v));
        Some(v)
    }

    /// Keys whose value someone still holds.
    #[cfg(test)]
    pub fn in_use(&self) -> usize {
        self.live.values().filter(|w| w.strong_count() > 0).count()
    }

    /// The values someone still holds.
    pub fn live(&self) -> impl Iterator<Item = Arc<V>> + '_ {
        self.live.values().filter_map(Weak::upgrade)
    }

    #[cfg(test)]
    /// The value for `key` if someone holds it (never makes one).
    pub fn peek(&self, key: &K) -> Option<Arc<V>> {
        self.live.get(key).and_then(Weak::upgrade)
    }
}

/// The sources of the app's views: this machine (for the whole run) and the others while a
/// block uses them.
pub(crate) struct Sources {
    local: Arc<SourceHandle>,
    others: Registry<Source, SourceHandle>,
    waker: Waker,
}

impl Sources {
    pub fn new(waker: Waker) -> Self {
        Self::with(waker, Box::new(LocalProvider))
    }

    fn with(waker: Waker, local: Box<dyn Provider>) -> Self {
        Self {
            local: Arc::new(SourceHandle::new(Source::Local, local, waker.clone())),
            others: Registry::new(),
            waker,
        }
    }

    /// This machine.
    pub fn local(&self) -> &Arc<SourceHandle> {
        &self.local
    }

    /// The handle of `source`, shared with all other views of it; `make` gives the provider
    /// of a source no view uses yet (`None`: this version cannot provide it; the block then
    /// says so).
    pub fn get(
        &mut self,
        source: &Source,
        make: impl FnOnce(&Source) -> Option<Box<dyn Provider>>,
    ) -> Option<Arc<SourceHandle>> {
        if source.is_local() {
            return Some(self.local.clone());
        }
        let waker = &self.waker;
        self.others.get(source, || {
            let p = make(source)?;
            Some(SourceHandle::new(source.clone(), p, waker.clone()))
        })
    }

    /// The handle of `source` if a view uses it (never connects anything).
    #[cfg(test)]
    pub fn peek(&self, source: &Source) -> Option<Arc<SourceHandle>> {
        if source.is_local() {
            return Some(self.local.clone());
        }
        self.others.peek(source)
    }

    /// Drives the links of the remote sources in use (each frame; cheap).
    pub fn poll(&self) {
        for h in self.others.live() {
            if let Some(l) = h.link() {
                l.poll();
            }
        }
    }

    /// Sources other than this machine that blocks still use.
    #[cfg(test)]
    fn remote_in_use(&self) -> usize {
        self.others.in_use()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc::Sender;
    use tangram_fs::{
        Appended, Chunk, Entry, EntryKind, ErrorKind, FileContent, FileInfo, FollowEvent,
        FollowHandle, FollowOptions, FsError, FsEvent, Result as FsResult, TextFormat, WatchHandle,
    };

    fn no_wake() -> Waker {
        Arc::new(|| {})
    }

    #[test]
    fn registry_is_lazy_shared_and_released() {
        let made = AtomicUsize::new(0);
        let make = |v: &'static str| {
            made.fetch_add(1, Ordering::Relaxed);
            Some(v)
        };
        let mut r: Registry<u32, &str> = Registry::new();
        assert_eq!(r.in_use(), 0, "nothing before the first use");
        let a = r.get(&1, || make("one")).unwrap();
        let b = r.get(&1, || make("again")).unwrap();
        assert!(Arc::ptr_eq(&a, &b), "shared by key");
        assert_eq!(*b, "one");
        assert_eq!(made.load(Ordering::Relaxed), 1);
        let c = r.get(&2, || make("two")).unwrap();
        assert_eq!(r.in_use(), 2);
        drop(a);
        assert_eq!(r.in_use(), 2, "still held by b");
        drop(b);
        assert_eq!(r.in_use(), 1, "released with the last holder");
        let d = r.get(&1, || make("new")).unwrap();
        assert_eq!(*d, "new", "made again after the release");
        assert_eq!(made.load(Ordering::Relaxed), 3);
        drop((c, d));
        assert_eq!(r.in_use(), 0);
        // Not available: nothing is kept, the next try asks again.
        assert!(r.get(&3, || None).is_none());
        assert!(r.get(&3, || make("three")).is_some());
    }

    #[test]
    fn local_stays_and_others_are_unavailable() {
        let mut s = Sources::new(no_wake());
        let a = s.get(&Source::Local, |_| None).unwrap();
        assert!(Arc::ptr_eq(&a, s.local()));
        drop(a);
        assert!(Arc::ptr_eq(
            &s.get(&Source::Local, |_| None).unwrap(),
            s.local()
        ));
        assert!(s.get(&Source::unavailable(), |_| None).is_none());
        assert_eq!(s.remote_in_use(), 0);
        assert!(s.peek(&Source::unavailable()).is_none());
        assert_eq!(s.local().state(), LinkState::Ready);
        assert_eq!(s.local().own_pid(), Some(std::process::id()));
        assert!(s.local().host().is_none());
    }

    #[test]
    fn parts_are_made_on_first_use() {
        let s = Sources::new(no_wake());
        let h = s.local();
        assert_eq!(h.made(), (false, false, false));
        assert!(h.is_local());
        assert_eq!(h.style(), PathStyle::host());
        assert_eq!(h.made(), (true, false, false), "files only");
        let _ = h.sys();
        assert_eq!(h.made(), (true, true, false));
        assert!(!h.sampler().is_running(), "measures only with a subscriber");
        assert_eq!(h.made(), (true, true, true));
    }

    #[test]
    fn other_sources_are_shared_and_released() {
        let made = AtomicUsize::new(0);
        let make = |_: &Source| {
            made.fetch_add(1, Ordering::Relaxed);
            Some(Box::new(FakeFs::posix()) as Box<dyn Provider>)
        };
        let mut s = Sources::with(no_wake(), Box::new(LocalProvider));
        let web = Source::remote("web");
        let a = s.get(&web, make).unwrap();
        let b = s.get(&web, make).unwrap();
        assert!(Arc::ptr_eq(&a, &b));
        assert!(Arc::ptr_eq(&a, &s.peek(&web).unwrap()));
        assert_eq!(a.source(), &web);
        assert_eq!(a.style(), PathStyle::Posix);
        assert!(!a.is_local());
        assert_eq!(made.load(Ordering::Relaxed), 1);
        drop((a, b));
        assert_eq!(s.remote_in_use(), 0);
        assert!(s.peek(&web).is_none(), "peek never makes one");
        let _c = s.get(&web, make).unwrap();
        assert_eq!(made.load(Ordering::Relaxed), 2);
    }

    // ----- a file system on "another machine" (POSIX paths, in memory) ------------------------

    /// An in-memory POSIX file system that is not this machine: paths with their text
    /// (`None`: a folder).
    pub(crate) struct FakeFs {
        entries: Vec<(&'static str, Option<&'static str>)>,
    }

    impl FakeFs {
        /// `/home/u` with `notes.md` and `sub/` (with `c.txt` and `deeper/`).
        pub fn posix() -> Self {
            Self {
                entries: vec![
                    ("/", None),
                    ("/home", None),
                    ("/home/u", None),
                    (
                        "/home/u/notes.md",
                        Some("# Notes\n\n[c](sub/c.txt) ![p](/srv/p.png)\n"),
                    ),
                    ("/home/u/sub", None),
                    ("/home/u/sub/c.txt", Some("hello\n")),
                    ("/home/u/sub/deeper", None),
                ],
            }
        }

        /// This fake as the source of views.
        pub fn handle() -> Arc<SourceHandle> {
            Arc::new(SourceHandle::new(
                Source::unavailable(),
                Box::new(Self::posix()),
                no_wake(),
            ))
        }

        fn find(&self, path: &str) -> FsResult<(&'static str, Option<&'static str>)> {
            self.entries
                .iter()
                .copied()
                .find(|(p, _)| *p == path)
                .ok_or_else(|| FsError::new(ErrorKind::NotFound, path, "not found"))
        }

        fn entry(path: &str, text: Option<&str>) -> Entry {
            Entry {
                name: PathStyle::Posix.file_name(path).unwrap_or_default(),
                path: path.to_owned(),
                kind: if text.is_some() {
                    EntryKind::File
                } else {
                    EntryKind::Dir
                },
                size: text.map_or(0, |t| t.len() as u64),
                modified: None,
                hidden: false,
                read_only: false,
                link_target: None,
                target_is_dir: text.is_none(),
                permissions: None,
            }
        }

        fn unsupported<T>(path: &str) -> FsResult<T> {
            Err(FsError::new(ErrorKind::Unsupported, path, "fake"))
        }
    }

    impl Provider for FakeFs {
        fn file_system(&self) -> Arc<dyn FileSystem> {
            Arc::new(FakeFs {
                entries: self.entries.clone(),
            })
        }

        fn system(&self) -> Arc<dyn SystemSource> {
            Arc::new(LocalSystem::new())
        }
    }

    impl FileSystem for FakeFs {
        fn normalize(&self, input: &str, base: Option<&str>) -> FsResult<String> {
            PathStyle::Posix.normalize(input, base, Some("/home/u"))
        }

        fn home_dir(&self) -> Option<String> {
            Some("/home/u".into())
        }

        fn path_style(&self) -> PathStyle {
            PathStyle::Posix
        }

        fn is_local(&self) -> bool {
            false
        }

        fn list_dir(&self, path: &str) -> FsResult<Vec<Entry>> {
            if self.find(path)?.1.is_some() {
                return Err(FsError::new(ErrorKind::NotADirectory, path, "a file"));
            }
            Ok(self
                .entries
                .iter()
                .filter(|(p, _)| *p != "/" && PathStyle::Posix.parent(p).as_deref() == Some(path))
                .map(|(p, t)| Self::entry(p, *t))
                .collect())
        }

        fn stat(&self, path: &str) -> FsResult<Entry> {
            let (p, t) = self.find(path)?;
            Ok(Self::entry(p, t))
        }

        fn create_dir(&self, path: &str) -> FsResult<()> {
            Self::unsupported(path)
        }

        fn create_file(&self, path: &str) -> FsResult<()> {
            Self::unsupported(path)
        }

        fn rename(&self, from: &str, _to: &str) -> FsResult<()> {
            Self::unsupported(from)
        }

        fn trash(&self, path: &str) -> FsResult<()> {
            Self::unsupported(path)
        }

        fn remove(&self, path: &str) -> FsResult<()> {
            Self::unsupported(path)
        }

        fn file_info(&self, path: &str) -> FsResult<FileInfo> {
            let (_, t) = self.find(path)?;
            Ok(FileInfo {
                size: t.map_or(0, |t| t.len() as u64),
                modified: None,
                read_only: false,
            })
        }

        fn read_file(&self, path: &str, _max_bytes: u64) -> FsResult<FileContent> {
            let info = self.file_info(path)?;
            match self.find(path)?.1 {
                Some(text) => Ok(FileContent::Text {
                    text: text.to_owned(),
                    format: TextFormat::default(),
                    info,
                }),
                None => Err(FsError::new(ErrorKind::IsADirectory, path, "a folder")),
            }
        }

        fn write_file(
            &self,
            path: &str,
            _text: &str,
            _format: TextFormat,
            _expected_modified: Option<std::time::SystemTime>,
        ) -> FsResult<FileInfo> {
            Self::unsupported(path)
        }

        fn watch(&self, path: &str, _tx: Sender<FsEvent>) -> FsResult<WatchHandle> {
            Self::unsupported(path)
        }

        fn read_tail(&self, path: &str, _max_lines: usize, _max_bytes: u64) -> FsResult<Chunk> {
            Self::unsupported(path)
        }

        fn read_appended(&self, path: &str, _offset: u64, _max_bytes: u64) -> FsResult<Appended> {
            Self::unsupported(path)
        }

        fn follow(
            &self,
            path: &str,
            _opts: FollowOptions,
            _tx: Sender<FollowEvent>,
        ) -> FsResult<FollowHandle> {
            Self::unsupported(path)
        }
    }
}
