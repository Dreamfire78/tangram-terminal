//! The user interface of "run as another user" for remote view blocks: the
//! chip in the block title, "Benutzer wechseln …" in the block menu, the list of users, the
//! password question and what the buttons of a waiting block do. The hub and the block's source
//! are `view/run_as_app.rs`; this file only asks the user and calls them.
//!
//! - **Nothing pops up by itself.** A restored block that needs a password says so in the block
//!   (`view/remote_ui.rs`) and waits for the button. The question opens only after a user action
//!   (the button, or a switch the user just made in this run: [`RunAsUi::auto_ask`]); a refused
//!   password reopens it with the reason while that flow lasts, a cancel ends the flow.
//! - **The password is a [`Secret`]** from the form's field to the hub; the field is emptied by
//!   moving its text out. It is not in the session, not in a log, not in a `Debug` output.
//! - **Recent users** per connection are only names, in `run-as-users.json` of the state folder.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use tangram_i18n::{Text, t};
use tangram_i18n_egui::PainterText;

use tangram_layout::{BlockId, BlockSpec, RunAs, Source, Via};
use tangram_remote::{HelperKey, RunAsState, SubmitError};
use tangram_state::JsonFile;

use crate::app::{NoticeSource, TangramApp};
use crate::menu::{MenuCmd, MenuRow};
use crate::prompt::{Dialog, DialogKind, Form, FormAction};
use crate::style::Tone;
use crate::view::RunAsAct;
use crate::view::ui::ButtonLook;

/// The entry of the block menu / the click on the chip: view item number of `MenuCmd::View`.
pub(crate) const ITEM_RUN_AS: u32 = 0x5241;

/// How many recent users one connection remembers.
const MAX_RECENT: usize = 6;
/// How many quick choices the user list shows at most.
const MAX_CHOICES: usize = 8;

/// State of the interface that is not in the session.
#[derive(Debug, Default)]
pub(crate) struct RunAsUi {
    /// Blocks whose user the user switched (or whose password button they pressed) in this run:
    /// the password question opens by itself while they wait for a password.
    pub(crate) auto_ask: HashSet<BlockId>,
    /// Users the user just switched to (connection, user): remembered for the list only once
    /// the helper runs as them, so a typo does not end up there.
    pub(crate) pending_recent: HashMap<BlockId, (String, String)>,
}

// ----- the list of users --------------------------------------------------------------------

/// A quick choice of the user list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum UserChoice {
    /// Back to the login user (name).
    Login(String),
    /// Another user, over sudo.
    User(String),
}

impl UserChoice {
    pub fn label(&self) -> Text {
        match self {
            UserChoice::Login(l) => t::run_as_ui::choice_back(Text::data(l.as_str())),
            UserChoice::User(u) => Text::data(u.as_str()),
        }
    }

    /// The user to run as (`None`: the login user).
    pub fn run_as(&self) -> Option<RunAs> {
        match self {
            UserChoice::Login(_) => None,
            UserChoice::User(u) => Some(RunAs::new(u.clone(), Via::Sudo)),
        }
    }
}

/// The quick choices for a block of a connection with login user `login`, running as `current`
/// (`None`: the login user): "zurück zu <login>" first when switched, then `root`, then the
/// recently used users; never the current one, never twice.
pub(crate) fn user_choices(
    login: &str,
    current: Option<&str>,
    recent: &[String],
) -> Vec<UserChoice> {
    let mut out = Vec::new();
    if current.is_some_and(|c| c != login) {
        out.push(UserChoice::Login(login.to_owned()));
    }
    let mut seen: Vec<&str> = vec![login];
    if let Some(c) = current {
        seen.push(c);
    }
    for name in std::iter::once("root").chain(recent.iter().map(String::as_str)) {
        if seen.contains(&name) {
            continue;
        }
        seen.push(name);
        out.push(UserChoice::User(name.to_owned()));
    }
    out.truncate(MAX_CHOICES);
    out
}

/// The free input of the user list: empty or invalid names give a message for the field, the
/// login user's name means "back to the login user".
pub(crate) fn parse_user(input: &str, login: &str) -> Result<UserChoice, Text> {
    let name = input.trim();
    if name.is_empty() {
        return Err(t::run_as_ui::user_empty());
    }
    if name == login {
        return Ok(UserChoice::Login(login.to_owned()));
    }
    if !tangram_remote::run_as::valid_user(name) {
        return Err(t::run_as_ui::user_invalid(Text::data(name)));
    }
    Ok(UserChoice::User(name.to_owned()))
}

// ----- the chip -------------------------------------------------------------------------------

/// The chip text and tone for a block running as `run_as` (`None`: no chip). `root` is
/// highlighted with the warning tone.
pub(crate) fn chip_for(run_as: Option<&RunAs>) -> Option<(Text, Tone)> {
    let r = run_as?;
    let user = Text::data(r.user.as_str());
    let text = match r.via {
        Via::Sudo => t::run_as_ui::chip_sudo(user),
        Via::Su => t::run_as_ui::chip_su(user),
    };
    let tone = if r.user == "root" {
        Tone::Warn
    } else {
        Tone::Info
    };
    Some((text, tone))
}

