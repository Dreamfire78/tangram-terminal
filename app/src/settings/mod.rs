//! The settings tab: one per window, sections on the left, the options of the chosen
//! section on the right, a search over all sections on top, a footer to open `settings.toml`.
//!
//! The tab is a [`tangram_layout::TabKind::Settings`] tab: it holds no blocks; the window frame
//! draws it with [`TangramApp::settings_frame`] instead of blocks. It uses egui widgets (keyboard:
//! Tab/Shift+Tab and the arrow keys move the focus, Enter/Space press, Esc leaves a field;
//! Ctrl+F or the `term:find` key goes to the search field).
//!
//! Every change is written right away with the `tangram-config` write functions (comments of the
//! file stay) and then shows through the normal reload path ([`tangram_config::ConfigWatcher`],
//! asked to look at once). The tab always draws the loaded configuration, so changes made to the
//! file by hand appear live.
//!
//! ## Sections
//!
//! Each section is a module with the same three items:
//!
//! - `pub(crate) struct State` (`Default`): what the section keeps between frames;
//! - `pub(crate) fn ui(ui: &mut egui::Ui, cx: &mut Cx<'_>, state: &mut State)`: draws it;
//! - `pub(crate) fn search_items(config: &Config) -> Vec<SearchItem>`: its searchable entries.
//!
//! Shared building blocks for rows (label, description, default, "changed" mark, reset button,
//! error line) are in [`widgets`].

mod appthemes;
mod connections;
mod fontlist;
pub(crate) mod keybindings;
pub(crate) mod linked_files;
mod logview;
mod search;
pub(crate) mod secrets;
mod shells;
pub(crate) mod sidebar;
pub(crate) mod system;
mod terminal;
mod themes;
pub(crate) mod wheel;
mod widgets;
mod window;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Id, Layout, Rect, Stroke, UiBuilder, ViewportId, pos2, vec2};
use tangram_config::{
    Config, ConfigIssue, Paths, SettingDef, SettingValue, reset_setting, set_setting,
};
use tangram_i18n::{Text, t};
use tangram_i18n_egui::{PainterText, ResponseText, UiText, rich};
use tangram_layout::{TabId, TabKind};

use crate::app::{NoticeSource, TangramApp};
use crate::palette::{AppColor, Tok};
use crate::view::ui::{ACCENT_TEXT, DIM, TEXT};
use crate::view::ui::{BG, LINE};

pub(crate) use fontlist::FontList;
pub(crate) use search::SearchItem;

/// Name stored for a new settings tab (older files hold the German [`TAB_NAME_DE`]); the tab bar
/// shows [`tab_label`], which follows the language.
pub(crate) const TAB_NAME: &str = "Settings";
const TAB_NAME_DE: &str = "Einstellungen";

/// The name of a tab as shown: the default name of a settings tab in the current language, any
/// other name as it is.
pub(crate) fn tab_label(kind: TabKind, name: &str) -> String {
    if kind == TabKind::Settings && (name == TAB_NAME || name == TAB_NAME_DE) {
        t::settings::tab_name().resolve()
    } else {
        name.to_owned()
    }
}

pub(crate) const NAV_BG: Tok = Tok(AppColor::SettingsNav);
pub(crate) const ROW_BG: Tok = Tok(AppColor::SettingsRow);

const SEARCH_H: f32 = 40.0;
const FOOTER_H: f32 = 34.0;
const NAV_W: f32 = 190.0;
/// Width of the section list when it shows only the icons (narrow windows).
const NAV_ICON_W: f32 = 46.0;
/// Page width below which a wide section list collapses to the icons.
const NAV_COMPACT_BELOW: f32 = 620.0;
/// Page width from which a collapsed section list opens again (wider than
/// [`NAV_COMPACT_BELOW`], so that dragging the window edge does not make it flicker).
const NAV_WIDE_FROM: f32 = 660.0;

/// Whether the section list shows only icons for a page `body_w` wide, given how it was drawn
/// last (`was_compact`): between the two thresholds the state stays as it is.
fn nav_compact(body_w: f32, was_compact: bool) -> bool {
    if was_compact {
        body_w < NAV_WIDE_FROM
    } else {
        body_w < NAV_COMPACT_BELOW
    }
}

/// Width of the section list for a page `body_w` wide.
fn nav_width(body_w: f32, compact: bool) -> f32 {
    if compact {
        NAV_ICON_W.min(body_w * 0.4)
    } else {
        NAV_W.min(body_w * 0.4)
    }
}

/// A written value counts as shown until the reload brings it, at most this long.
const PENDING_FOR: Duration = Duration::from_secs(3);

/// The sections, in the order of the list on the left.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub(crate) enum SectionId {
    #[default]
    Terminal,
    Shells,
    Connections,
    Window,
    AppThemes,
    Themes,
    Keybindings,
    Sidebar,
    System,
    Secrets,
    LogView,
}

