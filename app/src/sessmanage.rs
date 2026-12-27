//! The menu of an SSH connection in the connections block: "Dauerhafte Sitzungen anzeigen", "Alle beenden …" and
//! "Helfer entfernen …". Each looks at the chosen target only.
//!
//! - **Connect**: a connection that is not up is connected for it, with the usual questions (password, host
//!   key) over the connections block that asked; no terminal block is opened (it would start a shell, maybe even
//!   a new durable session). A connection made only for this is closed again once it is done (the list is
//!   closed, the question answered): `autodisc.rs` counts a running survey, its questions and an open list as a
//!   use.
//! - **Never install**: the helper is only started if it is installed. A connection made for this never installs
//!   or updates the helper without asking (`helper_update = "auto"` acts as "ask" for it). No helper: a message;
//!   another version: the question "Aktualisieren"; the session daemon is never started to look.
//! - **Show**: the list of the sessions of the login user (`sesslist.rs`); open one in a new block, end one, end all.
//! - **End all**: asks (how many, programs are lost), then ends every session, also those that blocks of this or
//!   other windows or programs show (they show "beendet" as usual).
//! - **Remove the helper**: only while no session runs. With sessions the question offers "Alle beenden und
//!   entfernen"; if it cannot be told (the helper does not start, or a daemon runs shells that it cannot ask) the
//!   question says so. Without sessions the removal asks the target again (`Helpers::remove_helper_when_idle`).
//!   Every way ends all processes of this program on the target and deletes its folders there.
//!   Once it worked the program knows no session of the connection any more, also blocks that wait for a click.

use crate::blockstate::ConnHost;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use tangram_i18n::{Text, t};
use tangram_layout::{BlockId, BlockSpec, Connection};
use tangram_proto::SessionInfo;
use tangram_remote::{HelperState, ManageError, RemoveError, RemoveKind, Removed};
use tangram_ssh::{ConnState, ConnectionKey, PromptPolicy};

use crate::app::{NoticeSource, TangramApp};
use crate::connview::{Confirm, RemoveMode};
use crate::sesslist::SessionsPanel;
use crate::sesstree::Note;
use crate::sync::lock;

/// How long a survey waits for the connection and the helper before it gives up.
const WAIT: Duration = Duration::from_secs(120);
/// How long a connection that is not up yet may take to start connecting.
const START: Duration = Duration::from_secs(5);
/// How long the workers wait for the helper.
const HELPER_WAIT: Duration = Duration::from_secs(30);
/// How long a message after removing or ending stays.
const BRIEF: Duration = Duration::from_secs(8);

/// What the menu entry wants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Purpose {
    /// "Dauerhafte Sitzungen anzeigen".
    Show,
    /// "Alle beenden …".
    EndAll,
    /// "Helfer entfernen …".
    Remove,
}

/// A menu entry waiting for the connection and the helper.
pub(crate) struct Survey {
    /// The connections view that asked (its line below the list shows the progress, its questions come there).
    pub block: Option<ConnHost>,
    pub name: String,
    pub key: ConnectionKey,
    pub purpose: Purpose,
    since: Instant,
    /// The connection was made for this (it never installs the helper without asking).
    pub connected_here: bool,
    /// A worker asks the helper now.
    asking: bool,
}

/// What the survey does after looking at the helper's state.
#[derive(Debug, Clone)]
pub(crate) enum Step {
    Wait,
    /// Start the installed helper.
    Start,
    /// Ask the helper for the sessions.
    Ask,
    /// Done with a message (`true`: an error).
    Message(Text, bool),
    /// Another version is installed: ask to update.
    AskUpdate,
    /// "Helfer entfernen" without knowing the sessions (the helper does not start): ask with that said.
    RemoveUnknown,
}