/// The note in the trash question of a directory block as another user: the files land in the
/// target user's trash (the same note as for the local trash question).
pub(crate) fn trash_note(run_as: Option<&RunAs>, host: &str) -> Option<Text> {
    let r = run_as?;
    Some(t::run_as_ui::trash_note(
        Text::data(host),
        Text::data(r.user.as_str()),
    ))
}

// ----- recent users ---------------------------------------------------------------------------

const RECENT_FILE: &str = "run-as-users.json";

/// Puts `user` first in `list` (no duplicates, at most [`MAX_RECENT`]).
pub(crate) fn push_recent(list: &mut Vec<String>, user: &str) {
    list.retain(|u| u != user);
    list.insert(0, user.to_owned());
    list.truncate(MAX_RECENT);
}

/// The file of recently used users in the state folder: connection name → users, the latest first.
fn recent_file(dir: &Path) -> JsonFile<BTreeMap<String, Vec<String>>> {
    JsonFile::in_dir(dir, RECENT_FILE)
}

fn read_recent(dir: &Path) -> BTreeMap<String, Vec<String>> {
    recent_file(dir).load()
}

/// The recently used users of connection `conn` (names only), the latest first.
pub(crate) fn recent_users(dir: &Path, conn: &str) -> Vec<String> {
    read_recent(dir).remove(conn).unwrap_or_default()
}

/// Remembers that `user` was used on connection `conn` (best effort).
pub(crate) fn note_recent_user(dir: &Path, conn: &str, user: &str) {
    let mut all = read_recent(dir);
    push_recent(all.entry(conn.to_owned()).or_default(), user);
    // Best effort.
    let _ = recent_file(dir).save(&all);
}

// ----- the password question ------------------------------------------------------------------

/// Whether the hub waits for a password the user can type.
pub(crate) fn needs_password(s: &RunAsState) -> bool {
    matches!(
        s,
        RunAsState::NeedsPassword | RunAsState::WrongPassword | RunAsState::StoredPasswordRejected
    )
}

/// The words of the password question: (title, text, field label, error, offer "forget").
#[derive(Debug, Clone)]
pub(crate) struct PasswordTexts {
    pub title: Text,
    pub text: Text,
    pub field: Text,
    pub error: Option<Text>,
    pub forget: bool,
}

/// What the password question says for `state` (`None`: no question in that state). sudo asks
/// for the login user's password, su always for the **target user's**.
pub(crate) fn password_texts(
    state: &RunAsState,
    key: &HelperKey,
    host: &str,
) -> Option<PasswordTexts> {
    let run_as = key.run_as.as_ref()?;
    let (login, user) = (
        Text::data(key.conn.user.as_str()),
        Text::data(run_as.user.as_str()),
    );
    let host_text = Text::data(host);
    let (text, field) = match run_as.via {
        tangram_remote::Via::Sudo => (
            t::run_as_ui::pw_sudo_text(host_text.clone(), login.clone(), user.clone()),
            t::run_as_ui::pw_field(login),
        ),
        tangram_remote::Via::Su => (
            t::run_as_ui::pw_su_text(host_text.clone(), login, user.clone()),
            t::run_as_ui::pw_field(user.clone()),
        ),
    };
    let (error, forget) = match state {
        RunAsState::NeedsPassword => (None, false),
        RunAsState::WrongPassword => (Some(t::run_as_ui::pw_wrong()), false),
        RunAsState::StoredPasswordRejected => (Some(t::run_as_ui::pw_stored_rejected()), true),
        _ => return None,
    };
    Some(PasswordTexts {
        title: t::run_as_ui::pw_title(host_text, user),
        text,
        field,
        error,
        forget,
    })
}

/// The text for a password that could not be handed to the hub.
fn submit_error_text(e: &SubmitError) -> Option<Text> {
    match e {
        SubmitError::Busy => Some(t::run_as_ui::submit_busy()),
        SubmitError::Blocked(h) => Some(t::run_as_ui::submit_blocked(
            crate::remote_text::helper_state(h),
        )),
        // Nothing to say: the block shows the state.
        SubmitError::NotRunAs | SubmitError::Ready | SubmitError::Refused => None,
    }
}

// ----- the app side ----------------------------------------------------------------------------

impl TangramApp {
    /// The helper key of remote view block `id` (login user or other), `None` for other blocks. An SSH terminal:
    /// the key of its connection and user.
    fn block_link_key(&self, id: BlockId) -> Option<HelperKey> {
        if let Some(conn) = self.ssh_terminal_conn(id) {
            return Some(match self.block_run_as_spec(id) {
                Some(r) => HelperKey::as_user(conn, crate::view::remote_app::run_as_of(&r)),
                None => HelperKey::login(conn),
            });
        }
        self.blocks.view(&id)?.remote()?.link()?.helper_key()
    }

