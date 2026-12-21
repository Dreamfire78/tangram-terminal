//! Reload on change: a background thread polls modification time and size of `settings.toml`,
//! `connections.toml`, the files in `themes/` and `app-themes/` and the `ssh_config` files (including `Include`s)
//! and reports a freshly loaded [`Config`] (or the error).
//!
//! Polling needs no extra dependency and no OS-specific watcher; once per second is cheap.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime};

use crate::config::Config;
use crate::error::ConfigIssue;
use crate::paths::Paths;
use crate::shell::{ShellProfile, detect_builtin_profiles};
use crate::ssh_config::SshLocations;

/// Pause between two looks while a change settles (independent of the polling interval), and how often to look
/// at most.
const SETTLE_STEP: Duration = Duration::from_millis(50);
const SETTLE_ROUNDS: u32 = 6;

/// Default polling interval.
pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(1);

/// Result of a reload.
#[derive(Debug, Clone)]
pub enum ReloadEvent {
    /// A changed configuration was loaded successfully.
    Loaded(Box<Config>),
    /// The changed files are invalid; the previously valid configuration stays in effect.
    Failed(ConfigIssue),
}

type Fingerprint = Vec<(PathBuf, Option<(SystemTime, u64)>)>;

fn fingerprint(paths: &Paths, extra: &[PathBuf]) -> Fingerprint {
    let mut files = vec![
        paths.settings_file(),
        paths.connections_file(),
        // The list of linked connection files (local); the linked files themselves are never touched here, they
        // have reading threads of their own in the app (`LinkedWatcher`).
        paths.linked_files_file(),
        paths.widgets_file(),
        paths.log_view_file(),
    ];
    files.extend(extra.iter().cloned());
    for dir in [paths.themes_dir(), paths.app_themes_dir()] {
        if let Ok(rd) = std::fs::read_dir(dir) {
            let mut themes: Vec<PathBuf> = rd
                .filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| {
                    p.extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("toml"))
                })
                .collect();
            themes.sort();
            files.extend(themes);
        }
    }
    files
        .into_iter()
        .map(|p| {
            let meta = std::fs::metadata(&p)
                .ok()
                .map(|m| (m.modified().unwrap_or(SystemTime::UNIX_EPOCH), m.len()));
            (p, meta)
        })
        .collect()
}

/// Handle of the background watcher. Dropping it stops the thread.
pub struct ConfigWatcher {
    events: Receiver<ReloadEvent>,
    /// Asks the thread to look at the files now; dropping it stops the thread.
    stop: Option<Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl ConfigWatcher {
    /// Starts watching. The current state of the files counts as already seen: only later
    /// changes produce events. `wake` is called (from the watcher thread) after each event was
    /// queued, e.g. to request a repaint of the UI.
    pub fn start(
        paths: Paths,
        interval: Duration,
        wake: impl Fn() + Send + 'static,
    ) -> std::io::Result<Self> {
        Self::start_with(
            paths,
            interval,
            detect_builtin_profiles,
            SshLocations::detect(),
            wake,
        )
    }

    /// Like [`ConfigWatcher::start`], with a custom provider for the built-in shell profiles
    /// (for tests). The `ssh_config` files are not watched.
    pub fn start_with_shells(
        paths: Paths,
        interval: Duration,
        shells: impl Fn() -> Vec<ShellProfile> + Send + 'static,
        wake: impl Fn() + Send + 'static,
    ) -> std::io::Result<Self> {
        Self::start_with(paths, interval, shells, SshLocations::none(), wake)
    }

    /// Like [`ConfigWatcher::start`], with custom built-in shell profiles and `ssh_config`
    /// locations.
    pub fn start_with(
        paths: Paths,
        interval: Duration,
        shells: impl Fn() -> Vec<ShellProfile> + Send + 'static,
        ssh: SshLocations,
        wake: impl Fn() + Send + 'static,
    ) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        // Files the loaded configuration depends on besides the fixed ones (ssh_config and its
        // Includes); refreshed after every reload.
        let mut extra = crate::resolve::Connections::load(&paths, &ssh).watch_paths();
        let mut seen = fingerprint(&paths, &extra);
        let thread = std::thread::Builder::new()
            .name("tangram-config-watch".into())
            .spawn(move || {
                loop {
                    // `check_now` is for changes the program made itself (written atomically): no settling.
                    let mut settle = true;
                    match stop_rx.recv_timeout(interval) {
                        Err(RecvTimeoutError::Timeout) => {}
                        Ok(()) => settle = false,
                        Err(RecvTimeoutError::Disconnected) => return, // handle dropped
                    }
                    let mut now = fingerprint(&paths, &extra);
                    if now == seen {
                        continue;
                    }
                    // Let a write in progress finish (an editor may truncate the file and write it
                    // afterwards): reload only once the files stopped changing.
                    for _ in 0..if settle { SETTLE_ROUNDS } else { 0 } {
                        match stop_rx.recv_timeout(SETTLE_STEP) {
                            Err(RecvTimeoutError::Timeout) => {}
                            Ok(()) => break, // `check_now`: look right away
                            Err(RecvTimeoutError::Disconnected) => return,
                        }
                        let again = fingerprint(&paths, &extra);
                        let settled = again == now;
                        now = again;
                        if settled {
                            break;
                        }
                    }
                    let ev = match Config::load_with(&paths, shells(), &ssh) {
                        Ok(c) => {
                            extra = c.connections.watch_paths();
                            ReloadEvent::Loaded(Box::new(c))
                        }
                        Err(e) => ReloadEvent::Failed(e),
                    };
                    // What was seen before loading counts as seen: a file that changes while it is
                    // being loaded differs from this and is picked up at the next look. Files that
                    // only became relevant through the reload are taken from their current state.
                    seen = fingerprint(&paths, &extra)
                        .into_iter()
                        .map(|(p, meta)| match now.iter().find(|(q, _)| *q == p) {
                            Some(before) => before.clone(),
                            None => (p, meta),
                        })
                        .collect();
                    if tx.send(ev).is_err() {
                        return;
                    }
                    wake();
                }
            })?;
        Ok(Self {
            events: rx,
            stop: Some(stop_tx),
            thread: Some(thread),
        })
    }