impl SectionId {
    pub const ALL: [SectionId; 11] = [
        Self::Terminal,
        Self::Shells,
        Self::Connections,
        Self::Window,
        Self::AppThemes,
        Self::Themes,
        Self::Keybindings,
        Self::Sidebar,
        Self::System,
        Self::Secrets,
        Self::LogView,
    ];

    /// Title in the list.
    pub fn title(self) -> Text {
        match self {
            Self::Terminal => t::settings::section_terminal(),
            Self::Shells => t::settings::section_shells(),
            Self::Connections => t::settings::section_connections(),
            Self::Window => t::settings::section_window(),
            Self::AppThemes => t::settings::section_app_themes(),
            Self::Themes => t::settings::section_themes(),
            Self::Keybindings => t::settings::section_keybindings(),
            Self::Sidebar => t::settings::section_sidebar(),
            Self::System => t::settings::section_system(),
            Self::Secrets => t::settings::section_secrets(),
            Self::LogView => t::settings::section_log_view(),
        }
    }

    /// Font Awesome name of the section's icon.
    pub fn icon(self) -> &'static str {
        match self {
            Self::Terminal => "terminal",
            Self::Shells => "rectangle-list",
            Self::Connections => "plug",
            Self::Window => "window-maximize",
            Self::AppThemes => "swatchbook",
            Self::Themes => "palette",
            Self::Keybindings => "keyboard",
            Self::Sidebar => "table-columns",
            Self::System => "microchip",
            Self::Secrets => "key",
            Self::LogView => "file-lines",
        }
    }

    /// Stable name (`"sidebar"`), e.g. for action arguments.
    pub fn name(self) -> &'static str {
        match self {
            Self::Terminal => "terminal",
            Self::Shells => "shells",
            Self::Connections => "connections",
            Self::Window => "window",
            Self::AppThemes => "app_themes",
            Self::Themes => "themes",
            Self::Keybindings => "keybindings",
            Self::Sidebar => "sidebar",
            Self::System => "system",
            Self::Secrets => "secrets",
            Self::LogView => "log_view",
        }
    }

    /// The section of a stable name.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.name() == name)
    }

    fn search_items(self, config: &Config) -> Vec<SearchItem> {
        match self {
            Self::Terminal => terminal::search_items(config),
            Self::Shells => shells::search_items(config),
            Self::Connections => connections::search_items(config),
            Self::Window => window::search_items(config),
            Self::AppThemes => appthemes::search_items(config),
            Self::Themes => themes::search_items(config),
            Self::Keybindings => keybindings::search_items(config),
            Self::Sidebar => sidebar::search_items(config),
            Self::System => system::search_items(config),
            Self::Secrets => secrets::search_items(config),
            Self::LogView => logview::search_items(config),
        }
    }
}

/// State of one settings tab.
#[derive(Default)]
pub(crate) struct SettingsView {
    pub section: SectionId,
    pub query: String,
    /// Give the keyboard focus to the search field in the next frame.
    pub focus_search: bool,
    /// The section list showed only icons when last drawn (see [`nav_compact`]).
    nav_compact: bool,
    /// Scroll the options back to the top (section changed).
    scroll_top: bool,
    /// The shortcut hits of the current search text that stay on screen (see [`SearchPin`]).
    search_pin: SearchPin,
    pub rows: Rows,
    pub terminal: terminal::State,
    pub shells: shells::State,
    pub connections: connections::State,
    pub window: window::State,
    pub app_themes: appthemes::State,
    pub themes: themes::State,
    pub keybindings: keybindings::State,
    pub sidebar: sidebar::State,
    pub system: system::State,
    pub secrets: secrets::State,
    pub log_view: logview::State,
}

/// The search text (as words) and section a view was last drawn for, and the shortcut actions
/// that were hits of that search text: a hit stays while the text is the same, even if the
/// user's change (a removed or taken-over shortcut) makes it stop matching.
#[derive(Default)]
struct SearchPin {
    context: Option<(Vec<String>, SectionId)>,
    actions: Vec<String>,
}

impl SettingsView {
    /// Shows `section` (and leaves the search).
    pub fn show_section(&mut self, section: SectionId) {
        self.section = section;
        self.query.clear();
        self.scroll_top = true;
    }
}

/// State of all settings tabs (one per window, keyed by tab) and the font list.
#[derive(Default)]
pub(crate) struct SettingsHub {
    pub views: BTreeMap<TabId, SettingsView>,
    pub fonts: FontList,
}

/// What rows keep between frames: edit buffers, errors, values not yet reloaded.
#[derive(Default)]
pub(crate) struct Rows {
    /// Text of edit fields (row id -> text); synchronised with the file while not focused.
    pub buffers: HashMap<String, String>,
    /// Message of the last failed write or invalid input per row id (a `Text`: it follows a
    /// change of the language).
    pub errors: HashMap<String, Text>,
    /// Values written but not reloaded yet (shown meanwhile, so controls do not flicker).
    pending: HashMap<&'static str, (SettingValue, Instant)>,
}

