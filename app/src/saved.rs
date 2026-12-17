//! Saved workspaces and tabs: "Workspace speichern unter …" keeps all tabs of the active window (with the
//! blocks undocked from them) under a name, loading opens them in a new window; "Tab speichern unter …"
//! keeps the blocks shown in one tab (not those undocked from it), loading adds it as a new tab to the
//! active window. The lists to load from are in the
//! app menu (☰); a dialog renames, overwrites and deletes entries (each with a question).
//!
//! What is saved is a part of the session (`tangram_layout::Session::export_window` / `export_tab`),
//! stored by `tangram_state::SavedStore` in the config folder (portable mode included); no terminal
//! content. Loaded blocks start like restored ones, except that SSH and WSL terminals and blocks showing
//! a remote machine connect only after a click or Enter ("Verbinden"); local shells start at once. A
//! connection that no longer exists shows the known hint in its block right away.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

use eframe::egui::{self, Id, Rect, vec2};
use tangram_i18n::{Text, t};
use tangram_i18n_egui::{ResponseText, UiText};
use tangram_layout::{BlockId, BlockSpec, Connection, Session, TabId, TabKind, WindowId};
use tangram_state::{SavedError, SavedKind, SavedStore};

use crate::app::{NoticeSource, TangramApp};
use crate::block::{BlockKind, BlockView};
use crate::menu::{DisabledReason, MenuCmd, MenuRow};
use crate::render::Metrics;

/// How long "gespeichert" stays.
const BRIEF: Duration = Duration::from_secs(4);
/// Offset of a loaded workspace's window from the active one (like a new window).
const CASCADE: f32 = 28.0;
/// Width the buttons of a row of the list need (points, roughly; the name gets the rest).
const NAME_GAP: f32 = 330.0;
/// Frames a new name field asks for the keyboard focus ([`SaveDialog::focus_frames`]).
const FOCUS_FRAMES: u8 = 3;

/// The saved entries and the loaded blocks that wait to connect (app-wide).
pub(crate) struct Saved {
    pub store: SavedStore,
    /// Blocks of a loaded workspace or tab whose connection waits for a click or Enter; taken out when
    /// the block is started.
    pub defer: HashSet<BlockId>,
    /// Set while the view of such a block is made: its remote source does not connect.
    pub no_connect: bool,
    /// The restored text of such a block (`window.connect_on_start` off), shown above the shell once it connects.
    pub held_history: HashMap<BlockId, tangram_term::History>,
    /// Restored blocks that wait like loaded ones (`window.connect_on_start` off): when they start, they stay
    /// restored blocks (no question "durable session?").
    pub held_restored: HashSet<BlockId>,
    /// Set while such a block is started.
    pub start_restored: bool,
}

impl Saved {
    /// Reads the lists of the config folder.
    pub fn open(config_dir: &Path) -> Self {
        Self {
            store: SavedStore::open(config_dir),
            defer: HashSet::new(),
            no_connect: false,
            held_history: HashMap::new(),
            held_restored: HashSet::new(),
            start_restored: false,
        }
    }

    /// The notice about saved files that could not be read (shown once at start).
    pub fn unreadable_notice(&self) -> Option<Text> {
        let bad = self.store.unreadable();
        if bad.is_empty() {
            return None;
        }
        let files: Vec<String> = bad
            .iter()
            .map(|u| {
                u.file
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            })
            .collect();
        Some(t::saved::skipped(bad.len(), files.join(", ")))
    }
}

/// What the app menu asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SavedCmd {
    SaveWorkspace,
    SaveTab,
    /// Load entry number `n` of the list of that kind (as listed when the menu opened).
    Load(SavedKind, u16),
    Manage,
}

/// What is saved: a window (workspace) or a tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Target {
    Window(WindowId),
    Tab(TabId),
}

impl Target {
    fn kind(self) -> SavedKind {
        match self {
            Self::Window(_) => SavedKind::Workspace,
            Self::Tab(_) => SavedKind::Tab,
        }
    }

    /// The part of `session` to save (`None`: nothing that can be saved).
    fn export(self, session: &Session) -> Option<Session> {
        match self {
            Self::Window(w) => session.export_window(w),
            Self::Tab(tab) => session.export_tab(tab),
        }
    }
}

/// The dialogs of one window.
#[derive(Default)]
pub(crate) struct SavedUi {
    save: Option<SaveDialog>,
    manage: Option<Manage>,
    ask: Option<Ask>,
}

