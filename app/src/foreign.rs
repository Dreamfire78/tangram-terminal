//! Sessions of PuTTY and SuperPuTTY in the connection lists (`window.putty_sessions`): read on a thread of their
//! own at start, when a connection list opens and when the settings change; neither the start nor the UI waits
//! for it. The readers are in `tangram_config::putty`; here are the thread, the places to look and the restored
//! blocks that wait for the first read.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};

use tangram_config::putty::{self, ForeignSessions, SuperPuttyPlaces};
use tangram_config::{Config, Connections};
use tangram_layout::{BlockId, BlockSpec, Connection};

/// What a read used: the setting and the folder of SuperPuTTY.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Wanted {
    on: bool,
    folder: String,
}

impl Wanted {
    fn of(config: &Config) -> Self {
        let w = &config.settings.window;
        Self {
            on: w.putty_sessions,
            folder: w.superputty_folder.trim().to_owned(),
        }
    }
}

/// The sessions of PuTTY and SuperPuTTY and their reading.
#[derive(Default)]
pub(crate) struct Foreign {
    /// The answer of the running read.
    rx: Option<Receiver<ForeignSessions>>,
    /// Read again when the running read is done (a newer request came in meanwhile).
    again: bool,
    /// What the last (or running) read used.
    wanted: Option<Wanted>,
    /// The last result (empty before the first read and with the setting off).
    pub data: Arc<ForeignSessions>,
    /// Restored blocks that wait for the first read (their connection is a session of PuTTY or SuperPuTTY).
    pub waiting: Vec<BlockId>,
    /// Blocks of `waiting` released after the read: they start like restored ones (without prompts).
    pub quiet: HashSet<BlockId>,
}

/// The places to look for SuperPuTTY's sessions.
pub(crate) fn places(folder: &str) -> SuperPuttyPlaces {
    SuperPuttyPlaces {
        setting: folder.to_owned(),
        local_app_data: std::env::var_os("LOCALAPPDATA").map(PathBuf::from),
        documents: documents_folder(),
    }
}

/// The user's documents folder (also when it was moved), without looking at it.
#[cfg(windows)]
fn documents_folder() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::{
        FOLDERID_Documents, KF_FLAG_DONT_VERIFY, SHGetKnownFolderPath,
    };
    let mut p: windows_sys::core::PWSTR = std::ptr::null_mut();
    // SAFETY: `p` receives a string the system allocates; it is freed below in every case.
    let hr = unsafe {
        SHGetKnownFolderPath(
            &FOLDERID_Documents,
            KF_FLAG_DONT_VERIFY as _,
            std::ptr::null_mut(),
            &mut p,
        )
    };
    let out = if hr == 0 && !p.is_null() {
        // SAFETY: on success `p` is a NUL-terminated wide string.
        let len = (0..).take_while(|&i| unsafe { *p.add(i) } != 0).count();
        // SAFETY: `len` units are readable.
        let s = unsafe { std::slice::from_raw_parts(p, len) };
        Some(PathBuf::from(std::ffi::OsString::from_wide(s)))
    } else {
        None
    };
    // SAFETY: allocated by `SHGetKnownFolderPath` (null is allowed).
    unsafe { CoTaskMemFree(p as _) };
    out
}

#[cfg(not(windows))]
fn documents_folder() -> Option<PathBuf> {
    None
}

/// Whether a path is on another computer (UNC, network drive, a link that leads there), without touching it.
pub(crate) fn on_network(p: &Path) -> bool {
    crate::ipc::is_network_path(&p.to_string_lossy())
}

impl Foreign {
    /// Reads again (in the background) if the setting is on: at start, when a list opens, after a change of the
    /// setting. With the setting off, forgets what was read. `wake` repaints when the answer is there.
    pub fn refresh(&mut self, config: &Config, wake: impl Fn() + Send + 'static) {
        let wanted = Wanted::of(config);
        if !wanted.on {
            self.rx = None;
            self.again = false;
            self.data = Arc::new(ForeignSessions::default());
            self.wanted = Some(wanted);
            return;
        }
        if self.rx.is_some() {
            self.again = true;
            return;
        }
        let (tx, rx) = mpsc::channel();
        let places = places(&wanted.folder);
        let spawned = std::thread::Builder::new()
            .name("tangram-putty".into())
            .spawn(move || {
                let data = putty::load(&places, &on_network);
                let _ = tx.send(data);
                wake();
            });
        // Without a thread nothing is read: the lists stay without the sessions.
        if spawned.is_ok() {
            self.rx = Some(rx);
            self.wanted = Some(wanted);
        }
    }

    /// Whether the setting changed since the last read (then [`Foreign::refresh`]).
    pub fn outdated(&self, config: &Config) -> bool {
        self.wanted.as_ref() != Some(&Wanted::of(config))
    }

    /// A read is running (or none has been done yet with the setting on).
    pub fn pending(&self) -> bool {
        self.rx.is_some()
    }

