//! Section "Sidebar": the `[sidebar]` settings and the editor for the widgets
//! (`widgets.toml`): add, edit, reorder (buttons and dragging), delete, restore the defaults.
//! Every change is saved at once with `save_widgets`; the sidebar follows live.

use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Layout, Sense, vec2};
use tangram_config::{
    Config, ConnectionKind, WidgetDef, WidgetKind, WidgetTarget, default_widgets_for, save_widgets,
    settings_in_section,
};

use tangram_i18n::{Text, t};
use tangram_i18n_egui::{ResponseText, UiText, rich};

use super::{Cx, Effect, SearchItem, SectionId, widgets};
use crate::app::{DIM_TEXT, HEADER_TEXT};
use crate::sidebar::paint_widget_icon;

const ROW: &str = "sidebar.widgets";
/// How long a just saved list is shown before the reloaded one is trusted again.
const PENDING_FOR: Duration = Duration::from_secs(3);

/// A widget being edited (`new`: not in the list yet).
struct Edit {
    index: usize,
    def: WidgetDef,
    new: bool,
    /// The symbol chooser (search field and grid) is open.
    icon_open: bool,
    icon_query: String,
    /// The form was just opened: scroll to it once (it lies below the list).
    reveal: bool,
}

pub(crate) struct State {
    /// The list just saved (the reload of the file takes a moment).
    pending: Option<(Vec<WidgetDef>, Instant)>,
    edit: Option<Edit>,
    new_kind: WidgetKind,
    confirm_reset: bool,
    confirm_delete: Option<usize>,
    /// Index of the row being dragged.
    drag: Option<usize>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            pending: None,
            edit: None,
            new_kind: WidgetKind::Terminal,
            confirm_reset: false,
            confirm_delete: None,
            drag: None,
        }
    }
}

/// What a click in the list asks for.
enum Op {
    Up(usize),
    Down(usize),
    Move(usize, usize),
    Edit(usize),
    Delete(usize),
}

/// Moves entry `from` to position `to` (both in range); returns `false` if nothing changed.
pub(crate) fn move_item<T>(list: &mut Vec<T>, from: usize, to: usize) -> bool {
    if from >= list.len() || to >= list.len() || from == to {
        return false;
    }
    let item = list.remove(from);
    list.insert(to, item);
    true
}

fn current(state: &mut State, config: &Config) -> Vec<WidgetDef> {
    match &state.pending {
        Some((list, at)) if at.elapsed() < PENDING_FOR && *list != config.widgets => list.clone(),
        _ => {
            state.pending = None;
            config.widgets.clone()
        }
    }
}

fn save(cx: &mut Cx<'_>, state: &mut State, list: Vec<WidgetDef>) -> bool {
    match save_widgets(cx.paths(), &list) {
        Ok(()) => {
            cx.clear_error(ROW);
            state.pending = Some((list, Instant::now()));
            cx.effects.push(Effect::Changed);
            true
        }
        Err(e) => {
            cx.set_error(ROW, super::issue_text(&e));
            false
        }
    }
}

/// Esc acts as "Cancel" of what is open here, also from a text field of the form (not while a
/// list or menu is open: it takes Esc itself). One question or form per key press.
fn escape(ui: &egui::Ui, state: &mut State) {
    if egui::Popup::is_any_open(ui.ctx()) || !ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        return;
    }
    if state.confirm_reset {
        state.confirm_reset = false;
    } else if state.confirm_delete.is_some() {
        state.confirm_delete = None;
    } else {
        state.edit = None;
    }
}

