//! The app menu (hamburger button at the left of the tab bar): entries with the shortcut that is
//! currently bound, keyboard and mouse handling, painting, the "About" dialog and opening the
//! settings file / configuration folder with the program the system has for them.

use std::path::Path;

use eframe::egui::{
    self, Align2, FontFamily, FontId, Id, Rect, Sense, Stroke, StrokeKind, pos2, vec2,
};
use tangram_config::Keymap;

use crate::palette::{AppColor, Tok};
use crate::style;
use crate::view::scrollbar::{self, BarDrag, BarLook, ScrollBar};
use crate::view::ui::{DIM, PANEL, PANEL_BORDER, SELECTED, TEXT};
use tangram_i18n::{Text, t};
use tangram_i18n_egui::{PainterText, ResponseText};

const MENU_SEPARATOR: Tok = Tok(AppColor::MenuSeparator);
const ROW_H: f32 = 26.0;
const SEP_H: f32 = 9.0;
const MENU_W: f32 = 320.0;

/// A submenu of the app menu. It replaces the rows of the menu in place (drill-down): its first row
/// is [`MenuCmd::Back`], Left/Esc go back as well.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sub {
    /// "Ansicht ›": zoom, full screen, sidebar, arrange.
    View,
    /// "Konfiguration ›": settings file, configuration folder.
    Config,
}

/// The anchor for a menu with `rows` above `button`: menus open below their anchor.
pub(crate) fn anchor_above(button: Rect, rows: &[MenuRow]) -> Rect {
    let height = rows.iter().map(row_h).sum::<f32>() + 8.0;
    let y = (button.min.y - height - 8.0).max(0.0);
    Rect::from_min_max(pos2(button.min.x, y), pos2(button.max.x, y))
}

/// What a menu entry does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MenuCmd {
    /// Opens a submenu; handled by the [`Menu`] itself, never reported as a chosen command.
    Submenu(Sub),
    /// First row of a submenu: back to the main rows; handled by the [`Menu`] itself.
    Back,
    /// Run the action with this ID of the key map.
    Action(&'static str),
    /// Close the window like its X button (same questions).
    CloseWindow,
    OpenSettings,
    OpenConfigDir,
    About,
    /// An entry of a block view's menu (block, entry of the view; `view/`).
    View(tangram_layout::BlockId, u32),
    /// "Verzeichnis hier öffnen" in the menu of a terminal block: a directory block in its
    /// working directory, else the home folder.
    OpenDirectory(Option<tangram_layout::BlockId>),
    /// "System dieses Rechners" / "Prozesse dieses Rechners" in the menu of an SSH block: the
    /// block of that machine.
    OpenSystem(Option<tangram_layout::BlockId>),
    OpenProcesses(Option<tangram_layout::BlockId>),
    /// "Dauerhafte Sitzung ein-/ausschalten" of an SSH block.
    DurableToggle(tangram_layout::BlockId),
    /// A connection in the choice above the status bar: shows its durable sessions no block has.
    DurableServer(usize),
    /// "Neues Terminal hier als Administrator" of a local terminal block.
    AdminTerminalHere(tangram_layout::BlockId),
    /// A clickable chip in the list of the hidden header chips ("+N"): does what a click on it
    /// in the header does.
    ChipClick(tangram_layout::BlockId, crate::tiles::ChipClick),
    /// "Trennen" of an SSH/WSL block: ends only this block's session.
    BlockDisconnect(tangram_layout::BlockId),
    /// "Neu verbinden" of an SSH/WSL block: starts only this block again.
    BlockReconnect(tangram_layout::BlockId),
    /// A switch of a view (block, entry of the view, state): drawn with a check mark and an
    /// optional colour dot. Choosing it runs the entry like [`MenuCmd::View`] but keeps the
    /// menu open and flips the mark, so that several can be switched in a row.
    Toggle(tangram_layout::BlockId, u32, Mark),
    /// Run the action with this ID of the key map; a check mark at the right shows its state (on/off).
    Switch(&'static str, bool),
    /// Saving and loading workspaces and tabs (`saved.rs`).
    Saved(crate::saved::SavedCmd),
    /// An entry of the context menu of a file tab (block, tab serial, what to do; `filetabs.rs`).
    FileTab(tangram_layout::BlockId, u64, crate::filetabs::FileTabOp),
    /// "Als Tab zu ▸ …" in the block menu of a file block: all its files become tabs of the
    /// other file block (from, into; `filetabs.rs`).
    DockFileBlock(tangram_layout::BlockId, tangram_layout::BlockId),
    /// A command of the block with this ID from the block menu (never of whatever block has the focus).
    Block(tangram_layout::BlockId, BlockOp),
    /// A greyed-out row that does nothing; the reason is its tooltip. Built with
    /// [`MenuRow::disabled`]; never reported as a chosen command.
    Disabled(DisabledReason),
}

/// What a [`MenuCmd::Block`] row does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BlockOp {
    SplitRight,
    SplitDown,
    /// Magnify, or un-magnify a magnified block.
    Magnify,
    /// Opens the search bar of the block (terminals).
    Find,
    /// Clears the terminal of the block.
    Clear,
    /// Closes the whole block (with the questions of the close button of the header).
    Close,
    /// Into a window of its own.
    Undock,
    /// Back into a tab (from the window of its own).
    Dock,
    /// Into a new tab at the end of the bar.
    ToNewTab,
}

/// The mark of a [`MenuCmd::Toggle`] row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Mark {
    pub on: bool,
    /// Colour dot behind the check mark (RGBA, not premultiplied).
    pub dot: Option<[u8; 4]>,
}

impl MenuCmd {
    /// The menu stays open after this entry was chosen.
    pub(crate) fn keeps_menu_open(self) -> bool {
        matches!(self, MenuCmd::Toggle(..))
    }
}