/// Things a section asks the app to do after drawing.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Effect {
    /// A configuration file was written: reload now.
    Changed,
    /// Open a file or folder with the system's program.
    OpenPath(PathBuf),
    /// Show another section.
    Goto(SectionId),
    /// Draw the connections view (`connui.rs`) here; `clip` is the visible part.
    Connections { rect: Rect, clip: Rect },
}

/// What a section's `ui` works with.
pub(crate) struct Cx<'a> {
    pub config: &'a Config,
    pub rows: &'a mut Rows,
    pub fonts: &'a FontList,
    pub effects: &'a mut Vec<Effect>,
    /// The secret store (section "Secrets").
    pub secrets: &'a mut crate::secrets::AppSecrets,
    /// The heads of the linked connection files (state, number of connections).
    pub linked: &'a [crate::connview::FileHead],
}

/// Text of a write error for a row (with file and line only if the file is the problem).
pub(crate) fn issue_text(issue: &ConfigIssue) -> Text {
    if issue.line.is_some() {
        t::settings::not_saved_file(issue.text())
    } else {
        t::settings::not_saved(issue.message.clone())
    }
}

impl Cx<'_> {
    pub fn paths(&self) -> &Paths {
        &self.config.paths
    }

    /// Effective value of a schema setting: a value just written, else the loaded one.
    pub fn value(&self, def: &'static SettingDef) -> SettingValue {
        let loaded = self
            .config
            .settings
            .value(def.key)
            .unwrap_or_else(|| SettingValue::from(def.default));
        match self.rows.pending.get(def.key) {
            Some((v, at)) if at.elapsed() < PENDING_FOR && !v.same_as(&loaded) => v.clone(),
            _ => loaded,
        }
    }

    /// The value differs from the default.
    pub fn is_changed(&self, def: &'static SettingDef) -> bool {
        !self.value(def).same_as(&SettingValue::from(def.default))
    }

    /// Writes a schema setting. Invalid values and write errors are not written; the message
    /// is kept for the row (`def.key`). Returns `true` if it was written.
    pub fn set(&mut self, def: &'static SettingDef, value: SettingValue) -> bool {
        if value.same_as(&self.value(def)) {
            self.rows.errors.remove(def.key);
            return true;
        }
        match set_setting(self.paths(), def.section(), def.name(), value.clone()) {
            Ok(()) => {
                self.rows.errors.remove(def.key);
                self.rows.pending.insert(def.key, (value, Instant::now()));
                self.effects.push(Effect::Changed);
                true
            }
            Err(e) => {
                self.rows.errors.insert(def.key.to_owned(), issue_text(&e));
                false
            }
        }
    }

    /// Resets a schema setting to its default.
    pub fn reset(&mut self, def: &'static SettingDef) {
        match reset_setting(self.paths(), def.section(), def.name()) {
            Ok(_) => {
                self.rows.errors.remove(def.key);
                self.rows.buffers.remove(def.key);
                self.rows
                    .pending
                    .insert(def.key, (SettingValue::from(def.default), Instant::now()));
                self.effects.push(Effect::Changed);
            }
            Err(e) => {
                self.rows.errors.insert(def.key.to_owned(), issue_text(&e));
            }
        }
    }

    /// Runs another write (shell profiles, ...); errors are kept for row `row`.
    pub fn write(&mut self, row: &str, f: impl FnOnce(&Paths) -> Result<(), ConfigIssue>) -> bool {
        match f(&self.config.paths) {
            Ok(()) => {
                self.rows.errors.remove(row);
                self.effects.push(Effect::Changed);
                true
            }
            Err(e) => {
                self.rows.errors.insert(row.to_owned(), issue_text(&e));
                false
            }
        }
    }

    pub fn error(&self, row: &str) -> Option<&Text> {
        self.rows.errors.get(row)
    }

    pub fn set_error(&mut self, row: &str, message: Text) {
        self.rows.errors.insert(row.to_owned(), message);
    }

    pub fn clear_error(&mut self, row: &str) {
        self.rows.errors.remove(row);
    }

    /// Shows another section after this frame.
    pub fn goto(&mut self, section: SectionId) {
        self.effects.push(Effect::Goto(section));
    }
}

/// All searchable entries of all sections, in section order.
pub(crate) fn all_search_items(config: &Config) -> Vec<SearchItem> {
    SectionId::ALL
        .into_iter()
        .flat_map(|s| s.search_items(config))
        .collect()
}