pub(crate) fn ui(ui: &mut egui::Ui, cx: &mut Cx<'_>, state: &mut State) {
    escape(ui, state);
    for def in settings_in_section("sidebar") {
        widgets::setting_row(ui, cx, def);
    }
    widgets::sub_title(ui, &t::settings_sidebar::widgets());
    widgets::description(ui, &t::settings_sidebar::intro());
    ui.add_space(6.0);
    if let Some(e) = cx.error(ROW) {
        let e = e.clone();
        widgets::error_line(ui, &e);
    }
    let list = current(state, cx.config);
    let mut op = None;
    let mut rects = Vec::with_capacity(list.len());
    for (i, w) in list.iter().enumerate() {
        rects.push(widget_row(ui, state, i, w, list.len(), &mut op));
    }
    drag_end(ui, state, &rects, &mut op);
    if list.is_empty() {
        widgets::description(ui, &t::settings_sidebar::no_widgets());
    }
    if let Some(op) = op {
        apply(cx, state, list.clone(), op);
    }
    edit_form(ui, cx, state, &list);
    footer(ui, cx, state, &list);
}

/// One row of the list; returns its rectangle.
fn widget_row(
    ui: &mut egui::Ui,
    state: &mut State,
    i: usize,
    w: &WidgetDef,
    len: usize,
    op: &mut Option<Op>,
) -> egui::Rect {
    widgets::row_frame(ui, |ui| {
        let confirming = state.confirm_delete == Some(i);
        let drag = &mut state.drag;
        widgets::split_row(
            ui,
            if confirming { 560.0 } else { 520.0 },
            |ui| {
                ui.horizontal(|ui| {
                    let handle = ui
                        .add(
                            tangram_i18n_egui::label_styled(Text::data("☰"), |r| {
                                r.size(16.0).color(DIM_TEXT)
                            })
                            .sense(Sense::drag()),
                        )
                        .on_hover_t(t::settings_sidebar::drag_tip())
                        .on_hover_cursor(egui::CursorIcon::Grab);
                    if handle.drag_started() {
                        *drag = Some(i);
                    }
                    icon_preview(ui, &w.icon, 22.0);
                    ui.vertical(|ui| {
                        ui.label_rich(widgets::item_title(&w.display_label()));
                        widgets::detail(ui, &summary(w));
                    });
                });
            },
            |ui| {
                if confirming {
                    if ui.button_t(t::settings::cancel()).clicked() {
                        state.confirm_delete = None;
                    }
                    if ui.button_t(t::settings::yes_delete()).clicked() {
                        *op = Some(Op::Delete(i));
                        state.confirm_delete = None;
                    }
                    ui.label_rich(
                        rich(t::settings_sidebar::delete_widget()).color(super::WARN_TEXT),
                    );
                    return;
                }
                if ui.button_t(t::settings::delete()).clicked() {
                    state.confirm_delete = Some(i);
                }
                if ui.button_t(t::settings::edit()).clicked() {
                    *op = Some(Op::Edit(i));
                }
                if ui
                    .add_enabled(i + 1 < len, tangram_i18n_egui::button(Text::data("▼")))
                    .clicked()
                {
                    *op = Some(Op::Down(i));
                }
                if ui
                    .add_enabled(i > 0, tangram_i18n_egui::button(Text::data("▲")))
                    .clicked()
                {
                    *op = Some(Op::Up(i));
                }
            },
        );
        ui.min_rect()
    })
}

/// Ends a drag: the row under the pointer is the target.
fn drag_end(ui: &mut egui::Ui, state: &mut State, rects: &[egui::Rect], op: &mut Option<Op>) {
    let Some(from) = state.drag else {
        return;
    };
    if ui.input(|i| i.pointer.any_down()) {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        return;
    }
    state.drag = None;
    let Some(pos) = ui.input(|i| i.pointer.latest_pos()) else {
        return;
    };
    let (Some(first), Some(last)) = (rects.first(), rects.last()) else {
        return;
    };
    let to = if pos.y < first.top() {
        0
    } else if pos.y >= last.bottom() {
        rects.len() - 1
    } else {
        // between rows (the gap) counts for the row above
        rects.iter().rposition(|r| pos.y >= r.top()).unwrap_or(from)
    };
    if to != from {
        *op = Some(Op::Move(from, to));
    }
}