impl SavedUi {
    /// A dialog is open (it takes the keyboard and the mouse of the window).
    pub fn is_open(&self) -> bool {
        self.save.is_some() || self.manage.is_some() || self.ask.is_some()
    }
}

/// "… speichern unter": the name.
struct SaveDialog {
    target: Target,
    name: String,
    /// Frames in which the name field still asks for the keyboard focus: the click that chose the menu
    /// entry ends in the frame the dialog opens and would take the focus away again.
    focus_frames: u8,
    /// Drawn once (the Enter that chose the menu entry must not save).
    seen: bool,
    error: Option<Text>,
}

/// The list of all entries.
#[derive(Default)]
struct Manage {
    rename: Option<Renaming>,
    seen: bool,
}

struct Renaming {
    kind: SavedKind,
    old: String,
    text: String,
    focused: bool,
}

/// A question before something is replaced or deleted.
struct Ask {
    what: AskWhat,
    /// Button under the keyboard cursor (the last one cancels).
    cursor: usize,
    seen: bool,
}

enum AskWhat {
    /// Save `target` as `name`, which exists. `existing`: from the list ("mit … überschreiben?"),
    /// else the typed name was taken ("Es gibt schon …").
    Overwrite {
        target: Target,
        name: String,
        existing: bool,
    },
    Delete {
        kind: SavedKind,
        name: String,
    },
    /// Rename `old` to `new`, which exists.
    RenameOnto {
        kind: SavedKind,
        old: String,
        new: String,
    },
}

/// What a dialog asks the app to do after painting.
enum Act {
    Save(Target, String),
    Load(SavedKind, String),
    Rename(SavedKind, String, String),
    Delete(SavedKind, String),
}

/// Whether a loaded block waits for a click or Enter before it connects: SSH and WSL terminals (an SSH
/// connection that does not resolve shows its hint at once instead) and blocks showing a remote machine.
/// RDP blocks always wait for "Verbinden" after loading (`rdp.rs`).
pub(crate) fn waits_for_click(spec: &BlockSpec, resolves: impl Fn(&str) -> bool) -> bool {
    match spec {
        BlockSpec::Terminal { connection, .. } => match connection {
            Connection::Local => false,
            Connection::Wsl { .. } => true,
            Connection::Ssh { name } => resolves(name),
        },
        other => other.source().is_some_and(|s| !s.is_local()),
    }
}

/// Whether a restored block waits for a click or Enter with `window.connect_on_start` off: like a loaded one
/// ([`waits_for_click`]), but WSL starts as usual, and a restored command block waits for Enter anyway.
pub(crate) fn waits_at_start(spec: &BlockSpec, resolves: impl Fn(&str) -> bool) -> bool {
    match spec {
        BlockSpec::Terminal { run: Some(_), .. }
        | BlockSpec::Terminal {
            connection: Connection::Wsl { .. },
            ..
        } => false,
        other => waits_for_click(other, resolves),
    }
}

impl TangramApp {
    /// Program start with `window.connect_on_start` off: the restored SSH blocks (terminal, durable session) and
    /// blocks showing a remote machine wait for a click or Enter; no connection is made before.
    pub(crate) fn hold_restored_connections(&mut self) {
        let held: Vec<BlockId> = self
            .session
            .blocks
            .iter()
            .filter(|(_, s)| waits_at_start(s, |n| self.config.connections.resolve_ssh(n).is_ok()))
            .map(|(id, _)| *id)
            .collect();
        self.saved.defer.extend(held.iter().copied());
        self.saved.held_restored.extend(held);
    }

    /// The entries of the app menu for saving and loading, put in front of "Einstellungen".
    pub(crate) fn add_saved_rows(&self, rows: &mut Vec<MenuRow>) {
        let plain = |icon, label, cmd| MenuRow {
            label: Some(label),
            icon,
            shortcut: String::new(),
            cmd: Some(MenuCmd::Saved(cmd)),
        };
        let mut own = vec![plain(
            "floppy-disk",
            t::saved::save_workspace(),
            SavedCmd::SaveWorkspace,
        )];
        let settings_active = self.tab().is_some_and(|t| t.kind == TabKind::Settings);
        own.push(if settings_active {
            MenuRow::disabled(
                t::saved::save_tab(),
                "floppy-disk",
                DisabledReason::SettingsTabNotSaved,
            )
        } else {
            plain("floppy-disk", t::saved::save_tab(), SavedCmd::SaveTab)
        });
        let store = &self.saved.store;
        for (kind, heading, icon) in [
            (
                SavedKind::Workspace,
                t::saved::workspaces(),
                "window-restore",
            ),
            (SavedKind::Tab, t::saved::tabs(), "folder"),
        ] {
            let list = store.list(kind);
            if list.is_empty() {
                continue;
            }
            own.push(MenuRow::heading(heading));
            for (i, e) in list.iter().enumerate().take(usize::from(u16::MAX)) {
                own.push(plain(
                    icon,
                    Text::data(&e.name),
                    SavedCmd::Load(kind, i as u16),
                ));
            }
        }
        if !store.list(SavedKind::Workspace).is_empty() || !store.list(SavedKind::Tab).is_empty() {
            own.push(plain("pen-to-square", t::saved::manage(), SavedCmd::Manage));
        }
        own.push(MenuRow::sep());
        let at = rows
            .iter()
            .position(|r| r.cmd == Some(MenuCmd::Action("app:settings")))
            .unwrap_or(rows.len());
        rows.splice(at..at, own);
    }