impl TangramApp {
    /// Opens the settings tab of this window (activates it if there is one), optionally at a
    /// section (e.g. `Some(SectionId::Sidebar)` for "Seitenleiste anpassen ...").
    pub(crate) fn open_settings(&mut self, section: Option<SectionId>) {
        let Ok((tab, _created)) = self.session.open_settings_tab(self.win.id, TAB_NAME) else {
            return;
        };
        let view = self.settings_ui.views.entry(tab).or_default();
        if let Some(s) = section {
            view.show_section(s);
        }
        self.win.scroll_to_active = true;
    }

    /// The active tab of this window is its settings tab.
    pub(crate) fn settings_tab_active(&self) -> bool {
        self.tab().is_some_and(|t| t.kind == TabKind::Settings)
    }

    /// `term:find` in the settings tab: go to the search field.
    pub(crate) fn settings_find(&mut self) {
        if let Some(tab) = self.tab_id() {
            self.settings_ui.views.entry(tab).or_default().focus_search = true;
        }
    }

    /// Draws the settings tab of this window into `area`.
    pub(crate) fn settings_frame(&mut self, ui: &mut egui::Ui, area: Rect) {
        let Some(tab) = self.tab_id() else {
            return;
        };
        // State of tabs that are gone (closed in any window).
        let session = &self.session;
        self.settings_ui
            .views
            .retain(|t, _| session.window_of_tab(*t).is_some());
        let ctx = ui.ctx().clone();
        let wake_ctx = ctx.clone();
        self.settings_ui
            .fonts
            .request(move || wake_ctx.request_repaint_of(ViewportId::ROOT));
        self.settings_ui.fonts.poll();
        // Menus and questions of the window are on top: the page does not react meanwhile.
        let modal = self.win.menu.is_some()
            || self.win.status_popup
            || self.win.confirm.is_some()
            || self.win.disconnect.is_some()
            || self.win.about
            || self.paste_ask_open();

        let mut effects = Vec::new();
        let linked = self.linked.heads(&self.config.connections);
        {
            let SettingsHub { views, fonts } = &mut self.settings_ui;
            let (parts, rows) = view_parts(views.entry(tab).or_default());
            let mut cx = Cx {
                config: &self.config,
                rows,
                fonts,
                effects: &mut effects,
                secrets: &mut self.remote.secrets,
                linked: &linked,
            };
            let mut page = ui.new_child(
                UiBuilder::new()
                    .max_rect(area)
                    .layout(Layout::top_down(Align::Min))
                    .id_salt(("settings-tab", tab.0)),
            );
            page.set_clip_rect(area);
            if modal {
                page.disable();
            }
            draw_page(&mut page, area, tab, parts, &mut cx);
        }
        self.run_settings_effects(ui, tab, effects);
    }

    fn run_settings_effects(&mut self, ui: &mut egui::Ui, tab: TabId, effects: Vec<Effect>) {
        for e in effects {
            match e {
                Effect::Changed => {
                    if let Some(w) = &self.watcher {
                        w.check_now();
                    }
                }
                Effect::OpenPath(p) => {
                    if let Err(msg) = crate::menu::open_path(&p) {
                        self.notify(NoticeSource::Config, true, msg);
                    }
                }
                Effect::Goto(s) => {
                    if let Some(v) = self.settings_ui.views.get_mut(&tab) {
                        v.show_section(s);
                    }
                }
                Effect::Connections { rect, clip } => {
                    self.paint_settings_connections(ui, rect, clip)
                }
            }
        }
    }
}

/// The section "Secrets" inside another view (the tab of the connections block): the same
/// code as the settings page, laid out in `rect`. `place` tells the places apart (edit state).
pub(crate) fn secrets_tab(
    ui: &egui::Ui,
    rect: Rect,
    place: u64,
    cx: &mut Cx<'_>,
    state: &mut secrets::State,
) {
    let mut child = crate::inputs::child_ui(ui, Id::unique(("conn-secrets", place)), rect, rect);
    egui::ScrollArea::vertical()
        .id_salt(("conn-secrets-scroll", place))
        .auto_shrink([false, false])
        .show(&mut child, |ui| {
            ui.set_width(ui.available_width());
            secrets::ui(ui, cx, state);
            ui.add_space(12.0);
        });
}

/// The parts of a view the page draws (split borrows: the rows go into `Cx`).
struct ViewParts<'a> {
    section: &'a mut SectionId,
    query: &'a mut String,
    focus_search: &'a mut bool,
    nav_compact: &'a mut bool,
    scroll_top: &'a mut bool,
    pin: &'a mut SearchPin,
    sections: Sections<'a>,
}

/// The per-section states.
struct Sections<'a> {
    terminal: &'a mut terminal::State,
    shells: &'a mut shells::State,
    connections: &'a mut connections::State,
    window: &'a mut window::State,
    app_themes: &'a mut appthemes::State,
    themes: &'a mut themes::State,
    keybindings: &'a mut keybindings::State,
    sidebar: &'a mut sidebar::State,
    system: &'a mut system::State,
    secrets: &'a mut secrets::State,
    log_view: &'a mut logview::State,
}

