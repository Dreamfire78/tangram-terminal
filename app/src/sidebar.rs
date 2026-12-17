//! The widget sidebar: a narrow bar at the left or right edge of every window with
//! one button per widget of `widgets.toml`. Side, labels and visibility come from `[sidebar]`
//! in `settings.toml`; both files are live (the config watcher replaces `Config`).
//!
//! Icons are drawn with the egui painter (strokes only, no font glyphs and no image files).
//! Widgets act through [`TangramApp::run_sidebar`]: `terminal` and `command` open a new block in
//! the active tab, `connections` opens the connections block, `settings` runs the action
//! `app:settings` / `app:settings:sidebar` (settings tab).

use eframe::egui::{
    self, Align2, Color32, FontFamily, FontId, Id, Painter, Pos2, Rect, Sense, Stroke, pos2, vec2,
};
use tangram_config::{SidebarSide, WidgetDef, WidgetKind, WidgetTarget};
use tangram_layout::{BlockSpec, Connection, RunSpec};

use crate::actions::Action;
use crate::app::{DIM_TEXT, HEADER_TEXT, NoticeSource, STRONG_TEXT, TangramApp};
use crate::block::BlockView;
use crate::connview::{OpenRow, Target};
use crate::palette::{AppColor, Tok};
use crate::render::Metrics;
use crate::style;
use tangram_i18n::{Text, t};
use tangram_i18n_egui::{PainterText, ResponseText, UiText};

/// Width of the bar with icons only / the least width with labels.
pub(crate) const ICON_BAR_W: f32 = 32.0;
pub(crate) const LABEL_BAR_W: f32 = 56.0;
/// The most the bar grows for a long label (own widget names); longer labels end in "…" and the
/// tooltip names them in full.
pub(crate) const MAX_LABEL_BAR_W: f32 = 96.0;
/// Room around the longest label: item margins (2 x 2), text margin and rounding.
const LABEL_PAD: f32 = 14.0;
/// Narrower windows (logical points) show icons only, whatever `sidebar.labels` says.
pub(crate) const NARROW_BELOW_W: f32 = 700.0;
/// Font of the labels.
const LABEL_FONT_SIZE: f32 = 10.0;
const ITEM_H_ICON: f32 = 30.0;
const ITEM_H_LABEL: f32 = 46.0;
const ICON_SIZE: f32 = 16.0;

const BAR_BG: Tok = Tok(AppColor::SidebarBg);
const BAR_LINE: Tok = Tok(AppColor::Separator);
const HOVER_BG: Tok = Tok(AppColor::SidebarHover);

/// What the user did in the sidebar.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum SidebarCmd {
    /// Click on widget `i` of the list.
    Activate(usize),
    /// Context menu of widget `i`: open its block once for this machine (`None`) or for an open
    /// connection, whatever target the widget has.
    OpenOn(usize, Option<Target>),
    /// Context menu: hide the sidebar.
    Hide,
    /// Context menu: labels on/off (`sidebar.labels`, like the setting).
    ToggleLabels,
    /// Context menu: "Seitenleiste anpassen …".
    Customize,
}

/// Splits the window's content `full` (below the tab bar, above the status bar) into the block
/// area and the sidebar rectangle (`None` while the sidebar is hidden).
pub(crate) fn split_area(
    full: Rect,
    visible: bool,
    side: SidebarSide,
    bar_w: f32,
) -> (Rect, Option<Rect>) {
    if !visible {
        return (full, None);
    }
    let w = bar_w.min(full.width() / 3.0);
    match side {
        SidebarSide::Right => (
            Rect::from_min_max(full.min, pos2(full.max.x - w, full.max.y)),
            Some(Rect::from_min_max(
                pos2(full.max.x - w, full.min.y),
                full.max,
            )),
        ),
        SidebarSide::Left => (
            Rect::from_min_max(pos2(full.min.x + w, full.min.y), full.max),
            Some(Rect::from_min_max(
                full.min,
                pos2(full.min.x + w, full.max.y),
            )),
        ),
    }
}

/// Whether the labels are drawn: the setting is on and the window (logical width) is wide enough.
/// The setting itself stays as it is.
pub(crate) fn labels_shown(setting: bool, window_w: f32) -> bool {
    setting && window_w >= NARROW_BELOW_W
}

/// Width of the bar: icons only, or as wide as the longest label (`longest`, points) needs, but
/// not narrower than [`LABEL_BAR_W`] and not wider than [`MAX_LABEL_BAR_W`].
pub(crate) fn bar_width(labels: bool, longest: f32) -> f32 {
    if !labels {
        return ICON_BAR_W;
    }
    let want = if longest.is_finite() { longest } else { 0.0 } + LABEL_PAD;
    want.clamp(LABEL_BAR_W, MAX_LABEL_BAR_W)
}

/// Rectangle of button `i` in the bar.
fn item_rect(bar: Rect, i: usize, labels: bool) -> Rect {
    let h = if labels { ITEM_H_LABEL } else { ITEM_H_ICON };
    let top = bar.min.y + 6.0 + i as f32 * h;
    Rect::from_min_size(pos2(bar.min.x + 2.0, top), vec2(bar.width() - 4.0, h - 2.0))
}

/// Rectangle of the `i`-th button from the bottom of the bar.
fn bottom_item_rect(bar: Rect, i: usize, labels: bool) -> Rect {
    let h = if labels { ITEM_H_LABEL } else { ITEM_H_ICON };
    let bottom = bar.max.y - 6.0 - i as f32 * h;
    Rect::from_min_max(
        pos2(bar.min.x + 2.0, bottom - (h - 2.0)),
        pos2(bar.max.x - 2.0, bottom),
    )
}