/// Why a menu row is greyed out (worded when it is drawn, so it follows a language switch).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DisabledReason {
    /// "Disconnect" of a block that has no connection of its own.
    NoConnectionOfItsOwn,
    RdpNotConnected,
    RdpAfterConnect,
    OwnProcessRemote,
    OwnProcessSelf,
    OwnProcessTree,
    /// "Tab speichern unter …" while the settings tab is active.
    SettingsTabNotSaved,
    /// "Move to new tab" of a block that is alone in its tab.
    OnlyBlockOfTab,
}

impl DisabledReason {
    pub(crate) fn text(self) -> Text {
        match self {
            Self::NoConnectionOfItsOwn => t::blocks::disconnect_disabled(),
            Self::RdpNotConnected => t::rdp::menu_not_connected(),
            Self::RdpAfterConnect => t::rdp::menu_after_connect(),
            Self::OwnProcessRemote => t::sys::menu_own_remote(),
            Self::OwnProcessSelf => t::sys::menu_own_self(),
            Self::OwnProcessTree => t::sys::menu_own_tree(),
            Self::SettingsTabNotSaved => t::saved::settings_tab_not_saved(),
            Self::OnlyBlockOfTab => t::block::to_new_tab_disabled(),
        }
    }
}

/// One row of the menu.
#[derive(Debug, Clone)]
pub(crate) struct MenuRow {
    /// `None`: a separator line (with `cmd` `None`); with `cmd` `None` otherwise a section heading.
    pub label: Option<Text>,
    /// Font Awesome name of the icon in front of the label.
    pub icon: &'static str,
    /// The bound shortcut ("" if the action has none).
    pub shortcut: String,
    /// `None`: a separator line.
    pub cmd: Option<MenuCmd>,
}

impl MenuRow {
    pub(crate) fn sep() -> Self {
        Self {
            label: None,
            icon: "",
            shortcut: String::new(),
            cmd: None,
        }
    }

    /// A greyed-out entry that cannot be chosen; hovering it shows `reason` as a tooltip.
    pub(crate) fn disabled(label: Text, icon: &'static str, reason: DisabledReason) -> Self {
        Self {
            label: Some(label),
            icon,
            shortcut: String::new(),
            cmd: Some(MenuCmd::Disabled(reason)),
        }
    }

    /// An entry the highlight can rest on and that can be chosen (no separator, heading or
    /// disabled row).
    pub(crate) fn selectable(&self) -> bool {
        matches!(self.cmd, Some(c) if !matches!(c, MenuCmd::Disabled(_)))
    }

    /// A section heading: a label without a command, not selectable.
    pub(crate) fn heading(label: Text) -> Self {
        Self {
            label: Some(label),
            icon: "",
            shortcut: String::new(),
            cmd: None,
        }
    }

    #[cfg(test)]
    fn is_separator(&self) -> bool {
        self.cmd.is_none() && self.label.is_none()
    }
}

const HEADING_H: f32 = 22.0;

/// Registers a widget over `rect` that takes presses and drags, so that widgets painted earlier on
/// the same layer (the views below a menu or popup) get no pointer input there. Call it before the
/// widgets of the menu itself, which then still win over it (later on the layer = on top).
pub(crate) fn shield_pointer(ui: &egui::Ui, rect: Rect) {
    ui.interact(
        rect,
        Id::unique(("pointer-shield", rect.min.x.to_bits(), rect.min.y.to_bits())),
        Sense::click_and_drag(),
    );
}

/// The content of an egui context menu, scrolling when the window is too low for it (the menu would be cut
/// off at the window's lower edge otherwise). Call it first in the closure of `context_menu`.
pub(crate) fn scrolling<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let room = ui.ctx().content_rect().max.y - ui.cursor().min.y - 8.0;
    // No line breaks: a scroll area would shrink the menu to its first entries and wrap the others.
    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
    egui::ScrollArea::vertical()
        .max_height(room.max(MENU_MIN_H))
        .show(ui, add)
        .inner
}

/// `resp.context_menu` with [`scrolling`] content.
pub(crate) fn context_menu(
    resp: &egui::Response,
    add: impl FnOnce(&mut egui::Ui),
) -> Option<egui::InnerResponse<()>> {
    resp.context_menu(|ui| scrolling(ui, add))
}

/// Least height of a scrolling context menu, however low the window.
const MENU_MIN_H: f32 = 60.0;

/// Height of a row: entry, section heading or separator.
fn row_h(r: &MenuRow) -> f32 {
    match (&r.cmd, r.label.is_none()) {
        (Some(_), _) => ROW_H,
        (None, false) => HEADING_H,
        (None, true) => SEP_H,
    }
}

/// A canonical shortcut ("Ctrl+Shift+C") as shown: key names per language ("Strg+Umschalt+C").
pub(crate) fn shortcut_text(canonical: &str) -> Text {
    match canonical.parse::<tangram_config::Chord>() {
        Ok(c) => c.label(),
        // Not a shortcut we know (never stored that way); shown as written.
        Err(_) => Text::data(canonical.to_string()),
    }
}

fn action_row(keymap: &Keymap, icon: &'static str, label: Text, id: &'static str) -> MenuRow {
    MenuRow {
        label: Some(label),
        icon,
        shortcut: keymap
            .bindings_for(id)
            .first()
            .map(ToString::to_string)
            .unwrap_or_default(),
        cmd: Some(MenuCmd::Action(id)),
    }
}

/// The connection menu of an SSH block (button in its header).
pub(crate) fn conn_rows(keymap: &Keymap) -> Vec<MenuRow> {
    vec![
        action_row(
            keymap,
            "circle-xmark",
            t::menu::end_session(),
            "conn:end-session",
        ),
        action_row(
            keymap,
            "link-slash",
            t::menu::disconnect(),
            "conn:disconnect",
        ),
    ]
}