    /// Takes the answer of a finished read: `true` if there is new data (then hand it to the connections and
    /// release the waiting blocks). `again`: a newer request waits; the caller calls [`Foreign::refresh`].
    pub fn poll(&mut self) -> (bool, bool) {
        let Some(rx) = &self.rx else {
            return (false, false);
        };
        match rx.try_recv() {
            Ok(data) => {
                self.rx = None;
                self.data = Arc::new(data);
                let again = std::mem::take(&mut self.again);
                (true, again)
            }
            Err(mpsc::TryRecvError::Empty) => (false, false),
            Err(mpsc::TryRecvError::Disconnected) => {
                self.rx = None;
                (true, std::mem::take(&mut self.again))
            }
        }
    }
}

impl crate::app::TangramApp {
    /// Reads the sessions of PuTTY and SuperPuTTY again in the background (start, a list opens, the setting
    /// changed). Nothing waits for it.
    pub(crate) fn refresh_foreign(&mut self) {
        let waker = Arc::clone(&self.waker);
        let was_on = !self.foreign.data.is_empty();
        self.foreign.refresh(&self.config, move || waker());
        if was_on && self.foreign.data.is_empty() {
            // Switched off: the sessions leave the lists at once.
            self.config
                .connections
                .set_foreign(Arc::clone(&self.foreign.data));
        }
    }

    /// Takes a finished read: the lists show it, restored blocks that waited for it start.
    pub(crate) fn poll_foreign(&mut self) {
        let (new, again) = self.foreign.poll();
        if !new {
            return;
        }
        self.config
            .connections
            .set_foreign(Arc::clone(&self.foreign.data));
        if again {
            self.refresh_foreign();
        }
        self.release_foreign_waiting();
    }

    /// Program start (`window.connect_on_start` on) before the first read: the restored blocks on a session of
    /// PuTTY or SuperPuTTY wait like loaded ones and start as soon as the sessions are read.
    pub(crate) fn hold_for_foreign(&mut self) {
        if !self.foreign.pending() {
            return;
        }
        let held: Vec<BlockId> = self
            .session
            .blocks
            .iter()
            .filter(|(_, s)| waits_for_read(s, &self.config.connections))
            .map(|(id, _)| *id)
            .collect();
        self.saved.defer.extend(held.iter().copied());
        self.saved.held_restored.extend(held.iter().copied());
        self.foreign.waiting.extend(held);
    }

    /// After the first read: the blocks that waited for it connect.
    fn release_foreign_waiting(&mut self) {
        let ids = std::mem::take(&mut self.foreign.waiting);
        self.release_held(ids);
    }

    /// Restored blocks that waited for a read (PuTTY, a linked connection file) connect: terminals as if clicked,
    /// without prompts; views are made again and connect.
    pub(crate) fn release_held(&mut self, ids: Vec<BlockId>) {
        for id in ids {
            // Not started yet (a hidden tab): it starts as usual when it is shown.
            if self.saved.defer.remove(&id) {
                self.saved.held_restored.remove(&id);
                continue;
            }
            if let Some(b) = self.blocks.get_mut(&id) {
                if b.connect_on_click && b.term.is_none() {
                    b.admin_start = true;
                    self.foreign.quiet.insert(id);
                }
            } else if self.views.contains_key(&id) {
                self.drop_view(id);
                self.create_view(id);
            }
        }
    }
}

/// The SSH connection a block uses: a terminal on it, or a view of that machine.
pub(crate) fn connection_of(spec: &BlockSpec) -> Option<&str> {
    match spec {
        BlockSpec::Terminal {
            connection: Connection::Ssh { name },
            ..
        } => Some(name),
        other => other.source().and_then(|s| s.remote_connection()),
    }
}

/// Whether a restored block has to wait for the first read: its connection is a session of PuTTY or SuperPuTTY
/// that does not resolve yet.
pub(crate) fn waits_for_read(spec: &BlockSpec, connections: &Connections) -> bool {
    connection_of(spec)
        .is_some_and(|name| putty::is_foreign_id(name) && connections.resolve_ssh(name).is_err())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restored_blocks_on_a_session_wait_for_the_read() {
        let c = Connections::default();
        let ssh = |name: &str| {
            let mut s = BlockSpec::terminal("cmd");
            if let BlockSpec::Terminal { connection, .. } = &mut s {
                *connection = Connection::Ssh { name: name.into() };
            }
            s
        };
        assert!(waits_for_read(&ssh("putty:web"), &c));
        assert!(waits_for_read(&ssh("superputty:A/web"), &c));
        assert!(!waits_for_read(&ssh("web"), &c));
        assert!(!waits_for_read(&BlockSpec::terminal("cmd"), &c));
    }

    #[test]
    fn nothing_is_read_with_the_setting_off() {
        let paths =
            tangram_config::Paths::in_home(std::env::temp_dir().join("tangram-foreign-off"));
        let mut config = Config::defaults(&paths);
        config.settings.window.putty_sessions = false;
        let mut f = Foreign::default();
        f.refresh(&config, || {});
        assert!(!f.pending() && f.data.is_empty() && !f.outdated(&config));
        config.settings.window.putty_sessions = true;
        assert!(f.outdated(&config));
    }
}
