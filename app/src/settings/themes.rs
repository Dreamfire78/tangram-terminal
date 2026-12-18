//! Section "Color schemes": list with previews, choose the active scheme, copy / rename / delete
//! own schemes and edit them with colour pickers and a live preview.

use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Align2, Color32, FontId, Sense, vec2};
use tangram_config::{
    Config, Rgb, SettingDef, SettingValue, Theme, delete_theme, find_setting, is_builtin_theme,
    rename_theme, save_theme, validate_theme_name,
};

use tangram_i18n::{Text, t};
use tangram_i18n_egui::{PainterText, ResponseText, UiText, rich};

use super::{Cx, SearchItem, SectionId, widgets};
use crate::app::HEADER_TEXT;
use crate::style::{self, Tone};

/// Pause after the last change of a colour before it is written (colour pickers change the
/// value on every frame while dragging).
const SAVE_DELAY: Duration = Duration::from_millis(300);
/// After a save the loaded configuration may still be the old one for a moment.
const RELOAD_GRACE: Duration = Duration::from_millis(1500);
/// Row id for errors of this section.
const ROW: &str = "themes";

/// A small question under the list (name input or confirmation).
enum Dialog {
    Copy { source: String, name: String },
    Rename { old: String, name: String },
    Delete { name: String },
}

#[derive(Default)]
pub(crate) struct State {
    /// Name of the scheme shown in the editor.
    selected: Option<String>,
    /// Working copy of the selected scheme (the editor changes this one).
    edit: Option<Theme>,
    /// Unsaved change since this moment.
    dirty_since: Option<Instant>,
    saved_at: Option<Instant>,
    selected_at: Option<Instant>,
    dialog: Option<Dialog>,
    /// Message under the list (e.g. after deleting the active scheme).
    notice: Option<Text>,
    /// A change of a built-in scheme was attempted: offer a copy.
    offer_copy: bool,
    /// Scroll the page to the top (editor or dialog) in the next frame.
    scroll_up: bool,
}

fn color(c: Rgb) -> Color32 {
    Color32::from_rgb(c.r, c.g, c.b)
}

fn theme_def() -> Option<&'static SettingDef> {
    find_setting("terminal.theme")
}

/// Name of ANSI colour `i` (0..16).
fn ansi_name(i: usize) -> Text {
    use t::settings_themes as n;
    match i {
        0 => n::ansi_black(),
        1 => n::ansi_red(),
        2 => n::ansi_green(),
        3 => n::ansi_yellow(),
        4 => n::ansi_blue(),
        5 => n::ansi_magenta(),
        6 => n::ansi_cyan(),
        7 => n::ansi_white(),
        8 => n::ansi_bright_black(),
        9 => n::ansi_bright_red(),
        10 => n::ansi_bright_green(),
        11 => n::ansi_bright_yellow(),
        12 => n::ansi_bright_blue(),
        13 => n::ansi_bright_magenta(),
        14 => n::ansi_bright_cyan(),
        _ => n::ansi_bright_white(),
    }
}

impl State {
    fn select(&mut self, name: &str, config: &Config) {
        self.selected = Some(name.to_owned());
        self.edit = config.themes.get(name).cloned();
        self.dirty_since = None;
        self.selected_at = Some(Instant::now());
        self.offer_copy = false;
    }

    /// "Done": writes pending changes and closes the editor.
    fn finish(&mut self, cx: &mut Cx<'_>) {
        self.flush(cx);
        self.deselect();
    }

    fn deselect(&mut self) {
        self.selected = None;
        self.edit = None;
        self.dirty_since = None;
        self.offer_copy = false;
    }

    /// Writes pending changes now (before the selection or the file names change).
    fn flush(&mut self, cx: &mut Cx<'_>) {
        if self.dirty_since.take().is_some()
            && let Some(t) = &self.edit
            && !is_builtin_theme(&t.name)
        {
            let t = t.clone();
            cx.write(ROW, |paths| save_theme(paths, &t));
            self.saved_at = Some(Instant::now());
        }
    }