    /// Looks at the files right away instead of at the next interval (e.g. after the program
    /// wrote a setting itself, so that it takes effect at once).
    pub fn check_now(&self) {
        if let Some(s) = &self.stop {
            let _ = s.send(());
        }
    }

    /// The next pending event, if any (never blocks).
    pub fn try_recv(&self) -> Option<ReloadEvent> {
        self.events.try_recv().ok()
    }

    /// The channel itself, for `recv_timeout` etc.
    pub fn receiver(&self) -> &Receiver<ReloadEvent> {
        &self.events
    }
}

impl Drop for ConfigWatcher {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::testutil::TempDir;

    /// Upper bound for waiting on an event; only reached when something is really wrong. The tests wait for the
    /// event they expect, never for a fixed time, so the generous limit costs nothing when the machine is idle
    /// and keeps them stable when it is not.
    const WAIT: Duration = Duration::from_secs(60);

    /// Waits for the first event that satisfies `accept`. The tests write with `std::fs::write` (truncate, then
    /// write); on a loaded machine the watcher may look in between and report the half-written file first, which
    /// is a legitimate intermediate event, so such events are skipped instead of being treated as failures.
    fn wait_for(
        w: &ConfigWatcher,
        what: &str,
        accept: impl Fn(&ReloadEvent) -> bool,
    ) -> ReloadEvent {
        let deadline = std::time::Instant::now() + WAIT;
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            match w.receiver().recv_timeout(left) {
                Ok(ev) if accept(&ev) => return ev,
                Ok(_) => {}
                Err(e) => panic!("no event for `{what}` within {WAIT:?}: {e:?}"),
            }
        }
    }

    fn wait_loaded(w: &ConfigWatcher, what: &str, ok: impl Fn(&Config) -> bool) -> Box<Config> {
        match wait_for(w, what, |ev| matches!(ev, ReloadEvent::Loaded(c) if ok(c))) {
            ReloadEvent::Loaded(c) => c,
            _ => unreachable!("wait_for returned a rejected event"),
        }
    }

    fn start(paths: &Paths) -> ConfigWatcher {
        ConfigWatcher::start_with_shells(paths.clone(), Duration::from_millis(20), Vec::new, || {})
            .unwrap()
    }

    #[test]
    fn reports_changes_errors_and_recovery() {
        let dir = TempDir::new("watch");
        let paths = Paths::in_home(&dir.0);
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        std::fs::write(paths.settings_file(), "[terminal]\nfont_size = 12\n").unwrap();
        let w = start(&paths);

        // no change, no event
        assert!(
            w.receiver()
                .recv_timeout(Duration::from_millis(150))
                .is_err()
        );

        std::fs::write(paths.settings_file(), "[terminal]\nfont_size = 18\n").unwrap();
        wait_loaded(&w, "font size 18", |c| {
            c.settings.terminal.font_size == 18.0
        });

        std::fs::write(paths.settings_file(), "[terminal]\nfont_size = 9999\n").unwrap();
        match wait_for(
            &w,
            "broken settings",
            |ev| matches!(ev, ReloadEvent::Failed(e) if e.line == Some(2)),
        ) {
            ReloadEvent::Failed(e) => assert_eq!(e.line, Some(2)),
            other => panic!("unexpected: {other:?}"),
        }
        // the broken file is reported once, not on every poll
        assert!(
            w.receiver()
                .recv_timeout(Duration::from_millis(150))
                .is_err()
        );

        std::fs::write(paths.settings_file(), "[terminal]\nfont_size = 20\n").unwrap();
        wait_loaded(&w, "font size 20", |c| {
            c.settings.terminal.font_size == 20.0
        });
    }

    #[test]
    fn check_now_does_not_wait_for_the_interval() {
        let dir = TempDir::new("watch-now");
        let paths = Paths::in_home(&dir.0);
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        let w = ConfigWatcher::start_with_shells(
            paths.clone(),
            Duration::from_secs(3600),
            Vec::new,
            || {},
        )
        .unwrap();
        std::fs::write(paths.settings_file(), "[terminal]\nfont_size = 17\n").unwrap();
        w.check_now();
        wait_loaded(&w, "font size 17", |c| {
            c.settings.terminal.font_size == 17.0
        });
        // nothing changed: looking again reports nothing
        w.check_now();
        assert!(
            w.receiver()
                .recv_timeout(Duration::from_millis(150))
                .is_err()
        );
    }

    #[test]
    fn new_theme_file_triggers_reload_and_drop_stops_thread() {
        let dir = TempDir::new("watch-theme");
        let paths = Paths::in_home(&dir.0);
        std::fs::create_dir_all(paths.themes_dir()).unwrap();
        let w = start(&paths);
        let mut t = crate::theme::builtin_themes().swap_remove(0);
        t.name = "Neu".into();
        std::fs::write(paths.themes_dir().join("Neu.toml"), t.to_toml()).unwrap();
        wait_loaded(&w, "theme Neu", |c| c.themes.get("Neu").is_some());
        drop(w); // joins the thread; must not hang
    }

    #[test]
    fn app_theme_file_triggers_reload() {
        let dir = TempDir::new("watch-app-theme");
        let paths = Paths::in_home(&dir.0);
        std::fs::create_dir_all(paths.app_themes_dir()).unwrap();
        let w = start(&paths);
        let t = crate::app_theme::default_app_theme().copy_as("Neu");
        std::fs::write(paths.app_themes_dir().join("Neu.toml"), t.to_toml()).unwrap();
        wait_loaded(&w, "app theme Neu", |c| c.app_themes.get("Neu").is_some());
    }

    #[test]
    fn connections_and_ssh_config_changes_trigger_reload() {
        let dir = TempDir::new("watch-conn");
        let paths = Paths::in_home(dir.0.join("app"));
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        let loc = SshLocations::with_home(dir.0.join("home"));
        let ssh_dir = dir.0.join("home").join(".ssh");
        std::fs::create_dir_all(&ssh_dir).unwrap();
        std::fs::write(
            ssh_dir.join("config"),
            "Host a
Include extra
",
        )
        .unwrap();
        let w = ConfigWatcher::start_with(
            paths.clone(),
            Duration::from_millis(20),
            Vec::new,
            loc,
            || {},
        )
        .unwrap();
        assert!(
            w.receiver()
                .recv_timeout(Duration::from_millis(150))
                .is_err()
        );

        std::fs::write(
            paths.connections_file(),
            "[[ssh]]
name = \"own\"
",
        )
        .unwrap();
        wait_loaded(&w, "two entries (own + ssh_config)", |c| {
            c.connections.entries().len() == 2
        });

        // an Include that appears later is picked up, and so is a change inside it
        std::fs::write(
            ssh_dir.join("extra"),
            "Host fromextra
",
        )
        .unwrap();
        wait_loaded(&w, "Include appeared", |c| {
            c.connections.entries().len() == 3
        });
        std::fs::write(
            ssh_dir.join("extra"),
            "Host fromextra
Host more
",
        )
        .unwrap();
        wait_loaded(&w, "Include changed", |c| {
            c.connections.entries().len() == 4
        });

        // broken connections.toml: warning, the rest keeps working
        std::fs::write(
            paths.connections_file(),
            "[[ssh]
",
        )
        .unwrap();
        wait_loaded(&w, "broken connections.toml", |c| {
            c.connections.entries().len() == 3 && !c.warnings.is_empty()
        });
    }
}

#[cfg(test)]
#[path = "watch_edit_tests.rs"]
mod edit_tests;
