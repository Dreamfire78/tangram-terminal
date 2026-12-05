//! Durable sessions as a tree in the connections block, and "Hilfsprogramm entfernen". Below each connected SSH connection the running durable sessions are listed (program or block
//! title, how long, "offen" when a block shows it). A click attaches a new block or goes to the block that shows
//! the session; the context menu ends it. The list is asked in the background by `tangram_remote::Helpers`
//! (`session_list`), never on the UI thread.
//!
//! "Hilfsprogramm entfernen": connects if needed, waits until the helper runs, asks (naming the running
//! sessions), closes the sessions, ends the helper and the session daemon on the target and deletes the helper's
//! folder (`tangram_remote::Helpers::remove_helper`). Afterwards the connection is as after "Nicht jetzt".

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use tangram_i18n::{Text, t};
use tangram_layout::{BlockId, BlockSpec, Connection, RunAs, Via};
use tangram_proto::session::SessionState;
use tangram_proto::{Request, SessionInfo};
use tangram_remote::{HelperState, RemoveError};
use tangram_ssh::{ConnState, ConnectionKey};

use crate::app::{NoticeSource, TangramApp};
use crate::connview::{Confirm, OpenRow, SessionRow, Target, program_title, row_key, since_text};
use crate::remote_text;

/// How long a message after removing the helper stays.
const BRIEF: Duration = Duration::from_secs(8);
/// How long "Hilfsprogramm entfernen" waits for the connection and the helper before it gives up.
const WAIT: Duration = Duration::from_secs(120);
/// How long it waits for the list of sessions once the helper runs (then it asks without names).
const LIST_WAIT: Duration = Duration::from_secs(8);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A message from a worker thread for the UI thread.
pub(crate) enum Note {
    Message {
        text: Text,
        error: bool,
    },
    /// "Hilfsprogramm entfernen" ended.
    HelperRemoved {
        key: ConnectionKey,
        name: String,
        result: Result<(), RemoveError>,
    },
}

/// "Hilfsprogramm entfernen" waiting for the connection and the helper before it asks.
pub(crate) struct Removal {
    block: Option<BlockId>,
    name: String,
    pub key: ConnectionKey,
    since: Instant,
    /// When the helper became ready (the list of sessions gets a moment).
    ready_since: Option<Instant>,
}

/// State of the tree and of the removal (app wide).
#[derive(Default)]
pub(crate) struct TreeState {
    pub removal: Option<Removal>,
    pub notes: Arc<Mutex<Vec<Note>>>,
}

/// The rows of the tree for `list`: `titles` are the titles of the blocks that show a session (by ID); `known`
/// tells the user a session was made as by this program (a block's spec or the record).
pub(crate) fn tree_rows(
    list: &[SessionInfo],
    titles: &HashMap<String, String>,
    known: impl Fn(&str) -> Option<RunAs>,
    now: SystemTime,
) -> Vec<SessionRow> {
    let mut rows: Vec<(SystemTime, SessionRow)> = list
        .iter()
        .map(|s| {
            let ended = matches!(s.state, SessionState::Exited { .. });
            let script = script_run_as(&s.command);
            let title = titles.get(&s.id).cloned().unwrap_or_else(|| {
                // sudo/su of our own switch in the foreground: the daemon names our script; it is a shell.
                if script.is_some() {
                    "Shell".to_owned()
                } else {
                    program_title(&s.command)
                }
            });
            let secs = now.duration_since(s.created).map_or(0, |d| d.as_secs());
            (
                s.created,
                SessionRow {
                    id: s.id.clone(),
                    title,
                    since: since_text(secs),
                    open: titles.contains_key(&s.id),
                    ended,
                    run_as: known(&s.id).or(script),
                },
            )
        })
        .collect();
    // Oldest first: the order does not change when one is attached.
    rows.sort_by_key(|(created, r)| (*created, r.id.clone()));
    rows.into_iter().map(|(_, r)| r).collect()
}