    /// Keeps the working copy in line with the loaded configuration and writes it debounced.
    fn sync(&mut self, ui: &egui::Ui, cx: &mut Cx<'_>) {
        let Some(name) = self.selected.clone() else {
            return;
        };
        if let Some(since) = self.dirty_since {
            let idle = since.elapsed() >= SAVE_DELAY && !ui.input(|i| i.pointer.any_down());
            if idle {
                self.flush(cx);
            } else {
                ui.ctx().request_repaint_after(SAVE_DELAY);
            }
            return;
        }
        if self.saved_at.is_some_and(|t| t.elapsed() < RELOAD_GRACE) {
            ui.ctx().request_repaint_after(RELOAD_GRACE);
            return;
        }
        match cx.config.themes.get(&name) {
            Some(t) => {
                if self.edit.as_ref() != Some(t) {
                    self.edit = Some(t.clone());
                }
            }
            None => {
                if self.selected_at.is_none_or(|t| t.elapsed() > RELOAD_GRACE) {
                    self.deselect();
                } else {
                    ui.ctx().request_repaint_after(RELOAD_GRACE);
                }
            }
        }
    }
}

/// Does the setting `terminal.theme` (case-insensitive) name this scheme?
fn is_active(current: &str, name: &str) -> bool {
    name.eq_ignore_ascii_case(current.trim())
}

pub(crate) fn ui(ui: &mut egui::Ui, cx: &mut Cx<'_>, state: &mut State) {
    let Some(def) = theme_def() else {
        return;
    };
    // Escape closes the editor like "Done" (not while a popup, a text field or a question has
    // the key). Read before the widgets run, so that a popup closed by this key stays alone.
    let escape = state.edit.is_some()
        && state.dialog.is_none()
        && !egui::Popup::is_any_open(ui.ctx())
        && ui.memory(|m| m.focused().is_none())
        && !crate::inputs::esc_left_field(ui.ctx())
        && ui.input(|i| i.key_pressed(egui::Key::Escape));
    if escape {
        state.finish(cx);
    }
    state.sync(ui, cx);
    if std::mem::take(&mut state.scroll_up) {
        ui.scroll_to_cursor(Some(Align::TOP));
    }
    let current = cx.value(def).display();
    if cx.config.themes.get(&current).is_none() {
        widgets::warn_line(
            ui,
            &t::settings_themes::theme_missing(Text::data(current.as_str())),
        );
    }
    if let Some(n) = state.notice.clone() {
        widgets::warn_line(ui, &n);
    }
    if let Some(e) = cx.error(ROW) {
        widgets::error_line(ui, e);
    }
    dialog_ui(ui, cx, state, def);
    editor_ui(ui, cx, state);
    widgets::sub_title(ui, &t::settings_themes::all());
    let themes: Vec<Theme> = cx.config.themes.iter().cloned().collect();
    for t in &themes {
        let active = is_active(&current, &t.name);
        let builtin = is_builtin_theme(&t.name);
        let shown = state.selected.as_deref() == Some(t.name.as_str());
        widgets::row_frame_marked(ui, active, |ui| {
            widgets::split_row(
                ui,
                widgets::PREVIEW_ROW_WIDE_W,
                |ui| {
                    widgets::preview_and_text(
                        ui,
                        |ui| {
                            preview(ui, t, vec2(150.0_f32.min(ui.available_width()), 44.0));
                        },
                        |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.label_rich(widgets::item_title(&Text::data(t.name.as_str())));
                                style::chip(
                                    ui,
                                    &if builtin {
                                        t::settings_themes::chip_builtin()
                                    } else {
                                        t::settings_themes::chip_own()
                                    },
                                    if builtin { Tone::Neutral } else { Tone::Info },
                                );
                            });
                            if !builtin {
                                widgets::detail(
                                    ui,
                                    &t::settings_themes::file(Text::data(t.name.as_str())),
                                );
                            }
                        },
                    );
                },
                |ui| {
                    if !builtin {
                        if ui
                            .add(widgets::icon_button(ui, "trash", &t::settings::delete()))
                            .clicked()
                        {
                            state.scroll_up = true;
                            state.dialog = Some(Dialog::Delete {
                                name: t.name.clone(),
                            });
                        }
                        if ui
                            .add(widgets::icon_button(
                                ui,
                                "pen",
                                &t::settings_themes::rename(),
                            ))
                            .clicked()
                        {
                            state.scroll_up = true;
                            state.dialog = Some(Dialog::Rename {
                                old: t.name.clone(),
                                name: t.name.clone(),
                            });
                        }
                    }
                    if ui
                        .add(widgets::icon_button(
                            ui,
                            "copy",
                            &t::settings_themes::copy_as(),
                        ))
                        .clicked()
                    {
                        state.scroll_up = true;
                        state.dialog = Some(Dialog::Copy {
                            source: t.name.clone(),
                            name: copy_name(&t.name),
                        });
                    }
                    let label = if builtin {
                        t::settings_themes::view()
                    } else {
                        t::settings::edit()
                    };
                    if ui.selectable_label_t(shown, label).clicked() {
                        state.flush(cx);
                        state.select(&t.name, cx.config);
                        state.scroll_up = true;
                    }
                    if active {
                        ui.add(tangram_i18n_egui::label_job(crate::icons::with_text(
                            "check",
                            &t::settings_themes::active(),
                            14.0,
                            crate::style::accent_text(),
                        )));
                    } else if ui
                        .add(widgets::icon_button(
                            ui,
                            "check",
                            &t::settings_themes::use_it(),
                        ))
                        .clicked()
                    {
                        cx.set(def, SettingValue::Text(t.name.clone()));
                    }
                },
            );
        });
    }
}