/// The rows of the menu; shortcut texts come from the current key map. `multiexec`: state of Multiexec in
/// the active tab (`None`: the tab cannot use it, the entry is left out). The rarely used entries sit in
/// the submenus of [`sub_rows`].
pub(crate) fn rows(keymap: &Keymap, multiexec: Option<bool>) -> Vec<MenuRow> {
    use t::menu as m;
    let action = |icon, label, id: &'static str| action_row(keymap, icon, label, id);
    let sub = |icon, label, s| MenuRow {
        label: Some(label),
        icon,
        shortcut: String::new(),
        cmd: Some(MenuCmd::Submenu(s)),
    };
    let mut rows = vec![
        MenuRow::heading(m::open()),
        action("terminal", m::terminal(), "block:new"),
        action("computer", m::shell_or_connection(), "block:shell"),
        action("folder-open", m::directory(), "block:directory"),
        action("chart-line", m::system(), "block:system"),
        action("list", m::processes(), "block:processes"),
        action("plug", m::connections(), "block:connections"),
        MenuRow::sep(),
        action("window-restore", m::new_window(), "window:new"),
        action("plus", m::new_tab(), "tab:new"),
        MenuRow {
            label: Some(m::close_window()),
            icon: "xmark",
            shortcut: String::new(),
            cmd: Some(MenuCmd::CloseWindow),
        },
        MenuRow::sep(),
        action("copy", m::copy(), "term:copy"),
        action("paste", m::paste(), "term:paste"),
        action("magnifying-glass", m::find(), "term:find"),
        MenuRow::sep(),
        sub("eye", m::view(), Sub::View),
        sub("sliders", m::configuration(), Sub::Config),
        MenuRow::sep(),
        action("gear", m::settings(), "app:settings"),
        MenuRow::sep(),
        MenuRow {
            label: Some(m::about()),
            icon: "circle-info",
            shortcut: String::new(),
            cmd: Some(MenuCmd::About),
        },
        action("power-off", m::quit(), "app:quit"),
    ];
    if let Some(on) = multiexec
        && let Some(at) = rows
            .iter()
            .position(|r| r.cmd == Some(MenuCmd::Action("term:find")))
    {
        let mut row = action(crate::multiexec::ICON, m::multiexec(), "tab:multiexec");
        row.cmd = Some(MenuCmd::Switch("tab:multiexec", on));
        rows.insert(at + 1, row);
    }
    rows
}

/// The rows of a submenu, starting with "Zurück". `arrange`: show "Blöcke automatisch anordnen".
pub(crate) fn sub_rows(keymap: &Keymap, sub: Sub, arrange: bool) -> Vec<MenuRow> {
    use t::menu as m;
    let action = |icon, label, id: &'static str| action_row(keymap, icon, label, id);
    let mut rows = vec![
        MenuRow {
            label: Some(m::back()),
            icon: "chevron-left",
            shortcut: String::new(),
            cmd: Some(MenuCmd::Back),
        },
        MenuRow::sep(),
    ];
    match sub {
        Sub::View => {
            rows.extend([
                action("magnifying-glass-plus", m::zoom_in(), "app:zoom-in"),
                action("magnifying-glass-minus", m::zoom_out(), "app:zoom-out"),
                action("arrow-rotate-left", m::zoom_reset(), "app:zoom-reset"),
                action("expand", m::fullscreen(), "window:fullscreen"),
                action("table-columns", m::toggle_sidebar(), "app:sidebar"),
            ]);
            if arrange {
                rows.push(action("table-cells", m::arrange(), "tab:arrange"));
            }
        }
        Sub::Config => rows.extend([
            MenuRow {
                label: Some(m::open_settings_file()),
                icon: "file-lines",
                shortcut: String::new(),
                cmd: Some(MenuCmd::OpenSettings),
            },
            MenuRow {
                label: Some(m::open_config_dir()),
                icon: "folder-open",
                shortcut: String::new(),
                cmd: Some(MenuCmd::OpenConfigDir),
            },
        ]),
    }
    rows
}

/// Index of the first entry after "Zurück" in a submenu (where the highlight starts).
const SUB_FIRST: usize = 2;

/// What the menu wants after an input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MenuOutcome {
    None,
    Close,
    Choose(MenuCmd),
}

/// The open menu of one window.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Menu {
    /// Index of the highlighted row (never a separator).
    selected: usize,
    /// Scroll offset in points (only non-zero while the menu is higher than the window).
    scroll: f32,
    /// The highlight was moved by the keyboard: scroll it into view in the next paint.
    reveal: bool,
    /// The open submenu (its rows replace the main rows), `None`: the main rows.
    sub: Option<Sub>,
    /// Index of the main row that opened the submenu.
    from: usize,
}

/// The part of the menu that is visible: its height and the largest scroll offset.
fn visible_height(content: f32, space: f32) -> (f32, f32) {
    let h = content.min(space.max(ROW_H * 3.0));
    (h, (content - h).max(0.0))
}

impl Menu {
    pub fn new(rows: &[MenuRow]) -> Self {
        Self {
            selected: first_item(rows).unwrap_or(0),
            scroll: 0.0,
            reveal: true,
            sub: None,
            from: 0,
        }
    }

    /// The open submenu: the caller shows [`sub_rows`] instead of [`rows`].
    pub fn sub(&self) -> Option<Sub> {
        self.sub
    }

    /// Opens a submenu (highlight on its first entry) or, with `None`, goes back to the main rows
    /// (highlight on the entry that opened the submenu).
    fn go(&mut self, sub: Option<Sub>) {
        self.scroll = 0.0;
        self.reveal = true;
        if sub.is_some() {
            self.from = self.selected;
            self.selected = SUB_FIRST;
        } else {
            self.selected = self.from;
        }
        self.sub = sub;
    }

    /// Does what the menu does itself with `cmd` (opening a submenu, going back); `false`: not ours.
    fn own(&mut self, cmd: MenuCmd) -> bool {
        match cmd {
            MenuCmd::Submenu(s) => self.go(Some(s)),
            MenuCmd::Back => self.go(None),
            _ => return false,
        }
        true
    }