    /// Runs an entry of the app menu.
    pub(crate) fn run_saved(&mut self, cmd: SavedCmd, area: Rect, m: &Metrics, ppp: f32) {
        match cmd {
            SavedCmd::SaveWorkspace => self.open_save_dialog(Target::Window(self.win.id), ""),
            SavedCmd::SaveTab => {
                if let Some(active) = self.tab_id() {
                    self.save_tab_dialog(active);
                }
            }
            SavedCmd::Load(kind, n) => {
                let name = self
                    .saved
                    .store
                    .list(kind)
                    .get(usize::from(n))
                    .map(|e| e.name.clone());
                if let Some(name) = name {
                    self.load_saved(kind, &name, area, m, ppp);
                }
            }
            SavedCmd::Manage => self.win.saved.manage = Some(Manage::default()),
        }
    }

    /// Opens "Tab speichern unter …" for tab `id` (the active tab from the menu, the clicked tab from
    /// its context menu).
    pub(crate) fn save_tab_dialog(&mut self, id: TabId) {
        let found = savable_tab(self.session.tab(id));
        if let Some((id, name)) = found {
            self.open_save_dialog(Target::Tab(id), &name);
        }
    }

    fn open_save_dialog(&mut self, target: Target, name: &str) {
        self.win.saved.save = Some(SaveDialog {
            target,
            name: name.to_owned(),
            focus_frames: FOCUS_FRAMES,
            seen: false,
            error: None,
        });
    }

    /// Saves `target` as `name` (replacing an entry of that name).
    fn save_target(&mut self, target: Target, name: &str) {
        let kind = target.kind();
        let Some(part) = target.export(&self.session) else {
            self.notify(NoticeSource::State, true, t::saved::nothing_to_save());
            return;
        };
        match self.saved.store.save(kind, name, &part) {
            Ok(()) => {
                let text = match kind {
                    SavedKind::Workspace => t::saved::saved_workspace(name.trim()),
                    SavedKind::Tab => t::saved::saved_tab(name.trim()),
                };
                self.notify_brief(NoticeSource::State, text, BRIEF);
            }
            Err(e) => self.notify(NoticeSource::State, true, saved_error_text(&e)),
        }
    }

    /// Loads entry `name`: a workspace into a new window, a tab into the window being drawn.
    pub(crate) fn load_saved(
        &mut self,
        kind: SavedKind,
        name: &str,
        area: Rect,
        m: &Metrics,
        ppp: f32,
    ) {
        let loaded = match self.saved.store.load(kind, name) {
            Ok(l) => l,
            Err(e) => {
                self.notify(NoticeSource::State, true, saved_error_text(&e));
                return;
            }
        };
        if loaded.newer {
            self.notify(NoticeSource::State, false, t::saved::newer(name));
        }
        let ok = match kind {
            SavedKind::Workspace => self.open_workspace(&loaded.session),
            SavedKind::Tab => self.open_saved_tab(&loaded.session, area, m, ppp),
        };
        if !ok {
            self.notify(NoticeSource::State, true, t::saved::empty(name));
        }
        (self.waker)();
    }

    /// Marks the new blocks whose connection waits for a click.
    fn defer_connects(&mut self, blocks: &[BlockId]) {
        for b in blocks {
            let waits = self.session.spec(*b).is_some_and(|s| {
                waits_for_click(s, |n| self.config.connections.resolve_ssh(n).is_ok())
            });
            if waits {
                self.saved.defer.insert(*b);
            }
        }
    }