/// What a survey does with the helper in `state` (the connection is up).
pub(crate) fn step(state: &HelperState, purpose: Purpose, name: &str) -> Step {
    let n = || Text::data(name.to_owned());
    match state {
        HelperState::Ready { .. } => Step::Ask,
        HelperState::Idle => Step::Start,
        HelperState::NeedsInstall { update: false } | HelperState::Unsupported(_) => Step::Message(
            match purpose {
                Purpose::Remove => t::sesstree::not_installed(n()),
                Purpose::Show | Purpose::EndAll => t::sesstree::no_helper_sessions(n()),
            },
            false,
        ),
        HelperState::Off => Step::Message(t::sesstree::helper_off(n()), false),
        HelperState::NeedsInstall { update: true } => match purpose {
            Purpose::Remove => Step::RemoveUnknown,
            Purpose::Show | Purpose::EndAll => Step::AskUpdate,
        },
        HelperState::Failed(_) => match purpose {
            Purpose::Remove => Step::RemoveUnknown,
            Purpose::Show | Purpose::EndAll => Step::Message(t::sesstree::helper_broken(n()), true),
        },
        HelperState::NotConnected
        | HelperState::Checking
        | HelperState::Installing
        | HelperState::Starting => Step::Wait,
    }
}

/// The question or message after the sessions were asked.
pub(crate) enum Answer {
    Panel(SessionsPanel),
    Confirm(Confirm),
    Message(Text),
}

/// What follows the list `list` of `name` for `purpose`; `titles` names the sessions for the questions.
pub(crate) fn answer(
    purpose: Purpose,
    name: &str,
    key: &ConnectionKey,
    dir: &str,
    list: Vec<SessionInfo>,
    titles: impl Fn(&[SessionInfo]) -> Vec<String>,
) -> Answer {
    let none = || Answer::Message(t::sesstree::no_sessions(Text::data(name.to_owned())));
    match purpose {
        Purpose::Show if list.is_empty() => none(),
        Purpose::Show => Answer::Panel(SessionsPanel::new(name.to_owned(), key.clone(), list)),
        Purpose::EndAll if list.is_empty() => none(),
        Purpose::EndAll => Answer::Confirm(Confirm::end_all(name, key, list.len())),
        Purpose::Remove => {
            let running: Vec<SessionInfo> = list
                .into_iter()
                .filter(tangram_remote::session_is_running)
                .collect();
            Answer::Confirm(Confirm::remove_helper(
                name,
                key,
                dir,
                Some(&titles(&running)),
            ))
        }
    }
}

/// The message after "Alle beenden": how many ended, how many could not.
pub(crate) fn ended_text(name: &str, total: usize, failed: usize) -> (Text, bool) {
    let n = || Text::data(name.to_owned());
    if failed > 0 {
        (t::sesstree::end_all_failed(failed, n()), true)
    } else if total == 0 {
        (t::sesstree::no_sessions(n()), false)
    } else {
        (t::sesstree::ended_all(total, n()), false)
    }
}

/// The message after the helper was removed; `true`: something of `tt sudo` / `tt su` stayed (it stays visible).
pub(crate) fn removed_text(name: &str, done: &Removed) -> (Text, bool) {
    let n = || Text::data(name.to_owned());
    let mut lines = vec![if done.shells == 0 {
        t::sesstree::removed(n())
    } else {
        t::sesstree::removed_with_shells(done.shells, n())
    }];
    if !done.running.is_empty() {
        let pids: Vec<String> = done.running.iter().map(u32::to_string).collect();
        lines.push(t::sesstree::shells_still_run(
            n(),
            Text::data(pids.join(", ")),
        ));
    }
    if !done.kept.is_empty() {
        lines.push(t::sesstree::folders_kept(
            Text::data(done.kept.join(", ")),
            n(),
        ));
    }
    let left = lines.len() > 1;
    let mut lines = lines.into_iter();
    let first = lines.next().unwrap_or_else(|| t::sesstree::removed(n()));
    (lines.fold(first, t::sesstree::two_lines), left)
}