/// The suggested name of a copy of scheme `name`. The user edits it in a text field, so it is
/// a value, resolved in the language of the moment.
fn copy_name(name: &str) -> String {
    t::settings_themes::copy_name(Text::data(name)).resolve()
}

/// Makes the named scheme the active one (`terminal.theme`).
fn activate(cx: &mut Cx<'_>, def: &'static SettingDef, name: &str) {
    cx.set(def, SettingValue::Text(name.to_owned()));
}

/// The name input / confirmation under the list.
fn dialog_ui(ui: &mut egui::Ui, cx: &mut Cx<'_>, state: &mut State, def: &'static SettingDef) {
    let Some(mut dialog) = state.dialog.take() else {
        return;
    };
    let mut keep = true;
    widgets::row_frame(ui, |ui| match &mut dialog {
        Dialog::Delete { name } => {
            ui.label_t(t::settings_themes::delete_question(Text::data(
                name.as_str(),
            )));
            let active = is_active(&cx.value(def).display(), name);
            if active {
                widgets::warn_line(ui, &t::settings_themes::delete_active());
            }
            ui.horizontal(|ui| {
                if ui
                    .add(widgets::icon_button(ui, "trash", &t::settings::delete()))
                    .clicked()
                {
                    state.flush(cx);
                    let n = name.clone();
                    if cx.write(ROW, |p| delete_theme(p, &n).map(|_| ())) {
                        if state.selected.as_deref() == Some(n.as_str()) {
                            state.deselect();
                        }
                        if active {
                            cx.reset(def);
                            state.notice =
                                Some(t::settings_themes::deleted_active(Text::data(n.as_str())));
                        }
                        keep = false;
                    }
                }
                if ui.button_t(t::settings::cancel()).clicked() {
                    keep = false;
                }
            });
        }
        Dialog::Copy { source, name } => {
            ui.label_t(t::settings_themes::copy_question(Text::data(
                source.as_str(),
            )));
            let (ok, cancel) = name_input(ui, name, &t::settings_themes::create_copy());
            if ok {
                let name = name.trim().to_owned();
                match check_new_name(cx, &name) {
                    Err(m) => cx.set_error(ROW, m),
                    Ok(()) => {
                        let Some(src) = cx.config.themes.get(source).cloned() else {
                            cx.set_error(
                                ROW,
                                t::settings_themes::not_found(Text::data(source.as_str())),
                            );
                            return;
                        };
                        let copy = src.copy_as(&name);
                        if cx.write(ROW, |p| save_theme(p, &copy)) {
                            activate(cx, def, &copy.name);
                            state.notice = None;
                            state.selected = Some(copy.name.clone());
                            state.edit = Some(copy);
                            state.dirty_since = None;
                            state.saved_at = Some(Instant::now());
                            state.selected_at = Some(Instant::now());
                            state.offer_copy = false;
                            keep = false;
                        }
                    }
                }
            }
            keep &= !cancel;
        }
        Dialog::Rename { old, name } => {
            ui.label_t(t::settings_themes::rename_question(Text::data(
                old.as_str(),
            )));
            let (ok, cancel) = name_input(ui, name, &t::settings_themes::rename());
            if ok {
                let new = name.trim().to_owned();
                let same_name = new.eq_ignore_ascii_case(old);
                let check = if same_name && new != *old {
                    validate_theme_name(&new)
                } else if same_name {
                    Ok(())
                } else {
                    check_new_name(cx, &new)
                };
                match check {
                    Err(m) => cx.set_error(ROW, m),
                    Ok(()) if new == *old => keep = false,
                    Ok(()) => {
                        state.flush(cx);
                        let o = old.clone();
                        if cx.write(ROW, |p| rename_theme(p, &o, &new)) {
                            // The file is renamed only: the setting must follow.
                            if is_active(&cx.value(def).display(), &o) {
                                cx.set(def, SettingValue::Text(new.clone()));
                            }
                            if state.selected.as_deref() == Some(o.as_str()) {
                                state.selected = Some(new.clone());
                                if let Some(t) = &mut state.edit {
                                    t.name = new.clone();
                                }
                                state.saved_at = Some(Instant::now());
                                state.selected_at = Some(Instant::now());
                            }
                            keep = false;
                        }
                    }
                }
            }
            keep &= !cancel;
        }
    });
    if keep {
        state.dialog = Some(dialog);
    }
}