    /// Moves the highlight by `step` (±1) over the entries, wrapping around.
    fn step(&mut self, rows: &[MenuRow], step: isize) {
        let n = rows.len() as isize;
        let mut i = self.selected as isize;
        for _ in 0..n {
            i = (i + step).rem_euclid(n);
            if rows[i as usize].selectable() {
                self.selected = i as usize;
                self.reveal = true;
                return;
            }
        }
    }

    pub fn key(&mut self, key: egui::Key, rows: &[MenuRow]) -> MenuOutcome {
        match key {
            egui::Key::Escape if self.sub.is_some() => self.go(None),
            egui::Key::Escape => return MenuOutcome::Close,
            egui::Key::ArrowLeft if self.sub.is_some() => self.go(None),
            egui::Key::ArrowRight => {
                if let Some(MenuCmd::Submenu(s)) = rows
                    .get(self.selected)
                    .filter(|r| r.selectable())
                    .and_then(|r| r.cmd)
                {
                    self.go(Some(s));
                }
            }
            egui::Key::Enter | egui::Key::Space => {
                if let Some(row) = rows.get(self.selected).filter(|r| r.selectable())
                    && let Some(cmd) = row.cmd
                    && !self.own(cmd)
                {
                    return MenuOutcome::Choose(cmd);
                }
            }
            egui::Key::ArrowDown | egui::Key::Tab => self.step(rows, 1),
            egui::Key::ArrowUp => self.step(rows, -1),
            egui::Key::Home => {
                self.selected = first_item(rows).unwrap_or(0);
                self.reveal = true;
            }
            egui::Key::End => {
                self.selected = rows.iter().rposition(MenuRow::selectable).unwrap_or(0);
                self.reveal = true;
            }
            _ => {}
        }
        MenuOutcome::None
    }

    /// Draws the menu below `button` and handles the mouse. Returns the outcome and the area
    /// it covers.
    pub fn paint(
        &mut self,
        ui: &egui::Ui,
        button: Rect,
        window: Rect,
        rows: &[MenuRow],
    ) -> (MenuOutcome, Rect) {
        let height: f32 = rows.iter().map(row_h).sum::<f32>() + 8.0;
        let (shown_h, max_scroll) = visible_height(height, window.max.y - button.max.y - 2.0 - 6.0);
        let width = MENU_W.min(window.width() - 8.0).max(120.0);
        // Below the button, kept inside the window (header buttons sit at the right edge).
        let x = button
            .min
            .x
            .min(window.max.x - width - 4.0)
            .max(window.min.x);
        let rect = Rect::from_min_size(pos2(x, button.max.y + 2.0), vec2(width, shown_h));
        let p = ui.painter().with_clip_rect(rect);
        let p = &p;
        p.rect_filled(rect, style::round(style::RADIUS), PANEL);
        p.rect_stroke(
            rect,
            style::round(style::RADIUS),
            Stroke::new(1.0, PANEL_BORDER),
            StrokeKind::Inside,
        );
        let font = FontId::new(13.0, FontFamily::Proportional);
        let small = FontId::new(12.0, FontFamily::Proportional);
        let mut outcome = MenuOutcome::None;
        let mut switch_to = None;
        // The menu is painted on the same egui layer as the views (editor, log, ...) below it, so
        // their widgets would take the pointer through it (cursor jump in the editor). A widget
        // over the whole menu, registered before the rows, takes press and drag first.
        shield_pointer(ui, rect);
        // Scrolling: mouse wheel over the menu, scroll bar, keyboard highlight kept in view.
        let bar_track = scrollbar::track_in(rect, 1.0);
        if max_scroll > 0.0 {
            let hovered = ui.input(|i| i.pointer.hover_pos().is_some_and(|pos| rect.contains(pos)));
            if hovered {
                self.scroll -= ui.input(|i| i.smooth_scroll_delta.y);
            }
            if std::mem::take(&mut self.reveal) {
                let mut top = 4.0;
                for (i, r) in rows.iter().enumerate() {
                    let h = row_h(r);
                    if i == self.selected {
                        if top < self.scroll {
                            self.scroll = top - 4.0;
                        } else if top + h > self.scroll + shown_h {
                            self.scroll = top + h - shown_h + 4.0;
                        }
                        break;
                    }
                    top += h;
                }
            }
            self.scroll = self.scroll.clamp(0.0, max_scroll);
            // The standard bar of the drawn views; the menu is not zoomed.
            let bar = ScrollBar::new(bar_track, shown_h, height, self.scroll, max_scroll)
                .look(BarLook::zoomed(1.0));
            if let Some(pos) = bar.show(ui, p, Id::unique("app-menu-scroll"), BarDrag::Follow) {
                self.scroll = pos * max_scroll;
            }
        } else {
            self.scroll = 0.0;
            self.reveal = false;
        }
        // The rows end a little before the bar.
        let bar_w = if max_scroll > 0.0 {
            rect.max.x - bar_track.min.x + 4.0
        } else {
            0.0
        };
        let mut y = rect.min.y + 4.0 - self.scroll;
        for (i, row) in rows.iter().enumerate() {
            let Some(cmd) = row.cmd else {
                if let Some(label) = &row.label {
                    // Section heading (not selectable).
                    p.text_t(
                        pos2(rect.min.x + 14.0, y + HEADING_H / 2.0 + 1.0),
                        Align2::LEFT_CENTER,
                        label,
                        FontId::new(11.5, FontFamily::Proportional),
                        DIM.c(),
                    );
                    y += HEADING_H;
                    continue;
                }
                let line = y + SEP_H / 2.0;
                p.line_segment(
                    [
                        pos2(rect.min.x + 8.0, line),
                        pos2(rect.max.x - 8.0 - bar_w, line),
                    ],
                    Stroke::new(1.0, MENU_SEPARATOR),
                );
                y += SEP_H;
                continue;
            };
            let r =
                Rect::from_min_size(pos2(rect.min.x + 4.0, y), vec2(width - 8.0 - bar_w, ROW_H));
            y += ROW_H;
            if r.max.y < rect.min.y || r.min.y > rect.max.y {
                continue;
            }
            let resp = ui.interact(
                r.intersect(rect),
                Id::unique(("app-menu-row", i)),
                Sense::CLICK,
            );
            let enabled = row.selectable();
            if enabled && resp.hovered() && ui.input(|i| i.pointer.delta() != egui::Vec2::ZERO) {
                self.selected = i;
            }
            if let MenuCmd::Disabled(reason) = cmd {
                resp.clone().on_hover_t(reason.text());
            }
            let chosen = enabled && self.selected == i;
            if chosen {
                p.rect_filled(r, style::round(style::RADIUS_SM), SELECTED);
            }
            // On the tinted selected row the secondary text would be too faint.
            let side = if chosen { TEXT } else { DIM };
            let mut label_x = 34.0;
            if let MenuCmd::Toggle(_, _, mark) = cmd {
                // Check mark, colour dot (or its space), then the label: all switches line up.
                label_x = 54.0;
                if mark.on {
                    crate::icons::paint(
                        p,
                        "check",
                        r.left_center() + vec2(16.0, 0.0),
                        12.0,
                        TEXT.c(),
                    );
                }
                if let Some([cr, cg, cb, ca]) = mark.dot {
                    let col = egui::Color32::from_rgba_unmultiplied(cr, cg, cb, ca);
                    p.circle_filled(r.left_center() + vec2(40.0, 0.0), 4.5, col);
                }
            } else if !row.icon.is_empty() {
                crate::icons::paint(
                    p,
                    row.icon,
                    r.left_center() + vec2(18.0, 0.0),
                    13.0,
                    if chosen { TEXT.c() } else { DIM.c() },
                );
            }
            p.text_t(
                r.left_center() + vec2(label_x, 0.0),
                Align2::LEFT_CENTER,
                row.label.as_ref().unwrap_or(&Text::data("")),
                font.clone(),
                if enabled { TEXT.c() } else { DIM.c() },
            );
            let mut right = 10.0;
            if let MenuCmd::Switch(_, on) = cmd {
                // The state at the right end, before the shortcut.
                if on {
                    crate::icons::paint(
                        p,
                        "check",
                        r.right_center() - vec2(18.0, 0.0),
                        12.0,
                        TEXT.c(),
                    );
                }
                right = 34.0;
            }
            if !row.shortcut.is_empty() {
                // The keys as configured (canonical names; shown per language).
                p.text_t(
                    r.right_center() - vec2(right, 0.0),
                    Align2::RIGHT_CENTER,
                    shortcut_text(&row.shortcut),
                    small.clone(),
                    side.c(),
                );
            }
            if let MenuCmd::Submenu(_) = cmd {
                crate::icons::paint(
                    p,
                    "angle-right",
                    r.right_center() - vec2(16.0, 0.0),
                    12.0,
                    side.c(),
                );
            }
            if enabled && resp.clicked() {
                if matches!(cmd, MenuCmd::Submenu(_) | MenuCmd::Back) {
                    switch_to = Some(cmd);
                } else {
                    outcome = MenuOutcome::Choose(cmd);
                }
            }
        }
        if let Some(cmd) = switch_to {
            self.own(cmd);
            ui.ctx().request_repaint();
        }
        // A press outside the menu and its button closes it (the button toggles itself).
        let pressed_outside = ui.input(|i| {
            i.pointer.any_pressed()
                && i.pointer
                    .interact_pos()
                    .is_some_and(|pos| !rect.contains(pos) && !button.contains(pos))
        });
        if pressed_outside && outcome == MenuOutcome::None {
            outcome = MenuOutcome::Close;
        }
        (outcome, rect)
    }
}