fn apply(cx: &mut Cx<'_>, state: &mut State, mut list: Vec<WidgetDef>, op: Op) {
    match op {
        Op::Up(i) => {
            if i > 0 && move_item(&mut list, i, i - 1) {
                save(cx, state, list);
            }
        }
        Op::Down(i) => {
            if move_item(&mut list, i, i + 1) {
                save(cx, state, list);
            }
        }
        Op::Move(from, to) => {
            if move_item(&mut list, from, to) {
                save(cx, state, list);
            }
        }
        Op::Edit(i) => {
            if let Some(w) = list.get(i) {
                state.edit = Some(Edit {
                    index: i,
                    def: w.clone(),
                    new: false,
                    icon_open: false,
                    icon_query: String::new(),
                    reveal: true,
                });
            }
        }
        Op::Delete(i) => {
            if i < list.len() {
                list.remove(i);
                state.edit = None;
                save(cx, state, list);
            }
        }
    }
}

/// Short description of what a widget does (names, commands and folders are data).
fn summary(w: &WidgetDef) -> Text {
    use t::settings_sidebar as s;
    let mut text = w.kind.title();
    if let Some(c) = w.command.as_deref().filter(|c| !c.is_empty()) {
        text = s::summary_command(Text::data(c), text);
    }
    if w.kind.has_target() {
        text = match (w.target, w.connection.as_deref()) {
            (WidgetTarget::Local, _) => s::summary_target_local(text),
            (WidgetTarget::Active, _) => s::summary_target_active(text),
            (WidgetTarget::Connection, c) => {
                s::summary_target_connection(Text::data(c.unwrap_or_default()), text)
            }
        };
    } else if let Some(c) = w.connection.as_deref().filter(|c| !c.is_empty()) {
        text = s::summary_connection(Text::data(c), text);
    } else if let Some(p) = w.profile.as_deref().filter(|p| !p.is_empty()) {
        text = s::summary_profile(Text::data(p), text);
    }
    if let Some(d) = w.cwd.as_deref().filter(|d| !d.is_empty()) {
        text = s::summary_folder(Text::data(d), text);
    }
    text
}

fn icon_preview(ui: &mut egui::Ui, name: &str, size: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    paint_widget_icon(
        ui.painter(),
        name,
        rect.center(),
        size * 0.8,
        HEADER_TEXT.c(),
    );
}

/// Symbols shown in the chooser before anything is typed.
pub(crate) const POPULAR_ICONS: &[&str] = &[
    "terminal",
    "square-terminal",
    "server",
    "angle-right",
    "gear",
    "plug",
    "folder",
    "folder-open",
    "chart-simple",
    "list",
    "star",
    "bolt",
    "globe",
    "code",
    "house",
    "file",
    "database",
    "cloud",
    "network-wired",
    "lock",
    "key",
    "shield-halved",
    "wrench",
    "screwdriver-wrench",
    "bug",
    "fish",
    "rocket",
    "microchip",
    "memory",
    "hard-drive",
    "laptop",
    "desktop",
    "wifi",
    "satellite-dish",
    "tower-broadcast",
    "robot",
    "book",
    "bookmark",
    "bell",
    "envelope",
    "clock",
    "magnifying-glass",
    "eye",
    "heart",
    "fire",
    "flask",
    "cube",
    "cubes",
    "box",
    "docker",
    "linux",
    "windows",
    "github",
    "gitlab",
    "python",
    "rust",
    "js",
];

/// Search field with a grid of matching symbols; a click on one puts its name into `current`.
fn icon_chooser(ui: &mut egui::Ui, current: &mut String, query: &mut String) {
    ui.add(crate::inputs::Field::auto(tangram_i18n_egui::hint_text(
        egui::TextEdit::singleline(query).desired_width(widgets::fit(ui, widgets::WIDE_W)),
        t::settings_sidebar::icon_search_hint(),
    )));
    let found: Vec<crate::icons::Icon> = if query.trim().is_empty() {
        POPULAR_ICONS
            .iter()
            .filter_map(|n| crate::icons::resolve(n))
            .collect()
    } else {
        crate::icons::search(query, 240)
    };
    let hint = if query.trim().is_empty() {
        t::settings_sidebar::icons_popular(crate::icons::count())
    } else {
        t::settings_sidebar::icons_found(found.len())
    };
    ui.label_rich(rich(hint).small().color(DIM_TEXT));
    let selected = crate::icons::resolve(current);
    egui::ScrollArea::vertical()
        .id_salt("sidebar-icon-chooser")
        .max_height(260.0)
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
                for icon in found {
                    let btn = tangram_i18n_egui::button_icon(icon.rich(18.0))
                        .min_size(vec2(34.0, 34.0))
                        .selected(selected == Some(icon));
                    if ui.add(btn).on_hover_t(Text::data(icon.key())).clicked() {
                        *current = icon.key();
                    }
                }
            });
        });
}