/// Whether no durable session runs on the target after removing the helper with `result`: also when only folders
/// stayed, or when the target cannot tell about processes (the sessions cannot be reached any more). After any other
/// failure some may still run.
fn no_session_left(result: &Result<Removed, RemoveError>) -> bool {
    match result {
        Ok(_) => true,
        Err(e) => matches!(
            e.kind,
            RemoveKind::Left { .. } | RemoveKind::Unchecked { .. }
        ),
    }
}

pub(crate) fn manage_text(e: &ManageError) -> Text {
    match e {
        ManageError::Helper(s) => crate::remote_text::helper_state(s),
        // The helper protocol's own message.
        ManageError::Remote(m) => Text::data(m.clone()),
        // Only asked for before removing the helper, where it leads to the question.
        ManageError::OtherDaemon => t::conn::running_unknown(),
    }
}

impl TangramApp {
    /// A menu entry of SSH connection `name` was chosen in connections view `block`. Connects if needed (with
    /// questions over `block` when it is a block of a tab), then [`TangramApp::poll_survey`] goes on.
    pub(crate) fn begin_survey(
        &mut self,
        block: Option<ConnHost>,
        name: String,
        key: Option<ConnectionKey>,
        purpose: Purpose,
    ) {
        if self.remote.tree.survey.is_some() {
            return;
        }
        let params = match self.config.connections.resolve_ssh(&name) {
            Ok(r) => crate::remote::host_params(&r, self.ssh_dir().as_ref()),
            Err(e) => return self.survey_info(block, e.text(), true),
        };
        let key = key.unwrap_or_else(|| ConnectionKey::of(&params));
        let up = self.remote.states.get(&key).is_some_and(ConnState::is_live);
        if !up {
            let prompts = block
                .and_then(ConnHost::block)
                .is_some_and(|b| self.session.locate_block(b).is_some());
            match self.remote.manager(&self.waker) {
                Ok(m) => {
                    self.remote.helper_names.insert(key.clone(), name.clone());
                    m.connect(
                        &params,
                        if prompts {
                            PromptPolicy::Interactive
                        } else {
                            PromptPolicy::NoPrompts
                        },
                    );
                }
                Err(e) => return self.survey_info(block, t::block::error(e), true),
            }
        }
        self.remote.tree.survey = Some(Survey {
            block,
            name,
            key,
            purpose,
            since: Instant::now(),
            connected_here: !up,
            asking: false,
        });
        (self.waker)();
    }

    /// Whether connection `key` was made by a running survey (its helper is never installed without asking).
    pub(crate) fn survey_connected(&self, key: &ConnectionKey) -> bool {
        self.remote
            .tree
            .survey
            .as_ref()
            .is_some_and(|s| s.connected_here && s.key == *key)
    }

    /// The connections view that waits for connection `key` (its questions come there), if it is a block.
    pub(crate) fn survey_block(&self, key: &ConnectionKey) -> Option<BlockId> {
        let s = self.remote.tree.survey.as_ref()?;
        (s.key == *key)
            .then_some(s.block)
            .flatten()
            .and_then(ConnHost::block)
            .filter(|b| self.session.locate_block(*b).is_some())
    }

    fn survey_info(&mut self, block: Option<ConnHost>, text: Text, error: bool) {
        match block.and_then(|b| self.blocks.conn_mut(b)) {
            Some(v) => v.info = Some((text, error)),
            None => self.notify(NoticeSource::Connection, error, text),
        }
    }

