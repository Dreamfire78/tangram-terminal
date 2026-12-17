//! Section "Geheimnisse": the secrets used for the login: named secrets (create,
//! change the value, rename, delete) and the passwords / passphrases remembered by the login
//! dialog (delete only). Values are never shown, never logged and never part of a `Debug`
//! output; input fields are masked and the typed values are zeroed after use.

use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Layout};
use tangram_config::{Config, OwnRdp, OwnSsh, upsert_rdp, upsert_ssh};
use tangram_i18n::{Text, t};
use tangram_i18n_egui::{UiText, hint_text};
use tangram_secrets::{
    SecretEntry, SecretError, SecretKey, SecretKind, SecretStore, Zeroizing, validate_name,
};

use super::{Cx, SearchItem, SectionId, widgets};
use crate::style::{self, Tone};

/// Row id for errors and messages of this section.
const ROW: &str = "secrets";
/// The comment of a new named secret in the secret store, in the language at the time it is created.
fn named_description() -> String {
    tangram_i18n::t::ssh::named_description().resolve()
}
/// How long a listing of the store is reused (it is refreshed after every change anyway).
const LISTING_TTL: Duration = Duration::from_secs(3);
/// Capacity of the typed values: larger than any value the store accepts (1280 UTF-16 units,
/// at most 3 bytes each in UTF-8), so the buffer never moves while typing and no unzeroed copy
/// is left behind.
const BUFFER_CAPACITY: usize = 4096;

/// A masked input buffer whose content is zeroed when it is dropped.
fn secret_buffer() -> Zeroizing<String> {
    Zeroizing::new(String::with_capacity(BUFFER_CAPACITY))
}

/// What the open form of a row does.
enum Mode {
    /// A new named secret.
    New {
        name: String,
        v1: Zeroizing<String>,
        v2: Zeroizing<String>,
    },
    /// New value for a named secret.
    Change {
        name: String,
        v1: Zeroizing<String>,
        v2: Zeroizing<String>,
    },
    Rename {
        from: String,
        to: String,
    },
}

/// A question to answer before something happens.
enum Confirm {
    Delete(SecretKey),
    Rename {
        from: String,
        to: String,
        users: Vec<String>,
    },
}

struct Listing {
    at: Instant,
    /// `AppSecrets::generation` when it was read.
    generation: u64,
    entries: Result<Vec<SecretEntry>, Unreadable>,
}

/// Why the entries cannot be listed.
#[derive(Clone)]
enum Unreadable {
    /// No keyring answers (Linux without a Secret Service).
    NoService,
    Other(Text),
}

/// Where the secrets live, in the words of the platform.
fn intro() -> Text {
    if cfg!(windows) {
        t::settings_secrets::intro()
    } else {
        t::settings_secrets::intro_keyring()
    }
}

fn portable_note() -> Text {
    if cfg!(windows) {
        t::settings_secrets::portable_note()
    } else {
        t::settings_secrets::portable_note_keyring()
    }
}

fn unreadable_desc() -> Text {
    if cfg!(windows) {
        t::settings_secrets::unreadable_desc()
    } else {
        t::settings_secrets::unreadable_desc_keyring()
    }
}

#[derive(Default)]
pub(crate) struct State {
    mode: Option<Mode>,
    confirm: Option<Confirm>,
    listing: Option<Listing>,
    stale: bool,
    /// Tells the places apart that show this section at the same time (edit state of the fields).
    place: u64,
}

impl State {
    /// The state of the section as shown in `place` (0: the settings tab).
    pub(crate) fn at_place(place: u64) -> Self {
        Self {
            place,
            ..Self::default()
        }
    }

    /// Drops what was typed (also when the section is left or its block closes).
    pub(crate) fn forget_inputs(&mut self, ctx: &egui::Context) {
        self.mode = None;
        self.confirm = None;
        // egui keeps edit state (undo history) of text fields in its memory: drop it, so no
        // copy of a typed value stays there.
        for id in [pw_id(self.place, 1), pw_id(self.place, 2)] {
            ctx.data_mut(|d| d.remove::<egui::text_edit::TextEditState>(id));
        }
    }
}