/// Where the widgets go: the settings button(s) at the bottom (apart from the rest), all
/// others from the top in their order. Returns per widget its rectangle, or `None` if it
/// does not fit; `separator` is the y of the line above the bottom group.
fn item_rects(bar: Rect, kinds: &[WidgetKind], labels: bool) -> (Vec<Option<Rect>>, Option<f32>) {
    let bottom_n = kinds.iter().filter(|k| **k == WidgetKind::Settings).count();
    // Lowest y the top group may use: a gap above the bottom group.
    let bottom_top = match bottom_n {
        0 => bar.max.y,
        n => bottom_item_rect(bar, n - 1, labels).min.y - 4.0,
    };
    let (mut top_i, mut bottom_k) = (0, 0);
    let mut out = Vec::with_capacity(kinds.len());
    for k in kinds {
        if *k == WidgetKind::Settings {
            let r = bottom_item_rect(bar, bottom_n - 1 - bottom_k, labels);
            bottom_k += 1;
            out.push((r.min.y >= bar.min.y).then_some(r));
        } else {
            let r = item_rect(bar, top_i, labels);
            top_i += 1;
            out.push((r.max.y <= bottom_top).then_some(r));
        }
    }
    (out, (bottom_n > 0).then_some(bottom_top + 2.0))
}

/// Tooltip text of a widget: label, and what it does.
pub(crate) fn tooltip(w: &WidgetDef) -> Text {
    use t::sidebar as sb;
    // The label is data (widgets.toml).
    let mut lines = vec![w.display_label()];
    match w.kind {
        WidgetKind::Terminal | WidgetKind::Command => {
            if let Some(c) = &w.command {
                lines.push(sb::tip_command(c));
            }
            if let Some(c) = w.connection.as_deref().filter(|c| !c.is_empty()) {
                lines.push(sb::tip_connection(c));
            }
            if let Some(p) = w.profile.as_deref().filter(|c| !c.is_empty()) {
                lines.push(sb::tip_shell(p));
            }
            if let Some(d) = w.cwd.as_deref().filter(|c| !c.is_empty()) {
                lines.push(sb::tip_folder(d));
            }
        }
        WidgetKind::Directory => {
            lines.push(match (nonempty(&w.cwd), w.target) {
                (Some(d), _) => sb::tip_open_folder(d),
                (None, WidgetTarget::Local) => sb::tip_open_local_folder(),
                (None, _) => sb::tip_open_active_folder(),
            });
            lines.push(target_line(w));
        }
        WidgetKind::System => {
            lines.push(sb::tip_system());
            lines.push(target_line(w));
        }
        WidgetKind::Processes => {
            lines.push(sb::tip_processes());
            lines.push(target_line(w));
        }
        WidgetKind::Connections => lines.push(sb::tip_connections()),
        WidgetKind::Rdp => lines.push(sb::tip_rdp()),
        WidgetKind::Multiexec => lines.push(sb::tip_multiexec()),
        WidgetKind::Settings => lines.push(sb::tip_settings()),
    }
    crate::closing::join_lines(lines)
}

/// The line of a tooltip that names the machine a widget with a target opens its block for.
fn target_line(w: &WidgetDef) -> Text {
    use t::sidebar as sb;
    match w.target {
        WidgetTarget::Local => sb::tip_target_local(),
        WidgetTarget::Active => sb::tip_target_active(),
        WidgetTarget::Connection => {
            sb::tip_target_connection(Text::data(w.connection.clone().unwrap_or_default()))
        }
    }
}

fn nonempty(s: &Option<String>) -> Option<&str> {
    s.as_deref().map(str::trim).filter(|c| !c.is_empty())
}

/// The block a `terminal` / `command` widget opens: always its own connection ("Lokal" is a local
/// shell, never the connection of the active block). `Err` is a message for the user.
pub(crate) fn widget_spec(
    w: &WidgetDef,
    has_profile: impl Fn(&str) -> bool,
    check_connection: impl Fn(&str) -> Result<(), Text>,
) -> Result<BlockSpec, Text> {
    let conn = nonempty(&w.connection);
    let profile = nonempty(&w.profile);
    let cwd = nonempty(&w.cwd);
    let line = nonempty(&w.command);
    if w.kind == WidgetKind::Command && line.is_none() {
        return Err(t::sidebar::no_command(w.display_label()));
    }
    if let Some(c) = conn {
        check_connection(c).map_err(|e| t::sidebar::unknown_connection(c, e, w.display_label()))?;
    }
    if let Some(p) = profile
        && !has_profile(p)
    {
        return Err(t::sidebar::unknown_profile(w.display_label(), p));
    }
    let run = if w.kind == WidgetKind::Command {
        line.map(|l| RunSpec {
            line: l.to_owned(),
            title: w.display_label().resolve(),
        })
    } else {
        None
    };
    Ok(BlockSpec::Terminal {
        profile: profile.unwrap_or_default().to_owned(),
        connection: conn.map_or(Connection::Local, |name| Connection::Ssh {
            name: name.to_owned(),
        }),
        cwd: cwd.map(str::to_owned),
        zoom_percent: tangram_layout::DEFAULT_ZOOM_PERCENT,
        run,
        durable: None,
        durable_mode: None,
        run_as: None,
        admin: false,
    })
}