/// Height of a menu with these rows (context menus open above the pointer when it does not fit
/// below).
pub(crate) fn height(rows: &[MenuRow]) -> f32 {
    rows.iter().map(row_h).sum::<f32>() + 8.0
}

fn first_item(rows: &[MenuRow]) -> Option<usize> {
    rows.iter().position(MenuRow::selectable)
}

/// Opens a file or folder with the program the system has for it. Windows: the shell "open"
/// verb; without an association a text file goes to Notepad. Unix: `xdg-open` or `gio open` (`opener.rs`).
pub(crate) fn open_path(path: &Path) -> Result<(), Text> {
    #[cfg(windows)]
    {
        use tangram_base::wide::wide;
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let verb = wide("open");
        let file = wide(path);
        // SAFETY: both strings are NUL-terminated and outlive the call; the other arguments
        // may be null. A result above 32 means success.
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        if result as usize > 32 {
            return Ok(());
        }
        if path.is_dir() {
            return Err(t::menu::open_failed(path.display()));
        }
        std::process::Command::new("notepad.exe")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(t::menu::editor_failed)
    }
    #[cfg(unix)]
    {
        crate::opener::open(path)
    }
}

/// License notices of the bundled fonts, shown in the "About" dialog.
pub(crate) const NOTICES: &str = include_str!("../../THIRD-PARTY-NOTICES.md");

/// The first lines of [`about_lines`] (version, license) stand beside the logo in the dialog's head.
pub(crate) const ABOUT_HEAD_LINES: usize = 2;

/// Text lines of the "About" dialog.
pub(crate) fn about_lines(paths: &tangram_config::Paths) -> Vec<Text> {
    let mut lines = vec![
        t::menu::about_version(crate::version::current()),
        t::menu::about_license(env!("CARGO_PKG_LICENSE")),
    ];
    lines.extend(about_folder_lines(paths));
    lines.push(t::menu::about_no_telemetry());
    lines
}

