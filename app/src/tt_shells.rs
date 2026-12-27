//! The shells of other users that `tt sudo` / `tt su` started in durable sessions, as far as this program knows:
//! for the chip of the block, the messages about durable sessions and the choice of a password (`tt_password.rs`).
//!
//! - **Source**: the bridges ([`tangram_remote::HelperEvent::Target`]). A shell whose bridge is gone most likely runs
//!   on, so it stays known: until a new bridge comes, or until the daemon says that the session's own shell is in the
//!   foreground again ([`TtShells::listed`]). A shell that is only suspended then counts as ended as well.
//! - **Across runs** the users are kept with the last known sessions (`durable-seen.json`, `sesswatch.rs`): only that
//!   there is a shell and as whom. There is no bridge until the next `tt` call in it.
//! - Shells of `tt sudo` in a session that this program never showed are not known.

use std::collections::HashMap;
use std::time::Instant;

use tangram_i18n::{Text, t};
use tangram_layout::{BlockId, RunAs};
use tangram_proto::SessionInfo;
use tangram_remote::{TargetShellChange, TargetShellId, session_is_running};
use tangram_ssh::ConnectionKey;

use crate::app::TangramApp;
use crate::connview::{SHELL_TITLE, SessionRow};
use crate::style::Tone;

/// One such shell.
#[derive(Debug, Clone)]
struct Shell<I> {
    /// `None`: known from an earlier run.
    id: Option<I>,
    run_as: RunAs,
    /// The title the terminal showed while this was the innermost shell; empty: none yet. Only for this run.
    title: String,
    /// Its bridge is up.
    up: bool,
    /// Since when `up` is as it is.
    since: Instant,
}

#[derive(Debug)]
struct Session<I> {
    /// The connection's name in the configuration.
    server: String,
    /// `None`: known from an earlier run.
    key: Option<ConnectionKey>,
    /// The outer ones first.
    shells: Vec<Shell<I>>,
}

/// The known shells, by the ID of their session (`I`: tells the shells apart).
#[derive(Debug)]
pub(crate) struct TtShells<I = TargetShellId> {
    sessions: HashMap<String, Session<I>>,
}

impl<I> Default for TtShells<I> {
    fn default() -> Self {
        Self {
            sessions: HashMap::new(),
        }
    }
}

impl<I: Copy + PartialEq> TtShells<I> {
    /// What an earlier run knew of session `id`.
    pub fn restore(&mut self, server: &str, id: &str, users: Vec<RunAs>, now: Instant) {
        if users.is_empty() || self.sessions.contains_key(id) {
            return;
        }
        let shells = users.into_iter().map(|run_as| Shell {
            id: None,
            run_as,
            title: String::new(),
            up: false,
            since: now,
        });
        let session = Session {
            server: server.to_owned(),
            key: None,
            shells: shells.collect(),
        };
        self.sessions.insert(id.to_owned(), session);
    }

    /// Shell `shell` (as `run_as`) in session `id` of connection `key`, called `server`, came or went.
    /// Returns whether it was not known at all.
    pub fn changed(
        &mut self,
        (server, key): (&str, &ConnectionKey),
        id: &str,
        (shell, run_as): (I, RunAs),
        change: TargetShellChange,
        now: Instant,
    ) -> bool {
        if change != TargetShellChange::Up && !self.sessions.contains_key(id) {
            return false;
        }
        let s = self
            .sessions
            .entry(id.to_owned())
            .or_insert_with(|| Session {
                server: server.to_owned(),
                key: None,
                shells: Vec::new(),
            });
        (s.server, s.key) = (server.to_owned(), Some(key.clone()));
        let mut new_shell = false;
        let at = s.shells.iter().position(|t| t.id == Some(shell));
        match change {
            TargetShellChange::Up => {
                // One of an earlier run has no ID yet: the same user is taken for the same shell.
                let at = at.or_else(|| {
                    s.shells
                        .iter()
                        .position(|t| t.id.is_none() && t.run_as == run_as)
                });
                let new = Shell {
                    id: Some(shell),
                    run_as,
                    title: at.map(|i| s.shells[i].title.clone()).unwrap_or_default(),
                    up: true,
                    since: now,
                };
                match at {
                    Some(i) => s.shells[i] = new,
                    None => {
                        new_shell = true;
                        s.shells.push(new);
                    }
                }
            }
            TargetShellChange::Lost => {
                if let Some(i) = at {
                    (s.shells[i].up, s.shells[i].since) = (false, now);
                }
            }
            TargetShellChange::Ended => {
                if let Some(i) = at {
                    s.shells.remove(i);
                    // The ones inside ended with it. One with a bridge says so itself.
                    let mut n = 0;
                    s.shells.retain(|t| {
                        n += 1;
                        n <= i || t.up
                    });
                }
            }
        }
        self.sessions.retain(|_, s| !s.shells.is_empty());
        new_shell
    }

