//! Durable sessions as a tree in the connections block. Below each connected SSH connection the running durable
//! sessions are listed (program or block title, how long, "offen" when a block shows it). A click attaches a new
//! block or goes to the block that shows the session; the context menu ends it. The list is asked in the background
//! by `tangram_remote::Helpers` (`session_list`), never on the UI thread.
//!
//! The menu of a connection ("Dauerhafte Sitzungen anzeigen", "Alle beenden …", "Helfer entfernen …") is in
//! `sessmanage.rs`; its workers report here ([`Note`]).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use crate::blockstate::ConnHost;
use tangram_i18n::{Text, t};
use tangram_layout::{BlockId, BlockSpec, Connection, RunAs, Via};
use tangram_proto::session::SessionState;
use tangram_proto::{Request, SessionInfo};
use tangram_remote::{HelperState, ManageError, RemoveError, Removed};
use tangram_ssh::ConnectionKey;

use crate::app::{NoticeSource, TangramApp};
use crate::connview::{OpenRow, SHELL_TITLE, SessionRow, program_title, row_key, since_text};
use crate::remote_text;
use crate::sessmanage::{Purpose, Survey};
use crate::sync::lock;

/// A message from a worker thread for the UI thread.
pub(crate) enum Note {
    Message {
        text: Text,
        error: bool,
    },
    /// "Helfer entfernen" ended.
    HelperRemoved {
        key: ConnectionKey,
        name: String,
        result: Result<Removed, RemoveError>,
    },
    /// The sessions of a target were asked for a menu entry (`sessmanage.rs`).
    Listed {
        block: Option<ConnHost>,
        name: String,
        key: ConnectionKey,
        purpose: Purpose,
        result: Result<Vec<SessionInfo>, ManageError>,
    },
    /// "Alle beenden" ended: how many sessions there were, which could not be ended.
    EndedAll {
        block: Option<ConnHost>,
        name: String,
        result: Result<(usize, Vec<String>), ManageError>,
    },
    /// The sessions of a connection were ended because the program quits (`sessquit.rs`).
    QuitEnded {
        run: u64,
        name: String,
        result: Result<(usize, Vec<String>), ManageError>,
    },
}

/// State of the tree and of the menu entries of the connections (app wide).
#[derive(Default)]
pub(crate) struct TreeState {
    /// A menu entry waiting for its connection and helper.
    pub survey: Option<Survey>,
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
                // sudo/su of our own switch in the foreground: the daemon names our script; it is a shell. The same
                // for `tt sudo` / `tt su`, where it names our `tt`.
                if script.is_some() || s.command == "tt" {
                    SHELL_TITLE.to_owned()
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
                    shell: None,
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
    pub(crate) fn open_titles(&self) -> HashMap<String, String> {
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
        let mut rows = tree_rows(
            &list,
            &self.open_titles(),
            |id| self.known_session_user(id),
            SystemTime::now(),
        );
        self.add_tt_shells(&mut rows);
        rows
    }

    /// Fills in the users of the shells of `tt sudo` / `tt su`.
    pub(crate) fn add_tt_shells<'a>(&self, rows: impl IntoIterator<Item = &'a mut SessionRow>) {
        let shells = self.remote.watch.last.known_shells();
        for r in rows {
            r.shell = shells.innermost(&r.id).filter(|_| !r.ended);
            shells.title_row(r);
        }
    }

    /// The user session `id` was made as by this program: the `run_as` of a block that shows it, else the
    /// record of sessions no block shows (`sessusers.rs`).
    pub(crate) fn known_session_user(&self, id: &str) -> Option<RunAs> {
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
        self.panels_forget(&key, &id);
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

    /// Each frame: messages of the worker threads and the progress of the menu entries of the connections.
    pub(crate) fn poll_session_tree(&mut self) {
        let notes: Vec<Note> = std::mem::take(&mut *lock(&self.remote.tree.notes));
        for n in notes {
            match n {
                Note::Message { text, error } => self.notify(NoticeSource::Connection, error, text),
                Note::HelperRemoved { key, name, result } => self.helper_removed(key, name, result),
                Note::Listed {
                    block,
                    name,
                    key,
                    purpose,
                    result,
                } => self.sessions_listed(block, name, key, purpose, result),
                Note::EndedAll {
                    block,
                    name,
                    result,
                } => self.ended_all(block, name, result),
                Note::QuitEnded { run, name, result } => {
                    self.quit_sessions_ended(run, &name, result);
                }
            }
        }
        self.poll_survey();
        self.poll_session_users();
        self.note_tt_titles();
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

    /// While `tt sudo` / `tt su` runs, the daemon names our `tt`: such a row reads as a shell, not "tt".
    #[test]
    fn our_tt_in_front_reads_as_a_shell() {
        let now = UNIX_EPOCH + Duration::from_secs(1_000_000);
        let list = [info("a", "tt", 50, false), info("b", "ttyd", 40, false)];
        let rows = tree_rows(&list, &HashMap::new(), |_| None, now);
        let titles: Vec<&str> = rows.iter().map(|r| r.title.as_str()).collect();
        assert_eq!(titles, ["Shell", "ttyd"]);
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
