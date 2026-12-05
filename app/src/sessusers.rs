//! Who the durable sessions of this program run as: session ID → the `run_as` of the block that made it
//! (an SSH terminal as another user is a session of the login user's daemon whose command
//! switches with sudo/su, so the daemon cannot tell; `run_as` stays in the block's spec).
//!
//! The tree of the connections block needs it for sessions no block shows (closed with "Weiterlaufen lassen",
//! or after a restart): the chip ("als root") and the attach with the same `run_as` (`durable_ui::attach_spec`).
//! Kept in the state folder (`durable-run-as.json`): only the connection name, the user and the way (sudo/su),
//! never a password. For sessions made by another installation the tree falls back to the daemon's description
//! of the start command (`tangram_remote::term_as::session_run_as`), which it only shows while sudo/su itself is in
//! the foreground.
//!
//! - Filled from the blocks of the session each frame ([`SessionUsers::note`]): the `run_as` of a block that shows
//!   a session (a session never changes its user: a block that switches starts a new one).
//! - Pruned against a list of the connection's sessions the daemon gave ([`SessionUsers::prune`]): an ID that is
//!   not in a list asked after the last block showed it has ended and goes. Never by an older list (it would miss
//!   a session made after it), never without a list (unknown is not "gone").

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tangram_layout::{RunAs, Via};

/// A session a block showed this shortly before a list was asked may be missing in it (made just then).
pub(crate) const MARGIN: Duration = Duration::from_secs(5);
/// How often the lists are looked at.
const PRUNE_EVERY: Duration = Duration::from_secs(3);
/// At most this many entries are kept (the daemon holds at most 64 sessions per host).
const MAX_ENTRIES: usize = 512;

/// One session in the file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Entry {
    /// The connection name of the block (as in its spec).
    connection: String,
    user: String,
    via: Via,
}

impl Entry {
    fn run_as(&self) -> Option<RunAs> {
        let ok = !self.user.trim().is_empty() && !self.user.chars().any(char::is_control);
        ok.then(|| RunAs::new(self.user.clone(), self.via))
    }
}

/// The record (loaded on first use).
#[derive(Default)]
pub(crate) struct SessionUsers {
    path: Option<PathBuf>,
    map: BTreeMap<String, Entry>,
    /// When a block last showed each session (this run only).
    seen: HashMap<String, Instant>,
    last_prune: Option<Instant>,
}