    /// Connection `key` ended, and with it every bridge.
    pub fn disconnected(&mut self, key: &ConnectionKey, now: Instant) {
        let of_key = |s: &&mut Session<I>| s.key.as_ref() == Some(key);
        for t in self
            .sessions
            .values_mut()
            .filter(of_key)
            .flat_map(|s| &mut s.shells)
            .filter(|t| t.up)
        {
            (t.up, t.since) = (false, now);
        }
    }

    /// The daemon of connection `key`, called `server`, listed its sessions in a query started at `as_of`: shells
    /// without a bridge are gone if their session is, or if the session's own shell is in the foreground.
    pub fn listed(
        &mut self,
        (server, key): (&str, &ConnectionKey),
        list: &[SessionInfo],
        as_of: Instant,
    ) {
        self.sessions.retain(|id, s| {
            if s.server != server && s.key.as_ref() != Some(key) {
                return true;
            }
            let runs = list
                .iter()
                .find(|l| l.id == *id && session_is_running(l))
                .is_some_and(|l| !own_shell_in_front(&l.command));
            s.shells.retain(|t| runs || t.up || t.since >= as_of);
            !s.shells.is_empty()
        });
    }

    /// No session of the connection called `server` runs any more, and with them no shell.
    pub fn forget(&mut self, server: &str) {
        self.sessions.retain(|_, s| s.server != server);
    }

    /// Whether a session of the connection has a shell without a bridge: only the daemon's list tells whether it runs.
    pub fn unsure(&self, key: &ConnectionKey, server: &str) -> bool {
        self.sessions
            .values()
            .filter(|s| s.server == server || s.key.as_ref() == Some(key))
            .any(|s| s.shells.iter().any(|t| !t.up))
    }

    /// The users of the shells in session `id`, the outer ones first.
    pub fn users(&self, id: &str) -> Vec<RunAs> {
        let shells = self.sessions.get(id).map(|s| &s.shells[..]);
        let shells = shells.unwrap_or_default();
        shells.iter().map(|t| t.run_as.clone()).collect()
    }

    /// The user of the innermost shell of session `id`.
    pub fn innermost(&self, id: &str) -> Option<RunAs> {
        let last = self.sessions.get(id)?.shells.last()?;
        Some(last.run_as.clone())
    }

    /// Whether any shell is known.
    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }

    /// The terminal that shows session `id` has the title `title`, set by a shell: the innermost one, if there
    /// is one.
    pub fn set_title(&mut self, id: &str, title: &str) {
        if let Some(t) = self.sessions.get_mut(id).and_then(|s| s.shells.last_mut())
            && t.title != title
        {
            title.clone_into(&mut t.title);
        }
    }

    /// The row of a session with a shell of another user that no block shows: the daemon only names our `tt`
    /// there, so it gets the title the terminal showed last, else the one of a shell without a title.
    pub fn title_row(&self, row: &mut SessionRow) {
        if row.open || row.shell.is_none() {
            return;
        }
        let title = self
            .sessions
            .get(&row.id)
            .and_then(|s| s.shells.last())
            .map(|t| t.title.as_str())
            .filter(|t| !t.is_empty());
        title.unwrap_or(SHELL_TITLE).clone_into(&mut row.title);
    }

    /// The names of the users in the sessions `ids`, for [`names`].
    pub fn names_in<'a>(&self, ids: impl IntoIterator<Item = &'a str>) -> Vec<String> {
        sort_names(
            ids.into_iter()
                .flat_map(|id| self.users(id))
                .map(|r| r.user),
        )
    }
}