/// Turns the shell `command` into one that runs `run.line` and ends (arguments by shell type).
pub(crate) fn apply_run(command: &mut tangram_term::CommandSpec, run: &RunSpec) {
    let program = command.program.to_string_lossy().to_lowercase();
    let stem = std::path::Path::new(&program)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let line = run.line.as_str();
    let args: Vec<&str> = match stem.as_str() {
        "cmd" => vec!["/d", "/c", line],
        "powershell" | "pwsh" => vec!["-NoLogo", "-Command", line],
        "wsl" => vec!["-e", "sh", "-c", line],
        _ => vec!["-c", line],
    };
    command.args = args.into_iter().map(Into::into).collect();
}

/// The view of a restored command block: nothing runs before the user presses Enter.
pub(crate) fn waiting_view(run: &RunSpec) -> BlockView {
    let title = if run.title.is_empty() {
        run.line.clone()
    } else {
        run.title.clone()
    };
    let mut view = BlockView::failed(title, t::sidebar::waiting_command(&run.line));
    view.waiting_for_enter = true;
    view
}

impl TangramApp {
    /// Sidebar settings of the running configuration: visible, side, labels (the setting).
    fn sidebar_layout(&self) -> (bool, SidebarSide, bool) {
        let s = &self.config.settings.sidebar;
        (s.visible, s.side, s.labels)
    }

    /// Fixes labels and width of this window's sidebar for the frame: labels as set, but off in a
    /// narrow window; the width follows the longest label in the language in use.
    pub(crate) fn measure_sidebar(&mut self, painter: &Painter, window_w: f32) {
        let labels = labels_shown(self.config.settings.sidebar.labels, window_w);
        let longest = if labels {
            let font = FontId::new(LABEL_FONT_SIZE, FontFamily::Proportional);
            self.config
                .widgets
                .iter()
                .map(|w| {
                    painter
                        .layout_no_wrap_t(
                            Text::data(w.display_label().resolve()),
                            font.clone(),
                            Color32::WHITE,
                        )
                        .size()
                        .x
                })
                .fold(0.0, f32::max)
        } else {
            0.0
        };
        self.win.sidebar_labels = labels;
        self.win.sidebar_w = bar_width(labels, longest);
    }

    /// Splits the part of the window below the tab bar into the main part (blocks and status
    /// bar) and the sidebar, which reaches down to the bottom of the window (see
    /// [`split_area`]).
    pub(crate) fn split_sidebar(&self, below_tabs: Rect) -> (Rect, Option<Rect>) {
        let (v, side, _) = self.sidebar_layout();
        split_area(below_tabs, v, side, self.win.sidebar_w)
    }

    /// Shows or hides the sidebar (`app:sidebar`): writes `[sidebar] visible` to
    /// `settings.toml` and applies it at once (the watcher then reads the same value).
    pub(crate) fn toggle_sidebar(&mut self) {
        let visible = !self.config.settings.sidebar.visible;
        match tangram_config::set_setting(&self.config.paths, "sidebar", "visible", visible) {
            Ok(_) => self.config.settings.sidebar.visible = visible,
            Err(e) => self.notify(
                NoticeSource::Config,
                true,
                t::sidebar::toggle_failed(e.text()),
            ),
        }
    }

    /// Labels on/off (`sidebar.labels`): the setting of "Einstellungen › Seitenleiste", written to
    /// `settings.toml` and applied at once.
    pub(crate) fn toggle_sidebar_labels(&mut self) {
        let labels = !self.config.settings.sidebar.labels;
        match tangram_config::set_setting(&self.config.paths, "sidebar", "labels", labels) {
            Ok(_) => self.config.settings.sidebar.labels = labels,
            Err(e) => self.notify(
                NoticeSource::Config,
                true,
                t::sidebar::toggle_failed(e.text()),
            ),
        }
    }