fn pw_id(place: u64, n: u8) -> egui::Id {
    egui::Id::unique(("settings-secret-input", place, n))
}

/// The entries of the store, from the cache of the state if it is fresh.
fn entries(
    state: &mut State,
    store: &Arc<dyn SecretStore>,
    generation: u64,
) -> Result<Vec<SecretEntry>, Unreadable> {
    let fresh = state.listing.as_ref().is_some_and(|l| {
        !state.stale && l.generation == generation && l.at.elapsed() < LISTING_TTL
    });
    if !fresh {
        let entries = store.list().map_err(|e| match e {
            SecretError::NoService => Unreadable::NoService,
            e => Unreadable::Other(crate::conntext::secret_error_text(&e)),
        });
        state.listing = Some(Listing {
            at: Instant::now(),
            generation,
            entries,
        });
        state.stale = false;
    }
    state
        .listing
        .as_ref()
        .map_or_else(|| Ok(Vec::new()), |l| l.entries.clone())
}

/// Connections (own entries of `connections.toml`) that use the named secret, with the purpose.
pub(crate) fn users_of(config: &Config, name: &str) -> Vec<Text> {
    let same = |s: &Option<String>| s.as_deref().is_some_and(|s| same_name(s, name));
    let mut out = Vec::new();
    for e in &config.connections.own.ssh {
        if same(&e.password_secret) {
            out.push(t::settings_secrets::user_password(&e.name));
        }
        if same(&e.passphrase_secret) {
            out.push(t::settings_secrets::user_passphrase(&e.name));
        }
    }
    for e in &config.connections.own.rdp {
        if same(&e.password_secret) {
            out.push(t::settings_secrets::user_rdp_password(&e.name));
        }
    }
    out
}