/// Name field with OK / Cancel; returns `(confirmed, cancelled)`.
fn name_input(ui: &mut egui::Ui, name: &mut String, ok_label: &Text) -> (bool, bool) {
    let mut ok = false;
    let mut cancel = false;
    ui.horizontal(|ui| {
        let r = ui.add(crate::inputs::Field::auto(
            egui::TextEdit::singleline(name).desired_width(widgets::fit(ui, widgets::WIDE_W)),
        ));
        if r.lost_focus() {
            if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                ok = true;
            } else if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                cancel = true;
            }
        }
        if ui.button_t(ok_label).clicked() {
            ok = true;
        }
        if ui.button_t(t::settings::cancel()).clicked() {
            cancel = true;
        }
    });
    (ok, cancel)
}

/// Is `name` usable for a new scheme (valid file name, not taken)?
fn check_new_name(cx: &Cx<'_>, name: &str) -> Result<(), Text> {
    validate_theme_name(name)?;
    if cx
        .config
        .themes
        .iter()
        .any(|t| t.name.eq_ignore_ascii_case(name))
    {
        return Err(t::settings_themes::name_taken(Text::data(name)));
    }
    Ok(())
}

/// The editor for the selected scheme: preview, 4 base colours and 16 ANSI colours.
fn editor_ui(ui: &mut egui::Ui, cx: &mut Cx<'_>, state: &mut State) {
    let Some(shown) = state.edit.clone() else {
        return;
    };
    let builtin = is_builtin_theme(&shown.name);
    let mut done = false;
    ui.add_space(10.0);
    widgets::split_row(
        ui,
        520.0,
        |ui| {
            let name = Text::data(shown.name.as_str());
            ui.label_rich(
                rich(if builtin {
                    t::settings_themes::editor_builtin(name)
                } else {
                    t::settings_themes::editor_own(name)
                })
                .size(15.0)
                .strong()
                .color(HEADER_TEXT),
            );
        },
        |ui| {
            // The editor saves live, so "Done" only closes it (the last change is written).
            done = ui
                .add(widgets::icon_button(
                    ui,
                    "check",
                    &t::settings_themes::done(),
                ))
                .on_hover_t(t::settings_themes::done_tip())
                .clicked();
        },
    );
    ui.add_space(4.0);
    let mut work = shown.clone();
    let mut changed = false;
    widgets::row_frame(ui, |ui| {
        sample_terminal(ui, &work);
        ui.add_space(8.0);
        let foreground = t::settings_themes::color_foreground();
        let background = t::settings_themes::color_background();
        let cursor = t::settings_themes::color_cursor();
        let selection = t::settings_themes::color_selection();
        changed |= color_row(ui, cx, "fg", &foreground, &mut work.foreground);
        changed |= color_row(ui, cx, "bg", &background, &mut work.background);
        changed |= color_row(ui, cx, "cursor", &cursor, &mut work.cursor);
        changed |= color_row(ui, cx, "sel", &selection, &mut work.selection_background);
        ui.add_space(4.0);
        for i in 0..work.ansi.len().min(16) {
            changed |= color_row(
                ui,
                cx,
                &format!("ansi{i}"),
                &ansi_name(i),
                &mut work.ansi[i],
            );
        }
    });
    if changed {
        if builtin {
            state.offer_copy = true;
        } else {
            state.edit = Some(work);
            state.dirty_since = Some(Instant::now());
            ui.ctx().request_repaint_after(SAVE_DELAY);
        }
    }
    if done {
        state.finish(cx);
        state.scroll_up = true;
        return;
    }
    if builtin && state.offer_copy {
        widgets::warn_line(ui, &t::settings_themes::builtin_readonly());
        if ui
            .add(widgets::icon_button(
                ui,
                "copy",
                &t::settings_themes::create_copy_dots(),
            ))
            .clicked()
        {
            state.scroll_up = true;
            state.dialog = Some(Dialog::Copy {
                source: shown.name.clone(),
                name: copy_name(&shown.name),
            });
            state.offer_copy = false;
        }
    }
}

