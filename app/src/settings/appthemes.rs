//! Section "App theme": the colours of the user interface. List of the designs with
//! a small preview, choose the active one, copy (the copy becomes active) / rename / delete
//! own designs, and edit every colour of a design (grouped, colour picker, hex, opacity,
//! reset). Changes show at once in all windows and are written debounced.

use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Color32, Id, Layout, Sense, vec2};
use tangram_config::{
    AppColor, AppColorGroup, AppPalette, AppTheme, Config, Rgba, SettingDef, SettingValue,
    accent_override, delete_app_theme, find_setting, is_builtin_app_theme, rename_app_theme,
    save_app_theme, validate_app_theme_name,
};

use tangram_i18n::{Text, t};
use tangram_i18n_egui::{PainterText, ResponseText, UiText, rich};

use super::{Cx, SearchItem, SectionId, widgets};
use crate::app::HEADER_TEXT;
use crate::palette::to_color32;
use crate::style::{self, Tone};

/// Pause after the last change of a colour before it is written (pickers change the value on
/// every frame while dragging).
const SAVE_DELAY: Duration = Duration::from_millis(300);
/// After a save the loaded configuration may still be the old one for a moment.
const RELOAD_GRACE: Duration = Duration::from_millis(1500);
/// Row id for errors of this section.
const ROW: &str = "app-themes";
/// Width of the colour names in the editor.
const LABEL_W: f32 = 230.0;

/// A small question above the list (name input or confirmation).
enum Dialog {
    Copy { source: String, name: String },
    Rename { old: String, name: String },
    Delete { name: String },
}

#[derive(Default)]
pub(crate) struct State {
    /// Name of the design shown in the editor.
    selected: Option<String>,
    /// Working copy of the selected design (the editor changes this one).
    edit: Option<AppTheme>,
    /// Unsaved change since this moment.
    dirty_since: Option<Instant>,
    saved_at: Option<Instant>,
    selected_at: Option<Instant>,
    dialog: Option<Dialog>,
    /// Message above the list (e.g. after deleting the active design).
    notice: Option<Text>,
    /// A change of a built-in design was attempted: offer a copy.
    offer_copy: bool,
    /// Scroll the page to the top (editor or dialog) in the next frame.
    scroll_up: bool,
}

fn theme_def() -> Option<&'static SettingDef> {
    find_setting("window.app_theme")
}

fn accent_def() -> Option<&'static SettingDef> {
    find_setting("window.accent_color")
}

/// Does `current` (the setting, case-insensitive) name this design? The old German names of the
/// built-in designs count as the canonical ones.
fn is_active(current: &str, name: &str) -> bool {
    name.eq_ignore_ascii_case(tangram_config::canonical_app_theme_name(current))
}

/// The accent override of the settings as shown (pending writes included).
fn accent_setting(cx: &Cx<'_>) -> String {
    accent_def().map_or_else(String::new, |d| cx.value(d).display())
}

fn palette_of(cx: &Cx<'_>, t: &AppTheme) -> AppPalette {
    t.resolve(accent_override(&accent_setting(cx)))
}