impl SessionUsers {
    fn load(&mut self, dir: &Path) {
        if self.path.is_some() {
            return;
        }
        let path = dir.join("durable-run-as.json");
        self.map = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str::<BTreeMap<String, Entry>>(&t).ok())
            .unwrap_or_default();
        self.map.retain(|_, e| e.run_as().is_some());
        // Loaded entries count as just seen: the first lists after a start may be older than the sessions.
        let now = Instant::now();
        self.seen = self.map.keys().map(|k| (k.clone(), now)).collect();
        self.path = Some(path);
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        if self.map.is_empty() {
            let _ = std::fs::remove_file(path);
            return;
        }
        if let Ok(text) = serde_json::to_string(&self.map) {
            let tmp = path.with_extension("json.tmp");
            if std::fs::write(&tmp, text).is_ok() {
                let _ = std::fs::rename(&tmp, path);
            }
        }
    }

    /// A block on connection `name` shows session `id` as `run_as` at `now`. A session keeps the user it was made
    /// with (a block that changes its user starts a new session), so a block without `run_as` (e.g. attached by an
    /// older version) changes nothing.
    pub fn note(&mut self, dir: &Path, id: &str, name: &str, run_as: &RunAs, now: Instant) {
        self.load(dir);
        self.seen.insert(id.to_owned(), now);
        let want = Entry {
            connection: name.to_owned(),
            user: run_as.user.clone(),
            via: run_as.via,
        };
        if self.map.get(id) == Some(&want) {
            return;
        }
        self.map.insert(id.to_owned(), want);
        if self.map.len() > MAX_ENTRIES {
            // The one seen longest ago goes.
            if let Some(old) = self
                .map
                .keys()
                .filter(|k| k.as_str() != id)
                .min_by_key(|k| self.seen.get(*k).copied())
                .cloned()
            {
                self.map.remove(&old);
                self.seen.remove(&old);
            }
        }
        self.save();
    }

    /// The user session `id` runs as, if this program made it as another user.
    pub fn get(&self, id: &str) -> Option<RunAs> {
        self.map.get(id).and_then(Entry::run_as)
    }

    /// The connections with entries (each once).
    pub fn connections(&self) -> Vec<String> {
        let mut v: Vec<String> = self.map.values().map(|e| e.connection.clone()).collect();
        v.sort();
        v.dedup();
        v
    }

    /// Whether it is time to look at the lists again (every [`PRUNE_EVERY`]); counts the look.
    pub fn prune_due(&mut self, now: Instant) -> bool {
        if self.map.is_empty()
            || self
                .last_prune
                .is_some_and(|t| now.saturating_duration_since(t) < PRUNE_EVERY)
        {
            return false;
        }
        self.last_prune = Some(now);
        true
    }

    /// `ids` are all sessions of connection `name` as the daemon listed them in a query started at `as_of`: an
    /// entry of that connection that is not listed although no block showed it since (within [`MARGIN`]) has
    /// ended and is dropped.
    pub fn prune(&mut self, dir: &Path, name: &str, ids: &[String], as_of: Instant) {
        self.load(dir);
        let seen = &self.seen;
        let before = self.map.len();
        self.map.retain(|id, e| {
            e.connection != name
                || ids.contains(id)
                || seen
                    .get(id)
                    .is_none_or(|t| as_of.saturating_duration_since(*t) < MARGIN)
        });
        if self.map.len() != before {
            let map = &self.map;
            self.seen.retain(|id, _| map.contains_key(id));
            self.save();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(tangram_testutil::TestDir);

    impl TempDir {
        fn new(tag: &str) -> Self {
            Self(tangram_testutil::TestDir::new(&format!("sessusers-{tag}")))
        }
    }

    fn root() -> RunAs {
        RunAs::new("root", Via::Sudo)
    }

    /// A session made as root survives its block and a restart; the file goes with the last entry.
    #[test]
    fn the_user_of_a_session_is_kept_after_its_block() {
        let d = TempDir::new("users-keep");
        let t0 = Instant::now();
        let mut u = SessionUsers::default();
        u.note(&d.0, "a1", "web", &root(), t0);
        u.note(&d.0, "c3", "db", &RunAs::new("app", Via::Su), t0);
        assert_eq!(u.get("a1"), Some(root()));
        assert_eq!(u.get("b2"), None);
        // Restart: read from the file.
        let mut again = SessionUsers::default();
        again.load(&d.0);
        assert_eq!(again.get("a1"), Some(root()));
        assert_eq!(again.get("c3"), Some(RunAs::new("app", Via::Su)));
        assert_eq!(again.connections(), vec!["db".to_owned(), "web".to_owned()]);
        // Both ended (listed without them): no file.
        let later = Instant::now() + MARGIN + Duration::from_secs(1);
        again.prune(&d.0, "web", &[], later);
        again.prune(&d.0, "db", &[], later);
        assert_eq!(again.get("a1"), None);
        assert!(!d.0.join("durable-run-as.json").exists());
    }

    /// Only a list of the same connection asked after the last block showed the session drops its entry.
    #[test]
    fn entries_go_with_their_session() {
        let d = TempDir::new("users-prune");
        let t0 = Instant::now();
        let mut u = SessionUsers::default();
        u.note(&d.0, "a1", "web", &root(), t0);
        u.note(&d.0, "a2", "web", &root(), t0);
        u.note(&d.0, "c3", "db", &root(), t0);
        // A list asked before (or just around) the time a block showed it: it may miss the session.
        u.prune(
            &d.0,
            "web",
            &[],
            t0.checked_sub(Duration::from_secs(60)).unwrap_or(t0),
        );
        u.prune(&d.0, "web", &[], t0 + MARGIN / 2);
        assert!(u.get("a1").is_some());
        // Asked later: what it misses has ended.
        let later = t0 + MARGIN + Duration::from_secs(1);
        u.prune(&d.0, "web", &["a2".to_owned()], later);
        assert_eq!(u.get("a1"), None, "gone from the list");
        assert!(u.get("a2").is_some(), "still listed");
        assert!(u.get("c3").is_some(), "another connection");
        // Shown by a block again after that list: kept although missing in it.
        u.note(&d.0, "a2", "web", &root(), later + Duration::from_secs(10));
        u.prune(&d.0, "web", &[], later + Duration::from_secs(11));
        assert!(u.get("a2").is_some());
        // Restart: the record counts as just seen, an old list does not drop it.
        let mut again = SessionUsers::default();
        again.load(&d.0);
        again.prune(&d.0, "web", &[], t0);
        assert!(again.get("a2").is_some());
    }

    /// A damaged file or entry costs nothing.
    #[test]
    fn a_damaged_file_is_ignored() {
        let d = TempDir::new("users-bad");
        std::fs::write(
            d.0.join("durable-run-as.json"),
            r#"{"a1":{"connection":"web","user":"","via":"sudo"},"b2":{"connection":"web","user":"root","via":"sudo"}}"#,
        )
        .unwrap();
        let mut u = SessionUsers::default();
        u.load(&d.0);
        assert_eq!(u.get("a1"), None);
        assert_eq!(u.get("b2"), Some(root()));
        std::fs::write(d.0.join("durable-run-as.json"), "{not json").unwrap();
        let mut v = SessionUsers::default();
        v.load(&d.0);
        assert_eq!(v.get("b2"), None);
    }
}