/// Whether the daemon's description of a session names the session's own process, which it does while that is in the
/// foreground: `-bash`, or a start command with its path. Another program is named without either.
fn own_shell_in_front(command: &str) -> bool {
    command.starts_with(['-', '/'])
}

/// Each name once, root first.
pub(crate) fn sort_names(names: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut v: Vec<String> = names.into_iter().collect();
    v.sort_by(|a, b| (a != "root", a).cmp(&(b != "root", b)));
    v.dedup();
    v
}

/// The names as shown; user names are data.
pub(crate) fn names(users: &[String]) -> Text {
    Text::data(users.join(", "))
}

/// Whether root is among them (then it is highlighted).
pub(crate) fn has_root(users: &[String]) -> bool {
    users.iter().any(|u| u == "root")
}

/// "as root" / "as root, oracle" as a chip, coloured like the one of the block; `None`: nobody.
pub(crate) fn names_chip(users: &[String]) -> Option<(Text, Tone)> {
    let tone = if has_root(users) {
        Tone::Warn
    } else {
        Tone::Info
    };
    (!users.is_empty()).then(|| (t::run_as_ui::chip_sudo(names(users)), tone))
}

/// The tooltip of the chip for nested switches: the login user, then the shells from the outside to the inside.
/// `None`: there is nothing the chip does not say.
fn chain_text(login: &str, users: &[RunAs]) -> Option<Text> {
    (users.len() > 1).then(|| {
        let chain: Vec<&str> = std::iter::once(login)
            .chain(users.iter().map(|r| r.user.as_str()))
            .collect();
        t::tt_shells::chain(Text::data(chain.join(" → ")))
    })
}

impl TangramApp {
    /// Each frame: the titles the shells of `tt sudo` / `tt su` set, kept for when no block shows the session.
    pub(crate) fn note_tt_titles(&mut self) {
        if self.remote.watch.last.known_shells().is_empty() {
            return;
        }
        let titles: Vec<(String, String)> = self
            .session
            .blocks
            .keys()
            .filter_map(|b| {
                let v = self.blocks.term(b)?;
                let id = v.durable()?.id()?;
                // Only a title of the shell: not the name of the profile or of a program.
                let set = !v.title.trim().is_empty() && v.header_title() == v.title;
                set.then(|| (id, crate::closing::plain_title(&v.title)))
            })
            .collect();
        let dir = self.config.paths.state_dir.clone();
        let shells = self.remote.watch.last.shells(&dir);
        for (id, title) in titles {
            shells.set_title(&id, &title);
        }
    }

    /// A bridge to a shell of `tt sudo` / `tt su` came or went. Returns whether the shell was not known.
    pub(crate) fn tt_shell_changed(
        &mut self,
        key: &ConnectionKey,
        shell: &tangram_remote::TargetShell,
        change: TargetShellChange,
    ) -> bool {
        let dir = self.config.paths.state_dir.clone();
        let name = self.helper_name(key);
        let run_as = crate::view::remote_app::block_run_as(&shell.run_as);
        self.remote.watch.last.shells(&dir).changed(
            (&name, key),
            &shell.session,
            (shell.id, run_as),
            change,
            Instant::now(),
        )
    }

    /// The durable session terminal `id` shows.
    fn session_of_block(&self, id: BlockId) -> Option<String> {
        self.blocks.term(&id)?.durable()?.id()
    }

    /// The user of the innermost shell of `tt sudo` / `tt su` in terminal `id`.
    pub(crate) fn tt_shell_user(&self, id: BlockId) -> Option<RunAs> {
        let session = self.session_of_block(id)?;
        self.remote.watch.last.known_shells().innermost(&session)
    }