/// The user a session runs as by its start command, if it is our own switch (`tangram_remote::term_as`).
pub(crate) fn script_run_as(command: &str) -> Option<RunAs> {
    let (user, via) = tangram_remote::term_as::session_run_as(command)?;
    let via = match via {
        tangram_remote::Via::Sudo => Via::Sudo,
        tangram_remote::Via::Su => Via::Su,
    };
    Some(RunAs::new(user, via))
}

/// Whether the helper is installed on the target, from its state (`None`: not known yet).
pub(crate) fn helper_installed(state: &HelperState) -> Option<bool> {
    match state {
        HelperState::Idle | HelperState::Starting | HelperState::Ready { .. } => Some(true),
        HelperState::Off | HelperState::Unsupported(_) | HelperState::NeedsInstall { .. } => {
            Some(false)
        }
        HelperState::NotConnected
        | HelperState::Checking
        | HelperState::Installing
        | HelperState::Failed(_) => None,
    }
}

impl TangramApp {
    /// ID of each durable session that a block of this program shows → the block.
    fn open_sessions(&self) -> Vec<(String, BlockId)> {
        self.session
            .blocks
            .iter()
            .filter_map(|(b, s)| match s {
                BlockSpec::Terminal {
                    durable: Some(d), ..
                } => Some((d.id.clone(), *b)),
                _ => None,
            })
            .collect()
    }

    /// Titles of the blocks that show a session, by the session's ID.
    fn open_titles(&self) -> HashMap<String, String> {
        self.open_sessions()
            .into_iter()
            .map(|(id, b)| (id, crate::closing::plain_title(&self.block_title(b))))
            .collect()
    }

    /// The sessions of `key` as rows (as last asked; empty while unknown).
    fn session_rows(&self, key: &ConnectionKey) -> Vec<SessionRow> {
        let Some(h) = self.remote.helpers_if_running() else {
            return Vec::new();
        };
        let Some(list) = h.session_list(key) else {
            return Vec::new();
        };
        tree_rows(
            &list,
            &self.open_titles(),
            |id| self.known_session_user(id),
            SystemTime::now(),
        )
    }

    /// The user session `id` was made as by this program: the `run_as` of a block that shows it, else the
    /// record of sessions no block shows (`sessusers.rs`).
    fn known_session_user(&self, id: &str) -> Option<RunAs> {
        self.session
            .blocks
            .values()
            .find_map(|s| match s {
                BlockSpec::Terminal {
                    durable: Some(d),
                    run_as: Some(r),
                    ..
                } if d.id == id => Some(r.clone()),
                _ => None,
            })
            .or_else(|| self.remote.durable_users.get(id))
    }

    /// The user to attach session `id` of connection `key` as: what this program knows, else what the
    /// daemon's description of its start command tells. `None`: the login user.
    pub(crate) fn session_user(&self, key: &ConnectionKey, id: &str) -> Option<RunAs> {
        self.known_session_user(id).or_else(|| {
            let list = self.remote.helpers_if_running()?.session_list(key)?;
            script_run_as(&list.iter().find(|s| s.id == id)?.command)
        })
    }

    /// Each frame: the record of who durable sessions run as. Blocks that show a session as another user
    /// put it in; a list of a connection's sessions asked after a block last showed one drops it once it ended.
    fn poll_session_users(&mut self) {
        let dir = self.config.paths.state_dir.clone();
        let now = Instant::now();
        let shown: Vec<(String, String, RunAs)> = self
            .session
            .blocks
            .values()
            .filter_map(|s| match s {
                BlockSpec::Terminal {
                    connection: Connection::Ssh { name },
                    durable: Some(d),
                    run_as: Some(r),
                    ..
                } => Some((d.id.clone(), name.clone(), r.clone())),
                _ => None,
            })
            .collect();
        for (id, name, r) in &shown {
            self.remote.durable_users.note(&dir, id, name, r, now);
        }
        // Pruning reads the lists the tree asked for (never asks itself), at most every few seconds.
        if !self.remote.durable_users.prune_due(now) {
            return;
        }
        let Some(h) = self.remote.helpers_if_running().cloned() else {
            return;
        };
        let ssh_dir = self.ssh_dir();
        for name in self.remote.durable_users.connections() {
            let Ok(r) = self.config.connections.resolve_ssh(&name) else {
                continue;
            };
            let key = ConnectionKey::of(&crate::remote::host_params(&r, ssh_dir.as_ref()));
            if let Some((as_of, list)) = h.session_list_as_of(&key) {
                let ids: Vec<String> = list.into_iter().map(|s| s.id).collect();
                self.remote.durable_users.prune(&dir, &name, &ids, as_of);
            }
        }
    }