    /// The connection of SSH terminal `id` (`None`: not such a block, or a command block).
    fn ssh_terminal_conn(&self, id: BlockId) -> Option<tangram_ssh::ConnectionKey> {
        match self.session.spec(id)? {
            BlockSpec::Terminal {
                connection: tangram_layout::Connection::Ssh { .. },
                run: None,
                ..
            } => Some(self.blocks.term(&id)?.ssh.as_ref()?.slot.key()),
            _ => None,
        }
    }

    /// The connection name of remote block `id` (view or SSH terminal).
    fn block_conn_name(&self, id: BlockId) -> Option<String> {
        self.session.spec(id)?.place().ssh().map(str::to_owned)
    }

    /// The host of remote block `id` as dialogs name it: the connection name, with the real host name in
    /// brackets when they differ (`web1 (10.0.0.5)`).
    fn block_host(&self, id: BlockId) -> String {
        if let Some(key) = self.block_link_key(id) {
            return tangram_ssh::alias_with_host(&key.conn.name, &key.conn.host);
        }
        self.blocks
            .view(&id)
            .and_then(|st| st.remote())
            .and_then(|s| s.host())
            .unwrap_or_default()
            .to_owned()
    }

    /// The stored user of block `id`, also of a terminal that carries one.
    fn block_run_as_spec(&self, id: BlockId) -> Option<RunAs> {
        match self.session.spec(id)? {
            BlockSpec::Terminal { run_as, .. } => run_as.clone(),
            spec => spec.source().and_then(Source::run_as).cloned(),
        }
    }

    /// The chip of block `id`'s user: text and tone (`None`: the login user). A terminal in whose session
    /// `tt sudo` / `tt su` runs shows the user of the innermost shell.
    pub(crate) fn run_as_chip(&self, id: BlockId) -> Option<(Text, Tone)> {
        let user = self.tt_shell_user(id);
        chip_for(user.or_else(|| self.block_run_as_spec(id)).as_ref())
    }

    /// "Benutzer wechseln …" for the menu of remote view blocks with a helper and of SSH terminals.
    pub(crate) fn run_as_menu_rows(&self, id: BlockId) -> Vec<MenuRow> {
        if self.block_link_key(id).is_none() {
            return Vec::new();
        }
        vec![
            MenuRow {
                label: None,
                icon: "",
                shortcut: String::new(),
                cmd: None,
            },
            MenuRow {
                label: Some(t::run_as_ui::menu_switch_user()),
                icon: "user",
                shortcut: String::new(),
                cmd: Some(MenuCmd::View(id, ITEM_RUN_AS)),
            },
        ]
    }

    fn push_dialog(&mut self, make: impl FnOnce(u64) -> Dialog) {
        let id = self.next_dialog;
        self.next_dialog += 1;
        self.dialogs.push(make(id));
    }

    /// Closes the run-as dialogs over block `id`.
    fn close_run_as_dialogs(&mut self, id: BlockId) {
        self.dialogs.retain(|d| {
            d.block != id
                || !matches!(
                    d.kind,
                    DialogKind::RunAsPassword(_) | DialogKind::RunAsUser(_)
                )
        });
    }

    /// "Benutzer wechseln …": the list of users over block `id` (the user pressed the menu entry
    /// or the chip).
    pub(crate) fn open_user_dialog(&mut self, id: BlockId) {
        let Some(key) = self.block_link_key(id) else {
            return;
        };
        let host = self.block_host(id);
        let current = self.block_run_as_spec(id);
        let conn = self.block_conn_name(id).unwrap_or_default();
        let recent = recent_users(&self.config.paths.state_dir, &conn);
        let login = key.conn.user.clone();
        let choices = user_choices(&login, current.as_ref().map(|r| r.user.as_str()), &recent);
        let labels: Vec<Text> = choices.iter().map(UserChoice::label).collect();
        let shell = self.tt_shell_user(id);
        let now = shell.as_ref().or(current.as_ref());
        let now = now.map_or(login.as_str(), |r| r.user.as_str());
        let terminal = self.ssh_terminal_conn(id).is_some();
        let (host_text, now_text) = (Text::data(host.as_str()), Text::data(now));
        let what = if terminal {
            // The running shell stays; the new user gets a new block.
            t::run_as_ui::user_what_terminal(host_text.clone(), now_text)
        } else {
            t::run_as_ui::user_what_block(host_text.clone(), now_text)
        };
        let form = Form::run_as_user(
            t::run_as_ui::user_form_title(host_text),
            t::run_as_ui::user_form_text(Text::data(login.as_str()), what),
            &labels,
        );
        self.close_run_as_dialogs(id);
        if let Some(t) = self.tab_mut() {
            let _ = t.focus(id);
        }
        let connection = key.conn;
        self.push_dialog(|n| Dialog::run_as_user(n, id, connection, choices, form));
    }

    /// The password question over block `id` (`None` state: nothing to ask).
    fn open_password_dialog(&mut self, id: BlockId) {
        let (Some(key), Some(state)) = (self.block_helper_key(id), self.block_run_as_state(id))
        else {
            return;
        };
        let host = self.block_host(id);
        let Some(t) = password_texts(&state, &key, &host) else {
            return;
        };
        let form = Form::run_as_password(t.title, t.text, t.field, t.error, t.forget);
        self.close_run_as_dialogs(id);
        self.push_dialog(|n| Dialog::run_as_password(n, id, key, form));
    }