impl State {
    fn select(&mut self, name: &str, config: &Config) {
        self.selected = Some(name.to_owned());
        self.edit = config.app_themes.get(name).cloned();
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
            && !is_builtin_app_theme(&t.name)
        {
            let t = t.clone();
            cx.write(ROW, |paths| save_app_theme(paths, &t));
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
        match cx.config.app_themes.get(&name) {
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
    if cx.config.app_themes.get(&current).is_none() {
        widgets::warn_line(ui, &missing_text(&current));
    }
    if let Some(n) = state.notice.clone() {
        widgets::warn_line(ui, &n);
    }
    if let Some(e) = cx.error(ROW) {
        widgets::error_line(ui, e);
    }
    widgets::description(ui, &t::settings_appthemes::intro());
    widgets::hint_with_link(
        ui,
        cx,
        &t::settings_appthemes::terminal_colors_hint(),
        SectionId::Themes,
    );
    ui.add_space(4.0);
    // The choice and the accent color: here and nowhere else (the section "Window" refers here).
    widgets::setting_row(ui, cx, def);
    if let Some(accent) = accent_def() {
        widgets::setting_row(ui, cx, accent);
    }
    ui.add_space(4.0);
    dialog_ui(ui, cx, state, def);
    editor_ui(ui, cx, state);
    widgets::sub_title(ui, &t::settings_appthemes::all());
    let themes: Vec<AppTheme> = cx.config.app_themes.iter().cloned().collect();
    for t in &themes {
        let active = is_active(&current, &t.name);
        let builtin = is_builtin_app_theme(&t.name);
        let shown = state.selected.as_deref() == Some(t.name.as_str());
        let pal = palette_of(cx, t);
        widgets::row_frame_marked(ui, active, |ui| {
            widgets::split_row(
                ui,
                widgets::PREVIEW_ROW_WIDE_W,
                |ui| {
                    widgets::preview_and_text(
                        ui,
                        |ui| {
                            preview(ui, &pal, vec2(150.0_f32.min(ui.available_width()), 44.0));
                        },
                        |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.label_rich(widgets::item_title(&t.title()));
                                style::chip(
                                    ui,
                                    &if builtin {
                                        t::settings_appthemes::chip_builtin()
                                    } else {
                                        t::settings_appthemes::chip_own()
                                    },
                                    if builtin { Tone::Neutral } else { Tone::Info },
                                );
                            });
                            if builtin {
                                widgets::detail(
                                    ui,
                                    &if pal.is_dark() {
                                        t::settings_appthemes::dark()
                                    } else {
                                        t::settings_appthemes::light()
                                    },
                                );
                            } else {
                                widgets::detail(
                                    ui,
                                    &t::settings_appthemes::file_and_base(
                                        tangram_config::app_theme_title(&t.base),
                                        Text::data(t.name.as_str()),
                                    ),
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
                                &t::settings_appthemes::rename(),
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
                            &t::settings_appthemes::copy_as(),
                        ))
                        .clicked()
                    {
                        state.scroll_up = true;
                        state.dialog = Some(Dialog::Copy {
                            source: t.name.clone(),
                            name: copy_name(t),
                        });
                    }
                    let label = if builtin {
                        t::settings_appthemes::view()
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
                            &t::settings_appthemes::active(),
                            14.0,
                            style::accent_text(),
                        )));
                    } else if ui
                        .add(widgets::icon_button(
                            ui,
                            "check",
                            &t::settings_appthemes::use_it(),
                        ))
                        .clicked()
                    {
                        activate(cx, def, &t.name);
                    }
                },
            );
        });
    }
}

fn missing_text(name: &str) -> Text {
    t::settings_appthemes::missing(
        tangram_config::app_theme_title(tangram_config::DEFAULT_APP_THEME),
        Text::data(name),
    )
}

/// The suggested name of a copy of design `t`. The user edits it in a text field, so it is a
/// value, resolved in the language of the moment (a built-in design by its name in that
/// language, which then is the name of the copy).
fn copy_name(t: &AppTheme) -> String {
    t::settings_appthemes::copy_name(t.title()).resolve()
}

/// The design with `name` (a built-in one by its canonical or old German name) as shown.
fn shown_name(name: &str) -> Text {
    tangram_config::app_theme_title(name)
}

/// Makes the named design the active one (`window.app_theme`).
fn activate(cx: &mut Cx<'_>, def: &'static SettingDef, name: &str) {
    cx.set(def, SettingValue::Text(name.to_owned()));
}