    /// The chain of the nested shells in terminal `id`, for the tooltip of its chip.
    pub(crate) fn tt_shell_chain(&self, id: BlockId) -> Option<Text> {
        let session = self.session_of_block(id)?;
        let login = self.blocks.term(&id)?.connection()?.user;
        chain_text(
            &login,
            &self.remote.watch.last.known_shells().users(&session),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};
    use tangram_i18n::Lang;
    use tangram_layout::Via;
    use tangram_proto::session::SessionState;

    fn key() -> ConnectionKey {
        ConnectionKey::new("web", "u", "web", 22)
    }

    fn as_user(user: &str) -> RunAs {
        RunAs::new(user, Via::Sudo)
    }

    fn info(id: &str, command: &str, running: bool) -> SessionInfo {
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
            attached: true,
            pid: 1,
            command: command.into(),
            created: UNIX_EPOCH,
            detached_since: None,
            cols: 80,
            rows: 24,
            written: 0,
            oldest: 0,
        }
    }

    struct Known(TtShells<u32>, Instant);

    impl Known {
        fn new() -> Self {
            Self(TtShells::default(), Instant::now())
        }
        fn at(&self, secs: u64) -> Instant {
            self.1 + Duration::from_secs(secs)
        }
        fn change(&mut self, shell: u32, user: &str, change: TargetShellChange, secs: u64) {
            let (k, now) = (key(), self.at(secs));
            self.0
                .changed(("web", &k), "s", (shell, as_user(user)), change, now);
        }
        fn list(&mut self, command: &str, secs: u64) {
            let as_of = self.at(secs);
            let list = [info("s", command, true)];
            self.0.listed(("web", &key()), &list, as_of);
        }
        fn users(&self) -> Vec<String> {
            self.0.users("s").into_iter().map(|r| r.user).collect()
        }
    }

    use TargetShellChange::{Ended, Lost, Up};

    fn row(open: bool, shell: Option<RunAs>) -> SessionRow {
        SessionRow {
            id: "s".into(),
            title: "tt".into(),
            since: Text::data(""),
            open,
            ended: false,
            run_as: None,
            shell,
        }
    }

    /// Without a block the daemon only names our `tt`: the row shows the title of the innermost shell, else that of
    /// a shell without one. Rows with a block and rows without such a shell stay as they are.
    #[test]
    fn a_row_without_a_block_shows_the_title_of_the_shell() {
        let mut k = Known::new();
        k.change(1, "root", Up, 1);
        let title = |k: &Known, open, shell| {
            let mut r = row(open, shell);
            k.0.title_row(&mut r);
            r.title
        };
        let root = Some(as_user("root"));
        assert_eq!(title(&k, false, root.clone()), SHELL_TITLE);
        k.0.set_title("s", "root@web: /etc");
        assert_eq!(title(&k, false, root.clone()), "root@web: /etc");
        assert_eq!(title(&k, true, root.clone()), "tt");
        assert_eq!(title(&k, false, None), "tt");
        // A new bridge to the same shell keeps the title.
        k.change(1, "root", Lost, 2);
        k.change(1, "root", Up, 3);
        assert_eq!(title(&k, false, root.clone()), "root@web: /etc");
        // An inner shell has its own title; when it ends, the outer one's is back.
        k.change(2, "oracle", Up, 4);
        assert_eq!(title(&k, false, root.clone()), SHELL_TITLE);
        k.0.set_title("s", "oracle@web: ~");
        assert_eq!(title(&k, false, root.clone()), "oracle@web: ~");
        k.change(2, "oracle", Ended, 5);
        assert_eq!(title(&k, false, root), "root@web: /etc");
        // Sessions without a known shell take no title.
        k.0.set_title("other", "x");
        assert!(k.0.users("other").is_empty());
    }

    #[test]
    fn the_innermost_shell_counts_and_ends_first() {
        let mut k = Known::new();
        assert_eq!(k.0.innermost("s"), None);
        k.change(1, "root", Up, 0);
        k.change(2, "oracle", Up, 1);
        assert_eq!(k.users(), ["root", "oracle"]);
        assert_eq!(k.0.innermost("s"), Some(as_user("oracle")));
        k.change(2, "oracle", Ended, 2);
        assert_eq!(k.0.innermost("s"), Some(as_user("root")));
        k.change(1, "root", Ended, 3);
        assert!(k.users().is_empty() && k.0.sessions.is_empty());
        // The end of a shell nobody knows.
        k.change(9, "root", Ended, 4);
        assert!(k.0.sessions.is_empty());
    }