/// The texts joined with ", " (in the current language).
fn join_texts(list: &[Text]) -> String {
    list.iter()
        .map(Text::resolve)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Names of secrets are compared ignoring case (the Windows store does the same).
fn same_name(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// The connection entries (SSH and RDP) with the references to `from` replaced by `to`; only
/// entries that change are returned.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct RenamedRefs {
    pub ssh: Vec<OwnSsh>,
    pub rdp: Vec<OwnRdp>,
}

impl RenamedRefs {
    pub fn is_empty(&self) -> bool {
        self.ssh.is_empty() && self.rdp.is_empty()
    }

    /// Names of the changed connections.
    fn names(&self) -> Vec<String> {
        let ssh = self.ssh.iter().map(|e| e.name.clone());
        ssh.chain(self.rdp.iter().map(|e| e.name.clone())).collect()
    }
}

pub(crate) fn rename_refs(
    own_ssh: &[OwnSsh],
    own_rdp: &[OwnRdp],
    from: &str,
    to: &str,
) -> RenamedRefs {
    let swap = |field: &mut Option<String>| {
        if field.as_deref().is_some_and(|s| same_name(s, from)) {
            *field = Some(to.to_owned());
        }
    };
    let mut out = RenamedRefs::default();
    for e in own_ssh {
        let mut c = e.clone();
        swap(&mut c.password_secret);
        swap(&mut c.passphrase_secret);
        if c != *e {
            out.ssh.push(c);
        }
    }
    for e in own_rdp {
        let mut c = e.clone();
        swap(&mut c.password_secret);
        if c != *e {
            out.rdp.push(c);
        }
    }
    out
}

/// Checks the input for a new named secret.
fn check_new(name: &str, v1: &str, v2: &str, existing: &[SecretEntry]) -> Result<SecretKey, Text> {
    validate_name(name).map_err(|e| crate::conntext::secret_error_text(&e))?;
    if existing
        .iter()
        .any(|e| matches!(&e.key, SecretKey::Named(n) if same_name(n, name)))
    {
        return Err(t::settings_secrets::err_exists());
    }
    check_value(v1, v2)?;
    Ok(SecretKey::Named(name.to_owned()))
}

fn check_value(v1: &str, v2: &str) -> Result<(), Text> {
    if v1.is_empty() {
        return Err(t::settings_secrets::err_empty());
    }
    if v1 != v2 {
        return Err(t::settings_secrets::err_mismatch());
    }
    Ok(())
}

pub(crate) fn ui(ui: &mut egui::Ui, cx: &mut Cx<'_>, state: &mut State) {
    // (also used by the tab "Secrets" of the connections block)
    let Some(store) = cx.secrets.store() else {
        widgets::row_frame(ui, |ui| {
            ui.label_rich(widgets::item_title(&t::settings_secrets::no_store_title()));
            widgets::description(ui, &t::settings_secrets::no_store_desc());
        });
        return;
    };
    let ctx = ui.ctx().clone();
    let all = match entries(state, &store, cx.secrets.generation()) {
        Ok(l) => l,
        // No keyring answers in this session (Linux): the same as no store at all.
        Err(Unreadable::NoService) => {
            widgets::row_frame(ui, |ui| {
                ui.label_rich(widgets::item_title(&t::settings_secrets::no_store_title()));
                widgets::description(ui, &t::settings_secrets::no_store_desc());
            });
            return;
        }
        Err(Unreadable::Other(msg)) => {
            widgets::row_frame(ui, |ui| {
                widgets::error_line(ui, &msg);
                widgets::description(ui, &unreadable_desc());
            });
            return;
        }
    };

    widgets::row_frame(ui, |ui| {
        widgets::description(ui, &intro());
        if cx.config.paths.portable_dir().is_some() {
            widgets::description(ui, &portable_note());
        }
    });
    if let Some(msg) = cx.error(ROW).cloned() {
        widgets::row_frame(ui, |ui| widgets::error_line(ui, &msg));
    }

    // Named secrets.
    widgets::sub_title(ui, &t::settings_secrets::named_title());
    new_form(ui, cx, state, &store, &all, &ctx);
    let mut named: Vec<&SecretEntry> = all
        .iter()
        .filter(|e| e.kind() == SecretKind::Named)
        .collect();
    named.sort_by_key(|e| e.key.target_name("").to_lowercase());
    if named.is_empty() && state.mode.is_none() {
        widgets::description(ui, &t::settings_secrets::none_named());
    }
    for e in named {
        if let SecretKey::Named(name) = &e.key {
            named_row(ui, cx, state, &store, e, name, &ctx);
        }
    }

    // Remembered by the login dialog.
    for (title, kind) in [
        (
            t::settings_secrets::remembered_ssh(),
            SecretKind::SshPassword,
        ),
        (
            t::settings_secrets::remembered_passphrase(),
            SecretKind::KeyPassphrase,
        ),
        (
            t::settings_secrets::remembered_sudo(),
            SecretKind::SudoPassword,
        ),
        (t::settings_secrets::remembered_su(), SecretKind::SuPassword),
        (
            t::settings_secrets::remembered_rdp(),
            SecretKind::RdpPassword,
        ),
    ] {
        let list: Vec<&SecretEntry> = all.iter().filter(|e| e.kind() == kind).collect();
        widgets::sub_title(ui, &title);
        if list.is_empty() {
            widgets::description(ui, &t::settings_secrets::nothing_remembered());
        }
        for e in list {
            remembered_row(ui, cx, state, &store, e, &ctx);
        }
    }
}

/// The "new secret" button and its form.
fn new_form(
    ui: &mut egui::Ui,
    cx: &mut Cx<'_>,
    state: &mut State,
    store: &Arc<dyn SecretStore>,
    all: &[SecretEntry],
    ctx: &egui::Context,
) {
    if !matches!(state.mode, Some(Mode::New { .. })) {
        if ui
            .add(widgets::icon_button(
                ui,
                "plus",
                &t::settings_secrets::new_secret_button(),
            ))
            .clicked()
        {
            state.forget_inputs(ctx);
            cx.clear_error(ROW);
            state.mode = Some(Mode::New {
                name: String::new(),
                v1: secret_buffer(),
                v2: secret_buffer(),
            });
        }
        ui.add_space(6.0);
        return;
    }
    let mut submit = false;
    let mut cancel = false;
    widgets::row_frame(ui, |ui| {
        ui.label_rich(widgets::item_title(&t::settings_secrets::new_secret()));
        if let Some(Mode::New { name, v1, v2 }) = &mut state.mode {
            ui.horizontal(|ui| {
                ui.label_t(t::settings_secrets::field_name());
                ui.add(crate::inputs::Field::auto(hint_text(
                    egui::TextEdit::singleline(name)
                        .desired_width(widgets::fit(ui, widgets::WIDE_W)),
                    t::settings_secrets::name_hint(),
                )));
            });
            submit |= value_fields(ui, state.place, v1, v2);
        }
        ui.horizontal(|ui| {
            submit |= ui.button_t(t::settings_secrets::create()).clicked();
            cancel |= ui.button_t(t::settings_secrets::cancel()).clicked();
        });
    });
    if cancel {
        state.forget_inputs(ctx);
        cx.clear_error(ROW);
    } else if submit && let Some(Mode::New { name, v1, v2 }) = &state.mode {
        let result = check_new(name, v1, v2, all).and_then(|key| {
            store
                .set(&key, v1, &named_description())
                .map_err(|e| crate::conntext::secret_error_text(&e))
        });
        match result {
            Ok(()) => {
                cx.clear_error(ROW);
                finished(cx, state, ctx);
            }
            Err(msg) => cx.set_error(ROW, msg),
        }
    }
}

/// The two masked fields for a value; `true` if Enter was pressed in the second one.
fn value_fields(
    ui: &mut egui::Ui,
    place: u64,
    v1: &mut Zeroizing<String>,
    v2: &mut Zeroizing<String>,
) -> bool {
    ui.horizontal(|ui| {
        ui.label_t(t::settings_secrets::field_value());
        ui.add(
            crate::inputs::Field::new(
                pw_id(place, 1),
                egui::TextEdit::singleline(&mut **v1)
                    .desired_width(widgets::fit(ui, widgets::WIDE_W)),
            )
            .password(),
        );
    });
    let mut enter = false;
    ui.horizontal(|ui| {
        ui.label_t(t::settings_secrets::field_value_again());
        let r = ui.add(
            crate::inputs::Field::new(
                pw_id(place, 2),
                egui::TextEdit::singleline(&mut **v2)
                    .desired_width(widgets::fit(ui, widgets::WIDE_W)),
            )
            .password(),
        );
        enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    });
    enter
}

/// Text of the chip that says where the secret lives.
fn store_label() -> Text {
    if cfg!(windows) {
        t::settings_secrets::store_windows()
    } else {
        t::settings_secrets::store_system()
    }
}

/// After a change of the store: forget forms and inputs, refresh the lists.
fn finished(cx: &mut Cx<'_>, state: &mut State, ctx: &egui::Context) {
    state.forget_inputs(ctx);
    state.stale = true;
    cx.secrets.invalidate();
}

fn named_row(
    ui: &mut egui::Ui,
    cx: &mut Cx<'_>,
    state: &mut State,
    store: &Arc<dyn SecretStore>,
    entry: &SecretEntry,
    name: &str,
    ctx: &egui::Context,
) {
    let key = &entry.key;
    let users = users_of(cx.config, name);
    let mut change = false;
    let mut rename = false;
    let mut delete = false;
    widgets::row_frame(ui, |ui| {
        widgets::split_row(
            ui,
            520.0,
            |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label_rich(widgets::item_title(&Text::data(name)));
                    style::chip(ui, &store_label(), Tone::Neutral);
                });
            },
            |ui| {
                delete = ui
                    .add(widgets::icon_button(
                        ui,
                        "trash",
                        &t::settings_secrets::delete(),
                    ))
                    .clicked();
                rename = ui
                    .add(widgets::icon_button(
                        ui,
                        "pen",
                        &t::settings_secrets::rename(),
                    ))
                    .clicked();
                change = ui
                    .add(widgets::icon_button(
                        ui,
                        "key",
                        &t::settings_secrets::change_value(),
                    ))
                    .clicked();
            },
        );
        if users.is_empty() {
            widgets::detail(ui, &t::settings_secrets::unused());
        } else {
            widgets::detail(ui, &t::settings_secrets::used_by(join_texts(&users)));
        }

        let mut submit = false;
        let mut cancel = false;
        match &mut state.mode {
            Some(Mode::Change { name: n, v1, v2 }) if n == name => {
                ui.add_space(4.0);
                submit |= value_fields(ui, state.place, v1, v2);
                ui.horizontal(|ui| {
                    submit |= ui.button_t(t::settings_secrets::save_value()).clicked();
                    cancel |= ui.button_t(t::settings_secrets::cancel()).clicked();
                });
            }
            Some(Mode::Rename { from, to }) if from == name => {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label_t(t::settings_secrets::new_name());
                    let r = ui.add(crate::inputs::Field::auto(
                        egui::TextEdit::singleline(to)
                            .desired_width(widgets::fit(ui, widgets::WIDE_W)),
                    ));
                    submit |= r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                });
                ui.horizontal(|ui| {
                    submit |= ui.button_t(t::settings_secrets::do_rename()).clicked();
                    cancel |= ui.button_t(t::settings_secrets::cancel()).clicked();
                });
            }
            _ => {}
        }
        let mut answer = None;
        match &state.confirm {
            Some(Confirm::Delete(k)) if k == key => {
                ui.add_space(4.0);
                widgets::warn_line(ui, &delete_question(&users));
                answer = confirm_buttons(ui, &t::settings_secrets::yes_delete());
            }
            Some(Confirm::Rename { from, to, users: u }) if from == name => {
                ui.add_space(4.0);
                widgets::warn_line(
                    ui,
                    &t::settings_secrets::rename_question(from, to, u.join(", ")),
                );
                answer = confirm_buttons(ui, &t::settings_secrets::yes_rename());
            }
            _ => {}
        }

        // Reactions (after drawing).
        if cancel || answer == Some(false) {
            state.forget_inputs(ctx);
            cx.clear_error(ROW);
        }
        if submit {
            match state.mode.take() {
                Some(Mode::Change { name: n, v1, v2 }) => match check_value(&v1, &v2) {
                    Ok(()) => match store.set(key, &v1, &entry.description) {
                        Ok(()) => {
                            cx.clear_error(ROW);
                            finished(cx, state, ctx);
                        }
                        Err(e) => {
                            cx.set_error(ROW, crate::conntext::secret_error_text(&e));
                            state.mode = Some(Mode::Change { name: n, v1, v2 });
                        }
                    },
                    Err(msg) => {
                        cx.set_error(ROW, msg);
                        state.mode = Some(Mode::Change { name: n, v1, v2 });
                    }
                },
                Some(Mode::Rename { from, to }) => {
                    request_rename(cx, state, store, ctx, &from, &to);
                }
                other => state.mode = other,
            }
        }
        if answer == Some(true) {
            match state.confirm.take() {
                Some(Confirm::Delete(k)) => match store.delete(&k) {
                    Ok(()) => {
                        cx.clear_error(ROW);
                        finished(cx, state, ctx);
                    }
                    Err(e) => cx.set_error(ROW, crate::conntext::secret_error_text(&e)),
                },
                Some(Confirm::Rename { from, to, .. }) => {
                    run_rename(cx, state, store, ctx, &from, &to);
                }
                None => {}
            }
        }
    });
    if change {
        state.forget_inputs(ctx);
        cx.clear_error(ROW);
        state.mode = Some(Mode::Change {
            name: name.to_owned(),
            v1: secret_buffer(),
            v2: secret_buffer(),
        });
    }
    if rename {
        state.forget_inputs(ctx);
        cx.clear_error(ROW);
        state.mode = Some(Mode::Rename {
            from: name.to_owned(),
            to: name.to_owned(),
        });
    }
    if delete {
        state.forget_inputs(ctx);
        cx.clear_error(ROW);
        state.confirm = Some(Confirm::Delete(key.clone()));
    }
}