    /// Each frame: the survey waits for the connection and the helper, then asks in the background.
    pub(crate) fn poll_survey(&mut self) {
        let Some(s) = self.remote.tree.survey.as_ref() else {
            return;
        };
        if s.asking {
            return;
        }
        let (block, name, key, purpose, since) =
            (s.block, s.name.clone(), s.key.clone(), s.purpose, s.since);
        let give_up = |app: &mut Self, text: Text, error: bool| {
            app.remote.tree.survey = None;
            app.survey_info(block, text, error);
        };
        let Some(helpers) = self.remote.helpers_if_running().cloned() else {
            return give_up(self, t::sesstree::no_connection(), true);
        };
        match self.remote.states.get(&key) {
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
            // Not (yet) up: the connect was started; a failed one ends here.
            _ => {
                if since.elapsed() > START {
                    give_up(
                        self,
                        t::sesstree::no_connection_unchanged(Text::data(name.as_str())),
                        true,
                    );
                }
                return;
            }
        }
        match step(&helpers.state(&key), purpose, &name) {
            Step::Wait => {
                if since.elapsed() > WAIT {
                    give_up(
                        self,
                        t::sesstree::not_answering(Text::data(name.as_str())),
                        true,
                    );
                }
            }
            Step::Start => helpers.ensure(&key),
            Step::Message(text, error) => give_up(self, text, error),
            Step::AskUpdate => {
                self.remote.tree.survey = None;
                self.survey_confirm(block, Confirm::update_helper(&name, &key, purpose));
            }
            Step::RemoveUnknown => {
                self.remote.tree.survey = None;
                let dir = helpers.dir_display();
                self.survey_confirm(block, Confirm::remove_helper(&name, &key, &dir, None));
            }
            Step::Ask => self.ask_sessions(helpers, block, name, key, purpose),
        }
    }

    fn survey_confirm(&mut self, block: Option<ConnHost>, c: Confirm) {
        // When the view is gone, nothing is done.
        if let Some(v) = block.and_then(|b| self.blocks.conn_mut(b)) {
            v.confirm = Some(c);
            v.info = None;
        }
        (self.waker)();
    }

    /// Asks the helper for the sessions on a worker thread; [`Note::Listed`] brings the answer.
    fn ask_sessions(
        &mut self,
        helpers: tangram_remote::Helpers,
        block: Option<ConnHost>,
        name: String,
        key: ConnectionKey,
        purpose: Purpose,
    ) {
        if let Some(s) = self.remote.tree.survey.as_mut() {
            s.asking = true;
        }
        let (notes, waker) = (Arc::clone(&self.remote.tree.notes), Arc::clone(&self.waker));
        let hold = self.hold_connection(&key);
        let spawned = std::thread::Builder::new()
            .name("tangram-durable-list".into())
            .spawn(move || {
                let _hold = hold;
                let result = match purpose {
                    Purpose::Remove => helpers.list_sessions_for_removal(&key, HELPER_WAIT),
                    Purpose::Show | Purpose::EndAll => helpers.list_sessions(&key, HELPER_WAIT),
                };
                lock(&notes).push(Note::Listed {
                    block,
                    name,
                    key,
                    purpose,
                    result,
                });
                waker();
            });
        if spawned.is_err() {
            self.remote.tree.survey = None;
            self.notify(
                NoticeSource::Connection,
                true,
                t::sesstree::remove_no_thread(),
            );
        }
    }

    /// The answer of [`TangramApp::ask_sessions`]: the list, a question or a message.
    pub(crate) fn sessions_listed(
        &mut self,
        block: Option<ConnHost>,
        name: String,
        key: ConnectionKey,
        purpose: Purpose,
        result: Result<Vec<SessionInfo>, ManageError>,
    ) {
        self.remote.tree.survey = None;
        let dir = self
            .remote
            .helpers_if_running()
            .map(|h| h.dir_display())
            .unwrap_or_default();
        let list = match result {
            Ok(l) => l,
            // Sessions run that nobody can list: ask with that said.
            Err(ManageError::OtherDaemon) => {
                return self.survey_confirm(block, Confirm::remove_helper(&name, &key, &dir, None));
            }
            Err(e) => {
                return self.survey_info(
                    block,
                    t::sesstree::list_failed(manage_text(&e), Text::data(name.as_str())),
                    true,
                );
            }
        };
        let titles = |l: &[SessionInfo]| -> Vec<String> {
            let mut rows = crate::sesstree::tree_rows(
                l,
                &self.open_titles(),
                |id| self.known_session_user(id),
                SystemTime::now(),
            );
            self.add_tt_shells(&mut rows);
            rows.iter().map(|r| r.text().resolve()).collect()
        };
        match answer(purpose, &name, &key, &dir, list, titles) {
            Answer::Message(text) => self.survey_info(block, text, false),
            Answer::Confirm(c) => self.survey_confirm(block, c),
            Answer::Panel(p) => {
                if let Some(v) = block.and_then(|b| self.blocks.conn_mut(b)) {
                    v.sessions = Some(p);
                    v.info = None;
                }
                (self.waker)();
            }
        }
    }