    /// Fills the helper state into the rows of "Offen" (live SSH rows only). Never asks, never blocks.
    pub(crate) fn add_helper_state(&self, open: &mut [OpenRow]) {
        let Some(h) = self.remote.helpers_if_running() else {
            return;
        };
        for r in open {
            let Some(key) = row_key(r).cloned() else {
                continue;
            };
            if r.live {
                r.helper = helper_installed(&h.state(&key));
            }
        }
    }

    /// Fills the tree and the helper state into the rows of "Offen". Asks in the background, never blocks.
    pub(crate) fn add_session_tree(&self, open: &mut [OpenRow]) {
        let Some(h) = self.remote.helpers_if_running() else {
            return;
        };
        for r in open {
            let Some(key) = row_key(r).cloned() else {
                continue;
            };
            if !r.live {
                continue;
            }
            r.helper = helper_installed(&h.state(&key));
            // Only a connection that is up shows sessions (and asks for them).
            if r.link == crate::connview::Link::Up {
                r.children = self.session_rows(&key);
            }
        }
    }

    /// The block of this program that shows durable session `id`, if one does.
    pub(crate) fn block_showing_session(&self, id: &str) -> Option<BlockId> {
        self.open_sessions()
            .into_iter()
            .find(|(i, _)| i == id)
            .map(|(_, b)| b)
    }

    /// Brings block `b` forward: its tab, the block itself and its window.
    pub(crate) fn jump_to_block(&mut self, b: BlockId) {
        let Some((w, tab)) = self.session.locate_block(b) else {
            return;
        };
        if let Some(win) = self.session.window_mut(w) {
            let _ = win.activate(tab);
        }
        if let Some(t) = self.session.tab_mut(tab) {
            let _ = t.focus(b);
        }
        if let Some(ws) = self.win_state_mut(w) {
            ws.scroll_to_active = true;
            ws.bring_to_front = true;
        }
    }

    /// "Beenden" of a session of the tree (after the question): the blocks that show it let go, then it ends on
    /// the target.
    pub(crate) fn end_session_on_target(&mut self, key: ConnectionKey, id: String) {
        let blocks: Vec<BlockId> = self
            .open_sessions()
            .into_iter()
            .filter(|(i, _)| *i == id)
            .map(|(_, b)| b)
            .collect();
        self.end_durable(&blocks);
        let Some(links) = self.remote.sessions_if_running().cloned() else {
            return;
        };
        let (notes, waker) = (Arc::clone(&self.remote.tree.notes), Arc::clone(&self.waker));
        // Not cut off when the last block closes meanwhile.
        let hold = self.hold_connection(&key);
        let _ = std::thread::Builder::new()
            .name("tangram-durable-end".into())
            .spawn(move || {
                let _hold = hold;
                match links.connection(&key, Duration::from_secs(20)) {
                    Ok(c) => {
                        let r = c.request_timeout(
                            &Request::SessionClose { id },
                            Duration::from_secs(10),
                        );
                        // Gone already counts as done.
                        if let Err(e) = r
                            && !matches!(e, tangram_proto::RemoteError::Session(_))
                        {
                            lock(&notes).push(Note::Message {
                                // The helper protocol's own message.
                                text: t::sesstree::end_failed(Text::data(e.to_string())),
                                error: true,
                            });
                        }
                        // The tree looks again at once.
                        links.helpers().refresh_daemon_status(&key);
                    }
                    Err(e) => lock(&notes).push(Note::Message {
                        text: t::sesstree::end_failed_link(remote_text::session_link_error(&e)),
                        error: true,
                    }),
                }
                waker();
            });
    }

