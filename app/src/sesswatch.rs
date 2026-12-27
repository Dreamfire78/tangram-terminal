//! Durable sessions that run on without a block, made visible.
//!
//! - **Who counts** ([`free_sessions`]): a session that no block of this program shows (or is about to take up) and
//!   no other program is attached to; also one that ended and whose output nobody read yet.
//! - **When connecting**: once per connection a brief message names them, with "Show" (the list of
//!   `sesslist.rs` in the connections popup). It waits until the blocks of the connection have decided which
//!   session they take up.
//! - **Status bar**: the chip of `statusbar.rs` reads [`Watch::free`]; it stays as long as there are any.
//! - **When it asks**: only a helper that runs anyway ([`tangram_remote::Helpers`], in the background, never starts
//!   one): when the connection's helper is ready, a few times after the sessions of the blocks changed ([`AGAIN`]) and
//!   at most every [`LOOK_EVERY`] while frames are drawn. An idle window draws nothing for it.
//! - **Last known state** ([`LastSeen`], `durable-seen.json` in the state folder): the sessions of each connection
//!   as last listed, also after it ended, with the users of the shells of `tt sudo` / `tt su` in them
//!   (`tt_shells.rs`). Read by the question when the program quits (`sessquit.rs`) and by the
//!   connections block for connections that are not up (`sesslast.rs`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tangram_i18n::{Text, t};
use tangram_layout::{BlockSpec, RunAs, Via};
use tangram_proto::SessionInfo;
use tangram_remote::{HelperState, session_is_running};
use tangram_ssh::{ConnState, ConnectionKey};
use tangram_state::JsonFile;

use crate::app::{NoticeAction, TangramApp};
use crate::blockstate::ConnHost;
use crate::durable::Phase;
use crate::menu::{Menu, MenuCmd, MenuRow};
use crate::sesslast::name_key;
use crate::sessmanage::Purpose;
use crate::tt_shells::{TtShells, has_root, names, names_chip, sort_names};

/// How often the sessions are asked while frames are drawn and nothing changed.
const LOOK_EVERY: Duration = Duration::from_secs(15);
/// When they are asked again after a block took up or let go of a session: ending and detaching take a moment on
/// the target.
const AGAIN: [Duration; 3] = [Duration::from_secs(2), Duration::from_secs(6), ENDING_FOR];
/// A session a block just ended does not count for this long, even if a list still names it.
const ENDING_FOR: Duration = Duration::from_secs(20);
/// How long the message when connecting stays (the status bar keeps showing the sessions).
const SHOWN: Duration = Duration::from_secs(30);
/// The file is written again at least this often while the sessions stay the same (for its time stamp).
const RESTAMP: u64 = 600;
/// The file in the state folder.
const SEEN_FILE: &str = "durable-seen.json";

/// The sessions of one connection that no block shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Free {
    /// Name of the connection (as in the configuration).
    pub name: String,
    pub key: ConnectionKey,
    pub running: usize,
    /// Ended, the output not read yet.
    pub ended: usize,
    /// When the oldest one was started.
    pub oldest: SystemTime,
    /// The users of the shells of `tt sudo` / `tt su` in them, root first.
    pub shells: Vec<String>,
}

/// How many sessions of `list` run and how many ended without a block (`held`: the IDs blocks have), and when the
/// oldest was started. `None`: there are none.
pub(crate) fn free_sessions(
    list: &[SessionInfo],
    held: &HashSet<String>,
) -> Option<(usize, usize, SystemTime)> {
    let free = || list.iter().filter(|s| !s.attached && !held.contains(&s.id));
    let oldest = free().map(|s| s.created).min()?;
    let running = free().filter(|s| session_is_running(s)).count();
    Some((running, free().count() - running, oldest))
}

/// "since" as shown: the local date and time.
fn since(time: SystemTime) -> Text {
    crate::view::dir::format::modified_cell(Some(time))
}

/// `text` about sessions, with the `users` of the shells of `tt sudo` / `tt su` in them, if any.
pub(crate) fn with_shells(text: Text, users: &[String]) -> Text {
    if users.is_empty() {
        text
    } else {
        t::tt_shells::server(text, names(users))
    }
}