fn opt(s: &str) -> Option<String> {
    let t = s.trim();
    (!t.is_empty()).then(|| t.to_owned())
}

/// A text field bound to an optional value (empty = `None`).
fn opt_field(ui: &mut egui::Ui, value: &mut Option<String>) {
    let mut text = value.clone().unwrap_or_default();
    ui.add(crate::inputs::Field::auto(
        egui::TextEdit::singleline(&mut text).desired_width(widgets::fit(ui, widgets::WIDE_W)),
    ));
    *value = opt(&text);
}

fn edit_form(ui: &mut egui::Ui, cx: &mut Cx<'_>, state: &mut State, list: &[WidgetDef]) {
    let Some(edit) = state.edit.as_mut() else {
        return;
    };
    let mut done = None; // Some(true) = apply
    let reveal = std::mem::take(&mut edit.reveal);
    let start = ui.cursor().min;
    widgets::row_frame(ui, |ui| {
        let title = if edit.new {
            t::settings_sidebar::new_widget()
        } else {
            t::settings_sidebar::edit_widget(
                list.get(edit.index)
                    .map_or_else(|| Text::data(""), WidgetDef::display_label),
            )
        };
        ui.label_rich(widgets::item_title(&title));
        ui.add_space(4.0);
        let (def, icon_open, icon_query) =
            (&mut edit.def, &mut edit.icon_open, &mut edit.icon_query);
        egui::Grid::new("sidebar-widget-form")
            .num_columns(2)
            .spacing([12.0, 6.0])
            .show(ui, |ui| {
                use t::settings_sidebar as s;
                ui.label_t(s::field_kind());
                ui.label_t(def.kind.title());
                ui.end_row();

                ui.label_t(s::field_label());
                ui.add(crate::inputs::Field::auto(tangram_i18n_egui::hint_text(
                    egui::TextEdit::singleline(&mut def.label)
                        .desired_width(widgets::fit(ui, widgets::WIDE_W)),
                    def.kind.title(),
                )));
                ui.end_row();

                ui.label_t(s::field_icon());
                ui.horizontal(|ui| {
                    icon_preview(ui, &def.icon, 24.0);
                    ui.add(crate::inputs::Field::auto(tangram_i18n_egui::hint_text(
                        egui::TextEdit::singleline(&mut def.icon)
                            .desired_width(widgets::fit(ui, widgets::WIDE_W - 110.0)),
                        s::icon_hint(),
                    )))
                    .on_hover_t(s::icon_tip());
                    let label = if *icon_open { s::close() } else { s::choose() };
                    if ui.button_t(label).clicked() {
                        *icon_open = !*icon_open;
                    }
                });
                ui.end_row();

                if def.kind.has_target() {
                    ui.label_t(s::field_target()).on_hover_t(s::target_tip());
                    let options: Vec<(WidgetTarget, Text)> = vec![
                        (WidgetTarget::Local, s::target_local()),
                        (WidgetTarget::Active, s::target_active()),
                        (WidgetTarget::Connection, s::target_connection()),
                    ];
                    crate::inputs::select(
                        ui,
                        "sidebar-widget-target",
                        None,
                        &mut def.target,
                        &options,
                        None,
                    );
                    ui.end_row();
                    if def.target == WidgetTarget::Connection {
                        ui.label_t(s::field_connection());
                        let entries = cx.config.connections.entries();
                        let mut options: Vec<(Option<String>, Text)> = entries
                            .iter()
                            .filter(|e| e.kind == ConnectionKind::Ssh)
                            .map(|e| (Some(e.id.clone()), Text::data(e.name.as_str())))
                            .collect();
                        // a name that is no longer known stays selectable
                        if let Some(sel) = def.connection.clone()
                            && !entries.iter().any(|e| e.id == sel)
                        {
                            options.push((Some(sel.clone()), Text::data(sel)));
                        }
                        let text = def.connection.clone().map(Text::data);
                        crate::inputs::select(
                            ui,
                            "sidebar-widget-target-conn",
                            None,
                            &mut def.connection,
                            &options,
                            text,
                        );
                        ui.end_row();
                    }
                }

                let runs = matches!(def.kind, WidgetKind::Terminal | WidgetKind::Command);
                if def.kind == WidgetKind::Terminal {
                    ui.label_t(s::field_choice());
                    ui.checkbox_t(&mut def.pick_connection, s::pick_connection())
                        .on_hover_t(s::pick_connection_tip());
                    ui.end_row();
                }
                // With the list at click time the fixed connection and profile are not used.
                let picks = def.kind == WidgetKind::Terminal && def.pick_connection;
                if runs {
                    ui.label_t(s::field_connection());
                    let sel = def.connection.clone().unwrap_or_default();
                    let mut options: Vec<(Option<String>, Text)> = vec![(None, s::local())];
                    let entries = cx.config.connections.entries();
                    for e in entries.iter().filter(|e| e.kind == ConnectionKind::Ssh) {
                        options.push((Some(e.id.clone()), Text::data(e.name.as_str())));
                    }
                    if !sel.is_empty() && !entries.iter().any(|e| e.id == sel) {
                        // a name that is no longer known stays selectable
                        options.push((Some(sel.clone()), Text::data(sel.as_str())));
                    }
                    let text = if picks {
                        s::chosen_when_opened()
                    } else if sel.is_empty() {
                        s::local()
                    } else {
                        Text::data(sel.as_str())
                    };
                    ui.add_enabled_ui(!picks, |ui| {
                        crate::inputs::select(
                            ui,
                            "sidebar-widget-conn",
                            None,
                            &mut def.connection,
                            &options,
                            Some(text),
                        );
                    });
                    ui.end_row();

                    if def.connection.is_none() {
                        ui.label_t(s::field_profile());
                        let sel = def.profile.clone().unwrap_or_default();
                        let options: Vec<(Option<String>, Text)> =
                            std::iter::once((None, s::default_shell()))
                                .chain(
                                    cx.config
                                        .shells
                                        .iter()
                                        .map(|p| (Some(p.id.clone()), p.title())),
                                )
                                .collect();
                        let text = if picks {
                            s::chosen_when_opened()
                        } else if sel.is_empty() {
                            s::default_shell()
                        } else {
                            Text::data(sel.as_str())
                        };
                        ui.add_enabled_ui(!picks, |ui| {
                            crate::inputs::select(
                                ui,
                                "sidebar-widget-profile",
                                None,
                                &mut def.profile,
                                &options,
                                Some(text),
                            );
                        });
                        ui.end_row();
                    }
                }
                if def.kind == WidgetKind::Command {
                    ui.label_t(s::field_command());
                    opt_field(ui, &mut def.command);
                    ui.end_row();
                }
                if runs {
                    ui.label_t(s::field_start_folder());
                    opt_field(ui, &mut def.cwd);
                    ui.end_row();
                }
                if def.kind == WidgetKind::Directory {
                    ui.label_t(s::field_fixed_folder())
                        .on_hover_t(s::fixed_folder_tip());
                    opt_field(ui, &mut def.cwd);
                    ui.end_row();
                }
            });
        if *icon_open {
            ui.add_space(4.0);
            icon_chooser(ui, &mut def.icon, icon_query);
        }
        ui.add_space(6.0);
        let problem = if def.kind == WidgetKind::Command && def.command.is_none() {
            Some(t::settings_sidebar::command_needed())
        } else if def.kind.has_target()
            && def.target == WidgetTarget::Connection
            && def.connection.is_none()
        {
            Some(t::settings_sidebar::connection_needed())
        } else {
            None
        };
        if let Some(p) = &problem {
            widgets::warn_line(ui, p);
        }
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    problem.is_none(),
                    tangram_i18n_egui::button(t::settings_sidebar::apply()),
                )
                .clicked()
            {
                done = Some(true);
            }
            if ui.button_t(t::settings::cancel()).clicked() {
                done = Some(false);
            }
        });
    });
    if reveal {
        // The form lies below the list: bring it into view (also when it is taller than the page).
        let rect = egui::Rect::from_min_max(start, egui::pos2(start.x + 1.0, ui.cursor().top()));
        ui.scroll_to_rect(rect, Some(Align::TOP));
    }
    match done {
        Some(true) => {
            if let Some(mut edit) = state.edit.take() {
                edit.def.label = edit.def.label.trim().to_owned();
                let mut list = list.to_vec();
                if edit.new {
                    list.push(edit.def);
                } else if let Some(slot) = list.get_mut(edit.index) {
                    *slot = edit.def;
                }
                save(cx, state, list);
            }
        }
        Some(false) => state.edit = None,
        None => {}
    }
}