    // ----- Hilfsprogramm entfernen ------------------------------------------------------------------------------

    /// "Hilfsprogramm entfernen …" was chosen: connects if needed, then (in [`TangramApp::poll_session_tree`]) asks.
    /// `reconnect` is called when the connection is not up.
    pub(crate) fn begin_helper_removal(
        &mut self,
        block: Option<BlockId>,
        name: String,
        key: ConnectionKey,
        reconnect: impl FnOnce(&mut Self, Target),
    ) {
        if self.remote.tree.removal.is_some() {
            return;
        }
        let up = self.remote.states.get(&key).is_some_and(ConnState::is_live);
        self.remote.tree.removal = Some(Removal {
            block,
            name: name.clone(),
            key: key.clone(),
            since: Instant::now(),
            ready_since: None,
        });
        if !up {
            reconnect(
                self,
                Target::Ssh {
                    name,
                    key: Some(key),
                },
            );
        }
        (self.waker)();
    }

    /// The answer "Entfernen": the sessions end, the helper is removed from the target (in the background).
    pub(crate) fn run_helper_removal(&mut self, name: String, key: ConnectionKey) {
        let (Some(helpers), Some(links)) = (
            self.remote.helpers_if_running().cloned(),
            self.remote.sessions_if_running().cloned(),
        ) else {
            return;
        };
        // The blocks that show a session of this connection let go; nothing is left to close later.
        for b in self.blocks_on(&key) {
            if let Some(d) = self.blocks.get(&b).and_then(|v| v.durable()) {
                d.close_session();
            }
        }
        let dir = self.config.paths.state_dir.clone();
        let _ = self.remote.durable_close.take(&dir, &name);
        self.remote.helper_asked.remove(&key);
        let ids: Vec<String> = helpers
            .session_list(&key)
            .unwrap_or_default()
            .into_iter()
            .map(|s| s.id)
            .collect();
        self.notify_brief(
            NoticeSource::Connection,
            t::sesstree::removing(Text::data(name.as_str())),
            BRIEF,
        );
        let (notes, waker) = (Arc::clone(&self.remote.tree.notes), Arc::clone(&self.waker));
        // Not cut off when the last block closes meanwhile.
        let hold = self.hold_connection(&key);
        let spawned = std::thread::Builder::new()
            .name("tangram-helper-remove".into())
            .spawn(move || {
                let _hold = hold;
                // Sessions first, one by one; one that is gone already or fails does not stop the removal (the
                // daemon ends with it).
                if !ids.is_empty()
                    && let Ok(c) = links.connection(&key, Duration::from_secs(20))
                {
                    for id in ids {
                        let _ = c.request_timeout(
                            &Request::SessionClose { id },
                            Duration::from_secs(10),
                        );
                    }
                }
                links.disconnected(&key);
                let result = helpers.remove_helper(&key);
                lock(&notes).push(Note::HelperRemoved { key, name, result });
                waker();
            });
        if spawned.is_err() {
            self.notify(
                NoticeSource::Connection,
                true,
                t::sesstree::remove_no_thread(),
            );
        }
    }

    /// Each frame: messages of the worker threads and the progress of "Hilfsprogramm entfernen".
    pub(crate) fn poll_session_tree(&mut self) {
        let notes: Vec<Note> = std::mem::take(&mut *lock(&self.remote.tree.notes));
        for n in notes {
            match n {
                Note::Message { text, error } => self.notify(NoticeSource::Connection, error, text),
                Note::HelperRemoved { key, name, result } => match result {
                    Ok(()) => {
                        // Next time it asks again: the stored "yes" or "never" is dropped.
                        if self.helper_settings(&name).helper.is_some() {
                            self.store_helper_choice(&key, None);
                        }
                        self.notify_brief(
                            NoticeSource::Connection,
                            t::sesstree::removed(Text::data(name.as_str())),
                            BRIEF,
                        );
                    }
                    Err(e) => self.notify(
                        NoticeSource::Connection,
                        true,
                        remote_text::remove_error(&e),
                    ),
                },
            }
        }
        self.poll_removal_wait();
        self.poll_session_users();
    }