/// The message when connecting.
pub(crate) fn connect_text(f: &Free) -> Text {
    let name = || Text::data(f.name.clone());
    let text = match (f.running, f.ended) {
        (0, ended) => t::sesswatch::connect_ended(ended, name(), since(f.oldest)),
        (running, 0) => t::sesswatch::connect(running, name(), since(f.oldest)),
        (running, ended) => t::sesswatch::connect_both(
            ended,
            t::sesswatch::connect(running, name(), since(f.oldest)),
        ),
    };
    if f.shells.is_empty() {
        text
    } else {
        t::tt_shells::notice(text, names(&f.shells))
    }
}

/// Whether one of the sessions has a shell as root (the chip of the status bar is highlighted).
pub(crate) fn root_among(free: &[Free]) -> bool {
    free.iter().any(|f| has_root(&f.shells))
}

/// How many sessions the chip of the status bar counts.
pub(crate) fn free_count(free: &[Free]) -> usize {
    free.iter().map(|f| f.running + f.ended).sum()
}

/// One connection in the tooltip of the chip and in the choice of a connection.
pub(crate) fn server_text(f: &Free) -> Text {
    let text = t::sesswatch::server(
        f.running + f.ended,
        Text::data(f.name.clone()),
        since(f.oldest),
    );
    with_shells(text, &f.shells)
}

/// The tooltip of the chip: a line per connection.
pub(crate) fn chip_tip(free: &[Free]) -> Text {
    crate::closing::join_lines(
        std::iter::once(t::sesswatch::chip_tip())
            .chain(free.iter().map(server_text))
            .chain(std::iter::once(t::sesswatch::chip_click())),
    )
}

// ----- the last known state --------------------------------------------------------------------------------------

/// One session in the file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct LastSession {
    pub id: String,
    /// When it was started (seconds since 1970).
    pub created: u64,
    /// `false`: it had ended and its output was not read.
    pub running: bool,
    /// The shells of `tt sudo` / `tt su` that ran in it, the outer ones first: only as whom.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shells: Vec<LastShell>,
}

/// One shell of another user in the file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct LastShell {
    pub user: String,
    pub via: Via,
}

impl LastShell {
    fn run_as(&self) -> Option<RunAs> {
        tangram_remote::run_as::valid_user(&self.user)
            .then(|| RunAs::new(self.user.clone(), self.via))
    }
}

/// The sessions of one connection as last listed (never empty).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct LastServer {
    /// When the list was asked (seconds since 1970).
    pub seen: u64,
    /// When the connection (or the program) ended afterwards; `None`: not noticed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left: Option<u64>,
    pub sessions: Vec<LastSession>,
}

impl LastServer {
    pub fn seen_at(&self) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(self.seen)
    }

    /// The latest moment the sessions can have been left alone: a time limit counts from here.
    pub fn left_at(&self) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(self.left.unwrap_or(self.seen))
    }

    /// The users of the shells in the running sessions without `gone`, root first.
    pub fn shell_users(&self, gone: &HashSet<String>) -> Vec<String> {
        let sessions = self.sessions.iter();
        let running = sessions.filter(|s| s.running && !gone.contains(&s.id));
        sort_names(
            running
                .flat_map(|s| &s.shells)
                .filter_map(LastShell::run_as)
                .map(|r| r.user),
        )
    }
}

type ServerMap = BTreeMap<String, LastServer>;