/// One colour: label, picker button, hex field. Returns `true` if the colour changed.
fn color_row(ui: &mut egui::Ui, cx: &mut Cx<'_>, id: &str, label: &Text, c: &mut Rgb) -> bool {
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        ui.add_sized(
            [190.0_f32.min(ui.available_width()), 20.0],
            tangram_i18n_egui::label(label).truncate(),
        );
        let mut rgb = [c.r, c.g, c.b];
        if egui::color_picker::color_edit_button_srgb(ui, &mut rgb).changed() {
            *c = Rgb {
                r: rgb[0],
                g: rgb[1],
                b: rgb[2],
            };
            changed = true;
        }
        let row = format!("themes:hex:{id}");
        let hint = t::settings::hex_hint();
        if let Some(text) = widgets::text_field(ui, cx, &row, &c.to_hex(), 80.0, &hint) {
            match Rgb::from_hex(&text) {
                Some(v) => {
                    *c = v;
                    changed = true;
                }
                None => cx.set_error(&row, t::settings_themes::bad_hex(Text::data(text.trim()))),
            }
        }
        if let Some(e) = cx.error(&row) {
            widgets::error_line(ui, e);
        }
    });
    changed
}

/// A small terminal showing text in all 16 colours, a selection and the cursor.
fn sample_terminal(ui: &mut egui::Ui, t: &Theme) {
    let font = FontId::monospace(13.0);
    let line = 17.0;
    let (rect, _) = ui.allocate_exact_size(
        vec2(440.0_f32.min(ui.available_width()), line * 5.0 + 12.0),
        Sense::hover(),
    );
    let p = ui.painter().with_clip_rect(rect);
    let p = &p;
    p.rect_filled(rect, style::round(style::RADIUS_SM), color(t.background));
    let mut pos = rect.left_top() + vec2(8.0, 6.0);
    let cw = p
        .layout_no_wrap_t(Text::data("M"), font.clone(), Color32::WHITE)
        .size()
        .x;
    // Sample terminal content: the same in every language.
    p.text_t(
        pos,
        Align2::LEFT_TOP,
        t::settings_themes::sample_prompt(),
        font.clone(),
        color(t.foreground),
    );
    pos.y += line;
    for (row, chunk) in t.ansi.chunks(8).enumerate() {
        let mut x = pos.x;
        for (i, c) in chunk.iter().enumerate() {
            let text = format!("{:<5}", format!("c{}", row * 8 + i));
            p.text_t(
                egui::pos2(x, pos.y),
                Align2::LEFT_TOP,
                Text::data(text),
                font.clone(),
                color(*c),
            );
            x += cw * 5.5;
        }
        pos.y += line;
    }
    // A selected piece of text and the cursor.
    let sel = t::settings_themes::sample_selected();
    let w = cw * sel.resolve().chars().count() as f32;
    p.rect_filled(
        egui::Rect::from_min_size(pos, vec2(w, line)),
        0.0,
        color(t.selection_background),
    );
    p.text_t(
        pos,
        Align2::LEFT_TOP,
        &sel,
        font.clone(),
        color(t.foreground),
    );
    let cur = egui::Rect::from_min_size(pos + vec2(w + cw * 2.0, 0.0), vec2(cw, line));
    p.rect_filled(cur, 0.0, color(t.cursor));
    p.text_t(
        cur.left_top(),
        Align2::LEFT_TOP,
        Text::data("x"),
        font,
        color(t.background),
    );
}

pub(crate) fn search_items(config: &Config) -> Vec<SearchItem> {
    let mut items = Vec::new();
    for t in config.themes.iter() {
        items.push(SearchItem::link(
            SectionId::Themes,
            t::settings_themes::search_theme(Text::data(t.name.as_str())),
            if is_builtin_theme(&t.name) {
                t::settings_themes::search_builtin()
            } else {
                t::settings_themes::search_own()
            },
            "theme",
        ));
    }
    items.push(SearchItem::link(
        SectionId::Themes,
        t::settings_themes::search_editor(),
        t::settings_themes::search_editor_description(),
        "theme editor",
    ));
    items
}