fn delete_question(users: &[Text]) -> Text {
    if users.is_empty() {
        t::settings_secrets::delete_question()
    } else {
        t::settings_secrets::delete_question_used(join_texts(users))
    }
}

/// "Yes" / "Cancel" buttons: `Some(true)` = yes, `Some(false)` = cancel.
fn confirm_buttons(ui: &mut egui::Ui, yes: &Text) -> Option<bool> {
    let mut answer = None;
    ui.horizontal(|ui| {
        if ui.button_t(yes).clicked() {
            answer = Some(true);
        }
        if ui.button_t(t::settings_secrets::cancel()).clicked() {
            answer = Some(false);
        }
    });
    answer
}

/// Renaming was entered: check it, ask if connections use the name, else do it.
fn request_rename(
    cx: &mut Cx<'_>,
    state: &mut State,
    store: &Arc<dyn SecretStore>,
    ctx: &egui::Context,
    from: &str,
    to: &str,
) {
    let to = to.trim();
    if let Err(e) = validate_name(to) {
        cx.set_error(ROW, crate::conntext::secret_error_text(&e));
        state.mode = Some(Mode::Rename {
            from: from.to_owned(),
            to: to.to_owned(),
        });
        return;
    }
    if to == from {
        state.forget_inputs(ctx);
        return;
    }
    let own = &cx.config.connections.own;
    let users = rename_refs(&own.ssh, &own.rdp, from, to).names();
    if users.is_empty() {
        run_rename(cx, state, store, ctx, from, to);
    } else {
        state.confirm = Some(Confirm::Rename {
            from: from.to_owned(),
            to: to.to_owned(),
            users,
        });
    }
}