fn view_parts(v: &mut SettingsView) -> (ViewParts<'_>, &mut Rows) {
    (
        ViewParts {
            section: &mut v.section,
            query: &mut v.query,
            focus_search: &mut v.focus_search,
            nav_compact: &mut v.nav_compact,
            scroll_top: &mut v.scroll_top,
            pin: &mut v.search_pin,
            sections: Sections {
                terminal: &mut v.terminal,
                shells: &mut v.shells,
                connections: &mut v.connections,
                window: &mut v.window,
                app_themes: &mut v.app_themes,
                themes: &mut v.themes,
                keybindings: &mut v.keybindings,
                sidebar: &mut v.sidebar,
                system: &mut v.system,
                secrets: &mut v.secrets,
                log_view: &mut v.log_view,
            },
        },
        &mut v.rows,
    )
}

fn draw_section(ui: &mut egui::Ui, section: SectionId, s: &mut Sections<'_>, cx: &mut Cx<'_>) {
    match section {
        SectionId::Terminal => terminal::ui(ui, cx, s.terminal),
        SectionId::Shells => shells::ui(ui, cx, s.shells),
        SectionId::Connections => connections::ui(ui, cx, s.connections),
        SectionId::Window => window::ui(ui, cx, s.window),
        SectionId::AppThemes => appthemes::ui(ui, cx, s.app_themes),
        SectionId::Themes => themes::ui(ui, cx, s.themes),
        SectionId::Keybindings => keybindings::ui(ui, cx, s.keybindings),
        SectionId::Sidebar => sidebar::ui(ui, cx, s.sidebar),
        SectionId::System => system::ui(ui, cx, s.system),
        SectionId::Secrets => secrets::ui(ui, cx, s.secrets),
        SectionId::LogView => logview::ui(ui, cx, s.log_view),
    }
}