    /// A loaded workspace: its window opens beside the active one with the saved size; its undocked
    /// blocks keep their place relative to it.
    fn open_workspace(&mut self, part: &Session) -> bool {
        let imported = self.session.import_windows(part);
        if imported.windows.is_empty() && imported.detached.is_empty() {
            return false;
        }
        self.defer_connects(&imported.blocks);
        let s = &self.config.settings.window;
        let default_size = vec2(s.width as f32, s.height as f32);
        // Like "Neues Fenster": slightly offset from the window it was loaded in.
        let cascade = self.win.placed().map(|r| r.min + vec2(CASCADE, CASCADE));
        let mut shift = None;
        for wid in imported.windows.clone() {
            let bounds = self.session.window(wid).and_then(|w| w.bounds);
            let (size, _, maximized) =
                crate::persist::window_placement(bounds.as_ref(), default_size, |_| false);
            if let (Some(c), Some(b)) = (cascade, bounds) {
                shift.get_or_insert(c - egui::pos2(b.x, b.y));
            }
            self.show_session_window(wid, size, cascade, maximized, |_| None);
        }
        for wid in imported.detached.clone() {
            self.show_loaded_detached(wid, shift, default_size);
        }
        true
    }

    /// A loaded tab: added to the window being drawn and activated. "Save tab" keeps no undocked blocks,
    /// but a hand-made file may: they open as before.
    fn open_saved_tab(&mut self, part: &Session, area: Rect, m: &Metrics, ppp: f32) -> bool {
        let wid = self.win.id;
        let Ok(imported) = self.session.import_tab(wid, part, true) else {
            return false;
        };
        self.defer_connects(&imported.blocks);
        let docked: Vec<BlockId> = imported
            .tab
            .and_then(|t| self.session.tab(t))
            .map(|t| t.blocks())
            .unwrap_or_default();
        for b in docked {
            let size = self.size_of_block(b, area, m, ppp);
            self.spawn_block_with(b, size, None, tangram_ssh::PromptPolicy::NoPrompts);
        }
        let s = &self.config.settings.window;
        let default_size = vec2(s.width as f32, s.height as f32);
        for d in imported.detached.clone() {
            self.show_loaded_detached(d, None, default_size);
        }
        self.win.scroll_to_active = true;
        true
    }

    /// Shows a loaded undocked block at its saved place, moved by `shift` (the move of its main window).
    fn show_loaded_detached(
        &mut self,
        wid: WindowId,
        shift: Option<egui::Vec2>,
        default_size: egui::Vec2,
    ) {
        let mut bounds = self.session.window(wid).and_then(|w| w.bounds);
        if let (Some(b), Some(d)) = (bounds.as_mut(), shift) {
            b.x += d.x;
            b.y += d.y;
        }
        let (size, pos, maximized) = crate::persist::window_placement(
            bounds.as_ref(),
            default_size,
            crate::persist::point_on_screen,
        );
        self.show_session_window(wid, size, pos, maximized, |_| None);
    }

    /// The view of a loaded block that waits for a click or Enter before it connects (`None`: not such a
    /// block; it starts as usual).
    pub(crate) fn waiting_to_connect(&self, id: BlockId) -> Option<BlockView> {
        let BlockSpec::Terminal {
            connection, run, ..
        } = self.session.spec(id)?
        else {
            return None;
        };
        let titled = run.as_ref().filter(|r| !r.title.is_empty());
        match connection {
            Connection::Local => None,
            Connection::Wsl { distro } => Some(BlockView::waits_to_connect(
                titled.map_or_else(|| crate::remote::wsl_label(distro), |r| r.title.clone()),
                BlockKind::Wsl,
            )),
            Connection::Ssh { name } => Some(BlockView::waits_to_connect(
                titled.map_or_else(|| crate::remote::ssh_label(name), |r| r.title.clone()),
                BlockKind::Ssh,
            )),
        }
    }

    // ----- dialogs ------------------------------------------------------------------------------

    /// Draws the open dialogs of this window and runs what they ask for.
    pub(crate) fn saved_dialogs(&mut self, ctx: &egui::Context, area: Rect, m: &Metrics, ppp: f32) {
        if !self.win.saved.is_open() {
            return;
        }
        let mut acts = Vec::new();
        // The question lies over the list.
        if self.win.saved.ask.is_some() {
            self.manage_dialog(ctx, &mut acts, false);
            self.ask_dialog(ctx, &mut acts);
        } else if self.win.saved.save.is_some() {
            self.save_dialog(ctx, &mut acts);
        } else {
            self.manage_dialog(ctx, &mut acts, true);
        }
        let changed = !acts.is_empty();
        for act in acts {
            match act {
                Act::Save(target, name) => self.save_target(target, &name),
                Act::Load(kind, name) => self.load_saved(kind, &name, area, m, ppp),
                Act::Rename(kind, old, new) => {
                    if let Err(e) = self.saved.store.rename(kind, &old, &new) {
                        self.notify(NoticeSource::State, true, saved_error_text(&e));
                    }
                }
                Act::Delete(kind, name) => {
                    if let Err(e) = self.saved.store.delete(kind, &name) {
                        self.notify(NoticeSource::State, true, saved_error_text(&e));
                    }
                }
            }
        }
        if changed {
            ctx.request_repaint_of(egui::ViewportId::ROOT);
        }
    }