fn unix(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// The sessions of each connection (by its name) as last listed, kept in the state folder. A connection without
/// sessions has no entry. Holds only IDs, times and names of users, no commands.
#[derive(Default)]
pub(crate) struct LastSeen {
    file: Option<JsonFile<ServerMap>>,
    map: ServerMap,
    /// What the file holds.
    saved: ServerMap,
    /// The shells of `tt sudo` / `tt su`, up to date (the file follows with the next [`Self::note`]).
    shells: TtShells,
}

impl LastSeen {
    fn load(&mut self, dir: &Path) {
        if self.file.is_some() {
            return;
        }
        let file = JsonFile::in_dir(dir, SEEN_FILE);
        self.map = file.load();
        self.map.retain(|_, s| !s.sessions.is_empty());
        self.saved = self.map.clone();
        self.file = Some(file);
        let now = Instant::now();
        for (name, server) in &self.map {
            for s in server.sessions.iter().filter(|s| s.running) {
                let users = s.shells.iter().filter_map(LastShell::run_as).collect();
                self.shells.restore(name, &s.id, users, now);
            }
        }
    }

    /// The shells of `tt sudo` / `tt su`, with those of an earlier run.
    pub fn shells(&mut self, dir: &Path) -> &mut TtShells {
        self.load(dir);
        &mut self.shells
    }

    /// The same for looking only; those of an earlier run are among them once the file was read (which the first
    /// look at any connection does).
    pub fn known_shells(&self) -> &TtShells {
        &self.shells
    }

    /// The daemon of connection `name` listed `list` at `now`.
    pub fn note(&mut self, dir: &Path, name: &str, list: &[SessionInfo], now: SystemTime) {
        self.load(dir);
        if list.is_empty() {
            self.map.remove(name);
        } else {
            let mut sessions: Vec<LastSession> = list
                .iter()
                .map(|s| LastSession {
                    id: s.id.clone(),
                    created: unix(s.created),
                    running: session_is_running(s),
                    shells: self
                        .shells
                        .users(&s.id)
                        .into_iter()
                        .map(|r| LastShell {
                            user: r.user,
                            via: r.via,
                        })
                        .collect(),
                })
                .collect();
            sessions.sort_by(|a, b| (a.created, &a.id).cmp(&(b.created, &b.id)));
            let server = LastServer {
                seen: unix(now),
                left: None,
                sessions,
            };
            self.map.insert(name.to_owned(), server);
        }
        let same = match (self.map.get(name), self.saved.get(name)) {
            (Some(a), Some(b)) => {
                a.sessions == b.sessions && a.left == b.left && a.seen.abs_diff(b.seen) < RESTAMP
            }
            (a, b) => a.is_none() && b.is_none(),
        };
        if !same {
            self.flush();
        }
    }

    /// No session of connection `name` runs any more.
    pub fn forget(&mut self, dir: &Path, name: &str) {
        self.note(dir, name, &[], UNIX_EPOCH);
        self.shells.forget(name);
    }

    /// The connection `name` ended at `now` (the sessions themselves were not asked again).
    pub fn left(&mut self, dir: &Path, name: &str, now: SystemTime) {
        self.load(dir);
        if let Some(s) = self.map.get_mut(name) {
            s.left = Some(unix(now));
            self.flush();
        }
    }

    /// The connections `names` do not exist any more.
    pub fn drop_servers(&mut self, names: &HashSet<String>) {
        if !names.is_empty() {
            self.map.retain(|n, _| !names.contains(&name_key(n)));
            self.flush();
        }
    }

    /// Writes what changed since the last time (also only the time stamps).
    pub fn flush(&mut self) {
        // Best effort; an empty record removes the file.
        if let Some(file) = &self.file
            && self.map != self.saved
            && file.save(&self.map).is_ok()
        {
            self.saved = self.map.clone();
        }
    }

    /// Every connection with sessions, by name.
    pub fn servers(&mut self, dir: &Path) -> &BTreeMap<String, LastServer> {
        self.load(dir);
        &self.map
    }
}

// ----- the app's side --------------------------------------------------------------------------------------------

/// What is known of one connection that is up.
struct Look {
    /// Since when it is connected: another time is another connection, which gets its own message.
    connected: Instant,
    /// The name its sessions are kept under.
    name: Option<String>,
    /// The message was shown, or there was nothing to say.
    announced: bool,
    asked: Option<Instant>,
}

/// The state of the watch (app wide).
#[derive(Default)]
pub(crate) struct Watch {
    /// The sessions without a block of the connections that are up, by name.
    pub free: Vec<Free>,
    pub last: LastSeen,
    /// The connections in the open choice of the status bar.
    choice: Vec<(String, ConnectionKey)>,
    looks: HashMap<ConnectionKey, Look>,
    held: HashSet<String>,
    /// When `held` last changed: older lists do not count.
    changed: Option<Instant>,
    /// When to ask again because of it.
    again: Vec<Instant>,
    /// Sessions being ended, since when.
    ending: HashMap<String, Instant>,
}

impl Watch {
    /// A block ends session `id` on the target.
    pub fn ends(&mut self, id: String, now: Instant) {
        self.ending.insert(id, now);
    }

    /// Ending them failed: they count again.
    pub fn none_ending(&mut self) {
        self.ending.clear();
    }

    /// The sessions being ended.
    pub fn ending_ids(&self) -> HashSet<String> {
        self.ending.keys().cloned().collect()
    }

    /// The blocks have the sessions `held` now. Returns whether the lists are to be asked again.
    fn held_now(&mut self, held: HashSet<String>, now: Instant) -> bool {
        let mut ask = false;
        if held != self.held {
            self.held = held;
            self.changed = Some(now);
            self.again = AGAIN.iter().map(|d| now + *d).collect();
            ask = true;
        }
        self.ending
            .retain(|_, at| now.saturating_duration_since(*at) < ENDING_FOR);
        let due = self.again.len();
        self.again.retain(|t| *t > now);
        ask || self.again.len() != due
    }

    /// The connections that were up and are not in `up` any more: their state is kept as of now.
    fn leave_others(&mut self, dir: &Path, up: &[ConnectionKey], now: SystemTime) {
        let names: Vec<String> = self
            .looks
            .iter()
            .filter(|(k, _)| !up.contains(k))
            .filter_map(|(_, l)| l.name.clone())
            .collect();
        for name in names {
            self.last.left(dir, &name, now);
        }
        self.looks.retain(|k, _| up.contains(k));
    }

    /// The program ends: every connection that is up ends with it. Writes the state.
    pub fn leave_all(&mut self, dir: &Path, now: SystemTime) {
        self.leave_others(dir, &[], now);
        self.last.flush();
    }

    /// Whether a list asked at `as_of` knows what the blocks did last.
    fn current(&self, as_of: Instant) -> bool {
        self.changed.is_none_or(|t| as_of >= t)
    }
}

impl TangramApp {
    /// Whether the durable blocks of `key` know which session they have (none is still looking for one or waits for
    /// an answer): before that a session may look free although a block takes it up.
    fn sessions_settled(&self, key: &ConnectionKey) -> bool {
        !self.blocks.term_views().any(|b| {
            b.connection().as_ref() == Some(key)
                && b.durable().is_some_and(|d| {
                    d.offer().is_some()
                        || d.awaits_hint()
                        || (d.id().is_none()
                            && matches!(
                                d.phase(),
                                Phase::Starting | Phase::Asking | Phase::Choosing
                            ))
                })
        })
    }

    /// Each frame: looks at the sessions of the connections that are up. Never blocks; returns when to look again.
    pub(crate) fn poll_session_watch(&mut self) -> Option<Instant> {
        let helpers = self.remote.helpers_if_running().cloned()?;
        let now = Instant::now();
        let dir = self.config.paths.state_dir.clone();
        let mut held = self.held_sessions(now);
        // Blocks of a loaded tab that did not connect yet remember theirs.
        held.extend(self.session.blocks.values().filter_map(|s| match s {
            BlockSpec::Terminal {
                resume: Some(r), ..
            } => Some(r.id.clone()),
            _ => None,
        }));
        let ask = self.remote.watch.held_now(held, now);
        // The blocks show the users an earlier run knew before their connection is up.
        self.remote.watch.last.shells(&dir);
        let mut look_again: Option<Instant> = None;
        let up: Vec<(ConnectionKey, Instant)> = self
            .remote
            .states
            .iter()
            .filter(|(_, s)| matches!(s, ConnState::Connected))
            .filter_map(|(k, _)| Some((k.clone(), *self.remote.since.get(k)?)))
            .collect();
        if !up.is_empty() {
            self.drop_gone_last_sessions();
        }
        let watch = &mut self.remote.watch;
        let keys: Vec<ConnectionKey> = up.iter().map(|(k, _)| k.clone()).collect();
        watch.leave_others(&dir, &keys, SystemTime::now());
        watch.free.retain(|f| up.iter().any(|(u, _)| *u == f.key));
        for (key, connected) in up {
            let ready = matches!(helpers.state(&key), HelperState::Ready { .. });
            let look = self.remote.watch.looks.entry(key.clone()).or_insert(Look {
                connected,
                name: None,
                announced: false,
                asked: None,
            });
            if look.connected != connected {
                (look.connected, look.announced, look.asked) = (connected, false, None);
            }
            if ready
                && (ask
                    || look
                        .asked
                        .is_none_or(|t| now.saturating_duration_since(t) >= LOOK_EVERY))
            {
                look.asked = Some(now);
                helpers.refresh_daemon_status(&key);
            }
            let announced = look.announced;
            // Without a bridge only the next list tells that a shell of another user ended.
            let next = look.asked.map(|t| t + LOOK_EVERY).filter(|_| ready);
            let Some((as_of, list)) = helpers.session_list_as_of(&key) else {
                continue;
            };
            if !self.remote.watch.current(as_of) {
                continue;
            }
            let name = self.helper_name(&key);
            // Sessions that are ending, now or at the next connect, are none to tell about.
            let mut gone: HashSet<String> = self
                .remote
                .durable_close
                .take(&dir, &name)
                .into_iter()
                .collect();
            gone.extend(self.remote.watch.ending_ids());
            let list: Vec<SessionInfo> =
                list.into_iter().filter(|s| !gone.contains(&s.id)).collect();
            let watch = &mut self.remote.watch;
            let shells = watch.last.shells(&dir);
            shells.listed((&name, &key), &list, as_of);
            if shells.unsure(&key, &name) {
                look_again = look_again.into_iter().chain(next).min();
            }
            watch.last.note(&dir, &name, &list, SystemTime::now());
            if let Some(l) = watch.looks.get_mut(&key) {
                l.name = Some(name.clone());
            }
            let shells = watch.last.known_shells().names_in(
                list.iter()
                    .filter(|s| !s.attached && !watch.held.contains(&s.id))
                    .map(|s| s.id.as_str()),
            );
            let free = free_sessions(&list, &watch.held).map(|(running, ended, oldest)| Free {
                shells,
                name,
                key: key.clone(),
                running,
                ended,
                oldest,
            });
            watch.free.retain(|f| f.key != key);
            watch.free.extend(free.clone());
            watch.free.sort_by(|a, b| a.name.cmp(&b.name));
            if !announced && self.sessions_settled(&key) {
                if let Some(l) = self.remote.watch.looks.get_mut(&key) {
                    l.announced = true;
                }
                if let Some(f) = free {
                    self.notify_action(
                        connect_text(&f),
                        names_chip(&f.shells),
                        SHOWN,
                        NoticeAction::ShowSessions {
                            name: f.name.clone(),
                            key: f.key.clone(),
                        },
                    );
                }
            }
        }
        // A message about sessions that are gone or taken up meanwhile goes as well.
        let free = &self.remote.watch.free;
        self.notices.retain(|n| match &n.action {
            Some(NoticeAction::ShowSessions { key, .. }) => free.iter().any(|f| f.key == *key),
            None => true,
        });
        let again = self.remote.watch.again.iter().copied();
        again.chain(look_again).min()
    }

    /// "Show" of the message and a click on the chip: the list of the sessions of a connection, in the connections
    /// popup of this window.
    pub(crate) fn show_sessions_of(&mut self, name: String, key: ConnectionKey) {
        self.open_status_popup();
        self.begin_survey(Some(ConnHost::Popup), name, Some(key), Purpose::Show);
    }

    /// A click on the chip of the status bar (`chip`): the list, or first the choice of the connection above the bar.
    pub(crate) fn click_free_sessions(&mut self, chip: eframe::egui::Rect) {
        let free = self.remote.watch.free.clone();
        if let [one] = &free[..] {
            return self.show_sessions_of(one.name.clone(), one.key.clone());
        }
        let rows: Vec<MenuRow> = free
            .iter()
            .enumerate()
            .map(|(i, f)| MenuRow {
                label: Some(server_text(f)),
                icon: "infinity",
                shortcut: String::new(),
                cmd: Some(MenuCmd::DurableServer(i)),
            })
            .collect();
        if rows.is_empty() {
            return;
        }
        self.remote.watch.choice = free.into_iter().map(|f| (f.name, f.key)).collect();
        self.win.menu = Some(Menu::new(&rows));
        self.win.menu_block = Some((
            tangram_layout::BlockId(0),
            crate::menu::anchor_above(chip, &rows),
        ));
        self.win.menu_rows = rows;
    }

    /// The connection chosen in the menu of [`Self::click_free_sessions`].
    pub(crate) fn choose_free_sessions(&mut self, index: usize) {
        if let Some((name, key)) = self.remote.watch.choice.get(index).cloned() {
            self.show_sessions_of(name, key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tangram_i18n::Lang;
    use tangram_proto::session::SessionState;
    use tangram_testutil::TestDir;

    fn info(id: &str, running: bool, attached: bool, created: u64) -> SessionInfo {
        SessionInfo {
            id: id.into(),
            state: if running {
                SessionState::Running
            } else {
                SessionState::Exited {
                    code: Some(0),
                    signal: None,
                }
            },
            attached,
            pid: 1,
            command: "bash".into(),
            created: UNIX_EPOCH + Duration::from_secs(created),
            detached_since: None,
            cols: 80,
            rows: 24,
            written: 0,
            oldest: 0,
        }
    }

    fn held(ids: &[&str]) -> HashSet<String> {
        ids.iter().map(|s| (*s).to_owned()).collect()
    }

    fn free(name: &str, running: usize, ended: usize) -> Free {
        Free {
            name: name.into(),
            key: ConnectionKey::new(name, "u", name, 22),
            running,
            ended,
            oldest: UNIX_EPOCH + Duration::from_secs(1_700_000_000),
            shells: Vec::new(),
        }
    }

    /// Sessions of blocks and those another program is attached to do not count; ended, unread ones do.
    #[test]
    fn only_sessions_without_a_block_count() {
        let list = [
            info("a", true, false, 50),
            info("b", true, false, 10),
            info("c", false, false, 30),
            info("d", true, true, 5),
        ];
        let at = |s| UNIX_EPOCH + Duration::from_secs(s);
        assert_eq!(free_sessions(&list, &held(&[])), Some((2, 1, at(10))));
        assert_eq!(free_sessions(&list, &held(&["b"])), Some((1, 1, at(30))));
        assert_eq!(free_sessions(&list, &held(&["a", "b", "c"])), None);
        assert_eq!(free_sessions(&[], &held(&[])), None);
    }

    #[test]
    fn the_message_names_running_and_ended_sessions() {
        let de = |f: &Free| connect_text(f).resolve_in(Lang::De);
        assert!(
            de(&free("web", 2, 0))
                .starts_with("2 dauerhafte Sitzungen laufen auf web, älteste seit ")
        );
        assert!(de(&free("web", 1, 0)).starts_with("1 dauerhafte Sitzung läuft auf web, seit "));
        let both = de(&free("web", 2, 1));
        assert!(
            both.starts_with("2 dauerhafte") && both.contains("1 beendete"),
            "{both}"
        );
        assert!(!de(&free("web", 0, 1)).contains("läuft auf"));
        let en = connect_text(&free("web", 2, 0)).resolve_in(Lang::En);
        assert!(
            en.starts_with("2 durable sessions are running on web"),
            "{en}"
        );
    }

    #[test]
    fn the_chip_counts_all_connections() {
        let f = [free("db", 1, 0), free("web", 2, 1)];
        assert_eq!(free_count(&f), 4);
        let tip = chip_tip(&f).resolve_in(Lang::De);
        assert_eq!(tip.lines().count(), 4, "{tip}");
        assert!(tip.contains("db: 1") && tip.contains("web: 3"), "{tip}");
    }

    /// Shells of other users are named everywhere, root first.
    #[test]
    fn shells_of_other_users_are_named() {
        let mut f = free("web", 2, 0);
        assert!(!root_among(std::slice::from_ref(&f)));
        f.shells = vec!["root".into(), "oracle".into()];
        let (text, line) = (connect_text(&f), server_text(&f));
        let de = text.resolve_in(Lang::De);
        assert!(
            de.ends_with(" Dabei ist eine Shell als root, oracle."),
            "{de}"
        );
        let en = text.resolve_in(Lang::En);
        assert!(
            en.ends_with(" This includes a shell as root, oracle."),
            "{en}"
        );
        let de = line.resolve_in(Lang::De);
        assert!(de.ends_with(" – mit Shell als root, oracle"), "{de}");
        assert!(root_among(&[free("db", 1, 0), f]));
    }

    /// The file keeps as whom a shell ran, and the next run knows it again; files without that are read as before.
    #[test]
    fn the_users_of_shells_survive_a_restart() {
        let d = TestDir::new("sesswatch-shells");
        let old = r#"{"web":{"seen":5,"sessions":[{"id":"a","created":1,"running":true}]}}"#;
        std::fs::write(d.path().join(SEEN_FILE), old).unwrap();
        let mut l = LastSeen::default();
        assert!(l.shells(d.path()).users("a").is_empty());
        let root = RunAs::new("root", Via::Su);
        l.shells
            .restore("web", "a", vec![root.clone()], Instant::now());
        l.note(d.path(), "web", &[info("a", true, false, 1)], UNIX_EPOCH);
        let text = std::fs::read_to_string(d.path().join(SEEN_FILE)).unwrap();
        assert!(
            text.contains(r#""shells":[{"user":"root","via":"su"}]"#),
            "{text}"
        );
        let mut again = LastSeen::default();
        assert_eq!(again.shells(d.path()).innermost("a"), Some(root));
        let none = HashSet::new();
        assert_eq!(again.servers(d.path())["web"].shell_users(&none), ["root"]);
        let gone = held(&["a"]);
        assert!(again.servers(d.path())["web"].shell_users(&gone).is_empty());
        // The end of the shell is written with the next list.
        let key = ConnectionKey::new("web", "u", "web", 22);
        let list = [info("a", true, false, 1)];
        let later = Instant::now() + Duration::from_secs(1);
        let own = SessionInfo {
            command: "-bash".into(),
            ..list[0].clone()
        };
        again.shells.listed(("web", &key), &[own], later);
        again.note(d.path(), "web", &list, UNIX_EPOCH);
        assert!(LastSeen::default().shells(d.path()).users("a").is_empty());
    }

    /// A change of the blocks' sessions asks now and a few times later; lists asked before it do not count.
    #[test]
    fn a_change_asks_again_and_outdates_older_lists() {
        let mut w = Watch::default();
        let t0 = Instant::now();
        assert!(!w.held_now(held(&[]), t0));
        assert!(w.current(t0));
        let t1 = t0 + Duration::from_secs(1);
        assert!(w.held_now(held(&["a"]), t1));
        assert!(!w.current(t0) && w.current(t1));
        w.ends("a".into(), t1);
        assert!(!w.held_now(held(&["a"]), t1 + Duration::from_secs(1)));
        assert!(w.held_now(held(&["a"]), t1 + AGAIN[0]));
        assert!(!w.ending.is_empty());
        assert!(w.held_now(held(&["a"]), t1 + AGAIN[2]));
        assert!(
            w.ending.is_empty() && w.again.is_empty(),
            "then it is quiet"
        );
        assert!(!w.held_now(held(&["a"]), t1 + AGAIN[2] * 2));
    }

    /// The last known state survives a restart; a connection without sessions leaves no trace.
    #[test]
    fn the_last_known_state_is_kept() {
        let d = TestDir::new("sesswatch-last");
        let now = UNIX_EPOCH + Duration::from_secs(1_000);
        let mut l = LastSeen::default();
        l.note(
            d.path(),
            "web",
            &[info("b", false, false, 20), info("a", true, true, 10)],
            now,
        );
        l.note(d.path(), "db", &[info("x", true, false, 1)], now);
        let mut again = LastSeen::default();
        let web = again.servers(d.path())["web"].clone();
        assert_eq!(web.seen_at(), now);
        let got: Vec<_> = web
            .sessions
            .iter()
            .map(|s| (s.id.as_str(), s.created, s.running))
            .collect();
        assert_eq!(got, [("a", 10, true), ("b", 20, false)]);
        again.note(d.path(), "web", &[], now);
        again.forget(d.path(), "db");
        assert!(!d.path().join(SEEN_FILE).exists());
    }

    /// The same sessions again only move the time stamp, which is written rarely and when the program ends.
    #[test]
    fn unchanged_sessions_are_not_written_each_time() {
        let d = TestDir::new("sesswatch-stamp");
        let at = |s| UNIX_EPOCH + Duration::from_secs(s);
        let list = [info("a", true, false, 10)];
        let on_disk = || LastSeen::default().servers(d.path())["web"].seen;
        let mut l = LastSeen::default();
        l.note(d.path(), "web", &list, at(1_000));
        l.note(d.path(), "web", &list, at(1_015));
        assert_eq!(on_disk(), 1_000);
        l.flush();
        assert_eq!(on_disk(), 1_015);
        l.note(d.path(), "web", &list, at(1_015 + RESTAMP));
        assert_eq!(on_disk(), 1_015 + RESTAMP);
    }

    /// The end of a connection is kept (a time limit counts from there) and a new list drops it.
    #[test]
    fn the_end_of_a_connection_is_kept() {
        let d = TestDir::new("sesswatch-left");
        let at = |s| UNIX_EPOCH + Duration::from_secs(s);
        let list = [info("a", true, false, 10)];
        let on_disk = || LastSeen::default().servers(d.path())["web"].clone();
        let mut l = LastSeen::default();
        l.note(d.path(), "web", &list, at(1_000));
        l.left(d.path(), "web", at(1_500));
        assert_eq!(on_disk().left_at(), at(1_500));
        assert_eq!(on_disk().seen_at(), at(1_000));
        l.note(d.path(), "web", &list, at(1_600));
        assert_eq!(on_disk().left_at(), at(1_600));
    }
}