fn draw_page(ui: &mut egui::Ui, area: Rect, tab: TabId, mut v: ViewParts<'_>, cx: &mut Cx<'_>) {
    let search_rect = Rect::from_min_size(area.min, vec2(area.width(), SEARCH_H));
    let footer_rect = Rect::from_min_max(
        pos2(area.min.x, (area.max.y - FOOTER_H).max(search_rect.max.y)),
        area.max,
    );
    let body = Rect::from_min_max(
        pos2(area.min.x, search_rect.max.y),
        pos2(area.max.x, footer_rect.min.y),
    );
    let nav_compact = nav_compact(body.width(), *v.nav_compact);
    *v.nav_compact = nav_compact;
    let nav_w = nav_width(body.width(), nav_compact);
    let nav_rect = Rect::from_min_max(body.min, pos2(body.min.x + nav_w, body.max.y));
    let content_rect = Rect::from_min_max(pos2(nav_rect.max.x, body.min.y), body.max);
    // Translucent window: the four parts lie side by side, each with the background
    // opacity (the window base leaves the page out, window.rs). Opaque: as before.
    let glass = crate::glass::translucent();
    if glass {
        use crate::glass::{Corners, bg, tile};
        let ppp = ui.ctx().pixels_per_point();
        let r = crate::style::RADIUS;
        let (panel, page) = (bg(NAV_BG.c()), bg(BG.c()));
        let p = ui.painter();
        p.add(tile(search_rect, Corners::Top, r, panel, ppp));
        p.add(tile(nav_rect, Corners::None, r, panel, ppp));
        p.add(tile(content_rect, Corners::None, r, page, ppp));
        p.add(tile(footer_rect, Corners::Bottom, r, panel, ppp));
    } else {
        ui.painter()
            .rect_filled(area, crate::style::round(crate::style::RADIUS), BG);
    }

    // Ctrl+F in the tab: search field.
    let search_id = Id::unique(("settings-search", tab.0));
    if ui.input(|i| i.events.iter().any(is_ctrl_f)) {
        *v.focus_search = true;
    }

    // --- search bar ---------------------------------------------------------------------
    if !glass {
        ui.painter().rect_filled(
            search_rect,
            crate::style::round_top(crate::style::RADIUS),
            NAV_BG,
        );
    }
    ui.painter().hline(
        search_rect.x_range(),
        search_rect.max.y - 0.5,
        Stroke::new(1.0, LINE),
    );
    ui.scope_builder(
        UiBuilder::new().max_rect(search_rect.shrink2(vec2(12.0, 7.0))),
        |ui| {
            ui.horizontal_centered(|ui| {
                if search_rect.width() >= 460.0 {
                    ui.label_rich(rich(t::settings::title()).size(15.0).color(TEXT));
                    ui.add_space(16.0);
                }
                let edit = tangram_i18n_egui::hint_text(
                    egui::TextEdit::singleline(v.query)
                        .desired_width((ui.available_width() - 90.0).clamp(60.0, 520.0)),
                    t::settings::search_hint(search_key()),
                );
                let resp = ui.add(crate::inputs::Field::new(search_id, edit));
                if std::mem::take(v.focus_search) {
                    resp.request_focus();
                }
                // Esc in the field clears the search (egui then also leaves the field).
                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    v.query.clear();
                }
                if !v.query.is_empty()
                    && ui
                        .add(widgets::icon_only_button(ui, "xmark"))
                        .on_hover_t(t::settings::clear_search())
                        .clicked()
                {
                    v.query.clear();
                }
            });
        },
    );

    // --- section list -------------------------------------------------------------------
    if !glass {
        ui.painter().rect_filled(nav_rect, 0.0, NAV_BG);
    }
    ui.painter().vline(
        nav_rect.max.x - 0.5,
        nav_rect.y_range(),
        Stroke::new(1.0, LINE),
    );
    let searching = !v.query.trim().is_empty();
    ui.scope_builder(
        UiBuilder::new().max_rect(nav_rect.shrink2(vec2(8.0, 10.0))),
        |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.spacing_mut().button_padding = vec2(10.0, 6.0);
            // Scrolls when the window is too low for all sections.
            egui::ScrollArea::vertical()
                .id_salt(("settings-nav-scroll", tab.0))
                .auto_shrink([false, false])
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
                .show(ui, |ui| {
                    ui.with_layout(Layout::top_down_justified(Align::Min), |ui| {
                        for s in SectionId::ALL {
                            let selected = !searching && *v.section == s;
                            if nav_item(ui, s, selected, nav_compact).clicked() {
                                *v.section = s;
                                v.query.clear();
                                *v.scroll_top = true;
                            }
                        }
                    });
                });
        },
    );

    // A changed search text or section ends a running shortcut recording or question: the row
    // it belongs to may be gone, and the keys must go back to the window.
    let context = (search::words(v.query), *v.section);
    if v.pin.context.as_ref() != Some(&context) {
        v.pin.context = Some(context);
        v.pin.actions.clear();
        v.sections.keybindings.end_edit();
    }

    // --- options ------------------------------------------------------------------------
    ui.scope_builder(
        UiBuilder::new().max_rect(content_rect.shrink2(vec2(
            if content_rect.width() < 300.0 {
                8.0
            } else {
                16.0
            },
            10.0,
        ))),
        |ui| {
            let mut scroll = egui::ScrollArea::vertical()
                .id_salt(("settings-content", tab.0, searching, *v.section))
                .auto_shrink([false, false]);
            if std::mem::take(v.scroll_top) {
                scroll = scroll.vertical_scroll_offset(0.0);
            }
            scroll.show(ui, |ui| {
                ui.set_width(ui.available_width());
                if searching {
                    search_results(ui, v.query, cx, &mut v.pin.actions, v.sections.keybindings);
                } else {
                    widgets::section_heading(ui, *v.section);
                    draw_section(ui, *v.section, &mut v.sections, cx);
                }
                ui.add_space(12.0);
            });
        },
    );

    // --- footer -------------------------------------------------------------------------
    if !glass {
        ui.painter().rect_filled(
            footer_rect,
            crate::style::round_bottom(crate::style::RADIUS),
            NAV_BG,
        );
    }
    ui.painter().hline(
        footer_rect.x_range(),
        footer_rect.min.y + 0.5,
        Stroke::new(1.0, LINE),
    );
    // The search shows hits of all sections: no single file to name.
    let files = if searching {
        Vec::new()
    } else {
        footer_files(*v.section, cx.paths())
    };
    let compact_footer = footer_rect.width() < 520.0;
    ui.scope_builder(
        UiBuilder::new().max_rect(footer_rect.shrink2(vec2(12.0, 4.0))),
        |ui| {
            ui.horizontal_centered(|ui| {
                // Buttons first (right to left), the path takes the rest and is shortened.
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(footer_button(
                            ui,
                            compact_footer,
                            "folder-open",
                            &t::settings::open_folder(),
                        ))
                        .on_hover_t(t::settings::open_folder_tip())
                        .clicked()
                    {
                        cx.effects
                            .push(Effect::OpenPath(cx.paths().config_dir.clone()));
                    }
                    if let [file] = files.as_slice() {
                        let file_name = file
                            .file_name()
                            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                        if ui
                            .add(footer_button(
                                ui,
                                compact_footer,
                                "file-lines",
                                &t::settings::open_file(),
                            ))
                            .on_hover_t(t::settings::open_file_tip(Text::data(file_name)))
                            .clicked()
                        {
                            cx.effects.push(Effect::OpenPath(file.clone()));
                        }
                    } else if !files.is_empty() {
                        // Several files: the button opens a list to choose from.
                        ui.menu_button_t(t::settings::open_file(), |ui| {
                            for file in &files {
                                let name = file
                                    .file_name()
                                    .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                                if ui
                                    .add(tangram_i18n_egui::button(Text::data(name)))
                                    .clicked()
                                {
                                    cx.effects.push(Effect::OpenPath(file.clone()));
                                    ui.close();
                                }
                            }
                        });
                    }
                    // The path is data.
                    let full = match files.as_slice() {
                        [] => None,
                        [file] => Some(t::settings::saved_in(Text::data(
                            file.display().to_string(),
                        ))),
                        many => Some(t::settings::saved_in_many(Text::data(
                            many.iter()
                                .filter_map(|f| f.file_name())
                                .map(|n| n.to_string_lossy().into_owned())
                                .collect::<Vec<_>>()
                                .join(", "),
                        ))),
                    };
                    if let Some(full) = full {
                        ui.add(
                            tangram_i18n_egui::label_styled(&full, |r| r.size(12.0).color(DIM))
                                .truncate(),
                        )
                        .on_hover_t(full);
                    }
                });
            });
        },
    );
}