    /// "… speichern unter": title, what is kept, the name; Enter saves, Esc cancels. A name that exists
    /// asks first.
    fn save_dialog(&mut self, ctx: &egui::Context, acts: &mut Vec<Act>) {
        let wid = self.win.id;
        let tab_name = match self.win.saved.save.as_ref().map(|d| d.target) {
            Some(Target::Tab(tab)) => self.session.tab(tab).map(|t| t.name.clone()),
            _ => None,
        };
        let Some(d) = self.win.saved.save.as_mut() else {
            return;
        };
        let seen = std::mem::replace(&mut d.seen, true);
        let (enter, esc) = ctx.input(|i| {
            (
                i.key_pressed(egui::Key::Enter),
                i.key_pressed(egui::Key::Escape),
            )
        });
        let (title, text) = match d.target {
            Target::Window(_) => (
                t::saved::save_workspace_title(),
                t::saved::save_workspace_text(),
            ),
            Target::Tab(_) => (
                t::saved::save_tab_title(),
                t::saved::save_tab_text(tab_name.unwrap_or_default()),
            ),
        };
        let labels = [t::saved::save(), t::window::cancel()];
        let modal = egui::Modal::new(Id::unique(("saved-save", wid.0))).show(ctx, |ui| {
            ui.set_max_width(480.0);
            ui.add(tangram_i18n_egui::label_styled(&title, |r| {
                r.size(16.0).strong()
            }));
            ui.add_space(6.0);
            ui.add(tangram_i18n_egui::label_styled(&text, |r| r.size(13.0)));
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.label_t(t::saved::name());
                let edit = egui::TextEdit::singleline(&mut d.name).desired_width(300.0);
                let resp = ui.add(crate::inputs::Field::new(
                    Id::unique(("saved-name", wid.0)),
                    edit,
                ));
                if d.focus_frames > 0 {
                    resp.request_focus();
                    d.focus_frames -= 1;
                    ui.ctx().request_repaint_of(egui::ViewportId::ROOT);
                }
            });
            if let Some(e) = &d.error {
                ui.add_space(4.0);
                ui.add(tangram_i18n_egui::label_styled(e, |r| {
                    r.size(13.0)
                        .color(crate::palette::Tok(crate::palette::AppColor::ErrorText).c())
                }));
            }
            ui.add_space(12.0);
            // The keyboard is in the name field: Enter saves, Esc cancels (below).
            let hints = [
                crate::dialog_keys::KeyHint::new(egui::Key::Enter, labels[0].clone()),
                crate::dialog_keys::KeyHint::new(egui::Key::Escape, labels[1].clone()),
            ];
            Self::confirm_buttons_with(ui, &labels, &[], 0, &hints)
        });
        let mut answer = modal.inner;
        if seen && enter {
            answer = answer.or(Some(0));
        }
        if (seen && esc) || modal.backdrop_response.clicked() {
            answer = answer.or(Some(1));
        }
        match answer {
            Some(0) => {
                let name = d.name.trim().to_owned();
                if name.is_empty() {
                    d.error = Some(t::saved::name_empty());
                    d.focus_frames = FOCUS_FRAMES;
                    return;
                }
                let target = d.target;
                self.win.saved.save = None;
                if self.saved.store.find(target.kind(), &name).is_some() {
                    self.win.saved.ask = Some(Ask {
                        what: AskWhat::Overwrite {
                            target,
                            name,
                            existing: false,
                        },
                        cursor: 0,
                        seen: false,
                    });
                } else {
                    acts.push(Act::Save(target, name));
                }
            }
            Some(_) => self.win.saved.save = None,
            None => {}
        }
    }

    /// The list of all entries with "Laden", "Umbenennen", "Überschreiben", "Löschen". `keys`: Esc closes
    /// it (not while a question lies over it).
    fn manage_dialog(&mut self, ctx: &egui::Context, acts: &mut Vec<Act>, keys: bool) {
        let wid = self.win.id;
        let active_tab = self
            .tab()
            .filter(|t| t.kind == TabKind::Blocks)
            .map(|t| t.id);
        let Some(mg) = self.win.saved.manage.as_mut() else {
            return;
        };
        let seen = std::mem::replace(&mut mg.seen, true);
        let (enter, esc) = ctx.input(|i| {
            (
                i.key_pressed(egui::Key::Enter),
                i.key_pressed(egui::Key::Escape),
            )
        });
        let store = &self.saved.store;
        let mut ask = None;
        let mut close = false;
        let mut rename_done = None;
        let mut start_rename = None;
        let screen = ctx.content_rect();
        let modal = egui::Modal::new(Id::unique(("saved-manage", wid.0))).show(ctx, |ui| {
            ui.set_max_width((screen.width() - 60.0).clamp(300.0, 620.0));
            ui.add(tangram_i18n_egui::label_styled(
                t::saved::manage_title(),
                |r| r.size(16.0).strong(),
            ));
            ui.add_space(6.0);
            let empty = store.list(SavedKind::Workspace).is_empty()
                && store.list(SavedKind::Tab).is_empty();
            if empty {
                ui.label_t(t::saved::none());
            }
            let max_h = (screen.height() - 200.0).clamp(80.0, 480.0);
            egui::ScrollArea::vertical()
                .max_height(max_h)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for (kind, heading) in [
                        (SavedKind::Workspace, t::saved::workspaces()),
                        (SavedKind::Tab, t::saved::tabs()),
                    ] {
                        let list = store.list(kind);
                        if list.is_empty() {
                            continue;
                        }
                        ui.add_space(4.0);
                        ui.add(tangram_i18n_egui::label_styled(heading, |r| {
                            r.size(13.0).strong()
                        }));
                        for e in list {
                            let renaming = mg
                                .rename
                                .as_mut()
                                .filter(|r| r.kind == kind && r.old == e.name);
                            ui.horizontal(|ui| {
                                if let Some(r) = renaming {
                                    let edit = egui::TextEdit::singleline(&mut r.text)
                                        .desired_width(260.0);
                                    let resp = ui.add(crate::inputs::Field::new(
                                        Id::unique(("saved-rename", wid.0)),
                                        edit,
                                    ));
                                    if !r.focused {
                                        resp.request_focus();
                                        r.focused = true;
                                    }
                                    let ok = ui.button_t(t::saved::ok()).clicked()
                                        || (resp.lost_focus() && enter);
                                    let cancel = ui.button_t(t::window::cancel()).clicked()
                                        || (resp.lost_focus() && esc);
                                    if ok {
                                        rename_done = Some(Some(r.text.trim().to_owned()));
                                    } else if cancel {
                                        rename_done = Some(None);
                                    }
                                    return;
                                }
                                // The name in the space the buttons leave (long names are cut).
                                let name_w = (ui.available_width() - NAME_GAP).max(120.0);
                                ui.allocate_ui_with_layout(
                                    vec2(name_w, 22.0),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.add(
                                            tangram_i18n_egui::label(Text::data(&e.name))
                                                .truncate(),
                                        )
                                        .on_hover_t(Text::data(&e.name));
                                    },
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui.button_t(t::saved::delete()).clicked() {
                                            ask = Some(AskWhat::Delete {
                                                kind,
                                                name: e.name.clone(),
                                            });
                                        }
                                        let target = match kind {
                                            SavedKind::Workspace => Some(Target::Window(wid)),
                                            SavedKind::Tab => active_tab.map(Target::Tab),
                                        };
                                        let tip = match kind {
                                            SavedKind::Workspace => {
                                                t::saved::replace_workspace_tip()
                                            }
                                            SavedKind::Tab => t::saved::replace_tab_tip(),
                                        };
                                        let over = ui
                                            .add_enabled(
                                                target.is_some(),
                                                tangram_i18n_egui::button(t::saved::overwrite()),
                                            )
                                            .on_hover_t(tip);
                                        if over.clicked()
                                            && let Some(target) = target
                                        {
                                            ask = Some(AskWhat::Overwrite {
                                                target,
                                                name: e.name.clone(),
                                                existing: true,
                                            });
                                        }
                                        if ui.button_t(t::saved::rename()).clicked() {
                                            start_rename = Some(Renaming {
                                                kind,
                                                old: e.name.clone(),
                                                text: e.name.clone(),
                                                focused: false,
                                            });
                                        }
                                        let tip = match kind {
                                            SavedKind::Workspace => t::saved::load_workspace_tip(),
                                            SavedKind::Tab => t::saved::load_tab_tip(),
                                        };
                                        if ui.button_t(t::saved::load()).on_hover_t(tip).clicked() {
                                            acts.push(Act::Load(kind, e.name.clone()));
                                            close = true;
                                        }
                                    },
                                );
                            });
                        }
                    }
                });
            ui.add_space(10.0);
            if ui.button_t(t::saved::close()).clicked() {
                close = true;
            }
        });
        if let Some(r) = start_rename {
            mg.rename = Some(r);
        }
        let renaming = mg.rename.is_some();
        if keys && seen && esc && !renaming {
            close = true;
        }
        if modal.backdrop_response.clicked() && !renaming && keys {
            close = true;
        }
        match rename_done {
            Some(Some(new)) => {
                if let Some(r) = mg.rename.take()
                    && !new.is_empty()
                    && new != r.old
                {
                    let taken = store
                        .find(r.kind, &new)
                        .is_some_and(|e| !tangram_state::same_name(&e.name, &r.old));
                    if taken {
                        ask = Some(AskWhat::RenameOnto {
                            kind: r.kind,
                            old: r.old,
                            new,
                        });
                    } else {
                        acts.push(Act::Rename(r.kind, r.old, new));
                    }
                }
            }
            Some(None) => mg.rename = None,
            None => {}
        }
        if let Some(what) = ask {
            let cursor = usize::from(matches!(what, AskWhat::Delete { .. }));
            self.win.saved.ask = Some(Ask {
                what,
                cursor,
                seen: false,
            });
        }
        if close {
            self.win.saved.manage = None;
        }
    }

    /// The question before replacing or deleting: the confirming button and "Abbrechen"; Tab and the
    /// arrow keys move the cursor, Enter presses it, Esc cancels.
    fn ask_dialog(&mut self, ctx: &egui::Context, acts: &mut Vec<Act>) {
        let wid = self.win.id;
        let tab_name = self
            .tab()
            .filter(|t| t.kind == TabKind::Blocks)
            .map(|t| t.name.clone())
            .unwrap_or_default();
        let Some(a) = self.win.saved.ask.as_mut() else {
            return;
        };
        let seen = std::mem::replace(&mut a.seen, true);
        let (enter, esc, next, prev) = ctx.input(|i| {
            let shift = i.modifiers.shift;
            let tab = i.key_pressed(egui::Key::Tab);
            (
                i.key_pressed(egui::Key::Enter),
                i.key_pressed(egui::Key::Escape),
                (tab && !shift) || i.key_pressed(egui::Key::ArrowRight),
                (tab && shift) || i.key_pressed(egui::Key::ArrowLeft),
            )
        });
        let mut answer = None;
        if seen {
            // The table the hints under the question read (`confirm_buttons`).
            answer = crate::dialog_keys::step_index(&mut a.cursor, 2, (next, prev, enter, esc));
        }
        let (text, confirm) = match &a.what {
            AskWhat::Overwrite {
                target,
                name,
                existing,
            } => {
                let text = match (target.kind(), existing) {
                    (SavedKind::Workspace, false) => t::saved::overwrite_workspace(name),
                    (SavedKind::Tab, false) => t::saved::overwrite_tab(name),
                    (SavedKind::Workspace, true) => t::saved::replace_workspace(name),
                    (SavedKind::Tab, true) => t::saved::replace_tab(name, &tab_name),
                };
                (text, t::saved::overwrite())
            }
            AskWhat::Delete { kind, name } => (
                match kind {
                    SavedKind::Workspace => t::saved::delete_workspace(name),
                    SavedKind::Tab => t::saved::delete_tab(name),
                },
                t::saved::delete(),
            ),
            AskWhat::RenameOnto { kind, old, new } => (
                match kind {
                    SavedKind::Workspace => t::saved::rename_onto_workspace(new, old),
                    SavedKind::Tab => t::saved::rename_onto_tab(new, old),
                },
                t::saved::replace(),
            ),
        };
        let labels = [confirm, t::window::cancel()];
        let cursor = a.cursor;
        let modal = egui::Modal::new(Id::unique(("saved-ask", wid.0))).show(ctx, |ui| {
            ui.set_max_width(460.0);
            ui.add_space(4.0);
            ui.add(tangram_i18n_egui::label_styled(&text, |r| r.size(14.0)));
            ui.add_space(12.0);
            Self::confirm_buttons(ui, &labels, &[0], cursor)
        });
        answer = answer.or(modal.inner);
        if modal.backdrop_response.clicked() {
            answer = answer.or(Some(1));
        }
        let Some(answer) = answer else {
            return;
        };
        let Some(a) = self.win.saved.ask.take() else {
            return;
        };
        if answer != 0 {
            return;
        }
        match a.what {
            AskWhat::Overwrite { target, name, .. } => acts.push(Act::Save(target, name)),
            AskWhat::Delete { kind, name } => acts.push(Act::Delete(kind, name)),
            AskWhat::RenameOnto { kind, old, new } => acts.push(Act::Rename(kind, old, new)),
        }
    }
}