    /// A button of a block as another user (run at the end of the frame).
    pub(crate) fn run_as_act(&mut self, id: BlockId, act: RunAsAct) {
        match act {
            RunAsAct::EnterPassword => {
                self.run_as_ui.auto_ask.insert(id);
                self.open_password_dialog(id);
            }
            RunAsAct::Cancel => {
                self.run_as_ui.auto_ask.remove(&id);
                self.cancel_run_as(id);
            }
            RunAsAct::Retry => self.retry_run_as(id),
            RunAsAct::Forget => {
                if let Err(e) = self.forget_run_as_password(id) {
                    self.notify(NoticeSource::Connection, true, e);
                }
            }
            RunAsAct::TrySu => match self.switch_block_to_su(id) {
                Ok(()) => {
                    self.run_as_ui.auto_ask.insert(id);
                }
                Err(e) => self.notify(NoticeSource::Connection, true, e),
            },
        }
    }

    /// Each frame: closes password questions that are over, opens the one a switch the user just
    /// made waits for (never one of a restored block).
    pub(crate) fn poll_run_as_ui(&mut self) {
        let mut i = 0;
        while i < self.dialogs.len() {
            let d = &self.dialogs[i];
            let over = match &d.kind {
                // The question of the key it was opened for (the block may have switched). A terminal's
                // switch has its own state.
                DialogKind::RunAsPassword(key) => match self.term_run_as(d.block) {
                    Some(t) => t.key != *key || !needs_password(&t.state()),
                    None => !self
                        .remote
                        .helpers_if_running()
                        .is_some_and(|h| needs_password(&h.run_as_state(key))),
                },
                DialogKind::RunAsUser(_) => self.block_link_key(d.block).is_none(),
                _ => false,
            };
            if over {
                self.dialogs.remove(i);
            } else {
                i += 1;
            }
        }
        self.note_recent_when_ready();
        let flows: Vec<BlockId> = self.run_as_ui.auto_ask.iter().copied().collect();
        for id in flows {
            match self.block_run_as_state(id) {
                Some(s) if needs_password(&s) => {
                    if self.dialog_of(id).is_none() {
                        self.open_password_dialog(id);
                    }
                }
                // Under way, or the connection is not up yet: the flow goes on.
                Some(RunAsState::Authenticating | RunAsState::Idle | RunAsState::Login(_)) => {}
                // Done, refused (the block offers su), failed, or not such a block any more.
                Some(_) | None => {
                    self.run_as_ui.auto_ask.remove(&id);
                }
            }
        }
    }

    /// Remembers a switched-to user in the list once its helper runs; forgets the entry when the
    /// block works as someone else now or is gone.
    fn note_recent_when_ready(&mut self) {
        let pending: Vec<(BlockId, (String, String))> = self
            .run_as_ui
            .pending_recent
            .iter()
            .map(|(b, c)| (*b, c.clone()))
            .collect();
        for (id, (conn, user)) in pending {
            let same = self.block_run_as_spec(id).is_some_and(|r| r.user == user);
            if !same {
                self.run_as_ui.pending_recent.remove(&id);
            } else if matches!(self.block_run_as_state(id), Some(RunAsState::Ready { .. })) {
                note_recent_user(&self.config.paths.state_dir, &conn, &user);
                self.run_as_ui.pending_recent.remove(&id);
            }
        }
    }

    /// Runs a button or Enter/Esc of a run-as dialog `idx`.
    pub(crate) fn run_as_dialog_action(&mut self, idx: usize, action: FormAction) {
        let Some(d) = self.dialogs.get(idx) else {
            return;
        };
        let block = d.block;
        match d.kind {
            DialogKind::RunAsPassword(_) => self.password_dialog_action(idx, block, action),
            DialogKind::RunAsUser(_) => self.user_dialog_action(idx, block, action),
            _ => {}
        }
    }

    fn password_dialog_action(&mut self, idx: usize, block: BlockId, action: FormAction) {
        match action {
            FormAction::Submit => {
                let Some(d) = self.dialogs.get_mut(idx) else {
                    return;
                };
                let remember = d.form.remember();
                let secret = d.form.take_values().into_iter().next().unwrap_or_default();
                if secret.expose().is_empty() {
                    d.form.error = Some(t::run_as_ui::pw_empty());
                    return;
                }
                match self.submit_run_as_password(block, secret, remember) {
                    Ok(()) => {
                        self.dialogs.remove(idx);
                    }
                    Err(e) => match submit_error_text(&e) {
                        Some(t) => {
                            if let Some(d) = self.dialogs.get_mut(idx) {
                                d.form.error = Some(t);
                            }
                        }
                        None => {
                            self.dialogs.remove(idx);
                        }
                    },
                }
            }
            FormAction::Forget => {
                if let Err(e) = self.forget_run_as_password(block) {
                    if let Some(d) = self.dialogs.get_mut(idx) {
                        d.form.error = Some(e);
                    }
                    return;
                }
                // The refused one is gone: the question asks again, without the reason.
                self.dialogs.remove(idx);
                self.open_password_dialog(block);
            }
            // Cancel (Esc): the flow ends, a running attempt stops; the block says "Passwort nötig".
            _ => {
                if let Some(d) = self.dialogs.get_mut(idx) {
                    d.form.clear_fields();
                }
                self.dialogs.remove(idx);
                self.run_as_ui.auto_ask.remove(&block);
                self.cancel_run_as(block);
            }
        }
    }