/// A small terminal-like preview: background, text in the foreground colour, the 16 colours.
pub(crate) fn preview(ui: &mut egui::Ui, t: &Theme, size: egui::Vec2) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let p = ui.painter();
    p.rect_filled(rect, style::round(style::RADIUS_SM), color(t.background));
    if size.y < 30.0 {
        // Small: just the eight normal colours in one row.
        let cell = (rect.width() - 6.0) / 8.0;
        for (i, c) in t.ansi.iter().take(8).enumerate() {
            let min = rect.left_top() + vec2(3.0 + i as f32 * cell, 4.0);
            p.rect_filled(
                egui::Rect::from_min_size(min, vec2(cell - 1.0, rect.height() - 8.0)),
                1.0,
                color(*c),
            );
        }
        return resp;
    }
    p.text_t(
        rect.left_top() + vec2(6.0, 4.0),
        Align2::LEFT_TOP,
        t::settings_themes::sample_command(),
        FontId::monospace(12.0),
        color(t.foreground),
    );
    let n = t.ansi.len().max(1) as f32;
    let cell = ((rect.width() - 8.0) / (n / 2.0)).min(14.0);
    for (i, c) in t.ansi.iter().enumerate() {
        let row = (i / 8) as f32;
        let col = (i % 8) as f32;
        let min = rect.left_bottom() + vec2(4.0 + col * cell, -4.0 - (2.0 - row) * 8.0);
        p.rect_filled(
            egui::Rect::from_min_size(min, vec2(cell - 1.0, 7.0)),
            1.0,
            color(*c),
        );
    }
    resp
}

/// The scheme choice of the `terminal.theme` row: list with a small preview per scheme.
pub(crate) fn theme_control(
    ui: &mut egui::Ui,
    cx: &mut Cx<'_>,
    def: &'static SettingDef,
) -> Option<Text> {
    let current = cx.value(def).display();
    let mut chosen: Option<String> = None;
    let themes: Vec<_> = cx.config.themes.iter().collect();
    let names: Vec<&str> = themes.iter().map(|t| t.name.as_str()).collect();
    let at = names
        .iter()
        .position(|n| n.eq_ignore_ascii_case(current.trim()));
    let labels: Vec<Text> = names.iter().map(|n| Text::data(*n)).collect();
    let (_, picked) = crate::inputs::Dropdown::new(("settings-theme", def.key), &labels)
        .width(widgets::fit(ui, widgets::WIDE_W - 60.0))
        .height(360.0)
        .current(at)
        .text(Text::data(current.as_str()))
        .show_with(ui, |ui, i, checked| {
            let t = themes[i];
            // The whole row (preview, name, free space) picks the scheme.
            let row = ui.horizontal(|ui| {
                preview(ui, t, vec2(96.0, 30.0));
                ui.selectable_label_t(checked, Text::data(t.name.as_str()))
            });
            let area = egui::Rect::from_min_max(
                row.response.rect.min,
                egui::pos2(
                    row.response.rect.min.x + ui.available_width().max(row.response.rect.width()),
                    row.response.rect.max.y,
                ),
            );
            let hit = ui
                .interact(
                    area,
                    ui.scope_id().with(("theme-row", &t.name)),
                    egui::Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            row.inner | hit
        });
    if let Some(t) = picked.and_then(|i| themes.get(i)) {
        chosen = Some(t.name.clone());
    }
    if let Some(t) = cx.config.themes.get(&current) {
        preview(ui, t, vec2(60.0, 22.0));
    }
    if let Some(name) = chosen {
        cx.set(def, SettingValue::Text(name));
    }
    cx.config
        .themes
        .get(&current)
        .is_none()
        .then(|| t::settings_themes::theme_missing(Text::data(current.as_str())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_theme_is_searchable() {
        let config = Config::defaults(&tangram_config::Paths::in_home(std::env::temp_dir()));
        let items = search_items(&config);
        for t in config.themes.iter() {
            assert!(
                items.iter().any(|i| i.label.resolve().ends_with(&t.name)),
                "{}",
                t.name
            );
        }
    }

    #[test]
    fn activating_a_copy_writes_the_setting() {
        let dir = tangram_testutil::TestDir::new("rs-themes");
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
        let def = theme_def().expect("theme setting");
        assert_eq!(cx.value(def).display(), "Campbell");
        activate(&mut cx, def, "Meine Kopie");
        assert_eq!(cx.value(def).display(), "Meine Kopie");
        let written =
            std::fs::read_to_string(paths.config_dir.join("settings.toml")).unwrap_or_default();
        assert!(written.contains("Meine Kopie"), "{written}");
    }
}