    /// Only the bridge went: the shell stays, and comes back with the same ID in its place.
    #[test]
    fn a_lost_bridge_keeps_the_shell() {
        let mut k = Known::new();
        k.change(1, "root", Up, 0);
        k.change(2, "oracle", Up, 0);
        let now = k.at(1);
        k.0.disconnected(&key(), now);
        assert!(k.0.unsure(&key(), "web"));
        assert_eq!(k.users(), ["root", "oracle"]);
        k.change(1, "root", Up, 2);
        assert_eq!(k.users(), ["root", "oracle"]);
        // The outer one ends: the inner one without a bridge went with it.
        k.change(1, "root", Ended, 3);
        assert!(k.users().is_empty());
    }

    /// Without a bridge the daemon's list decides; with one it does not, nor does a list from before.
    #[test]
    fn the_own_shell_in_front_ends_what_has_no_bridge() {
        let mut k = Known::new();
        k.change(1, "root", Up, 0);
        k.list("-bash", 1);
        assert_eq!(k.users(), ["root"], "a suspended shell has its bridge");
        k.change(1, "root", Lost, 5);
        k.list("-bash", 4);
        assert_eq!(k.users(), ["root"], "asked before the bridge went");
        for other in ["tt", "bash", "top", "tmux: client"] {
            k.list(other, 6);
            assert_eq!(k.users(), ["root"], "{other}");
        }
        k.list("-bash", 7);
        assert!(k.users().is_empty());
        assert!(own_shell_in_front("/bin/sh -c exec x"));
    }

    #[test]
    fn shells_go_with_their_session_and_only_there() {
        for list in [vec![], vec![info("s", "bash", false)]] {
            let mut k = Known::new();
            k.change(1, "root", Lost, 0);
            assert!(k.users().is_empty(), "never seen");
            k.change(1, "root", Up, 0);
            k.change(1, "root", Lost, 0);
            let as_of = k.at(1);
            let other = ConnectionKey::new("db", "u", "db", 22);
            k.0.listed(("db", &other), &list, as_of);
            assert_eq!(k.users(), ["root"]);
            k.0.listed(("web", &key()), &list, as_of);
            assert!(k.users().is_empty());
        }
    }

    /// After a restart the users are known; the first bridge finds its shell among them.
    #[test]
    fn shells_of_an_earlier_run_get_their_bridge_back() {
        let mut k = Known::new();
        let now = k.at(0);
        let users = vec![as_user("root"), as_user("oracle")];
        k.0.restore("web", "s", users.clone(), now);
        k.0.restore("web", "s", vec![as_user("x")], now);
        assert!(k.0.unsure(&key(), "web"));
        k.change(7, "oracle", Up, 1);
        assert_eq!(k.0.users("s"), users);
        k.change(8, "web", Up, 2);
        assert_eq!(k.users(), ["root", "oracle", "web"]);
    }

    #[test]
    fn root_is_named_first_and_highlighted() {
        let mut k = Known::new();
        k.change(1, "oracle", Up, 0);
        k.change(2, "root", Up, 0);
        k.change(3, "alice", Up, 0);
        let v = k.0.names_in(["s", "s", "unknown"]);
        assert_eq!(v, ["root", "alice", "oracle"]);
        let (text, tone) = names_chip(&v).unwrap();
        assert_eq!(text.resolve_in(Lang::En), "as root, alice, oracle");
        assert_eq!(tone, Tone::Warn);
        assert_eq!(names_chip(&["alice".into()]).unwrap().1, Tone::Info);
        assert!(names_chip(&[]).is_none());
    }

    #[test]
    fn the_tooltip_names_the_chain_of_nested_shells_only() {
        let (root, oracle) = (as_user("root"), as_user("oracle"));
        assert!(chain_text("u", &[]).is_none());
        assert!(chain_text("u", std::slice::from_ref(&root)).is_none());
        let text = chain_text("u", &[root, oracle]).unwrap();
        for lang in [Lang::De, Lang::En] {
            assert!(text.resolve_in(lang).contains("u → root → oracle"));
        }
    }
}