fn footer(ui: &mut egui::Ui, cx: &mut Cx<'_>, state: &mut State, list: &[WidgetDef]) {
    let has_rdp = !cx.config.connections.rdp().is_empty();
    widgets::row_frame(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label_t(t::settings_sidebar::add_label());
            let kinds: Vec<(WidgetKind, Text)> =
                WidgetKind::ALL.iter().map(|k| (*k, k.title())).collect();
            crate::inputs::select(
                ui,
                "sidebar-new-kind",
                None,
                &mut state.new_kind,
                &kinds,
                None,
            );
            if ui.button_t(t::settings_sidebar::add()).clicked() {
                state.edit = Some(Edit {
                    index: list.len(),
                    def: WidgetDef::new(state.new_kind),
                    new: true,
                    icon_open: false,
                    icon_query: String::new(),
                    reveal: true,
                });
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if state.confirm_reset {
                    if ui.button_t(t::settings::cancel()).clicked() {
                        state.confirm_reset = false;
                    }
                    if ui.button_t(t::settings_sidebar::yes_reset()).clicked() {
                        state.confirm_reset = false;
                        state.edit = None;
                        save(cx, state, default_widgets_for(has_rdp));
                    }
                    ui.label_rich(
                        rich(t::settings_sidebar::widgets_lost()).color(super::WARN_TEXT),
                    );
                } else if ui
                    .add_enabled(
                        list != default_widgets_for(has_rdp),
                        tangram_i18n_egui::button(t::settings_sidebar::restore_default()),
                    )
                    .clicked()
                {
                    state.confirm_reset = true;
                }
            });
        });
    });
}