/// Where the settings and data live: in portable mode one line naming the data folder next to the program,
/// otherwise the configuration and the data folder.
fn about_folder_lines(paths: &tangram_config::Paths) -> Vec<Text> {
    match paths.portable_dir() {
        Some(dir) => vec![t::menu::about_portable(dir.display())],
        None => vec![
            t::menu::about_config(paths.config_dir.display()),
            t::menu::about_data(paths.state_dir.display()),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use tangram_i18n::Lang;

    /// A view widget that takes drags (like an editor) under a menu area: with the shield, a press
    /// on the menu does not reach it; without it (and outside the menu) it does.
    #[test]
    fn menu_shield_keeps_presses_from_the_view_below() {
        let view = Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 400.0));
        let menu = Rect::from_min_size(pos2(100.0, 100.0), vec2(120.0, 120.0));
        let (view_id, row_id) = (Id::unique("view"), Id::unique("row"));
        let run = |shield: bool, at: egui::Pos2| -> (bool, bool) {
            let ctx = egui::Context::default();
            let frame = |events: Vec<egui::Event>| {
                let mut down = (false, false);
                let raw = egui::RawInput {
                    events,
                    screen_rect: Some(view),
                    ..Default::default()
                };
                let mut out = ctx.run_ui(raw, |ui| {
                    let below = ui.interact(view, view_id, Sense::click_and_drag());
                    if shield {
                        shield_pointer(ui, menu);
                    }
                    let row = ui.interact(menu, row_id, Sense::CLICK);
                    down = (
                        below.is_pointer_button_down_on(),
                        row.is_pointer_button_down_on(),
                    );
                });
                out.textures_delta.clear();
                down
            };
            frame(vec![]);
            frame(vec![egui::Event::PointerMoved(at)]);
            frame(vec![egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Default::default(),
            }]);
            frame(vec![])
        };
        let inside = pos2(150.0, 150.0);
        let outside = pos2(300.0, 300.0);
        assert_eq!(run(true, inside), (false, true), "menu row gets it");
        assert_eq!(run(true, outside), (true, false), "outside: the view");
        assert!(run(false, inside).0, "without the shield the view took it");
    }

    /// The German label of a row ("" for a separator).
    fn de(r: &MenuRow) -> String {
        r.label
            .as_ref()
            .map_or_else(String::new, |l| l.resolve_in(Lang::De))
    }

    #[test]
    fn about_names_the_portable_data_folder() {
        let home = tangram_config::Paths::in_home("C:/x");
        let standard = about_lines(&home);
        assert_eq!(standard.len(), ABOUT_HEAD_LINES + 3);
        assert!(
            standard[2]
                .resolve_in(Lang::En)
                .starts_with("Configuration:")
        );

        let mut portable = home;
        portable.config_dir = std::path::PathBuf::from("C:/app/data/config");
        portable.state_dir = std::path::PathBuf::from("C:/app/data/state");
        portable.mode = tangram_config::PathMode::Portable;
        let lines = about_lines(&portable);
        assert_eq!(lines.len(), ABOUT_HEAD_LINES + 2);
        let en = lines[2].resolve_in(Lang::En);
        assert!(en.starts_with("Portable mode – data in "), "{en}");
        assert!(en.contains("data"), "{en}");
        assert!(
            lines[2]
                .resolve_in(Lang::De)
                .starts_with("Portabler Modus – Daten in ")
        );
    }

    #[test]
    fn switches_keep_the_menu_open() {
        let id = tangram_layout::BlockId(1);
        let mark = Mark {
            on: true,
            dot: None,
        };
        assert!(MenuCmd::Toggle(id, 0, mark).keeps_menu_open());
        assert!(!MenuCmd::View(id, 0).keeps_menu_open());
    }

    #[test]
    fn rows_are_translated() {
        let r = rows(&Keymap::defaults(), Some(false));
        let en = |r: &MenuRow| r.label.as_ref().map(|l| l.resolve_in(Lang::En));
        assert_eq!(en(&r[0]).as_deref(), Some("Open"));
        assert_eq!(en(&r[1]).as_deref(), Some("Terminal"));
        let new_window = r.iter().find(|r| de(r) == "Neues Fenster").unwrap();
        assert_eq!(en(new_window).as_deref(), Some("New window"));
    }

    #[test]
    fn shortcuts_are_shown_with_the_key_names_of_the_language() {
        let s = shortcut_text("Ctrl+Shift+C");
        assert_eq!(s.resolve_in(Lang::De), "Strg+Umschalt+C");
        assert_eq!(s.resolve_in(Lang::En), "Ctrl+Shift+C");
        assert_eq!(shortcut_text("Ctrl+Plus").resolve_in(Lang::De), "Strg+Plus");
        assert_eq!(shortcut_text("").resolve_in(Lang::De), "");
        // The key of "Rename tab" and "Close tab" in the tab menu.
        let k = crate::tabstyle::TabKeys::from_keymap(&Keymap::defaults());
        assert_eq!(k.rename, "F2");
        assert_eq!(k.close, "Alt+Shift+W");
        assert_eq!(k.arrange, "");
    }

    #[test]
    fn rows_show_bound_shortcuts() {
        let r = rows(&Keymap::defaults(), Some(false));
        let by = |l: &str| r.iter().find(|r| de(r) == l).unwrap().shortcut.clone();
        assert_eq!(by("Neues Fenster"), "Alt+Shift+N");
        assert_eq!(by("Kopieren"), "Ctrl+Shift+C");
        assert_eq!(by("Einstellungen"), "Ctrl+,");
        assert_eq!(by("Beenden"), "", "quit has no default shortcut");
        assert_eq!(by("Fenster schließen"), "");
        assert_eq!(by("Verbindungen"), "Alt+Shift+G");
    }

    #[test]
    fn rows_follow_the_user_keymap() {
        let mut o = BTreeMap::new();
        o.insert("app:quit".to_string(), vec!["Ctrl+Alt+F4".to_string()]);
        o.insert("tab:new".to_string(), vec![]);
        let (km, _) = Keymap::with_overrides(&o).unwrap();
        let r = rows(&km, None);
        let by = |l: &str| r.iter().find(|r| de(r) == l).unwrap().shortcut.clone();
        assert_eq!(by("Beenden"), "Ctrl+Alt+F4");
        assert_eq!(by("Neuer Tab"), "");
    }

    #[test]
    fn every_menu_action_exists_and_structure_is_sane() {
        let r = rows(&Keymap::defaults(), Some(false));
        for row in &r {
            if let Some(MenuCmd::Action(id) | MenuCmd::Switch(id, _)) = row.cmd {
                assert!(crate::actions::Action::from_id(id).is_some(), "{id}");
            }
        }
        assert!(
            r.first()
                .is_some_and(|r| r.cmd.is_none() && !r.is_separator())
        );
        assert!(r.last().is_some_and(|r| r.cmd.is_some()));
        assert!(
            r.windows(2)
                .all(|w| !(w[0].is_separator() && w[1].is_separator())),
            "no two separators in a row"
        );
        assert!(
            r.windows(2)
                .all(|w| !(w[0].cmd.is_none() && !w[0].is_separator()) || w[1].cmd.is_some()),
            "a heading is followed by an entry"
        );
        assert_eq!(
            r.last().and_then(|r| r.cmd),
            Some(MenuCmd::Action("app:quit"))
        );
    }

    #[test]
    fn the_multiexec_switch_shows_the_state_of_the_active_tab() {
        let km = Keymap::defaults();
        let find = |r: &[MenuRow]| r.iter().position(|r| de(r) == "Multiexec ein/aus");
        assert_eq!(
            find(&rows(&km, None)),
            None,
            "a tab without blocks has none"
        );
        let off = rows(&km, Some(false));
        let at = find(&off).unwrap();
        assert_eq!(de(&off[at - 1]), "Suchen");
        assert_eq!(off[at].cmd, Some(MenuCmd::Switch("tab:multiexec", false)));
        assert!(!MenuCmd::Switch("tab:multiexec", false).keeps_menu_open());
        let on = rows(&km, Some(true));
        assert_eq!(on[at].cmd, Some(MenuCmd::Switch("tab:multiexec", true)));
    }

    #[test]
    fn the_arrange_entry_is_there_for_tabs_with_blocks_only() {
        let km = Keymap::defaults();
        let has = |r: &[MenuRow]| {
            r.iter()
                .any(|r| r.cmd == Some(MenuCmd::Action("tab:arrange")))
        };
        assert!(!has(&sub_rows(&km, Sub::View, false)));
        let r = sub_rows(&km, Sub::View, true);
        let at = r
            .iter()
            .position(|r| r.cmd == Some(MenuCmd::Action("tab:arrange")))
            .unwrap();
        assert_eq!(de(&r[at]), "Blöcke automatisch anordnen");
        assert!(!has(&rows(&km, Some(false))), "not in the main rows");
    }

    #[test]
    fn rarely_used_entries_sit_in_submenus() {
        let km = Keymap::defaults();
        let main = rows(&km, Some(false));
        let ids = |r: &[MenuRow]| r.iter().filter_map(|r| r.cmd).collect::<Vec<_>>();
        let m = ids(&main);
        for gone in [
            MenuCmd::Action("app:zoom-in"),
            MenuCmd::Action("app:zoom-out"),
            MenuCmd::Action("app:zoom-reset"),
            MenuCmd::Action("window:fullscreen"),
            MenuCmd::Action("app:sidebar"),
            MenuCmd::OpenSettings,
            MenuCmd::OpenConfigDir,
        ] {
            assert!(!m.contains(&gone), "{gone:?} belongs in a submenu");
        }
        assert!(m.contains(&MenuCmd::Submenu(Sub::View)));
        assert!(m.contains(&MenuCmd::Submenu(Sub::Config)));
        let view = sub_rows(&km, Sub::View, false);
        assert_eq!(view[0].cmd, Some(MenuCmd::Back));
        assert!(view[1].is_separator());
        assert!(view[SUB_FIRST].selectable());
        let labels: Vec<_> = view.iter().map(de).collect();
        assert_eq!(
            labels[SUB_FIRST..],
            [
                "Zoom vergrößern",
                "Zoom verkleinern",
                "Zoom zurücksetzen",
                "Vollbild",
                "Seitenleiste ein-/ausblenden"
            ]
        );
        assert_eq!(view[SUB_FIRST].shortcut, "Ctrl+Plus");
        let cfg = sub_rows(&km, Sub::Config, true);
        assert_eq!(
            cfg.iter().filter_map(|r| r.cmd).collect::<Vec<_>>(),
            [MenuCmd::Back, MenuCmd::OpenSettings, MenuCmd::OpenConfigDir]
        );
        // Everything fits a window of 1000 points without scrolling (also with saved entries: a
        // handful of rows).
        assert!(
            height(&main) + 5.0 * ROW_H < 1000.0 - 40.0,
            "{}",
            height(&main)
        );
    }

    #[test]
    fn the_menu_opens_and_leaves_submenus_itself() {
        let km = Keymap::defaults();
        let main = rows(&km, Some(false));
        let mut m = Menu::new(&main);
        let at = main
            .iter()
            .position(|r| r.cmd == Some(MenuCmd::Submenu(Sub::Config)))
            .unwrap();
        while m.selected != at {
            m.key(egui::Key::ArrowDown, &main);
        }
        // Right opens it without reporting a command.
        assert_eq!(m.key(egui::Key::ArrowRight, &main), MenuOutcome::None);
        assert_eq!(m.sub(), Some(Sub::Config));
        let cfg = sub_rows(&km, Sub::Config, false);
        assert_eq!(
            m.key(egui::Key::Enter, &cfg),
            MenuOutcome::Choose(MenuCmd::OpenSettings),
            "the highlight starts on the first entry, not on Back"
        );
        // Esc goes back one level (highlight on "Konfiguration"), a second Esc closes the menu.
        assert_eq!(m.key(egui::Key::Escape, &cfg), MenuOutcome::None);
        assert_eq!(m.sub(), None);
        assert_eq!(m.selected, at);
        assert_eq!(m.key(egui::Key::Escape, &main), MenuOutcome::Close);
        // Enter on the entry opens it too; Left and the Back row leave it.
        assert_eq!(m.key(egui::Key::Enter, &main), MenuOutcome::None);
        assert_eq!(m.sub(), Some(Sub::Config));
        m.key(egui::Key::ArrowLeft, &cfg);
        assert_eq!(m.sub(), None);
        m.key(egui::Key::Enter, &main);
        m.key(egui::Key::Home, &cfg);
        assert_eq!(m.key(egui::Key::Enter, &cfg), MenuOutcome::None);
        assert_eq!(m.sub(), None, "Back");
    }

    #[test]
    fn open_section_groups_the_block_kinds() {
        let r = rows(&Keymap::defaults(), Some(false));
        let start = r.iter().position(|r| de(r) == "Öffnen").unwrap();
        assert_eq!(start, 0, "the menu begins with the group");
        assert!(r[start].cmd.is_none(), "the heading is not selectable");
        let ids: Vec<_> = r[start + 1..]
            .iter()
            .take_while(|r| r.cmd.is_some())
            .filter_map(|r| match r.cmd {
                Some(MenuCmd::Action(id)) => Some(id),
                _ => None,
            })
            .collect();
        assert_eq!(
            ids,
            [
                "block:new",
                "block:shell",
                "block:directory",
                "block:system",
                "block:processes",
                "block:connections"
            ]
        );
        assert_eq!(de(&r[1]), "Terminal");
        assert_eq!(r[1].shortcut, "Alt+N");
        assert_eq!(de(&r[2]), "Shell oder Verbindung …");
        assert_eq!(r[2].shortcut, "Alt+G");
        assert_eq!(
            r[2].label.as_ref().unwrap().resolve_in(Lang::En),
            "Shell or connection …"
        );
        // No shortcut from the factory for System; a bound one is shown.
        assert!(r[start + 4].shortcut.is_empty());
        let mut o = BTreeMap::new();
        o.insert("block:system".to_string(), vec!["Alt+Shift+Y".to_string()]);
        let (km, _) = Keymap::with_overrides(&o).unwrap();
        let r = rows(&km, Some(false));
        let sys = r.iter().find(|r| de(r) == "System").unwrap();
        assert_eq!(sys.shortcut, "Alt+Shift+Y");
        assert_eq!(row_h(&r[start]), HEADING_H);
    }

    #[test]
    fn keys_skip_separators_and_wrap() {
        let r = rows(&Keymap::defaults(), Some(false));
        let mut m = Menu::new(&r);
        assert_eq!(
            m.key(egui::Key::Enter, &r),
            MenuOutcome::Choose(MenuCmd::Action("block:new"))
        );
        m.key(egui::Key::ArrowUp, &r); // wraps to the last entry
        assert_eq!(
            m.key(egui::Key::Enter, &r),
            MenuOutcome::Choose(MenuCmd::Action("app:quit"))
        );
        m.key(egui::Key::Home, &r);
        for _ in 0..3 {
            m.key(egui::Key::ArrowDown, &r);
        }
        // Terminal, shell, directory, system
        assert_eq!(
            m.key(egui::Key::Enter, &r),
            MenuOutcome::Choose(MenuCmd::Action("block:system"))
        );
        m.key(egui::Key::End, &r);
        assert_eq!(
            m.key(egui::Key::Enter, &r),
            MenuOutcome::Choose(MenuCmd::Action("app:quit"))
        );
        assert_eq!(m.key(egui::Key::Escape, &r), MenuOutcome::Close);
        assert_eq!(m.key(egui::Key::A, &r), MenuOutcome::None);
    }

    #[test]
    fn disabled_rows_cannot_be_chosen_or_highlighted() {
        let rows = vec![
            MenuRow::disabled(
                Text::data("Beenden"),
                "circle-xmark",
                DisabledReason::OwnProcessSelf,
            ),
            MenuRow {
                label: Some(Text::data("Suchen")),
                icon: "",
                shortcut: String::new(),
                cmd: Some(MenuCmd::Action("find")),
            },
            MenuRow::disabled(
                Text::data("Baum beenden"),
                "sitemap",
                DisabledReason::OwnProcessTree,
            ),
        ];
        assert!(!rows[0].selectable() && rows[1].selectable() && !rows[2].selectable());
        let mut m = Menu::new(&rows);
        // The highlight starts on the first usable entry, never on the greyed-out one.
        assert_eq!(
            m.key(egui::Key::Enter, &rows),
            MenuOutcome::Choose(MenuCmd::Action("find"))
        );
        m.key(egui::Key::ArrowDown, &rows);
        m.key(egui::Key::ArrowDown, &rows);
        assert_eq!(
            m.key(egui::Key::Enter, &rows),
            MenuOutcome::Choose(MenuCmd::Action("find")),
            "arrow keys step over greyed-out rows"
        );
        m.key(egui::Key::End, &rows);
        assert_eq!(
            m.key(egui::Key::Enter, &rows),
            MenuOutcome::Choose(MenuCmd::Action("find"))
        );
        // A menu with only greyed-out rows offers nothing to choose.
        let only = vec![MenuRow::disabled(
            Text::data("Beenden"),
            "",
            DisabledReason::OwnProcessSelf,
        )];
        let mut m = Menu::new(&only);
        assert_eq!(m.key(egui::Key::Enter, &only), MenuOutcome::None);
    }
}