    fn user_dialog_action(&mut self, idx: usize, block: BlockId, action: FormAction) {
        let Some(key) = self.block_link_key(block) else {
            self.dialogs.remove(idx);
            return;
        };
        let login = key.conn.user;
        let choice = match (action, self.dialogs.get(idx)) {
            (FormAction::Pick(i), Some(d)) => match &d.kind {
                DialogKind::RunAsUser(c) => c.get(i).cloned(),
                _ => None,
            },
            (FormAction::Submit, Some(d)) => match parse_user(&d.form.field_text(0), &login) {
                Ok(c) => Some(c),
                Err(e) => {
                    if let Some(d) = self.dialogs.get_mut(idx) {
                        d.form.error = Some(e);
                    }
                    return;
                }
            },
            (FormAction::Cancel, _) => {
                self.dialogs.remove(idx);
                return;
            }
            _ => return,
        };
        let Some(choice) = choice else { return };
        let run_as = choice.run_as();
        // An SSH terminal: a new block next to it; this one stays.
        if self.ssh_terminal_conn(block).is_some() {
            match self.open_terminal_as(block, run_as) {
                Ok(()) => {
                    self.dialogs.remove(idx);
                }
                Err(e) => {
                    if let Some(d) = self.dialogs.get_mut(idx) {
                        d.form.error = Some(e);
                    }
                }
            }
            return;
        }
        match self.set_block_run_as(block, run_as.clone()) {
            Ok(()) => {
                self.dialogs.remove(idx);
                match run_as {
                    Some(r) => {
                        let conn = self
                            .session
                            .spec(block)
                            .and_then(BlockSpec::source)
                            .and_then(Source::remote_connection)
                            .map(str::to_owned);
                        if let Some(conn) = conn {
                            self.run_as_ui
                                .pending_recent
                                .insert(block, (conn, r.user.clone()));
                        }
                        self.run_as_ui.auto_ask.insert(block);
                    }
                    None => {
                        self.run_as_ui.auto_ask.remove(&block);
                    }
                }
            }
            Err(e) => {
                if let Some(d) = self.dialogs.get_mut(idx) {
                    d.form.error = Some(e);
                }
            }
        }
    }

    /// Opens the terminal of "Benutzer wechseln …" next to `from` (end of the frame). Its password
    /// question comes by itself (the user just chose the switch), and the user goes into "zuletzt genutzt" once
    /// the switch worked.
    pub(crate) fn open_terminal_beside(
        &mut self,
        from: BlockId,
        spec: BlockSpec,
        area: eframe::egui::Rect,
        m: &crate::render::Metrics,
        ppp: f32,
    ) {
        let user = match &spec {
            BlockSpec::Terminal {
                run_as: Some(r), ..
            } => Some(r.user.clone()),
            _ => None,
        };
        let conn = self.block_conn_name(from);
        // The extra setup travels with the block (another window, the question for the tab).
        let mut job = crate::opentabs::OpenJob::from(spec);
        if let Some(user) = user {
            job.follow.recent = conn.map(|c| (c, user));
            job.follow.ask_password = true;
        }
        self.open_beside_job(job, area, m, ppp);
    }

    /// Bars over SSH terminals as another user that wait for the user or sign in for a while, with the
    /// same buttons as a view's placeholder. Nothing pops up: the password question opens from a button (or by
    /// itself only for a switch the user just made, `poll_run_as_ui`).
    pub(crate) fn paint_run_as_bars(
        &mut self,
        ui: &eframe::egui::Ui,
        geoms: &[crate::tiles::BlockGeom],
        overlays: &mut Vec<eframe::egui::Rect>,
    ) {
        let now = std::time::Instant::now();
        let mut clicked: Vec<(BlockId, RunAsAct)> = Vec::new();
        let mut busy = false;
        for g in geoms {
            let Some(t) = self.term_run_as(g.id) else {
                continue;
            };
            // The durable question or a durable bar has the place (one bar at a time).
            if let Some(d) = self.blocks.term(&g.id).and_then(|b| b.durable())
                && (d.is_asking() || crate::durable::bar_text(&d.phase(), now).is_some())
            {
                continue;
            }
            let state = t.state();
            let hint = t.hint();
            let busy_for = now.saturating_duration_since(t.since());
            if matches!(state, RunAsState::Authenticating)
                && busy_for < crate::run_as_term::SHOW_BUSY_AFTER
            {
                busy = true;
            }
            let Some(text) = crate::run_as_term::bar_text(&state, &t.key, hint.as_ref(), busy_for)
            else {
                continue;
            };
            let acts = crate::run_as_term::bar_offers(&state);
            if let Some(a) = paint_term_bar(ui, g, &text, &acts, overlays) {
                clicked.push((g.id, a));
            }
        }
        if busy {
            ui.ctx()
                .request_repaint_after(crate::run_as_term::SHOW_BUSY_AFTER);
        }
        for (id, act) in clicked {
            self.run_as_act(id, act);
            ui.ctx().request_repaint();
        }
    }