    /// Fills the rows of the open lists of sessions (block titles, users, start times). Never asks.
    pub(crate) fn fill_session_panel(&self, p: &mut SessionsPanel) {
        p.rows = crate::sesslist::panel_rows(
            &p.list,
            &self.open_titles(),
            |id| self.known_session_user(id),
            SystemTime::now(),
            |t| crate::view::dir::format::modified_cell(Some(t)),
        );
        self.add_tt_shells(p.rows.iter_mut().map(|r| &mut r.row));
        p.cursor = p.cursor.min(p.rows.len().saturating_sub(1));
    }

    /// Session `id` of `key` was ended: the open lists forget it.
    pub(crate) fn panels_forget(&mut self, key: &ConnectionKey, id: &str) {
        for v in self.blocks.conn_views_mut() {
            if let Some(p) = v.sessions.as_mut().filter(|p| p.key == *key) {
                p.forget(id);
            }
        }
    }

    /// The answer "Aktualisieren": installs the current helper (the user agreed), then the survey goes on.
    pub(crate) fn update_then(
        &mut self,
        block: Option<ConnHost>,
        name: String,
        key: ConnectionKey,
        purpose: Purpose,
    ) {
        if let Some(h) = self.remote.helpers_if_running() {
            h.install(&key);
        }
        self.begin_survey(block, name, Some(key), purpose);
    }