/// A failed operation on the saved entries, worded when shown.
fn saved_error_text(e: &SavedError) -> Text {
    match e {
        SavedError::Io(e) => crate::state_text::error_text(e),
        SavedError::Unreadable(u) => t::saved::unreadable(u.file.display(), &u.why),
        SavedError::NotFound(name) => t::saved::not_found(name),
    }
}

/// The tab to save and its name (`None`: no tab, or the settings tab, which is not saved).
fn savable_tab(tab: Option<&tangram_layout::Tab>) -> Option<(TabId, String)> {
    tab.filter(|t| t.kind == TabKind::Blocks)
        .map(|t| (t.id, t.name.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tangram_layout::Source;

    #[test]
    fn save_tab_picks_the_given_tab() {
        let a = tangram_layout::Tab::new(TabId(1), "alpha", tangram_layout::BlockId(1));
        let mut settings = tangram_layout::Tab::new(TabId(2), "set", tangram_layout::BlockId(2));
        settings.kind = TabKind::Settings;
        assert_eq!(savable_tab(Some(&a)), Some((TabId(1), "alpha".to_owned())));
        assert_eq!(savable_tab(Some(&settings)), None);
        assert_eq!(savable_tab(None), None);
    }

    fn term(connection: Connection) -> BlockSpec {
        let mut s = BlockSpec::terminal("");
        if let BlockSpec::Terminal { connection: c, .. } = &mut s {
            *c = connection;
        }
        s
    }

    #[test]
    fn which_loaded_blocks_wait_for_a_click() {
        let known = |n: &str| n == "web";
        assert!(!waits_for_click(&term(Connection::Local), known));
        assert!(waits_for_click(
            &term(Connection::Wsl {
                distro: "Debian".into()
            }),
            known
        ));
        assert!(waits_for_click(
            &term(Connection::Ssh { name: "web".into() }),
            known
        ));
        // A connection that no longer exists starts at once and shows its hint.
        assert!(!waits_for_click(
            &term(Connection::Ssh {
                name: "gone".into()
            }),
            known
        ));
        assert!(!waits_for_click(&BlockSpec::system(), known));
        assert!(waits_for_click(
            &BlockSpec::system().with_source(Source::remote("web")),
            known
        ));
        assert!(waits_for_click(
            &BlockSpec::directory("/srv").with_source(Source::remote("gone")),
            known
        ));
        // RDP blocks wait anyway; no terminal, no view source.
        assert!(!waits_for_click(
            &BlockSpec::Rdp {
                connection: "desk".into()
            },
            known
        ));
        assert!(!waits_for_click(&BlockSpec::connections(), known));
    }

    #[test]
    fn which_restored_blocks_wait_with_connect_on_start_off() {
        let known = |n: &str| n == "web";
        let ssh = term(Connection::Ssh { name: "web".into() });
        assert!(waits_at_start(&ssh, known));
        // A durable session waits too (no reconnect attempts before the click).
        let mut durable = ssh.clone();
        if let BlockSpec::Terminal { durable_mode, .. } = &mut durable {
            *durable_mode = Some(true);
        }
        assert!(waits_at_start(&durable, known));
        // Local and WSL start as usual.
        assert!(!waits_at_start(&term(Connection::Local), known));
        assert!(!waits_at_start(
            &term(Connection::Wsl {
                distro: "Debian".into()
            }),
            known
        ));
        // A restored command block waits for Enter anyway.
        let mut cmd = ssh.clone();
        if let BlockSpec::Terminal { run, .. } = &mut cmd {
            *run = Some(tangram_layout::RunSpec {
                line: "make".into(),
                title: String::new(),
            });
        }
        assert!(!waits_at_start(&cmd, known));
        for view in [
            BlockSpec::system(),
            BlockSpec::directory("/srv"),
            BlockSpec::processes(),
        ] {
            assert!(!waits_at_start(&view, known));
            assert!(waits_at_start(
                &view.with_source(Source::remote("web")),
                known
            ));
        }
        assert!(!waits_at_start(&BlockSpec::connections(), known));
    }
}