/// The files the section writes to (shown in the footer, opened by "Open file"): the connections section keeps
/// its connections, the list of linked connection files and a few options in three files.
fn footer_files(section: SectionId, paths: &tangram_config::Paths) -> Vec<std::path::PathBuf> {
    match section {
        SectionId::Connections => vec![
            paths.connections_file(),
            paths.linked_files_file(),
            paths.settings_file(),
        ],
        SectionId::LogView => vec![paths.log_view_file()],
        _ => vec![paths.settings_file()],
    }
}

/// A footer button: icon and label, or only the icon in a narrow footer.
fn footer_button(ui: &egui::Ui, compact: bool, icon: &str, label: &Text) -> egui::Button<'static> {
    if compact {
        widgets::icon_only_button(ui, icon)
    } else {
        widgets::icon_button(ui, icon, label)
    }
}

/// One entry of the section list: icon and title, the whole row clickable.
fn nav_item(ui: &mut egui::Ui, s: SectionId, selected: bool, compact: bool) -> egui::Response {
    let h = 32.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), egui::Sense::click());
    let mut resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if compact {
        resp = resp.on_hover_t(s.title());
    }
    // Screen readers get the name also when only the icon is drawn.
    let name = s.title().resolve();
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::accesskit::Role::Button, true, selected, &name)
    });
    if selected {
        ui.painter().rect_filled(
            rect,
            crate::style::round(crate::style::RADIUS_SM),
            Tok(AppColor::SelectionBg),
        );
    } else if resp.hovered() {
        ui.painter().rect_filled(
            rect,
            crate::style::round(crate::style::RADIUS_SM),
            ui.visuals().widgets.hovered.weak_bg_fill,
        );
    }
    let color = if selected {
        // On the tinted selected row: the accent as readable text colour.
        crate::style::accent_text()
    } else {
        TEXT.c()
    };
    crate::icons::paint(
        ui.painter(),
        s.icon(),
        pos2(
            if compact {
                rect.center().x
            } else {
                rect.min.x + 18.0
            },
            rect.center().y,
        ),
        14.0,
        color,
    );
    if compact {
        return resp;
    }
    ui.painter().text_t(
        pos2(rect.min.x + 36.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        s.title(),
        egui::FontId::proportional(14.0),
        TEXT.c(),
    );
    resp
}

/// The key of the search field as shown in the hint (formatted per language, like all key names).
fn search_key() -> Text {
    match "Ctrl+F".parse::<tangram_config::KeyCombo>() {
        Ok(combo) => combo.label(),
        // Not reachable (fixed name).
        Err(_) => Text::data(String::new()),
    }
}

/// Ctrl+F (also when the layout reports the key only as the physical key).
fn is_ctrl_f(ev: &egui::Event) -> bool {
    matches!(
        ev,
        egui::Event::Key {
            key,
            physical_key,
            pressed: true,
            modifiers,
            ..
        } if modifiers.ctrl
            && !modifiers.alt
            && (*key == egui::Key::F || *physical_key == Some(egui::Key::F))
    )
}