/// Renames in the store, then the references in `connections.toml` (undone if that fails).
fn run_rename(
    cx: &mut Cx<'_>,
    state: &mut State,
    store: &Arc<dyn SecretStore>,
    ctx: &egui::Context,
    from: &str,
    to: &str,
) {
    if let Err(e) = store.rename(from, to) {
        // A failed rename may have left a copy: show the real state.
        state.stale = true;
        cx.secrets.invalidate();
        cx.set_error(ROW, crate::conntext::secret_error_text(&e));
        state.mode = Some(Mode::Rename {
            from: from.to_owned(),
            to: to.to_owned(),
        });
        return;
    }
    let own = &cx.config.connections.own;
    let updates = rename_refs(&own.ssh, &own.rdp, from, to);
    let ok = updates.is_empty()
        || cx.write(ROW, |paths| {
            for u in updates.ssh {
                upsert_ssh(paths, u)?;
            }
            for u in updates.rdp {
                upsert_rdp(paths, u)?;
            }
            Ok(())
        });
    if ok {
        cx.clear_error(ROW);
        finished(cx, state, ctx);
    } else {
        // The references could not be changed: keep everything consistent.
        let _ = store.rename(to, from);
        state.stale = true;
        cx.secrets.invalidate();
    }
}

/// A password or passphrase remembered by the login dialog: delete only.
fn remembered_row(
    ui: &mut egui::Ui,
    cx: &mut Cx<'_>,
    state: &mut State,
    store: &Arc<dyn SecretStore>,
    entry: &SecretEntry,
    ctx: &egui::Context,
) {
    let (label, hint) = match &entry.key {
        SecretKey::SshPassword { user, host, port } => (
            Text::data(format!("{user}@{host}:{port}")),
            t::settings_secrets::hint_ssh(),
        ),
        SecretKey::KeyPassphrase { path } => (
            Text::data(path.clone()),
            t::settings_secrets::hint_passphrase(),
        ),
        SecretKey::SudoPassword { login, host, port } => (
            t::settings_secrets::sudo_label(host, login, port),
            t::settings_secrets::hint_sudo(),
        ),
        SecretKey::SuPassword {
            target,
            host,
            port,
            login,
        } => (
            t::settings_secrets::su_label(host, login, port, target),
            t::settings_secrets::hint_su(),
        ),
        SecretKey::RdpPassword { name } => rdp_label(name, &cx.config.connections.own.rdp),
        SecretKey::Named(_) => return,
    };
    let mut delete = false;
    let mut answer = None;
    widgets::row_frame(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label_rich(widgets::item_title(&label));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                delete = ui
                    .add(widgets::icon_button(
                        ui,
                        "trash",
                        &t::settings_secrets::delete(),
                    ))
                    .clicked();
            });
        });
        widgets::description(ui, &hint);
        if matches!(&state.confirm, Some(Confirm::Delete(k)) if *k == entry.key) {
            widgets::warn_line(ui, &t::settings_secrets::forget_question());
            answer = confirm_buttons(ui, &t::settings_secrets::yes_delete());
        }
    });
    if delete {
        state.forget_inputs(ctx);
        cx.clear_error(ROW);
        state.confirm = Some(Confirm::Delete(entry.key.clone()));
    }
    match answer {
        Some(true) => match store.delete(&entry.key) {
            Ok(()) => {
                cx.clear_error(ROW);
                finished(cx, state, ctx);
            }
            Err(e) => cx.set_error(ROW, crate::conntext::secret_error_text(&e)),
        },
        Some(false) => state.forget_inputs(ctx),
        None => {}
    }
}