    /// Whether dialog `idx` is one of the run-as dialogs (they do not answer SSH questions).
    pub(crate) fn is_run_as_dialog(&self, idx: usize) -> bool {
        self.dialogs.get(idx).is_some_and(|d| {
            matches!(
                d.kind,
                DialogKind::RunAsPassword(_) | DialogKind::RunAsUser(_)
            )
        })
    }
}

/// One bar at the top of a terminal's body with a button per step; the step clicked.
fn paint_term_bar(
    ui: &eframe::egui::Ui,
    g: &crate::tiles::BlockGeom,
    text: &Text,
    acts: &[RunAsAct],
    overlays: &mut Vec<eframe::egui::Rect>,
) -> Option<RunAsAct> {
    use crate::view::ui as vui;
    use eframe::egui::{Id, Rect, Stroke, StrokeKind, pos2, vec2};
    let body = g.body;
    if body.width() < 160.0 || body.height() < 60.0 {
        return None;
    }
    let p = ui.painter_at(body);
    let inner_w = (body.width() - 16.0 - 20.0).max(40.0);
    let galley = p.layout_t(text, vui::font(13.0), vui::TEXT.c(), inner_w);
    // Buttons wrap to further rows when the bar is too narrow for all in one row.
    let widths: Vec<f32> = acts
        .iter()
        .map(|a| vui::button_width(&p, &a.label()).min(inner_w))
        .collect();
    let rows = wrap_rows(&widths, inner_w, 8.0);
    let bh = if acts.is_empty() {
        0.0
    } else {
        (26.0 + 8.0) * rows.len() as f32
    };
    let h = (10.0 + galley.size().y + 8.0 + bh).min(body.height() - 8.0);
    let r = Rect::from_min_max(
        pos2(body.min.x + 8.0, body.min.y + 8.0),
        pos2(body.max.x - 8.0, body.min.y + 8.0 + h),
    );
    overlays.push(r);
    p.rect_filled(r, crate::style::round(crate::style::RADIUS), vui::PANEL.c());
    p.rect_stroke(
        r,
        crate::style::round(crate::style::RADIUS),
        Stroke::new(1.0, vui::ACCENT.c()),
        StrokeKind::Inside,
    );
    let clip = p.with_clip_rect(r.intersect(body));
    let (x, y) = (r.min.x + 10.0, r.min.y + 10.0);
    let th = galley.size().y;
    clip.galley(pos2(x, y), galley, vui::TEXT.c());
    let by0 = (y + th + 6.0).min(r.max.y - 32.0);
    let mut hit = None;
    for (row, (first, count)) in rows.iter().copied().enumerate() {
        let by = by0 + row as f32 * 34.0;
        let mut bx = x;
        for i in first..first + count {
            let (act, w) = (acts[i], widths[i]);
            let br = Rect::from_min_size(pos2(bx, by), vec2(w, 26.0));
            let resp = vui::button(
                ui,
                &clip,
                br,
                Id::unique(("run-as-bar", g.id, i)),
                &act.label(),
                ButtonLook::PLAIN.focus(i == 0),
            );
            if resp {
                hit = Some(act);
            }
            bx += w + 8.0;
        }
    }
    hit
}