    /// The answer "Alle beenden": the blocks of this program that show a session of `key` let go, then every
    /// session of the login user on the target ends (in the background).
    pub(crate) fn run_end_all(
        &mut self,
        block: Option<ConnHost>,
        name: String,
        key: ConnectionKey,
    ) {
        let Some(helpers) = self.remote.helpers_if_running().cloned() else {
            return;
        };
        self.let_go_of_sessions(&key);
        for v in self.blocks.conn_views_mut() {
            if v.sessions.as_ref().is_some_and(|p| p.key == key) {
                v.sessions = None;
            }
        }
        let (notes, waker) = (Arc::clone(&self.remote.tree.notes), Arc::clone(&self.waker));
        let hold = self.hold_connection(&key);
        let spawned = std::thread::Builder::new()
            .name("tangram-durable-end-all".into())
            .spawn(move || {
                let _hold = hold;
                let result = helpers.close_all_sessions(&key, HELPER_WAIT);
                lock(&notes).push(Note::EndedAll {
                    block,
                    name,
                    result,
                });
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

    /// The blocks of this program that show a durable session of `key` let go of it (they show "beendet" once
    /// it ended on the target).
    fn let_go_of_sessions(&mut self, key: &ConnectionKey) {
        let blocks: Vec<BlockId> = self
            .blocks_on(key)
            .into_iter()
            .filter(|b| self.blocks.term(b).and_then(|v| v.durable()).is_some())
            .collect();
        self.end_durable(&blocks);
    }

    /// The result of "Alle beenden".
    pub(crate) fn ended_all(
        &mut self,
        block: Option<ConnHost>,
        name: String,
        result: Result<(usize, Vec<String>), ManageError>,
    ) {
        let (text, error) = match result {
            Ok((total, failed)) => ended_text(&name, total, failed.len()),
            Err(e) => (
                t::sesstree::list_failed(manage_text(&e), Text::data(name.as_str())),
                true,
            ),
        };
        match block.and_then(|b| self.blocks.conn_mut(b)) {
            Some(v) => v.info = Some((text, error)),
            None => self.notify_brief(NoticeSource::Connection, text, BRIEF),
        }
    }

    /// The answer to the question before removing the helper: removes it in the background, as `mode` says.
    pub(crate) fn run_helper_removal(
        &mut self,
        name: String,
        key: ConnectionKey,
        mode: RemoveMode,
    ) {
        let Some(helpers) = self.remote.helpers_if_running().cloned() else {
            return;
        };
        if mode != RemoveMode::IfIdle {
            self.let_go_of_sessions(&key);
        }
        for v in self.blocks.conn_views_mut() {
            if v.sessions.as_ref().is_some_and(|p| p.key == key) {
                v.sessions = None;
            }
        }
        self.notify_brief(
            NoticeSource::Connection,
            t::sesstree::removing(Text::data(name.as_str())),
            BRIEF,
        );
        let links = self.remote.sessions_if_running().cloned();
        let (notes, waker) = (Arc::clone(&self.remote.tree.notes), Arc::clone(&self.waker));
        // Not cut off when the last block closes meanwhile.
        let hold = self.hold_connection(&key);
        let spawned = std::thread::Builder::new()
            .name("tangram-helper-remove".into())
            .spawn(move || {
                let _hold = hold;
                let result = match mode {
                    RemoveMode::IfIdle => helpers.remove_helper_when_idle(&key, HELPER_WAIT),
                    // The user agreed to end them all.
                    RemoveMode::EndAll => helpers.remove_helper_ending_sessions(&key, HELPER_WAIT),
                    RemoveMode::Force => {
                        if let Some(l) = &links {
                            l.disconnected(&key);
                        }
                        helpers.remove_helper(&key)
                    }
                };
                if let Some(l) = &links {
                    l.disconnected(&key);
                }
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

    /// No durable session of connection `key`, called `name`, runs any more (the helper was removed): the program
    /// knows none either. Blocks that still have one end like after "End session"; blocks that wait for a click
    /// start with a new one instead of looking for theirs forever.
    fn sessions_gone(&mut self, key: &ConnectionKey, name: &str) {
        let with_session: Vec<BlockId> = self
            .blocks_on(key)
            .into_iter()
            .filter(|b| {
                let d = self.blocks.term(b).and_then(|v| v.durable());
                d.is_some_and(|d| d.id().is_some())
            })
            .collect();
        self.end_durable(&with_session);
        let ssh_dir = self.ssh_dir();
        let waiting: Vec<BlockId> = self
            .session
            .blocks
            .iter()
            .filter(|(b, _)| self.blocks.term(b).is_none_or(|v| v.durable().is_none()))
            .filter(|(_, s)| match s {
                BlockSpec::Terminal {
                    connection: Connection::Ssh { name: n },
                    durable,
                    resume,
                    ..
                } if durable.is_some() || resume.is_some() => {
                    let resolved = self.config.connections.resolve_ssh(n);
                    resolved.is_ok_and(|r| {
                        ConnectionKey::of(&crate::remote::host_params(&r, ssh_dir.as_ref())) == *key
                    })
                }
                _ => false,
            })
            .map(|(b, _)| *b)
            .collect();
        for b in waiting {
            if let Some(BlockSpec::Terminal {
                durable, resume, ..
            }) = self.session.spec_mut(b)
            {
                (*durable, *resume) = (None, None);
            }
        }
        let dir = self.config.paths.state_dir.clone();
        // What a block kept under its own name of the connection is the same one.
        let own = self.helper_name(key);
        for n in [name, own.as_str()] {
            self.remote.durable_close.forget(&dir, n);
            self.remote.watch.last.forget(&dir, n);
        }
        self.remote.watch.free.retain(|f| f.key != *key);
    }

    /// The result of removing the helper.
    pub(crate) fn helper_removed(
        &mut self,
        key: ConnectionKey,
        name: String,
        result: Result<Removed, RemoveError>,
    ) {
        // Removed, but without `/proc` nobody knows whether processes still run there.
        let unchecked = match &result {
            Err(e) if matches!(e.kind, RemoveKind::Unchecked { .. }) => {
                Some(crate::remote_text::remove_error(e))
            }
            _ => None,
        };
        if no_session_left(&result) {
            self.sessions_gone(&key, &name);
        }
        match result {
            Err(e) if unchecked.is_none() => self.notify(
                NoticeSource::Connection,
                true,
                crate::remote_text::remove_error(&e),
            ),
            _ => {
                self.remote.helper_asked.remove(&key);
                // Next time it asks again: the stored "yes" or "never" is dropped.
                if self.helper_settings(&name).helper.is_some() {
                    self.store_helper_choice(&key, None);
                }
                match unchecked {
                    Some(text) => self.notify(NoticeSource::Connection, true, text),
                    None => {
                        let done = result.unwrap_or_default();
                        match removed_text(&name, &done) {
                            (text, false) => {
                                self.notify_brief(NoticeSource::Connection, text, BRIEF)
                            }
                            (text, true) => self.notify(NoticeSource::Connection, true, text),
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::UNIX_EPOCH;
    use tangram_i18n::Lang;
    use tangram_proto::session::SessionState;
    use tangram_remote::Unsupported;

    #[test]
    fn the_message_names_the_shells_of_other_users_and_what_stayed() {
        let (text, left) = removed_text("web", &Removed::default());
        assert!(
            !left
                && text
                    .resolve_in(Lang::En)
                    .starts_with("Helper on web removed.")
        );
        let done = Removed {
            shells: 2,
            ..Removed::default()
        };
        let (text, left) = removed_text("web", &done);
        assert!(!left);
        assert!(
            text.resolve_in(Lang::En)
                .contains("2 shells of other users")
        );
        assert!(
            text.resolve_in(Lang::De)
                .contains("2 Shells anderer Benutzer")
        );
        let done = Removed {
            shells: 1,
            running: vec![7, 8],
            kept: vec!["/tmp/tangram-tts.x".into()],
        };
        let (text, left) = removed_text("web", &done);
        let text = text.resolve_in(Lang::En);
        assert!(left);
        assert!(text.contains("PID 7, 8") && text.contains("/tmp/tangram-tts.x"));
        assert_eq!(text.lines().count(), 3, "{text}");
    }

    fn key() -> ConnectionKey {
        ConnectionKey::new("web", "u", "web", 22)
    }

    fn info(id: &str, running: bool) -> SessionInfo {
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
            attached: false,
            pid: 1,
            command: "bash".into(),
            created: UNIX_EPOCH,
            detached_since: None,
            cols: 80,
            rows: 24,
            written: 0,
            oldest: 0,
        }
    }

    fn msg(s: Step) -> String {
        match s {
            Step::Message(t, _) => t.resolve_in(Lang::De),
            other => panic!("{other:?}"),
        }
    }

    /// No helper means no sessions and never an installation; another version asks to update; a broken one
    /// is named; an installed one is started, a running one asked.
    #[test]
    fn the_helper_state_decides_the_next_step() {
        let ni = HelperState::NeedsInstall { update: false };
        assert!(msg(step(&ni, Purpose::Show, "web")).contains("kein Helfer installiert, also"));
        assert!(msg(step(&ni, Purpose::EndAll, "web")).contains("keine dauerhaften Sitzungen"));
        assert!(msg(step(&ni, Purpose::Remove, "web")).contains("kein Helfer installiert"));
        assert!(
            msg(step(
                &HelperState::Unsupported(Unsupported::NotLinux {
                    os: "Darwin".into()
                }),
                Purpose::Show,
                "web"
            ))
            .contains("kein Helfer")
        );
        assert!(msg(step(&HelperState::Off, Purpose::Show, "web")).contains("abgeschaltet"));
        let upd = HelperState::NeedsInstall { update: true };
        assert!(matches!(step(&upd, Purpose::Show, "web"), Step::AskUpdate));
        assert!(matches!(
            step(&upd, Purpose::EndAll, "web"),
            Step::AskUpdate
        ));
        assert!(matches!(
            step(&upd, Purpose::Remove, "web"),
            Step::RemoveUnknown
        ));
        let failed =
            HelperState::Failed(tangram_remote::HelperFailure::CrashLoop { host: "web".into() });
        assert!(msg(step(&failed, Purpose::Show, "web")).contains("startet nicht"));
        assert!(matches!(
            step(&failed, Purpose::Remove, "web"),
            Step::RemoveUnknown
        ));
        assert!(matches!(
            step(&HelperState::Idle, Purpose::Show, "web"),
            Step::Start
        ));
        assert!(matches!(
            step(
                &HelperState::Ready { generation: 1 },
                Purpose::EndAll,
                "web"
            ),
            Step::Ask
        ));
        for s in [
            HelperState::Checking,
            HelperState::Installing,
            HelperState::Starting,
        ] {
            assert!(matches!(step(&s, Purpose::Show, "web"), Step::Wait));
        }
    }

    fn titles(l: &[SessionInfo]) -> Vec<String> {
        l.iter().map(|s| s.id.clone()).collect()
    }

    /// After the list: the panel, the questions with the count, or "keine".
    #[test]
    fn the_list_leads_to_the_panel_or_a_question() {
        let k = key();
        let two = vec![info("a", true), info("b", false)];
        match answer(Purpose::Show, "web", &k, "~/.tangram", two.clone(), titles) {
            Answer::Panel(p) => assert_eq!(p.list.len(), 2),
            _ => panic!("panel expected"),
        }
        match answer(Purpose::Show, "web", &k, "~/.tangram", Vec::new(), titles) {
            Answer::Message(t) => assert!(t.resolve_in(Lang::De).contains("keine dauerhaften")),
            _ => panic!("message expected"),
        }
        match answer(
            Purpose::EndAll,
            "web",
            &k,
            "~/.tangram",
            two.clone(),
            titles,
        ) {
            Answer::Confirm(c) => {
                assert!(
                    c.text
                        .resolve_in(Lang::De)
                        .contains("Alle 2 dauerhaften Sitzungen")
                );
                assert_eq!(c.ok_label.resolve_in(Lang::De), "Alle beenden");
                assert_eq!(c.cursor, 1);
            }
            _ => panic!("question expected"),
        }
        // Removing: only the running one counts; it is named and must be ended first.
        match answer(Purpose::Remove, "web", &k, "~/.tangram", two, titles) {
            Answer::Confirm(c) => {
                let de = c.text.resolve_in(Lang::De);
                assert!(de.contains("noch eine dauerhafte Sitzung (a)"), "{de}");
                assert_eq!(
                    c.ok_label.resolve_in(Lang::De),
                    "Alle beenden und entfernen"
                );
                assert!(matches!(
                    c.kind,
                    crate::connview::ConfirmKind::RemoveHelper {
                        mode: RemoveMode::EndAll,
                        ..
                    }
                ));
            }
            _ => panic!("question expected"),
        }
        match answer(
            Purpose::Remove,
            "web",
            &k,
            "~/.tangram",
            vec![info("b", false)],
            titles,
        ) {
            Answer::Confirm(c) => assert!(matches!(
                c.kind,
                crate::connview::ConfirmKind::RemoveHelper {
                    mode: RemoveMode::IfIdle,
                    ..
                }
            )),
            _ => panic!("question expected"),
        }
    }

    #[test]
    fn the_message_after_ending_all_counts() {
        assert_eq!(
            ended_text("web", 3, 0).0.resolve_in(Lang::De),
            "3 dauerhafte Sitzungen auf web beendet."
        );
        let (t, err) = ended_text("web", 3, 1);
        assert!(err && t.resolve_in(Lang::En).contains("could not be ended"));
        assert!(!ended_text("web", 0, 0).1);
    }
}