pub(crate) fn search_items(_config: &Config) -> Vec<SearchItem> {
    let mut items: Vec<SearchItem> = settings_in_section("sidebar")
        .map(|d| SearchItem::setting(SectionId::Sidebar, d))
        .collect();
    items.push(SearchItem::link(
        SectionId::Sidebar,
        t::settings_sidebar::search_label(),
        t::settings_sidebar::search_description(),
        "widgets.toml",
    ));
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn move_item_reorders() {
        let mut v = vec![1, 2, 3, 4];
        assert!(move_item(&mut v, 0, 2));
        assert_eq!(v, [2, 3, 1, 4]);
        assert!(move_item(&mut v, 3, 0));
        assert_eq!(v, [4, 2, 3, 1]);
        assert!(!move_item(&mut v, 1, 1));
        assert!(!move_item(&mut v, 1, 9));
    }

    #[test]
    fn summary_names_target() {
        let mut w = WidgetDef::new(WidgetKind::Command);
        w.command = Some("htop".into());
        w.connection = Some("build".into());
        tangram_i18n::with_language(tangram_i18n::Lang::De, || {
            assert_eq!(summary(&w).resolve(), "Befehl: htop · Verbindung build");
        });
        tangram_i18n::with_language(tangram_i18n::Lang::En, || {
            assert_eq!(summary(&w).resolve(), "Command: htop · Connection build");
        });
    }

    /// One frame of the section in a short scroll area, like the settings page; returns the
    /// scroll offset.
    fn page_frame(
        ctx: &egui::Context,
        t: f64,
        events: Vec<egui::Event>,
        cx: &mut Cx<'_>,
        state: &mut State,
    ) -> f32 {
        let input = egui::RawInput {
            time: Some(t),
            events,
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(700.0, 300.0),
            )),
            ..Default::default()
        };
        let mut offset = 0.0;
        let mut out = ctx.run_ui(input, |ui| {
            let r = egui::ScrollArea::vertical()
                .id_salt("page")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    super::ui(ui, cx, state);
                });
            offset = r.state.clamped_offset().y;
        });
        out.textures_delta.clear();
        offset
    }

    #[test]
    fn the_widget_form_is_revealed_and_the_wheel_scrolls_it() {
        let dir = tangram_testutil::TestDir::new("rs-sidebar-scroll");
        let paths = tangram_config::Paths::in_home(&dir);
        let config = Config::defaults(&paths);
        let mut rows = crate::settings::Rows::default();
        let fonts = crate::settings::fontlist::FontList::default();
        let mut effects = Vec::new();
        let mut secrets = crate::secrets::AppSecrets::default();
        let mut cx = Cx {
            config: &config,
            rows: &mut rows,
            fonts: &fonts,
            effects: &mut effects,
            secrets: &mut secrets,
            linked: &[],
        };
        let mut state = State::default();
        let ctx = egui::Context::default();
        let mut t = 0.0;
        let mut frame = |cx: &mut Cx<'_>, state: &mut State, events: Vec<egui::Event>| {
            t += 0.016;
            page_frame(&ctx, t, events, cx, state)
        };
        for _ in 0..3 {
            assert_eq!(frame(&mut cx, &mut state, vec![]), 0.0);
        }
        state.edit = Some(Edit {
            index: 0,
            def: config.widgets[0].clone(),
            new: false,
            icon_open: false,
            icon_query: String::new(),
            reveal: true,
        });
        let mut revealed = 0.0;
        for _ in 0..4 {
            revealed = frame(&mut cx, &mut state, vec![]);
        }
        assert!(revealed > 0.0, "the form was not scrolled into view");
        // The wheel over the form scrolls the page back up.
        let pos = egui::pos2(300.0, 150.0);
        let mut offset = revealed;
        for i in 0..12 {
            let mut ev = vec![egui::Event::PointerMoved(pos)];
            if i == 1 {
                ev.push(egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, 120.0),
                    modifiers: egui::Modifiers::NONE,
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Wheel,
                });
            }
            offset = frame(&mut cx, &mut state, ev);
        }
        assert!(
            offset < revealed,
            "wheel did not scroll: {offset} vs {revealed}"
        );

        // Everywhere over the page (list rows, sliders, form fields) the wheel scrolls.
        let mut blocked = Vec::new();
        for y in (10..290).step_by(20) {
            for x in [30.0_f32, 250.0, 500.0, 690.0] {
                let pos = egui::pos2(x, y as f32);
                let before = frame(&mut cx, &mut state, vec![egui::Event::PointerMoved(pos)]);
                let mut after = before;
                // Away from the nearer end of the page.
                let dy = if before > 100.0 { 30.0 } else { -30.0 };
                for i in 0..8 {
                    let mut ev = vec![egui::Event::PointerMoved(pos)];
                    if i == 0 {
                        ev.push(egui::Event::MouseWheel {
                            unit: egui::MouseWheelUnit::Point,
                            delta: egui::vec2(0.0, dy),
                            modifiers: egui::Modifiers::NONE,
                            phase: egui::TouchPhase::Move,
                            source: egui::MouseWheelSource::Wheel,
                        });
                    }
                    after = frame(&mut cx, &mut state, ev);
                }
                if after == before {
                    blocked.push((x, y, before, after));
                }
            }
        }
        assert!(blocked.is_empty(), "wheel blocked at {blocked:?}");
    }
}