/// Splits buttons of the given `widths` into rows of at most `max_w` (`gap` between buttons):
/// `(index of the first button, number of buttons)` per row. A row holds at least one button.
fn wrap_rows(widths: &[f32], max_w: f32, gap: f32) -> Vec<(usize, usize)> {
    let mut rows: Vec<(usize, usize)> = Vec::new();
    let mut used = 0.0_f32;
    for (i, w) in widths.iter().enumerate() {
        match rows.last_mut() {
            Some((_, n)) if used + gap + w <= max_w => {
                *n += 1;
                used += gap + w;
            }
            _ => {
                rows.push((i, 1));
                used = *w;
            }
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use tangram_i18n::Lang;
    use tangram_ssh::ConnectionKey;

    #[test]
    fn buttons_wrap_into_rows() {
        assert_eq!(wrap_rows(&[], 100.0, 8.0), vec![]);
        assert_eq!(wrap_rows(&[40.0, 40.0], 100.0, 8.0), vec![(0, 2)]);
        assert_eq!(
            wrap_rows(&[40.0, 40.0, 40.0], 100.0, 8.0),
            vec![(0, 2), (2, 1)]
        );
        // Wider than a row: still one button per row, never lost.
        assert_eq!(wrap_rows(&[150.0, 150.0], 100.0, 8.0), vec![(0, 1), (1, 1)]);
    }

    fn names(c: &[UserChoice]) -> Vec<String> {
        c.iter().map(|c| c.label().resolve_in(Lang::En)).collect()
    }

    fn key(via: Via, user: &str) -> HelperKey {
        HelperKey {
            conn: ConnectionKey::new("web", "tangramtest", "web.example", 22),
            run_as: Some(tangram_remote::RunAs::new(user, via.into_remote())),
        }
    }

    trait IntoRemote {
        fn into_remote(self) -> tangram_remote::Via;
    }
    impl IntoRemote for Via {
        fn into_remote(self) -> tangram_remote::Via {
            match self {
                Via::Sudo => tangram_remote::Via::Sudo,
                Via::Su => tangram_remote::Via::Su,
            }
        }
    }

    #[test]
    fn list_has_root_then_recent_without_duplicates() {
        let recent = vec![
            "alice".to_owned(),
            "root".to_owned(),
            "tangramtest".to_owned(),
        ];
        // The login user, nothing switched: root, then the recent ones (not root twice, not the
        // login user).
        assert_eq!(
            names(&user_choices("tangramtest", None, &recent)),
            ["root", "alice"]
        );
        // Switched to alice: back to the login first; alice itself is not offered again.
        assert_eq!(
            names(&user_choices("tangramtest", Some("alice"), &recent)),
            ["Back to tangramtest", "root"]
        );
        // Switched to root.
        assert_eq!(
            names(&user_choices("tangramtest", Some("root"), &recent)),
            ["Back to tangramtest", "alice"]
        );
        // The login user is root itself: root is not offered as another user.
        assert!(user_choices("root", None, &[]).is_empty());
    }

    #[test]
    fn list_is_short() {
        let recent: Vec<String> = (0..20).map(|i| format!("u{i}")).collect();
        assert_eq!(user_choices("a", Some("b"), &recent).len(), MAX_CHOICES);
    }

    #[test]
    fn choices_map_to_the_source() {
        assert_eq!(UserChoice::Login("a".into()).run_as(), None);
        assert_eq!(
            UserChoice::User("root".into()).run_as(),
            Some(RunAs::new("root", Via::Sudo))
        );
    }

    #[test]
    fn free_input_is_checked_at_the_field() {
        let empty = parse_user("  ", "me").unwrap_err();
        assert!(empty.resolve_in(Lang::De).contains("Benutzernamen"));
        assert!(empty.resolve_in(Lang::En).contains("user name"));
        assert_eq!(
            parse_user(" root ", "me").ok(),
            Some(UserChoice::User("root".into()))
        );
        assert_eq!(
            parse_user("me", "me").ok(),
            Some(UserChoice::Login("me".into()))
        );
        for bad in ["-x", "a b", "1abc", "a;b", "$(id)", "a@b@c", "ro\not"] {
            let e = parse_user(bad, "me").unwrap_err();
            let (de, en) = (e.resolve_in(Lang::De), e.resolve_in(Lang::En));
            assert!(de.contains("zulässiger"), "{bad:?}: {de}");
            assert!(en.contains("not a valid"), "{bad:?}: {en}");
        }
        assert!(parse_user("CORP\\admin", "me").is_ok());
    }

    #[test]
    fn chip_text_and_tone() {
        let chip = |r: &RunAs, l| chip_for(Some(r)).map(|(t, tone)| (t.resolve_in(l), tone));
        assert!(chip_for(None).is_none());
        assert_eq!(
            chip(&RunAs::new("root", Via::Sudo), Lang::De),
            Some(("als root".to_owned(), Tone::Warn))
        );
        assert_eq!(
            chip(&RunAs::new("root", Via::Sudo), Lang::En),
            Some(("as root".to_owned(), Tone::Warn))
        );
        assert_eq!(
            chip(&RunAs::new("www", Via::Su), Lang::De),
            Some(("als www (su)".to_owned(), Tone::Info))
        );
    }

    #[test]
    fn trash_question_names_the_targets_trash() {
        assert!(trash_note(None, "web").is_none());
        let note = trash_note(Some(&RunAs::new("root", Via::Sudo)), "web").unwrap();
        let de = note.resolve_in(Lang::De);
        assert!(de.contains("Papierkorb von root auf web"), "{de}");
        let en = note.resolve_in(Lang::En);
        assert!(en.contains("trash of root on web"), "{en}");
    }

    #[test]
    fn recent_users_keep_the_latest_first_and_survive_a_restart() {
        let mut l = vec!["a".to_owned(), "b".to_owned()];
        push_recent(&mut l, "b");
        assert_eq!(l, ["b", "a"]);
        for i in 0..10 {
            push_recent(&mut l, &format!("u{i}"));
        }
        assert_eq!(l.len(), MAX_RECENT);
        assert_eq!(l[0], "u9");

        let dir = tangram_testutil::TestDir::new("runas-recent");

        assert!(recent_users(&dir, "web").is_empty());
        note_recent_user(&dir, "web", "root");
        note_recent_user(&dir, "web", "alice");
        note_recent_user(&dir, "db", "bob");
        assert_eq!(recent_users(&dir, "web"), ["alice", "root"]);
        assert_eq!(recent_users(&dir, "db"), ["bob"]);
        // Only names are in the file.
        let text = std::fs::read_to_string(dir.join(RECENT_FILE)).unwrap();
        assert!(!text.to_lowercase().contains("password"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A file of an earlier version (same name and format) is read; a broken one counts as empty and is replaced
    /// by the next use.
    #[test]
    fn recent_users_read_old_files_and_survive_broken_ones() {
        let dir = tangram_testutil::TestDir::new("runas-recent-old");
        let path = dir.join("run-as-users.json");
        std::fs::write(&path, r#"{"web":["alice","root"],"db":["bob"]}"#).unwrap();
        assert_eq!(recent_users(&dir, "web"), ["alice", "root"]);
        assert_eq!(recent_users(&dir, "db"), ["bob"]);

        std::fs::write(&path, "{not json").unwrap();
        assert!(recent_users(&dir, "web").is_empty());
        note_recent_user(&dir, "web", "carol");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            r#"{"web":["carol"]}"#
        );
    }

    #[test]
    fn password_question_names_whose_password() {
        let sudo =
            password_texts(&RunAsState::NeedsPassword, &key(Via::Sudo, "root"), "web").unwrap();
        assert_eq!(sudo.field.resolve_in(Lang::De), "Passwort von tangramtest");
        assert_eq!(sudo.field.resolve_in(Lang::En), "Password of tangramtest");
        let text = sudo.text.resolve_in(Lang::De);
        assert!(text.contains("sudo") && text.contains("tangramtest"));
        assert!(sudo.error.is_none());
        assert!(!sudo.forget);
        let su = password_texts(&RunAsState::NeedsPassword, &key(Via::Su, "root"), "web").unwrap();
        assert_eq!(su.field.resolve_in(Lang::De), "Passwort von root");
        let text = su.text.resolve_in(Lang::De);
        assert!(text.contains("des Zielbenutzers root"), "{text}");
        assert!(text.contains("nicht nach dem von tangramtest"));
        let en = su.text.resolve_in(Lang::En);
        assert!(en.contains("target user root"), "{en}");
    }

    #[test]
    fn password_question_per_state() {
        let k = key(Via::Sudo, "root");
        let wrong = password_texts(&RunAsState::WrongPassword, &k, "web").unwrap();
        let wrong_error = wrong.error.unwrap();
        assert!(
            wrong_error
                .resolve_in(Lang::De)
                .contains("nicht akzeptiert")
        );
        assert!(wrong_error.resolve_in(Lang::En).contains("not accepted"));
        assert!(!wrong.forget);
        let stored = password_texts(&RunAsState::StoredPasswordRejected, &k, "web").unwrap();
        let stored_error = stored.error.unwrap();
        assert!(
            stored_error
                .resolve_in(Lang::De)
                .contains("nicht noch einmal gesendet")
        );
        assert!(
            stored.forget,
            "a refused remembered password can be forgotten"
        );
        for s in [
            RunAsState::Idle,
            RunAsState::Authenticating,
            RunAsState::Ready { generation: 1 },
            RunAsState::Refused {
                asked: true,
                details: String::new(),
            },
        ] {
            assert!(password_texts(&s, &k, "web").is_none(), "{s:?}");
            assert!(!needs_password(&s));
        }
        // The login user has no question.
        let login = HelperKey { run_as: None, ..k };
        assert!(password_texts(&RunAsState::NeedsPassword, &login, "web").is_none());
    }

    #[test]
    fn submit_errors_have_texts_or_nothing_to_say() {
        assert!(submit_error_text(&SubmitError::Busy).is_some());
        assert!(submit_error_text(&SubmitError::Ready).is_none());
        assert!(submit_error_text(&SubmitError::Refused).is_none());
    }

    #[test]
    fn the_form_holds_no_password_after_taking_it() {
        let mut f = Form::run_as_password(
            tangram_i18n::Text::data("t"),
            tangram_i18n::Text::data("x"),
            tangram_i18n::Text::data("Passwort"),
            None,
            false,
        );
        f.text("geheim");
        assert!(
            !format!("{f:?}").contains("geheim"),
            "Debug hides the value"
        );
        let v = f.take_values();
        assert_eq!(v[0].expose(), "geheim");
        assert!(f.take_values()[0].expose().is_empty(), "moved out");
        assert!(!f.remember(), "remember is off by default");
    }

    #[test]
    fn the_user_form_has_a_button_per_choice() {
        let f = Form::run_as_user(
            tangram_i18n::Text::data("t"),
            tangram_i18n::Text::data("x"),
            &[
                tangram_i18n::Text::data("root"),
                tangram_i18n::Text::data("alice"),
            ],
        );
        let labels: Vec<String> = f
            .buttons
            .iter()
            .map(|b| b.label.resolve_in(tangram_i18n::Lang::De))
            .collect();
        assert_eq!(labels, ["root", "alice", "Wechseln", "Abbrechen"]);
        assert_eq!(f.buttons[1].action, FormAction::Pick(1));
        assert_eq!(f.field_text(0), "");
    }
}