fn dialog_ui(ui: &mut egui::Ui, cx: &mut Cx<'_>, state: &mut State, def: &'static SettingDef) {
    let Some(mut dialog) = state.dialog.take() else {
        return;
    };
    let mut keep = true;
    widgets::row_frame(ui, |ui| match &mut dialog {
        Dialog::Delete { name } => {
            ui.label_t(t::settings_appthemes::delete_question(shown_name(name)));
            let active = is_active(&cx.value(def).display(), name);
            if active {
                widgets::warn_line(
                    ui,
                    &t::settings_appthemes::delete_active(shown_name(
                        tangram_config::DEFAULT_APP_THEME,
                    )),
                );
            }
            ui.horizontal(|ui| {
                if ui
                    .add(widgets::icon_button(ui, "trash", &t::settings::delete()))
                    .clicked()
                {
                    state.flush(cx);
                    let n = name.clone();
                    if cx.write(ROW, |p| delete_app_theme(p, &n).map(|_| ())) {
                        if state.selected.as_deref() == Some(n.as_str()) {
                            state.deselect();
                        }
                        if active {
                            cx.reset(def);
                            state.notice = Some(t::settings_appthemes::deleted_active(
                                shown_name(tangram_config::DEFAULT_APP_THEME),
                                shown_name(&n),
                            ));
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
            ui.label_t(t::settings_appthemes::copy_question(shown_name(source)));
            let (ok, cancel) = name_input(ui, name, &t::settings_appthemes::create_copy());
            if ok {
                let name = name.trim().to_owned();
                match check_new_name(cx, &name) {
                    Err(m) => cx.set_error(ROW, m),
                    Ok(()) => {
                        let src = state
                            .edit
                            .clone()
                            .filter(|e| e.name.eq_ignore_ascii_case(source))
                            .or_else(|| cx.config.app_themes.get(source).cloned());
                        let Some(src) = src else {
                            cx.set_error(ROW, t::settings_appthemes::not_found(shown_name(source)));
                            return;
                        };
                        let copy = src.copy_as(&name);
                        if cx.write(ROW, |p| save_app_theme(p, &copy)) {
                            activate(cx, def, &copy.name);
                            style::apply_palette(ui.ctx(), &palette_of(cx, &copy));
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
            ui.label_t(t::settings_appthemes::rename_question(shown_name(old)));
            let (ok, cancel) = name_input(ui, name, &t::settings_appthemes::rename());
            if ok {
                let new = name.trim().to_owned();
                let same_name = new.eq_ignore_ascii_case(old);
                let check = if same_name && new != *old {
                    validate_app_theme_name(&new)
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
                        if cx.write(ROW, |p| rename_app_theme(p, &o, &new)) {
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

/// Is `name` usable for a new design (valid file name, not taken)?
fn check_new_name(cx: &Cx<'_>, name: &str) -> Result<(), Text> {
    validate_app_theme_name(name)?;
    if cx.config.app_themes.iter().any(|t| {
        t.name
            .eq_ignore_ascii_case(tangram_config::canonical_app_theme_name(name))
    }) {
        return Err(t::settings_appthemes::name_taken(Text::data(name)));
    }
    Ok(())
}

/// The editor for the selected design: preview and every colour, in groups.
fn editor_ui(ui: &mut egui::Ui, cx: &mut Cx<'_>, state: &mut State) {
    let Some(shown) = state.edit.clone() else {
        return;
    };
    let builtin = is_builtin_app_theme(&shown.name);
    let mut done = false;
    ui.add_space(10.0);
    widgets::split_row(
        ui,
        520.0,
        |ui| {
            ui.label_rich(
                rich(if builtin {
                    t::settings_appthemes::editor_builtin(shown.title())
                } else {
                    t::settings_appthemes::editor_own(shown.title())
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
                    &t::settings_appthemes::done(),
                ))
                .on_hover_t(t::settings_appthemes::done_tip())
                .clicked();
        },
    );
    ui.add_space(4.0);
    let mut work = shown.clone();
    let pal = palette_of(cx, &work);
    let mut changed = false;
    widgets::row_frame(ui, |ui| {
        let w = ui.available_width().clamp(120.0, 300.0);
        preview(ui, &pal, vec2(w, 88.0));
        ui.add_space(4.0);
        if !builtin {
            widgets::detail(
                ui,
                &t::settings_appthemes::base_note(tangram_config::app_theme_title(&work.base)),
            );
        }
        let overridden = accent_override(&accent_setting(cx)).is_some();
        for g in AppColorGroup::ALL.into_iter().filter(|g| g.editable()) {
            tangram_i18n_egui::collapsing_header(
                ("app-theme-group", format!("{g:?}")),
                g.title(),
                |r| {
                    r.font(egui::FontId::new(
                        15.0,
                        egui::FontFamily::Name(crate::fonts::UI_BOLD.into()),
                    ))
                    .color(HEADER_TEXT)
                },
            )
            .default_open(false)
            .show(ui, |ui| {
                if g == AppColorGroup::Chips {
                    chip_preview(ui, &pal);
                }
                for c in g.colors() {
                    changed |= color_row(ui, cx, &mut work, &pal, c);
                    if c == AppColor::Accent && overridden {
                        accent_override_note(ui, cx);
                    }
                }
            });
        }
    });
    if changed {
        if builtin {
            state.offer_copy = true;
        } else {
            // Live in all windows if this is the active design; written debounced.
            if theme_def().is_some_and(|d| is_active(&cx.value(d).display(), &work.name)) {
                style::apply_palette(ui.ctx(), &palette_of(cx, &work));
            }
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
        widgets::warn_line(ui, &t::settings_appthemes::builtin_readonly());
        if ui
            .add(widgets::icon_button(
                ui,
                "copy",
                &t::settings_appthemes::create_copy_dots(),
            ))
            .clicked()
        {
            state.scroll_up = true;
            state.dialog = Some(Dialog::Copy {
                source: shown.name.clone(),
                name: copy_name(&shown),
            });
            state.offer_copy = false;
        }
    }
}

/// Note under the accent row while `window.accent_color` overrides it.
fn accent_override_note(ui: &mut egui::Ui, cx: &mut Cx<'_>) {
    ui.horizontal(|ui| {
        ui.add_space(LABEL_W);
        widgets::warn_line(ui, &t::settings_appthemes::accent_overridden());
        if ui
            .button_t(t::settings_appthemes::remove_override())
            .clicked()
            && let Some(d) = accent_def()
        {
            cx.reset(d);
        }
    });
}

/// All kinds of chips in the colours and opacity of the design being edited (live).
fn chip_preview(ui: &mut egui::Ui, pal: &AppPalette) {
    use t::settings_appthemes as s;
    let sample = |tone: Tone| match tone {
        Tone::Ok => s::chip_ok(),
        Tone::Warn => s::chip_warn(),
        Tone::Err => s::chip_err(),
        Tone::Neutral => s::chip_neutral(),
        Tone::Info => s::chip_info(),
        Tone::Local => s::chip_local(),
        Tone::Ssh => s::chip_ssh(),
        Tone::Wsl => s::chip_wsl(),
        Tone::Source => s::chip_source(),
        // A key name, formatted per language like all key names.
        Tone::Key => "Ctrl+T"
            .parse::<tangram_config::KeyCombo>()
            .map_or_else(|_| Text::data(String::new()), |k| k.label()),
    };
    ui.horizontal_wrapped(|ui| {
        for tone in Tone::ALL {
            style::chip_colored(ui, &sample(tone), style::chip_colors_in(pal, tone));
        }
    });
    ui.add_space(6.0);
}

/// Width of the label column of the colour rows: the longest label of all colours in the current
/// language (with the marker "auto" of a derived colour), at least [`LABEL_W`]. Cached per language and
/// scale; all rows of all groups line up.
fn label_column_width(ui: &egui::Ui) -> f32 {
    let key = Id::unique((
        "app-themes:label-w",
        tangram_i18n::current(),
        ui.ctx().pixels_per_point().to_bits(),
    ));
    if let Some(w) = ui.data(|d| d.get_temp::<f32>(key)) {
        return w;
    }
    let body = egui::TextStyle::Body.resolve(ui.style());
    let width = |text: &Text, font: &egui::FontId| {
        ui.painter()
            .layout_no_wrap_t(text, font.clone(), egui::Color32::WHITE)
            .size()
            .x
    };
    let auto = width(
        &t::settings_appthemes::auto(),
        &egui::FontId::monospace(11.5),
    ) + ui.spacing().item_spacing.x;
    let w = AppColor::ALL
        .iter()
        .map(|c| width(&c.label(), &body) + if c.is_derived() { auto } else { 0.0 })
        .fold(LABEL_W, f32::max)
        + 4.0;
    ui.data_mut(|d| d.insert_temp(key, w));
    w
}

/// One colour: name, picker, hex field, opacity (where it matters), reset. Returns `true` if
/// the colour of `work` changed.
fn color_row(
    ui: &mut egui::Ui,
    cx: &mut Cx<'_>,
    work: &mut AppTheme,
    pal: &AppPalette,
    c: AppColor,
) -> bool {
    let value = pal.get(c);
    let own = work.get(c);
    let base = work.base_value(c);
    let mut new: Option<Rgba> = None;
    let mut reset = false;
    let label_col = label_column_width(ui);
    ui.horizontal_wrapped(|ui| {
        let label_w = label_col.min(ui.available_width());
        let label = ui
            .allocate_ui_with_layout(
                vec2(label_w, 20.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.set_min_width(label_w);
                    // Never wrap: the column is as wide as the longest label (a window too narrow for
                    // it shortens the label).
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                    let l = ui.label_t(c.label());
                    if own.is_none() && c.is_derived() {
                        ui.label_rich(widgets::detail_text(&t::settings_appthemes::auto()));
                    }
                    l
                },
            )
            .inner;
        if let Some(from) = c.derived_from() {
            label.on_hover_t(t::settings_appthemes::derived_tip(
                from,
                Text::data(c.key()),
            ));
        } else {
            label.on_hover_t(Text::data(c.key()));
        }
        if c.is_opacity_only() {
            // Only the strength counts (chip fill and border): slider, no colour.
            if let Some(a) = opacity_slider(ui, c, value.a) {
                new = Some(value.with_alpha(a));
            }
        } else if c.uses_alpha() {
            let mut col = to_color32(value);
            if egui::color_picker::color_edit_button_srgba(
                ui,
                &mut col,
                egui::color_picker::Alpha::OnlyBlend,
            )
            .changed()
            {
                let [r, g, b, a] = col.to_srgba_unmultiplied();
                new = Some(Rgba { r, g, b, a });
            }
        } else {
            let mut rgb = [value.r, value.g, value.b];
            if egui::color_picker::color_edit_button_srgb(ui, &mut rgb).changed() {
                new = Some(Rgba {
                    r: rgb[0],
                    g: rgb[1],
                    b: rgb[2],
                    a: 255,
                });
            }
        }
        let row = format!("app-themes:hex:{}", c.key());
        if !c.is_opacity_only() {
            let hint = if c.uses_alpha() {
                t::settings_appthemes::hex_hint_alpha()
            } else {
                t::settings::hex_hint()
            };
            if let Some(text) = widgets::text_field(ui, cx, &row, &value.to_hex(), 84.0, &hint) {
                match Rgba::from_hex(&text) {
                    Some(v) => new = Some(v),
                    None => cx.set_error(
                        &row,
                        t::settings_appthemes::bad_hex(Text::data(text.trim())),
                    ),
                }
            }
        }
        reset = ui
            .add_enabled(
                own != base,
                widgets::icon_button(ui, "arrow-rotate-left", &t::settings::reset()),
            )
            .on_hover_t(t::settings_appthemes::reset_tip())
            .clicked();
        if c.uses_alpha()
            && !c.is_opacity_only()
            && let Some(a) = opacity_slider(ui, c, value.a)
        {
            new = Some(value.with_alpha(a));
        }
        if let Some(e) = cx.error(&row) {
            widgets::error_line(ui, e);
        }
    });
    if reset {
        work.set(c, base);
        return true;
    }
    match new {
        Some(v) if Some(v) != own => {
            work.set(c, Some(v));
            true
        }
        _ => false,
    }
}

/// Opacity in percent (slider with mouse wheel, `settings::wheel`); returns a new alpha value.
fn opacity_slider(ui: &mut egui::Ui, c: AppColor, alpha: u8) -> Option<u8> {
    let id = Id::unique(("app-theme-alpha", c.key()));
    let stored = (f64::from(alpha) / 255.0 * 100.0).round();
    let mut pct = super::wheel::shown_value(ui, id).unwrap_or(stored);
    let mut out = None;
    let area = ui.scope(|ui| {
        ui.spacing_mut().slider_width = 80.0;
        let resp = ui
            .add(tangram_i18n_egui::slider_suffix(
                egui::Slider::new(&mut pct, 0.0..=100.0).step_by(1.0),
                Text::data(" %"),
            ))
            .on_hover_t(t::settings_appthemes::opacity_tip());
        if resp.changed() {
            out = Some(pct);
        }
    });
    if let Some(w) = super::wheel::wheel_edit(ui, id, area.response.rect, stored, (0.0, 100.0), 1.0)
    {
        // The wheel shows at once (the colour is written debounced anyway).
        out = Some(w.value);
    }
    out.map(|p| (p.clamp(0.0, 100.0) / 100.0 * 255.0).round() as u8)
        .filter(|a| *a != alpha)
}

/// A small picture of the UI in a design: title bar with tabs, a block with header, a menu.
pub(crate) fn preview(ui: &mut egui::Ui, p: &AppPalette, size: egui::Vec2) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let c = |t: AppColor| to_color32(p.get(t));
    let painter = ui.painter_at(rect);
    let r = style::round(style::RADIUS_SM);
    painter.rect_filled(rect, r, c(AppColor::WindowBg));
    let bar_h = (size.y * 0.24).max(6.0);
    let bar = egui::Rect::from_min_size(rect.min, vec2(rect.width(), bar_h));
    painter.rect_filled(
        bar,
        style::round_top(style::RADIUS_SM),
        c(AppColor::TitlebarBg),
    );
    let tab_w = (size.x * 0.22).max(12.0);
    let tab_h = bar_h - 3.0;
    let t1 = egui::Rect::from_min_size(rect.min + vec2(4.0, 2.0), vec2(tab_w, tab_h));
    let t2 = t1.translate(vec2(tab_w + 3.0, 0.0));
    painter.rect_filled(t1, 2.0, c(AppColor::TabActiveBg));
    painter.rect_stroke(
        t1,
        2.0,
        egui::Stroke::new(1.0, c(AppColor::Accent)),
        egui::StrokeKind::Inside,
    );
    painter.rect_filled(t2, 2.0, c(AppColor::TabBg));
    // Sidebar on the right.
    let side_w = (size.x * 0.1).max(6.0);
    let side = egui::Rect::from_min_max(egui::pos2(rect.max.x - side_w, bar.max.y), rect.max);
    painter.rect_filled(side, 0.0, c(AppColor::SidebarBg));
    // A block: header, body, focus frame.
    let block = egui::Rect::from_min_max(
        egui::pos2(rect.min.x + 3.0, bar.max.y + 3.0),
        egui::pos2(side.min.x - 3.0, rect.max.y - 3.0),
    );
    let head_h = (block.height() * 0.3).max(4.0);
    let head = egui::Rect::from_min_size(block.min, vec2(block.width(), head_h));
    painter.rect_filled(head, style::round_top(2.0), c(AppColor::BlockHeaderFocused));
    let body = egui::Rect::from_min_max(egui::pos2(block.min.x, head.max.y), block.max);
    painter.rect_filled(body, style::round_bottom(2.0), c(AppColor::PanelBg));
    painter.rect_stroke(
        block,
        2.0,
        egui::Stroke::new(1.0, c(AppColor::BlockFocusBorder)),
        egui::StrokeKind::Inside,
    );
    // Two text lines in the body, a menu with a selected row.
    let line = |y: f32, w: f32, col: Color32| {
        let a = egui::pos2(body.min.x + 5.0, y);
        painter.line_segment([a, a + vec2(w, 0.0)], egui::Stroke::new(1.5, col));
    };
    let lh = body.height() / 3.0;
    line(body.min.y + lh, body.width() * 0.35, c(AppColor::Text));
    line(
        body.min.y + 2.0 * lh,
        body.width() * 0.25,
        c(AppColor::TextSecondary),
    );
    let menu = egui::Rect::from_min_size(
        egui::pos2(body.center().x, body.min.y + 2.0),
        vec2(body.width() * 0.42, body.height() - 5.0),
    );
    painter.rect_filled(menu, 2.0, c(AppColor::MenuBg));
    painter.rect_stroke(
        menu,
        2.0,
        egui::Stroke::new(1.0, c(AppColor::MenuBorder)),
        egui::StrokeKind::Inside,
    );
    let sel = egui::Rect::from_min_size(
        menu.min + vec2(2.0, menu.height() * 0.4),
        vec2(menu.width() - 4.0, menu.height() * 0.3),
    );
    painter.rect_filled(sel, 1.0, c(AppColor::SelectionBg));
    resp
}

/// The design choice of the `window.app_theme` row: list with a small preview per design.
pub(crate) fn app_theme_control(
    ui: &mut egui::Ui,
    cx: &mut Cx<'_>,
    def: &'static SettingDef,
) -> Option<Text> {
    let current = cx.value(def).display();
    let mut chosen: Option<String> = None;
    let themes: Vec<AppTheme> = cx.config.app_themes.iter().cloned().collect();
    let at = themes.iter().position(|t| is_active(&current, &t.name));
    let labels: Vec<Text> = themes.iter().map(AppTheme::title).collect();
    let (_, picked) = crate::inputs::Dropdown::new(("settings-app-theme", def.key), &labels)
        .width(widgets::fit(ui, widgets::WIDE_W - 60.0))
        .current(at)
        .text(shown_name(&current))
        .show_with(ui, |ui, i, checked| {
            let t = &themes[i];
            let pal = palette_of(cx, t);
            ui.horizontal(|ui| {
                let r = preview(ui, &pal, vec2(72.0, 26.0));
                let l = ui.selectable_label_t(checked, t.title());
                r | l
            })
            .inner
        });
    if let Some(t) = picked.and_then(|i| themes.get(i)) {
        chosen = Some(t.name.clone());
    }
    if let Some(t) = cx.config.app_themes.get(&current) {
        let pal = palette_of(cx, t);
        preview(ui, &pal, vec2(60.0, 22.0));
    }
    if let Some(name) = chosen {
        cx.set(def, SettingValue::Text(name));
    }
    cx.config
        .app_themes
        .get(&current)
        .is_none()
        .then(|| missing_text(&current))
}

pub(crate) fn search_items(config: &Config) -> Vec<SearchItem> {
    let mut items = Vec::new();
    for t in config.app_themes.iter() {
        items.push(SearchItem::link(
            SectionId::AppThemes,
            t::settings_appthemes::search_theme(t.title()),
            if is_builtin_app_theme(&t.name) {
                t::settings_appthemes::search_builtin()
            } else {
                t::settings_appthemes::search_own()
            },
            "app theme design",
        ));
    }
    for key in ["window.app_theme", "window.accent_color"] {
        if let Some(def) = find_setting(key) {
            items.push(SearchItem::setting(SectionId::AppThemes, def));
        }
    }
    items.push(SearchItem::link(
        SectionId::AppThemes,
        t::settings_appthemes::search_editor(),
        t::settings_appthemes::search_editor_description(),
        "app theme editor hell dunkel light dark",
    ));
    for c in AppColor::ALL.into_iter().filter(|c| c.group().editable()) {
        items.push(SearchItem::link(
            SectionId::AppThemes,
            t::settings_appthemes::search_color(c.label()),
            t::settings_appthemes::search_color_group(c.group().title()),
            c.key(),
        ));
    }
    items
}

#[cfg(test)]
mod tests {
    #[test]
    fn label_column_holds_the_longest_label_in_both_languages() {
        let ctx = egui::Context::default();
        for lang in [tangram_i18n::Lang::De, tangram_i18n::Lang::En] {
            tangram_i18n::with_language(lang, || {
                let mut out = ctx.run_ui(Default::default(), |ui| {
                    let w = label_column_width(ui);
                    assert!(w >= LABEL_W, "{lang:?}: {w}");
                    let body = egui::TextStyle::Body.resolve(ui.style());
                    for c in AppColor::ALL {
                        let l = ui
                            .painter()
                            .layout_no_wrap_t(c.label(), body.clone(), egui::Color32::WHITE)
                            .size()
                            .x;
                        assert!(l <= w, "{lang:?} {}: {l} > {w}", c.key());
                    }
                });
                out.textures_delta.clear();
            });
        }
    }

    use super::*;

    #[test]
    fn every_design_and_colour_is_searchable() {
        let config = Config::defaults(&tangram_config::Paths::in_home(std::env::temp_dir()));
        let items = search_items(&config);
        for t in config.app_themes.iter() {
            assert!(
                items.iter().any(|i| i.label.resolve().ends_with(&t.name)),
                "{}",
                t.name
            );
        }
        assert!(items.iter().any(|i| i.key == "window_bg"));
        assert!(items.iter().all(|i| i.section == SectionId::AppThemes));
    }

    #[test]
    fn copy_of_a_design_is_written_and_activated() {
        let dir = tangram_testutil::TestDir::new("rs-appthemes");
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
        let def = theme_def().expect("app theme setting");
        assert_eq!(cx.value(def).display(), tangram_config::DEFAULT_APP_THEME);
        let copy = tangram_config::default_app_theme().copy_as("Mein Hell");
        assert!(cx.write(ROW, |p| save_app_theme(p, &copy)));
        activate(&mut cx, def, &copy.name);
        assert_eq!(cx.value(def).display(), "Mein Hell");
        let written =
            std::fs::read_to_string(paths.config_dir.join("settings.toml")).unwrap_or_default();
        assert!(written.contains("app_theme = \"Mein Hell\""), "{written}");
        assert!(paths.app_themes_dir().join("Mein Hell.toml").is_file());
        assert!(check_new_name(&cx, "tangram hell").is_err());
    }
}