/// Row title and hint of a remembered RDP password: who it is for (`DOMAIN\user@host:port`) and the
/// connection name, taken from the `[[rdp]]` entry; without the entry only the name.
fn rdp_label(name: &str, rdp: &[OwnRdp]) -> (Text, Text) {
    let Some(entry) = rdp.iter().find(|e| e.name == name) else {
        return (
            t::settings_secrets::rdp_label_missing(name),
            t::settings_secrets::hint_rdp_missing(),
        );
    };
    let host = entry
        .host
        .as_deref()
        .filter(|h| !h.is_empty())
        .unwrap_or(name);
    let mut who = String::new();
    if let Some(user) = entry.user.as_deref().filter(|u| !u.is_empty()) {
        if let Some(domain) = entry.domain.as_deref().filter(|d| !d.is_empty()) {
            who.push_str(domain);
            who.push('\\');
        }
        who.push_str(user);
        who.push('@');
    }
    (
        t::settings_secrets::rdp_label(
            name,
            Text::data(format!("{who}{host}:{}", entry.port_or_default())),
        ),
        t::settings_secrets::hint_rdp(),
    )
}

pub(crate) fn search_items(config: &Config) -> Vec<SearchItem> {
    // Remembered RDP passwords are found by user and host of the connections, too.
    let mut rdp_words = String::from(" rdp");
    for e in &config.connections.own.rdp {
        for w in [
            Some(&e.name),
            e.host.as_ref(),
            e.user.as_ref(),
            e.domain.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            rdp_words.push(' ');
            rdp_words.push_str(w);
        }
    }
    vec![
        SearchItem::link(
            SectionId::Secrets,
            t::settings_secrets::search_title(),
            t::settings_secrets::search_desc(),
            "secrets secret geheimnis passwort password passphrase credentials \
             anmeldeinformationen kennwort",
        ),
        SearchItem::link(
            SectionId::Secrets,
            t::settings_secrets::search_forget_title(),
            t::settings_secrets::search_forget_desc(),
            &format!("remembered forget delete gemerkt vergessen password passwort{rdp_words}"),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ssh(name: &str, pw: Option<&str>, pp: Option<&str>) -> OwnSsh {
        OwnSsh {
            name: name.into(),
            password_secret: pw.map(Into::into),
            passphrase_secret: pp.map(Into::into),
            ..OwnSsh::default()
        }
    }

    #[test]
    fn rename_refs_changes_only_users() {
        let own = vec![
            ssh("a", Some("Prod"), None),
            ssh("b", None, Some("prod")),
            ssh("c", Some("other"), None),
            ssh("d", None, None),
        ];
        let r = rename_refs(&own, &[], "Prod", "Live").ssh;
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].name, "a");
        assert_eq!(r[0].password_secret.as_deref(), Some("Live"));
        assert_eq!(r[1].passphrase_secret.as_deref(), Some("Live"));
        assert!(rename_refs(&own, &[], "none", "x").is_empty());
    }

    fn rdp_with(name: &str, pw: Option<&str>) -> OwnRdp {
        OwnRdp {
            name: name.into(),
            password_secret: pw.map(Into::into),
            ..OwnRdp::default()
        }
    }

    #[test]
    fn rdp_connections_use_and_follow_a_renamed_secret() {
        let ssh_list = vec![ssh("a", Some("Prod"), None)];
        let rdp_list = vec![
            rdp_with("pc", Some("prod")),
            rdp_with("other", Some("x")),
            rdp_with("none", None),
        ];
        let r = rename_refs(&ssh_list, &rdp_list, "Prod", "Live");
        assert_eq!(r.ssh.len(), 1);
        assert_eq!(r.rdp.len(), 1);
        assert_eq!(r.rdp[0].name, "pc");
        assert_eq!(r.rdp[0].password_secret.as_deref(), Some("Live"));
        assert_eq!(r.names(), ["a", "pc"]);

        let mut config = Config::defaults(&tangram_config::Paths::in_home(std::env::temp_dir()));
        config.connections.own.ssh = ssh_list;
        config.connections.own.rdp = rdp_list;
        let users = users_of(&config, "Prod");
        let shown = |lang| {
            tangram_i18n::with_language(lang, || {
                users.iter().map(Text::resolve).collect::<Vec<_>>()
            })
        };
        assert_eq!(
            shown(tangram_i18n::Lang::De),
            ["a (Passwort)", "pc (RDP-Passwort)"]
        );
        assert_eq!(
            shown(tangram_i18n::Lang::En),
            ["a (password)", "pc (RDP password)"]
        );
        let q = tangram_i18n::with_language(tangram_i18n::Lang::En, || {
            delete_question(&users).resolve()
        });
        assert!(q.contains("pc (RDP password)"), "{q}");
        assert!(users_of(&config, "nobody").is_empty());
    }

    #[test]
    fn new_secret_is_checked() {
        let existing = vec![SecretEntry {
            key: SecretKey::Named("Prod".into()),
            description: String::new(),
            modified: None,
        }];
        assert!(check_new("", "x", "x", &existing).is_err());
        assert!(check_new("prod", "x", "x", &existing).is_err(), "case");
        assert!(check_new("new", "", "", &existing).is_err());
        assert!(check_new("new", "a", "b", &existing).is_err());
        assert!(matches!(
            check_new("new", "a", "a", &existing),
            Ok(SecretKey::Named(n)) if n == "new"
        ));
    }

    fn rdp(name: &str, host: Option<&str>, user: Option<&str>, domain: Option<&str>) -> OwnRdp {
        OwnRdp {
            name: name.into(),
            host: host.map(Into::into),
            user: user.map(Into::into),
            domain: domain.map(Into::into),
            ..OwnRdp::default()
        }
    }

    #[test]
    fn rdp_label_shows_user_target_and_name() {
        let list = [
            rdp("pc", Some("10.0.0.5"), Some("ich"), None),
            rdp("dom", Some("srv"), Some("ich"), Some("CORP")),
            rdp("anon", None, None, None),
        ];
        let shown = |name| {
            tangram_i18n::with_language(tangram_i18n::Lang::En, || {
                rdp_label(name, &list).0.resolve()
            })
        };
        assert_eq!(shown("pc"), "ich@10.0.0.5:3389 (RDP connection pc)");
        assert_eq!(shown("dom"), "CORP\\ich@srv:3389 (RDP connection dom)");
        assert_eq!(shown("anon"), "anon:3389 (RDP connection anon)");
    }

    #[test]
    fn rdp_label_without_connection_shows_the_name() {
        let label = tangram_i18n::with_language(tangram_i18n::Lang::De, || {
            rdp_label("weg", &[]).0.resolve()
        });
        assert!(label.contains("weg") && label.contains("nicht mehr vorhanden"));
    }

    #[test]
    fn messages_never_contain_the_value() {
        let msg = check_value("hunter2", "hunter3").unwrap_err().resolve();
        assert!(!msg.contains("hunter"));
    }
}