    /// Draws the sidebar in `bar` and returns what the user did.
    pub(crate) fn paint_sidebar(&mut self, ui: &mut egui::Ui, bar: Rect) -> Option<SidebarCmd> {
        let (_, side, setting_labels) = self.sidebar_layout();
        let labels = self.win.sidebar_labels;
        let blocked = self.win.confirm.is_some()
            || self.win.disconnect.is_some()
            || self.win.menu.is_some()
            || self.win.status_popup
            || self.win.about
            || self.win.saved.is_open()
            || self.paste_ask_open()
            || self.drag.is_some();
        let painter = ui.painter().clone();
        painter.rect_filled(bar, 0.0, crate::glass::bg(BAR_BG.c()));
        let edge = match side {
            SidebarSide::Right => bar.left(),
            SidebarSide::Left => bar.right(),
        };
        painter.line_segment(
            [pos2(edge, bar.top()), pos2(edge, bar.bottom())],
            Stroke::new(1.0, BAR_LINE),
        );
        let wid = self.win.id.0;
        let mut cmd = None;
        // The key of "Hide" is the one that switches the sidebar.
        let hide_keys = self
            .config
            .keymap
            .bindings_for("app:sidebar")
            .first()
            .map(ToString::to_string)
            .unwrap_or_default();
        // The bar itself (the empty part) has the context menu too.
        let bar_resp = ui.interact(bar, Id::unique(("sidebar-bar", wid)), Sense::CLICK);
        if !blocked {
            bar_resp.context_menu(|ui| {
                let c = context_menu(ui, &hide_keys, setting_labels, labels);
                cmd = cmd.take().or(c);
            });
        }
        let kinds: Vec<WidgetKind> = self.config.widgets.iter().map(|w| w.kind).collect();
        let (rects, separator) = item_rects(bar, &kinds, labels);
        if let Some(y) = separator {
            painter.line_segment(
                [pos2(bar.min.x + 8.0, y), pos2(bar.max.x - 8.0, y)],
                Stroke::new(1.0, BAR_LINE),
            );
        }
        // The widget "Multiexec" is highlighted while the active tab has the mode on.
        let multi_on = self.multiexec_active().is_some();
        for (i, w) in self.config.widgets.iter().enumerate() {
            let Some(r) = rects.get(i).copied().flatten() else {
                continue; // does not fit; cut off
            };
            let resp = ui.interact(r, Id::unique(("sidebar-item", wid, i)), Sense::CLICK);
            let hovered = resp.hovered() && !blocked;
            let lit = multi_on && w.kind == WidgetKind::Multiexec;
            if lit {
                let c = crate::multiexec::COLOR.c();
                painter.rect_filled(
                    r,
                    style::round(style::RADIUS_SM),
                    c.gamma_multiply(if hovered { 0.35 } else { 0.22 }),
                );
                painter.rect_stroke(
                    r,
                    style::round(style::RADIUS_SM),
                    Stroke::new(1.0, c),
                    egui::StrokeKind::Inside,
                );
            } else if hovered {
                painter.rect_filled(r, style::round(style::RADIUS_SM), HOVER_BG);
            }
            if hovered {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            let color = if lit {
                crate::multiexec::COLOR
            } else if hovered {
                STRONG_TEXT
            } else {
                HEADER_TEXT
            };
            let icon_center = if labels {
                pos2(r.center().x, r.min.y + 15.0)
            } else {
                r.center()
            };
            paint_widget_icon(&painter, &w.icon, icon_center, ICON_SIZE, color.c());
            if labels {
                let font = FontId::new(LABEL_FONT_SIZE, FontFamily::Proportional);
                // The label is data (widgets.toml).
                let text = Text::data(fit_text(
                    &painter,
                    &w.display_label().resolve(),
                    &font,
                    r.width() - 4.0,
                ));
                painter.text_t(
                    pos2(r.center().x, r.max.y - 7.0),
                    Align2::CENTER_CENTER,
                    text,
                    font,
                    if hovered {
                        STRONG_TEXT.c()
                    } else {
                        DIM_TEXT.c()
                    },
                );
            }
            if blocked {
                continue;
            }
            let resp = resp.on_hover_t(tooltip(w));
            if resp.clicked() {
                cmd = Some(SidebarCmd::Activate(i));
            }
            let kind = w.kind;
            resp.context_menu(|ui| {
                if has_machine_list(kind) {
                    let rows = self.menu_rows(kind);
                    if ui
                        .add(tangram_i18n_egui::button(t::sidebar::this_computer()))
                        .clicked()
                    {
                        cmd = Some(SidebarCmd::OpenOn(i, None));
                        ui.close();
                    }
                    for e in menu_entries(kind, &rows) {
                        if ui
                            .add(tangram_i18n_egui::button(Text::data(e.title.clone())))
                            .clicked()
                        {
                            cmd = Some(SidebarCmd::OpenOn(i, Some(e.target)));
                            ui.close();
                        }
                    }
                    ui.separator();
                }
                let c = context_menu(ui, &hide_keys, setting_labels, labels);
                cmd = cmd.take().or(c);
            });
        }
        self.win.overlays.push(bar);
        cmd
    }

    /// Runs what the user did in the sidebar.
    pub(crate) fn run_sidebar(&mut self, cmd: SidebarCmd, area: Rect, m: &Metrics, ppp: f32) {
        match cmd {
            SidebarCmd::Hide => self.toggle_sidebar(),
            SidebarCmd::ToggleLabels => self.toggle_sidebar_labels(),
            SidebarCmd::Customize => {
                self.open_settings_action("app:settings:sidebar", area, m, ppp)
            }
            SidebarCmd::OpenOn(i, target) => {
                if let Some(w) = self.config.widgets.get(i).cloned() {
                    self.open_widget_on(&w, target, area, m, ppp);
                }
            }
            SidebarCmd::Activate(i) => {
                let Some(w) = self.config.widgets.get(i).cloned() else {
                    return;
                };
                match w.kind {
                    WidgetKind::Directory | WidgetKind::System | WidgetKind::Processes => {
                        self.open_target_widget(&w, w.target, area, m, ppp)
                    }
                    WidgetKind::Connections => self.open_connections_block(area, m, ppp),
                    // The list of Alt+G with the RDP targets only.
                    WidgetKind::Rdp => self.open_rdp_picker(),
                    // Multiexec of the active tab on/off.
                    WidgetKind::Multiexec => self.toggle_multiexec(),
                    WidgetKind::Settings => self.open_settings_action("app:settings", area, m, ppp),
                    // The list of Alt+G; the choice opens a new block.
                    WidgetKind::Terminal if w.pick_connection => {
                        self.open_new_block_picker(w.cwd.clone());
                    }
                    WidgetKind::Terminal | WidgetKind::Command => {
                        self.open_widget_block(&w, area, m, ppp);
                    }
                }
            }
        }
    }

    /// The open connections for the context menu of a widget of `kind`, with the helper state.
    fn menu_rows(&self, kind: WidgetKind) -> Vec<OpenRow> {
        let mut rows = self.open_rows();
        if kind != WidgetKind::Terminal {
            self.add_helper_state(&mut rows);
        }
        rows
    }

    /// Opens the block of a `directory`, `system` or `processes` widget for `target`.
    fn open_target_widget(
        &mut self,
        w: &WidgetDef,
        target: WidgetTarget,
        area: Rect,
        m: &Metrics,
        ppp: f32,
    ) {
        let from = match target {
            // This machine: only an active block that is local lends its folder.
            WidgetTarget::Local => self
                .focused()
                .filter(|id| self.source_for_new_block(Some(*id)).is_local()),
            // The machine of the active block; an SSH block hands on its connection.
            WidgetTarget::Active => self.focused(),
            WidgetTarget::Connection => {
                self.open_widget_on_connection(w, area, m, ppp);
                return;
            }
        };
        match w.kind {
            WidgetKind::Directory => self.open_directory_widget(w, from, area, m, ppp),
            WidgetKind::System => self.open_system_block(from, area, m, ppp),
            WidgetKind::Processes => self.open_processes_block(from, area, m, ppp),
            _ => {}
        }
    }

    /// A widget with a fixed connection. A connection that does not exist (any more) gives a notice.
    fn open_widget_on_connection(&mut self, w: &WidgetDef, area: Rect, m: &Metrics, ppp: f32) {
        let name = nonempty(&w.connection).unwrap_or_default().to_owned();
        if self.config.connections.resolve_ssh(&name).is_err() {
            self.notify(
                NoticeSource::Config,
                true,
                t::sidebar::target_unknown(w.display_label(), Text::data(name)),
            );
            return;
        }
        let source = tangram_layout::Source::remote(name);
        let spec = match w.kind {
            WidgetKind::Directory => {
                // A fixed folder is a path on that machine; empty: its home folder.
                let dir = match nonempty(&w.cwd) {
                    None => String::new(),
                    Some(f) => match tangram_fs::PathStyle::Posix
                        .normalize(f, None, None)
                        .ok()
                        .filter(|p| tangram_fs::PathStyle::Posix.is_absolute(p))
                    {
                        Some(p) => p,
                        None => {
                            self.notify(
                                NoticeSource::Config,
                                true,
                                t::sidebar::not_absolute(f, w.display_label()),
                            );
                            return;
                        }
                    },
                };
                BlockSpec::directory(dir)
            }
            WidgetKind::System => BlockSpec::system(),
            WidgetKind::Processes => BlockSpec::processes(),
            _ => return,
        };
        self.add_view_block(spec.with_source(source), area, m, ppp);
    }

    /// A choice in the context menu of a widget: once, for this machine (`None`) or for an open
    /// connection, whatever target the widget has. A terminal starts in the default folder of the
    /// target; the views start in its home folder.
    fn open_widget_on(
        &mut self,
        w: &WidgetDef,
        target: Option<Target>,
        area: Rect,
        m: &Metrics,
        ppp: f32,
    ) {
        match (w.kind, target) {
            (WidgetKind::Terminal, None) => {
                let mut local = w.clone();
                local.connection = None;
                self.open_widget_block(&local, area, m, ppp);
            }
            (WidgetKind::Terminal, Some(t)) => {
                let spec = t.spec();
                self.open_spec_block(&w.display_label(), spec, area, m, ppp);
            }
            (WidgetKind::Directory | WidgetKind::System | WidgetKind::Processes, None) => {
                self.open_target_widget(w, WidgetTarget::Local, area, m, ppp)
            }
            (
                WidgetKind::Directory | WidgetKind::System | WidgetKind::Processes,
                Some(Target::Ssh { name, .. }),
            ) => {
                let spec = match w.kind {
                    WidgetKind::Directory => BlockSpec::directory(String::new()),
                    WidgetKind::System => BlockSpec::system(),
                    _ => BlockSpec::processes(),
                };
                self.add_view_block(
                    spec.with_source(tangram_layout::Source::remote(name)),
                    area,
                    m,
                    ppp,
                );
            }
            _ => {}
        }
    }

    /// Runs a settings action (`app:settings`, `app:settings:<section>`); a notice if unknown.
    fn open_settings_action(&mut self, id: &str, area: Rect, m: &Metrics, ppp: f32) {
        match Action::from_id(id) {
            Some(a) => self.run_action(a, area, m, ppp),
            None => self.notify(NoticeSource::Config, false, t::sidebar::settings_unknown()),
        }
    }

    /// A `directory` widget: its fixed folder (`~` is the home folder; an absolute path, a
    /// network folder after a question), else the folder of the active local terminal, else
    /// the home folder.
    fn open_directory_widget(
        &mut self,
        w: &WidgetDef,
        from: Option<tangram_layout::BlockId>,
        area: Rect,
        m: &Metrics,
        ppp: f32,
    ) {
        let Some(fixed) = nonempty(&w.cwd) else {
            self.open_directory_block(from, area, m, ppp);
            return;
        };
        let home = self.fs_worker().fs().home_dir();
        let path = tangram_fs::normalize(fixed, None, home.as_deref())
            .ok()
            .filter(|p| crate::ipc::check_path(p).is_ok());
        match path {
            // A network folder asks first.
            Some(p) => self.open_directory_from(p, crate::ipc::Origin::Widget, area, m, ppp),
            None => self.notify(
                NoticeSource::Config,
                true,
                t::sidebar::not_absolute(fixed, w.display_label()),
            ),
        }
    }

    /// New block of a `terminal` / `command` widget in the active tab.
    fn open_widget_block(&mut self, w: &WidgetDef, area: Rect, m: &Metrics, ppp: f32) {
        if self.tab_id().is_none() {
            return;
        }
        let spec = widget_spec(
            w,
            |p| self.config.shell(p).is_some(),
            |c| {
                self.config
                    .connections
                    .resolve_ssh(c)
                    .map(|_| ())
                    .map_err(|e| e.text())
            },
        );
        let spec = match spec {
            Ok(s) => s,
            Err(text) => {
                self.notify(NoticeSource::Config, true, text);
                return;
            }
        };
        self.open_spec_block(&w.display_label(), spec, area, m, ppp);
    }

    /// Opens a new block with `spec` in the active tab and focuses it; `label` names the widget in
    /// the notice if that fails.
    pub(crate) fn open_spec_block(
        &mut self,
        label: &Text,
        spec: BlockSpec,
        area: Rect,
        m: &Metrics,
        ppp: f32,
    ) -> Option<tangram_layout::BlockId> {
        self.open_job_block(label, spec.into(), area, m, ppp)
    }

    /// [`Self::open_spec_block`] with what follows the block: it waits with the block when the tab is asked for, and
    /// goes away when nothing opens.
    pub(crate) fn open_job_block(
        &mut self,
        label: &Text,
        job: crate::opentabs::OpenJob,
        area: Rect,
        m: &Metrics,
        ppp: f32,
    ) -> Option<tangram_layout::BlockId> {
        // Where blocks open in tabs (`opentabs.rs`) it goes to the tab of its connection.
        let crate::opentabs::OpenJob { spec, follow } =
            match self.open_by_tab_rule(job, area, m, ppp) {
                crate::opentabs::ByRule::Done(id) => return id,
                crate::opentabs::ByRule::NotApplied(job) => *job,
            };
        let Some(tab) = self.tab_id() else {
            self.drop_follow(&follow);
            return None;
        };
        match self.add_beside_active(tab, spec, area) {
            Ok(id) => {
                let size = self.size_of_block(id, area, m, ppp);
                self.spawn_block(id, size);
                if let Some(t) = self.tab_mut() {
                    let _ = t.focus(id);
                }
                self.apply_follow(id, &follow);
                Some(id)
            }
            Err(e) => {
                self.notify(
                    NoticeSource::Config,
                    true,
                    t::sidebar::open_failed(e, label),
                );
                self.drop_follow(&follow);
                None
            }
        }
    }
}

/// Context menu of the bar and its buttons.
fn context_menu(
    ui: &mut egui::Ui,
    hide_keys: &str,
    labels_setting: bool,
    labels_shown: bool,
) -> Option<SidebarCmd> {
    let mut cmd = None;
    // The entry names what a click does, like "Hide" below.
    let (icon, text) = if labels_setting {
        ("eye-slash", t::sidebar::hide_labels())
    } else {
        ("eye", t::sidebar::show_labels())
    };
    if crate::tabstyle::item(ui, icon, text, "").clicked() {
        cmd = Some(SidebarCmd::ToggleLabels);
        ui.close();
    }
    // A narrow window shows no labels whatever the setting says: say so, else the check box
    // looks broken.
    if labels_setting && !labels_shown {
        ui.weak_t(t::sidebar::labels_narrow());
    }
    ui.separator();
    if crate::tabstyle::item(ui, "sliders", t::sidebar::customize(), "").clicked() {
        cmd = Some(SidebarCmd::Customize);
        ui.close();
    }
    if crate::tabstyle::item(ui, "table-columns", t::sidebar::hide(), hide_keys).clicked() {
        cmd = Some(SidebarCmd::Hide);
        ui.close();
    }
    cmd
}

/// `text` shortened with "…" so that it fits in `width`.
fn fit_text(painter: &Painter, text: &str, font: &FontId, width: f32) -> String {
    let w = |s: &str| {
        painter
            .layout_no_wrap_t(Text::data(s), font.clone(), Color32::WHITE)
            .size()
            .x
    };
    if w(text) <= width {
        return text.to_owned();
    }
    let mut chars: Vec<char> = text.chars().collect();
    while !chars.is_empty() {
        chars.pop();
        let s: String = chars.iter().collect::<String>() + "…";
        if w(&s) <= width {
            return s;
        }
    }
    String::new()
}

/// Draws the icon `name` (a Font Awesome name, see `icons.rs`; unknown names draw a
/// replacement icon) centered at `c`, `size` points high.
pub(crate) fn paint_widget_icon(p: &Painter, name: &str, c: Pos2, size: f32, color: Color32) {
    crate::icons::paint(p, name, c, size, color);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connview::{SshInfo, open_rows};
    use std::collections::BTreeMap;
    use std::time::Instant;
    use tangram_ssh::{ConnState, ConnectionKey};

    /// Connections: `up` (connected), `helper` (connected, helper runs), `gone` (ended, has a
    /// block), WSL `Ubuntu` (running), WSL `Old` (ended).
    fn rows() -> Vec<OpenRow> {
        let key = |n: &str| ConnectionKey::new(n, "alice", "10.0.0.5", 22);
        let mut states = BTreeMap::new();
        states.insert(key("up"), ConnState::Connected);
        states.insert(key("helper"), ConnState::Connected);
        let mut blocks = BTreeMap::new();
        for n in ["up", "helper", "gone"] {
            blocks.insert(
                key(n),
                SshInfo {
                    name: n.into(),
                    blocks: 1,
                    ended: 0,
                },
            );
        }
        let mut wsl = BTreeMap::new();
        wsl.insert("Ubuntu".to_owned(), (1, 1));
        wsl.insert("Old".to_owned(), (1, 0));
        let mut rows = open_rows(&states, &BTreeMap::<_, Instant>::new(), &blocks, &wsl);
        for r in &mut rows {
            if r.title == "helper" {
                r.helper = Some(true);
            }
            if r.title == "up" {
                r.helper = Some(false);
            }
        }
        rows
    }

    fn titles(kind: WidgetKind) -> Vec<String> {
        let mut v: Vec<String> = menu_entries(kind, &rows())
            .into_iter()
            .map(|e| e.title)
            .collect();
        v.sort();
        v
    }

    #[test]
    fn terminal_menu_lists_every_live_connection() {
        assert_eq!(titles(WidgetKind::Terminal), ["Ubuntu", "helper", "up"]);
    }

    #[test]
    fn view_menus_list_only_connections_with_a_running_helper() {
        for k in [
            WidgetKind::System,
            WidgetKind::Directory,
            WidgetKind::Processes,
        ] {
            assert_eq!(titles(k), ["helper"]);
        }
    }

    #[test]
    fn no_open_connections_leave_only_this_computer() {
        assert!(menu_entries(WidgetKind::Terminal, &[]).is_empty());
        assert!(menu_entries(WidgetKind::System, &[]).is_empty());
    }

    #[test]
    fn only_four_widgets_have_the_machine_list() {
        assert!(has_machine_list(WidgetKind::Terminal));
        assert!(has_machine_list(WidgetKind::Processes));
        assert!(!has_machine_list(WidgetKind::Command));
        assert!(!has_machine_list(WidgetKind::Settings));
    }

    fn rect() -> Rect {
        Rect::from_min_max(pos2(0.0, 20.0), pos2(800.0, 580.0))
    }

    #[test]
    fn split_right_and_left() {
        let (a, bar) = split_area(rect(), true, SidebarSide::Right, LABEL_BAR_W);
        let bar = bar.unwrap();
        assert_eq!(a.max.x, bar.min.x);
        assert_eq!(bar.width(), LABEL_BAR_W);
        assert_eq!(a.min, rect().min);
        let (a, bar) = split_area(rect(), true, SidebarSide::Left, ICON_BAR_W);
        let bar = bar.unwrap();
        assert_eq!(a.min.x, bar.max.x);
        assert_eq!(bar.width(), ICON_BAR_W);
        assert_eq!(a.max, rect().max);
        let (a, bar) = split_area(rect(), false, SidebarSide::Left, LABEL_BAR_W);
        assert!(bar.is_none());
        assert_eq!(a, rect());
    }

    #[test]
    fn settings_button_is_at_the_bottom_whatever_its_position() {
        let (_, bar) = split_area(rect(), true, SidebarSide::Right, LABEL_BAR_W);
        let bar = bar.unwrap();
        let kinds = [
            WidgetKind::Settings,
            WidgetKind::Terminal,
            WidgetKind::Connections,
        ];
        for labels in [false, true] {
            let (rects, sep) = item_rects(bar, &kinds, labels);
            let settings = rects[0].unwrap();
            assert!((settings.max.y - (bar.max.y - 6.0)).abs() < 0.01);
            // The others start at the top, in their order.
            assert_eq!(rects[1].unwrap(), item_rect(bar, 0, labels));
            assert_eq!(rects[2].unwrap(), item_rect(bar, 1, labels));
            let sep = sep.unwrap();
            assert!(sep < settings.min.y && sep > rects[2].unwrap().max.y);
        }
        let (_, sep) = item_rects(bar, &[WidgetKind::Terminal], true);
        assert!(sep.is_none());
    }

    #[test]
    fn widgets_that_do_not_fit_are_cut_off_above_the_settings_button() {
        let bar = Rect::from_min_max(pos2(0.0, 0.0), pos2(56.0, 150.0));
        let mut kinds = vec![WidgetKind::Terminal; 5];
        kinds.push(WidgetKind::Settings);
        let (rects, _) = item_rects(bar, &kinds, true);
        assert!(rects[5].is_some());
        let settings = rects[5].unwrap();
        for r in rects[..5].iter().flatten() {
            assert!(r.max.y < settings.min.y);
        }
        assert!(rects[4].is_none());
    }

    #[test]
    fn bar_widths_are_narrow() {
        assert_eq!(ICON_BAR_W, 32.0);
        assert_eq!(LABEL_BAR_W, 56.0);
    }

    #[test]
    fn narrow_windows_show_icons_only_without_touching_the_setting() {
        assert!(labels_shown(true, 1100.0));
        assert!(labels_shown(true, NARROW_BELOW_W));
        assert!(!labels_shown(true, NARROW_BELOW_W - 1.0));
        assert!(!labels_shown(true, 410.0));
        // Off stays off.
        assert!(!labels_shown(false, 2000.0));
    }

    #[test]
    fn the_bar_is_as_wide_as_its_longest_label_within_limits() {
        // Icons only: fixed.
        assert_eq!(bar_width(false, 80.0), ICON_BAR_W);
        // Short labels: the least width.
        assert_eq!(bar_width(true, 20.0), LABEL_BAR_W);
        // "Einstellungen" and the like: label plus padding.
        assert_eq!(bar_width(true, 66.0), 66.0 + LABEL_PAD);
        // A very long own name does not widen the bar beyond the limit.
        assert_eq!(bar_width(true, 400.0), MAX_LABEL_BAR_W);
        assert_eq!(bar_width(true, f32::NAN), LABEL_BAR_W);
    }

    #[test]
    fn a_narrow_bar_never_takes_more_than_a_third_of_the_window() {
        let narrow = Rect::from_min_max(pos2(0.0, 0.0), pos2(120.0, 300.0));
        let (_, bar) = split_area(narrow, true, SidebarSide::Left, 90.0);
        assert_eq!(bar.map(|b| b.width()), Some(40.0));
    }

    #[test]
    fn items_do_not_overlap() {
        let (_, bar) = split_area(rect(), true, SidebarSide::Right, LABEL_BAR_W);
        let bar = bar.unwrap();
        for labels in [false, true] {
            let a = item_rect(bar, 0, labels);
            let b = item_rect(bar, 1, labels);
            assert!(a.max.y <= b.min.y);
            assert!(bar.contains_rect(a));
        }
    }

    fn widget(kind: WidgetKind) -> WidgetDef {
        WidgetDef::new(kind)
    }

    fn spec(w: &WidgetDef) -> Result<BlockSpec, String> {
        widget_spec(
            w,
            |p| p == "cmd",
            |c| {
                if c == "web" {
                    Ok(())
                } else {
                    Err(Text::data("unbekannt"))
                }
            },
        )
        .map_err(|t| t.resolve_in(tangram_i18n::Lang::De))
    }

    #[test]
    fn plain_terminal_is_a_local_default_shell() {
        // Never the connection of the active block.
        assert_eq!(
            spec(&widget(WidgetKind::Terminal)).unwrap(),
            BlockSpec::terminal("")
        );
    }

    #[test]
    fn command_widget_builds_a_run_block() {
        let mut w = widget(WidgetKind::Command);
        w.label = "Top".into();
        w.command = Some(" htop ".into());
        w.connection = Some("web".into());
        w.cwd = Some("/srv".into());
        match spec(&w).unwrap() {
            BlockSpec::Terminal {
                connection: Connection::Ssh { name },
                cwd,
                run: Some(r),
                ..
            } => {
                assert_eq!(name, "web");
                assert_eq!(cwd.as_deref(), Some("/srv"));
                assert_eq!((r.line.as_str(), r.title.as_str()), ("htop", "Top"));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn broken_widgets_give_messages() {
        let mut w = widget(WidgetKind::Command);
        assert!(spec(&w).unwrap_err().contains("kein Befehl"));
        w.command = Some("ls".into());
        w.connection = Some("nope".into());
        assert!(spec(&w).unwrap_err().contains("„nope“"));
        w.connection = None;
        w.profile = Some("zsh".into());
        assert!(spec(&w).unwrap_err().contains("Shell-Profil"));
        w.profile = Some("cmd".into());
        assert!(spec(&w).is_ok());
    }

    #[test]
    fn run_arguments_follow_the_shell() {
        let run = RunSpec {
            line: "echo hi".into(),
            title: String::new(),
        };
        let args = |program: &str| {
            let mut c = tangram_term::CommandSpec::new(program);
            c.args = vec!["--login".into()];
            apply_run(&mut c, &run);
            c.args
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        };
        // A backslash separates folders on Windows only.
        let cmd = if cfg!(windows) {
            "C:\\Windows\\System32\\cmd.exe"
        } else {
            "cmd.exe"
        };
        assert_eq!(args(cmd), ["/d", "/c", "echo hi"]);
        assert_eq!(args("pwsh.exe"), ["-NoLogo", "-Command", "echo hi"]);
        assert_eq!(args("/bin/bash"), ["-c", "echo hi"]);
    }

    #[test]
    fn tooltip_names_the_target_of_a_view_widget() {
        let en = |w: &WidgetDef| tooltip(w).resolve_in(tangram_i18n::Lang::En);
        let mut w = widget(WidgetKind::System);
        assert!(en(&w).contains("this computer"), "{}", en(&w));
        w.target = WidgetTarget::Active;
        assert!(en(&w).contains("active block"), "{}", en(&w));
        w.target = WidgetTarget::Connection;
        w.connection = Some("build".into());
        assert!(en(&w).contains("connection build"), "{}", en(&w));
    }

    #[test]
    fn tooltip_names_the_details() {
        let mut w = widget(WidgetKind::Command);
        w.label = "Top".into();
        w.command = Some("htop".into());
        w.connection = Some("web".into());
        let t = tooltip(&w).resolve_in(tangram_i18n::Lang::De);
        assert!(t.starts_with("Top\n"));
        let en = tooltip(&w).resolve_in(tangram_i18n::Lang::En);
        assert!(
            en.contains("Command: htop") && en.contains("Connection: web"),
            "{en}"
        );
        assert!(t.contains("Befehl: htop") && t.contains("Verbindung: web"));
    }

    #[test]
    fn every_legacy_icon_name_resolves() {
        for n in tangram_config::WIDGET_ICONS {
            assert!(crate::icons::resolve(n).is_some(), "{n}");
        }
        for d in tangram_config::default_widgets() {
            assert!(crate::icons::resolve(&d.icon).is_some(), "{}", d.icon);
        }
    }
}

/// Widgets whose context menu starts with the list of machines.
fn has_machine_list(kind: WidgetKind) -> bool {
    matches!(
        kind,
        WidgetKind::Terminal | WidgetKind::Directory | WidgetKind::System | WidgetKind::Processes
    )
}

/// One open connection in the context menu of a widget.
#[derive(Debug, PartialEq)]
struct MenuEntry {
    target: Target,
    title: String,
}

/// The open connections a widget of `kind` offers below "This computer": a terminal works on every
/// live connection (SSH, WSL); system, folder and processes only on SSH connections whose helper
/// runs. Ended and RDP connections are left out.
fn menu_entries(kind: WidgetKind, rows: &[OpenRow]) -> Vec<MenuEntry> {
    rows.iter()
        .filter(|r| r.live)
        .filter(|r| match (&r.target, kind) {
            (Target::Ssh { .. }, WidgetKind::Terminal) | (Target::Wsl(_), WidgetKind::Terminal) => {
                true
            }
            (
                Target::Ssh { .. },
                WidgetKind::Directory | WidgetKind::System | WidgetKind::Processes,
            ) => r.helper == Some(true),
            _ => false,
        })
        .map(|r| MenuEntry {
            target: r.target.clone(),
            title: r.title.clone(),
        })
        .collect()
}