/// The hits of the search, grouped by section; settings are editable in place.
fn search_results(
    ui: &mut egui::Ui,
    query: &str,
    cx: &mut Cx<'_>,
    pinned: &mut Vec<String>,
    keys: &mut keybindings::State,
) {
    let items = all_search_items(cx.config);
    let hits = search::filter_keeping(&items, query, pinned);
    for item in &hits {
        if let search::Target::Action(a) = &item.target
            && !pinned.contains(a)
        {
            pinned.push(a.clone());
        }
    }
    let mut key_hits = None;
    widgets::section_title(ui, &t::settings::search_results());
    if hits.is_empty() {
        ui.label_rich(rich(t::settings::nothing_found(Text::data(query.trim()))).color(DIM));
        return;
    }
    let mut last: Option<SectionId> = None;
    for item in hits {
        if last != Some(item.section) {
            last = Some(item.section);
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label_rich(
                    crate::icons::resolve_or_fallback(item.section.icon())
                        .rich(13.0)
                        .color(crate::style::accent_icon()),
                );
                ui.label_rich(
                    rich(item.section.title())
                        .size(13.0)
                        .strong()
                        .color(ACCENT_TEXT),
                );
            });
        }
        match &item.target {
            search::Target::Setting(def) => widgets::setting_row(ui, cx, def),
            search::Target::Action(id) => {
                let set = key_hits.get_or_insert_with(|| keybindings::begin_hits(ui, cx, keys));
                keybindings::hit_row(ui, cx, keys, set, id);
            }
            search::Target::Section => link_row(ui, cx, item),
        }
    }
}

/// A hit that is not a single setting: label, description and a button to its section.
fn link_row(ui: &mut egui::Ui, cx: &mut Cx<'_>, item: &SearchItem) {
    widgets::row_frame(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label_rich(widgets::item_title(&item.label));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add(tangram_i18n_egui::button(t::settings::go_to(
                        item.section.title(),
                    )))
                    .clicked()
                {
                    cx.goto(item.section);
                }
            });
        });
        if !item.description.resolve().is_empty() {
            widgets::description(ui, &item.description);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nav_collapse_has_a_hysteresis() {
        // Shrinking: collapses below the lower threshold only.
        assert!(!nav_compact(NAV_COMPACT_BELOW, false));
        assert!(nav_compact(NAV_COMPACT_BELOW - 1.0, false));
        // Growing: opens again only from the upper threshold.
        assert!(nav_compact(NAV_WIDE_FROM - 1.0, true));
        assert!(!nav_compact(NAV_WIDE_FROM, true));
        // In between the state is kept.
        let mid = (NAV_COMPACT_BELOW + NAV_WIDE_FROM) / 2.0;
        assert!(nav_compact(mid, true));
        assert!(!nav_compact(mid, false));
    }

    #[test]
    fn nav_width_follows_the_state() {
        assert_eq!(nav_width(800.0, false), NAV_W);
        assert_eq!(nav_width(800.0, true), NAV_ICON_W);
        assert!(nav_width(100.0, true) <= 40.0);
    }

    #[test]
    fn section_names_round_trip() {
        for s in SectionId::ALL {
            assert_eq!(SectionId::from_name(s.name()), Some(s));
            for lang in [tangram_i18n::Lang::De, tangram_i18n::Lang::En] {
                assert!(!s.title().resolve_in(lang).is_empty());
            }
        }
        assert_eq!(SectionId::from_name("nope"), None);
    }

    #[test]
    fn footer_names_the_file_the_section_writes() {
        let paths = Paths::in_home(std::env::temp_dir());
        let names = |s| -> Vec<String> {
            footer_files(s, &paths)
                .iter()
                .filter_map(|f| f.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .collect()
        };
        assert_eq!(
            names(SectionId::Connections),
            ["connections.toml", "connection-files.toml", "settings.toml"]
        );
        assert_eq!(names(SectionId::LogView), ["logview.toml"]);
        assert_eq!(names(SectionId::Window), ["settings.toml"]);
    }

    #[test]
    fn app_theme_and_accent_are_not_in_the_window_section() {
        let config = Config::defaults(&Paths::in_home(std::env::temp_dir()));
        let in_window: Vec<_> = window::search_items(&config);
        for key in ["window.app_theme", "window.accent_color"] {
            assert!(!in_window.iter().any(|i| i.key == key), "{key}");
        }
        assert!(in_window.iter().any(|i| i.key == "window.zoom"));
    }

    #[test]
    fn every_schema_setting_is_searchable_in_its_section() {
        let config = Config::defaults(&Paths::in_home(std::env::temp_dir()));
        let items = all_search_items(&config);
        for def in tangram_config::settings_schema() {
            // `terminal.theme` is under "Color schemes" too, but its home is "Terminal".
            let home = match def.section() {
                "shell" => SectionId::Shells,
                "window" if window::is_app_theme_setting(def) => SectionId::AppThemes,
                "window" if connections::is_connections_setting(def) => SectionId::Connections,
                "window" => SectionId::Window,
                "sidebar" => SectionId::Sidebar,
                "system" => SectionId::System,
                _ => SectionId::Terminal,
            };
            assert!(
                items.iter().any(|i| i.section == home
                    && matches!(&i.target, search::Target::Setting(d) if d.key == def.key)),
                "{}",
                def.key
            );
        }
        // the sections that follow later are found too
        for s in [SectionId::Keybindings, SectionId::Secrets] {
            assert!(items.iter().any(|i| i.section == s), "{s:?}");
        }
    }
}