    fn poll_removal_wait(&mut self) {
        let Some(r) = self.remote.tree.removal.as_ref() else {
            return;
        };
        let (block, name, key) = (r.block, r.name.clone(), r.key.clone());
        let since = r.since;
        let give_up = |app: &mut Self, text: Text, error: bool| {
            app.remote.tree.removal = None;
            if let Some(v) = block.and_then(|b| app.conn_views.get_mut(&b)) {
                v.info = Some((text, error));
            }
        };
        let Some(helpers) = self.remote.helpers_if_running().cloned() else {
            return give_up(self, t::sesstree::no_connection(), true);
        };
        let conn = self.remote.states.get(&key).cloned();
        match conn {
            Some(ConnState::Connected) => {}
            Some(ConnState::Connecting | ConnState::WaitingForInput) => {
                if since.elapsed() > WAIT {
                    give_up(
                        self,
                        t::sesstree::no_connection_to(Text::data(name.as_str())),
                        true,
                    );
                }
                return;
            }
            // Not (yet) up: the reconnect was started; a failed one ends here.
            _ => {
                if since.elapsed() > Duration::from_secs(5) {
                    give_up(
                        self,
                        t::sesstree::no_connection_unchanged(Text::data(name.as_str())),
                        true,
                    );
                }
                return;
            }
        }
        match helpers.state(&key) {
            HelperState::NeedsInstall { .. } | HelperState::Off | HelperState::Unsupported(_) => {
                give_up(
                    self,
                    t::sesstree::not_installed(Text::data(name.as_str())),
                    false,
                );
            }
            // Started now: the sessions can only be named by a running helper.
            HelperState::Idle => helpers.ensure(&key),
            HelperState::Ready { .. } => {
                let list = helpers.session_list(&key);
                let ready_since = {
                    let Some(r) = self.remote.tree.removal.as_mut() else {
                        return;
                    };
                    *r.ready_since.get_or_insert_with(Instant::now)
                };
                if list.is_none() && ready_since.elapsed() < LIST_WAIT {
                    return;
                }
                let titles: Option<Vec<String>> = list.map(|_| {
                    self.session_rows(&key)
                        .iter()
                        .map(|r| r.text().resolve())
                        .collect()
                });
                self.remote.tree.removal = None;
                let dir = helpers.dir_display();
                if let Some(v) = block.and_then(|b| self.conn_views.get_mut(&b)) {
                    v.confirm = Some(Confirm::remove_helper(&name, &key, &dir, titles.as_deref()));
                    v.info = None;
                }
                (self.waker)();
            }
            HelperState::Failed(_) => {
                // Not running (it may still be installed): ask without the names.
                self.remote.tree.removal = None;
                let dir = helpers.dir_display();
                if let Some(v) = block.and_then(|b| self.conn_views.get_mut(&b)) {
                    v.confirm = Some(Confirm::remove_helper(&name, &key, &dir, None));
                    v.info = None;
                }
            }
            // Looking, starting, installing: wait.
            _ => {
                if since.elapsed() > WAIT {
                    give_up(
                        self,
                        t::sesstree::not_answering(Text::data(name.as_str())),
                        true,
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::UNIX_EPOCH;
    use tangram_proto::session::SessionState;

    fn info(id: &str, command: &str, age: u64, exited: bool) -> SessionInfo {
        SessionInfo {
            id: id.into(),
            state: if exited {
                SessionState::Exited {
                    code: Some(0),
                    signal: None,
                }
            } else {
                SessionState::Running
            },
            attached: false,
            pid: 10,
            command: command.into(),
            created: UNIX_EPOCH + Duration::from_secs(1_000_000 - age),
            detached_since: None,
            cols: 80,
            rows: 24,
            written: 0,
            oldest: 0,
        }
    }

    /// The rows: program or block title, how long, "offen", oldest first.
    #[test]
    fn rows_of_the_tree() {
        let now = UNIX_EPOCH + Duration::from_secs(1_000_000);
        let list = vec![
            info("b", "top", 120, false),
            info("a", "-bash", 3 * 3600 + 5, false),
            info("c", "vim", 10, true),
        ];
        let mut titles = HashMap::new();
        titles.insert("b".to_owned(), "build".to_owned());
        let rows = tree_rows(&list, &titles, |_| None, now);
        let de = tangram_i18n::Lang::De;
        let text: Vec<(String, String, bool)> = rows
            .iter()
            .map(|r| (r.text().resolve_in(de), r.since.resolve_in(de), r.open))
            .collect();
        assert_eq!(
            text,
            vec![
                ("bash".to_owned(), "seit 3 Std.".to_owned(), false),
                ("build".to_owned(), "seit 2 Min.".to_owned(), true),
                ("vim (beendet)".to_owned(), "seit 10 s".to_owned(), false),
            ]
        );
        assert!(rows.iter().all(|r| r.run_as.is_none()));
    }

    /// A session made as another user shows that user (as the block's chip) and attaches as it: known to
    /// this program (a block, the record) or told by our own switch script the daemon names; such a script reads
    /// as "Shell", not as the script.
    #[test]
    fn rows_show_the_user_a_session_runs_as() {
        let now = UNIX_EPOCH + Duration::from_secs(1_000_000);
        let script = |stage, user| {
            tangram_remote::term_as::TermStart::new(stage, user)
                .unwrap()
                .session_argv()
                .unwrap()
                .join(" ")
        };
        let list = vec![
            info("a", "bash", 50, false),
            info(
                "b",
                &script(tangram_remote::term_as::Stage::Probe, "root"),
                40,
                false,
            ),
            info(
                "c",
                &script(tangram_remote::term_as::Stage::Su, "app"),
                30,
                false,
            ),
            info("d", "top", 20, false),
        ];
        let root = RunAs::new("root", Via::Sudo);
        let known = |id: &str| (id == "a" || id == "d").then(|| root.clone());
        let rows = tree_rows(&list, &HashMap::new(), known, now);
        let got: Vec<(String, Option<RunAs>)> = rows
            .iter()
            .map(|r| {
                (
                    r.text().resolve_in(tangram_i18n::Lang::De),
                    r.run_as.clone(),
                )
            })
            .collect();
        assert_eq!(
            got,
            vec![
                ("bash".to_owned(), Some(root.clone())),
                ("Shell".to_owned(), Some(root.clone())),
                ("Shell".to_owned(), Some(RunAs::new("app", Via::Su))),
                ("top".to_owned(), Some(root.clone())),
            ]
        );
        assert_eq!(
            crate::run_as_ui::chip_for(rows[0].run_as.as_ref())
                .map(|c| c.0.resolve_in(tangram_i18n::Lang::De)),
            Some("als root".to_owned())
        );
        // What the tree attaches: the same user, so the block attaches without switching (`attach_only`).
        let spec = crate::durable_ui::attach_spec("web".into(), "b".into(), rows[1].run_as.clone());
        assert!(matches!(
            spec,
            BlockSpec::Terminal { run_as: Some(ref r), durable: Some(ref d), .. }
                if *r == root && d.id == "b"
        ));
    }

    #[test]
    fn helper_states_tell_whether_it_is_installed() {
        assert_eq!(helper_installed(&HelperState::Idle), Some(true));
        assert_eq!(
            helper_installed(&HelperState::Ready { generation: 1 }),
            Some(true)
        );
        assert_eq!(
            helper_installed(&HelperState::NeedsInstall { update: false }),
            Some(false)
        );
        assert_eq!(helper_installed(&HelperState::Off), Some(false));
        assert_eq!(helper_installed(&HelperState::Checking), None);
        assert_eq!(helper_installed(&HelperState::NotConnected), None);
    }
}
