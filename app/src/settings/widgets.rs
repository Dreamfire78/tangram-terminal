//! Building blocks of the settings tab: a framed row with label, "changed" mark, description,
//! default value, reset button and error line, plus the controls for the schema settings.
//!
//! [`setting_row`] draws a whole row for any schema setting; sections with own content use
//! [`row_frame`], [`row_header`], [`description`], [`error_line`] and [`text_field`].

use eframe::egui::{self, Align, Id, Layout, RichText};
use tangram_config::{Kind, SettingDef, SettingValue};
use tangram_i18n::{Text, t};
use tangram_i18n_egui::{ResponseText, UiText, rich};

use super::{Cx, ROW_BG};

use crate::icons;
use crate::style::{self, Tone};
use crate::view::ui::{DIM, TEXT};
use crate::view::ui::{ERROR, LINE, WARN};

/// Width of number and text fields.
pub(crate) const FIELD_W: f32 = 120.0;
/// Width of wide text fields (font, paths).
pub(crate) const WIDE_W: f32 = 240.0;

/// The title above the options of a section.
pub(crate) fn section_title(ui: &mut egui::Ui, title: &Text) {
    ui.add_space(4.0);
    ui.label_rich(rich(title).size(20.0).color(TEXT));
    ui.add_space(8.0);
}

/// The title above the options of a section, with the section's icon in front.
pub(crate) fn section_heading(ui: &mut egui::Ui, section: super::SectionId) {
    ui.add_space(4.0);
    // Narrow page: a smaller title that is shortened rather than cut off.
    let narrow = ui.available_width() < 200.0;
    ui.horizontal(|ui| {
        ui.label_rich(
            icons::resolve_or_fallback(section.icon())
                .rich(if narrow { 15.0 } else { 18.0 })
                .color(crate::style::accent_icon()),
        );
        ui.add(
            tangram_i18n_egui::label_styled(section.title(), |r| {
                r.size(if narrow { 16.0 } else { 20.0 }).color(TEXT)
            })
            .truncate(),
        );
    });
    ui.add_space(8.0);
}

/// The title of a setting or an item: bold and a little larger than the description.
pub(crate) fn item_title(text: &Text) -> RichText {
    rich(text)
        .font(egui::FontId::new(
            15.0,
            egui::FontFamily::Name(crate::fonts::UI_BOLD.into()),
        ))
        .color(TEXT)
}

/// A sub-heading inside a section.
pub(crate) fn sub_title(ui: &mut egui::Ui, title: &Text) {
    ui.add_space(10.0);
    ui.label_rich(rich(title).size(15.0).strong().color(TEXT));
    ui.add_space(4.0);
}

/// A framed row (all rows of the tab look the same).
pub(crate) fn row_frame<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    row_frame_marked(ui, false, add)
}

/// `width`, but at most what is left in the row (fixed-width fields never stick out of a narrow page).
pub(crate) fn fit(ui: &egui::Ui, width: f32) -> f32 {
    width.min(ui.available_width()).max(60.0)
}

/// A framed row; `marked` rows (the active entry of a list) get the accent colour as frame.
pub(crate) fn row_frame_marked<R>(
    ui: &mut egui::Ui,
    marked: bool,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let (fill, stroke) = if marked {
        (
            style::mix(ROW_BG.c(), style::accent(), 0.12),
            egui::Stroke::new(1.5, style::accent()),
        )
    } else {
        (ROW_BG.c(), egui::Stroke::new(1.0, LINE))
    };
    // Translucent window: the rows too (on the translucent page the opacities add up, which
    // keeps the rows distinguishable).
    let r = egui::Frame::new()
        .fill(crate::glass::bg(fill))
        .stroke(stroke)
        .corner_radius(style::round(style::RADIUS))
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner;
    ui.add_space(6.0);
    r
}

/// Label, "changed" mark, and on the right a reset button (enabled if `changed`) and the
/// control drawn by `control` (right to left: the control is left of the button). Returns
/// `true` if reset was pressed.
pub(crate) fn row_header(
    ui: &mut egui::Ui,
    label: &Text,
    changed: bool,
    control: impl FnOnce(&mut egui::Ui),
) -> bool {
    let mut reset = false;
    let title = |ui: &mut egui::Ui| {
        ui.label_rich(item_title(label));
        if changed {
            style::chip(ui, &t::settings::changed(), Tone::Warn)
                .on_hover_t(t::settings::differs_from_default());
        }
    };
    let wide = ui.available_width() >= ROW_HEADER_WIDE_W;
    // "Reset" is always the last control, at the far right in the wide row and at the end of the line below the
    // label in the narrow row: whoever looks for it finds it in the same place in both forms.
    let mut control = Some(control);
    let mut reset_button = |ui: &mut egui::Ui| {
        reset = ui
            .add_enabled(
                changed,
                icon_button(ui, "arrow-rotate-left", &t::settings::reset()),
            )
            .on_hover_t(t::settings::reset_to_default())
            .clicked();
    };
    if wide {
        ui.horizontal(|ui| {
            title(ui);
            // Right to left: the control is left of the button.
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                reset_button(ui);
                if let Some(c) = control.take() {
                    c(ui);
                }
            });
        });
    } else {
        // Narrow row: the control moves below the label (and wraps itself), nothing overlaps.
        ui.vertical(|ui| {
            ui.horizontal_wrapped(title);
            ui.horizontal_wrapped(|ui| {
                if let Some(c) = control.take() {
                    c(ui);
                }
                reset_button(ui);
            });
        });
    }
    reset
}

/// Row width from which the label of a settings row and its control share one line.
pub(crate) const ROW_HEADER_WIDE_W: f32 = 460.0;

/// Row width from which the buttons of a list row with a preview (colour schemes, app designs)
/// share the line with the text.
pub(crate) const PREVIEW_ROW_WIDE_W: f32 = 640.0;

/// A preview picture with text next to it; in a narrow row the text goes below the picture.
pub(crate) fn preview_and_text(
    ui: &mut egui::Ui,
    picture: impl FnOnce(&mut egui::Ui),
    text: impl FnOnce(&mut egui::Ui),
) {
    if ui.available_width() >= 330.0 {
        ui.horizontal(|ui| {
            picture(ui);
            ui.add_space(8.0);
            ui.vertical(text);
        });
    } else {
        ui.vertical(|ui| {
            picture(ui);
            ui.add_space(2.0);
            text(ui);
        });
    }
}

/// A list row: `left` (title, details) and `right` (buttons, added right to left). If the row is
/// at least `min_w` wide, both share one line; otherwise the buttons wrap onto lines of their
/// own below the text, so that they never lie over it.
pub(crate) fn split_row(
    ui: &mut egui::Ui,
    min_w: f32,
    left: impl FnOnce(&mut egui::Ui),
    right: impl FnOnce(&mut egui::Ui),
) {
    if ui.available_width() >= min_w {
        ui.horizontal(|ui| {
            left(ui);
            ui.with_layout(Layout::right_to_left(Align::Center), right);
        });
    } else {
        ui.vertical(|ui| {
            left(ui);
            ui.add_space(2.0);
            ui.with_layout(
                Layout::right_to_left(Align::Min).with_main_wrap(true),
                right,
            );
        });
    }
}

/// A button with an icon in front of its label (the icon follows the enabled state).
pub(crate) fn icon_button(ui: &egui::Ui, icon: &str, label: &Text) -> egui::Button<'static> {
    let color = if ui.is_enabled() {
        ui.visuals().widgets.inactive.text_color()
    } else {
        ui.visuals().weak_text_color()
    };
    tangram_i18n_egui::button_job(crate::icons::with_text(icon, label, 13.0, color))
}

/// A button with only the icon (narrow rows); give it a tooltip.
pub(crate) fn icon_only_button(ui: &egui::Ui, icon: &str) -> egui::Button<'static> {
    let color = if ui.is_enabled() {
        ui.visuals().widgets.inactive.text_color()
    } else {
        ui.visuals().weak_text_color()
    };
    // No label: the icon alone (empty data, nothing to translate).
    let job = crate::icons::with_text(icon, &Text::data(""), 13.0, color);
    tangram_i18n_egui::button_job(job)
}

/// The short description below a label: same colour as the title, not bold, a little smaller.
pub(crate) fn description(ui: &mut egui::Ui, text: &Text) {
    ui.label_rich(rich(text).size(13.0).color(TEXT));
}

/// A hint with a button that leads to another section (`cx.goto`).
pub(crate) fn hint_with_link(
    ui: &mut egui::Ui,
    cx: &mut Cx<'_>,
    text: &Text,
    to: super::SectionId,
) {
    ui.horizontal_wrapped(|ui| {
        description(ui, text);
        if ui
            .add(tangram_i18n_egui::button(t::settings::go_to(to.title())))
            .clicked()
        {
            cx.goto(to);
        }
    });
}

/// Metadata (default value, TOML key, file names): grey and monospaced.
pub(crate) fn detail_text(text: &Text) -> RichText {
    rich(text).monospace().size(11.5).color(DIM)
}

/// Metadata line, see [`detail_text`].
pub(crate) fn detail(ui: &mut egui::Ui, text: &Text) {
    ui.label_rich(detail_text(text));
}

/// An error (input not saved) at a row.
pub(crate) fn error_line(ui: &mut egui::Ui, text: &Text) {
    // The warning sign of the catalog text is in neither Segoe UI nor Hack: load a symbol font.
    crate::fontfallback::note_char('\u{26A0}');
    ui.label_rich(
        rich(t::settings::problem_line(text))
            .size(12.5)
            .color(ERROR),
    );
}

/// A warning (saved, but probably not what was meant).
pub(crate) fn warn_line(ui: &mut egui::Ui, text: &Text) {
    ui.label_rich(rich(text).size(12.5).color(WARN));
}

/// Name field with OK / Cancel (copy and rename in the scheme and design lists); returns `(confirmed, cancelled)`.
pub(crate) fn name_input(ui: &mut egui::Ui, name: &mut String, ok_label: &Text) -> (bool, bool) {
    let mut ok = false;
    let mut cancel = false;
    ui.horizontal(|ui| {
        let r = ui.add(crate::inputs::Field::auto(
            egui::TextEdit::singleline(name).desired_width(fit(ui, WIDE_W)),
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

/// A one-line edit field that commits on Enter or when it loses the focus (Esc restores the
/// current value). While it is not focused it shows `current` (changes of the file appear).
/// Returns the committed text if it differs from `current`.
pub(crate) fn text_field(
    ui: &mut egui::Ui,
    cx: &mut Cx<'_>,
    row: &str,
    current: &str,
    width: f32,
    hint: &Text,
) -> Option<String> {
    let id = Id::unique(("settings-field", row));
    let focused = ui.memory(|m| m.has_focus(id));
    let buf = cx
        .rows
        .buffers
        .entry(row.to_owned())
        .or_insert_with(|| current.to_owned());
    if !focused && buf != current {
        *buf = current.to_owned();
    }
    let resp = ui.add(crate::inputs::Field::new(
        id,
        tangram_i18n_egui::hint_text(
            egui::TextEdit::singleline(buf).desired_width(fit(ui, width)),
            hint,
        ),
    ));
    let mut committed = None;
    let mut clear = resp.gained_focus(); // a new attempt: the complaint about the last input goes
    if resp.lost_focus() {
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            *buf = current.to_owned();
            clear = true;
        } else if buf != current {
            committed = Some(buf.clone());
        }
    }
    if clear {
        cx.clear_error(row);
    }
    committed
}

/// Label of a setting: the schema text (catalog `config_schema`); `window.language`
/// keeps the text of its own catalog.
pub(crate) fn setting_label(def: &SettingDef) -> Text {
    match def.key {
        "window.language" => t::language::label(),
        _ => def.label(),
    }
}

/// Description of a setting (see [`setting_label`]).
pub(crate) fn setting_description(def: &SettingDef) -> Text {
    match def.key {
        "window.language" => t::language::description(),
        _ => def.description(),
    }
}

/// Label of a choice value (`None`: no label known, the value is shown as written).
pub(crate) fn choice_text(key: &str, value: &str) -> Option<Text> {
    use t::settings as s;
    Some(match (key, value) {
        ("window.language", "auto") => t::language::auto(),
        ("window.language", "de") => t::language::de(),
        ("window.language", "en") => t::language::en(),
        ("terminal.cursor_shape", "block") => s::choice_cursor_block(),
        ("terminal.cursor_shape", "underline") => s::choice_cursor_underline(),
        ("terminal.cursor_shape", "beam") => s::choice_cursor_beam(),
        ("sidebar.side", "right") => s::choice_side_right(),
        ("sidebar.side", "left") => s::choice_side_left(),
        ("window.second_start", "focus") => s::choice_second_focus(),
        ("window.second_start", "new-window") => s::choice_second_new_window(),
        ("window.second_start", "read-only") => s::choice_second_read_only(),
        ("window.confirm_close_terminal", "never") => s::choice_close_never(),
        ("window.confirm_close_terminal", "running") => s::choice_close_running(),
        ("window.confirm_close_terminal", "always") => s::choice_close_always(),
        _ => return None,
    })
}

/// Label of a choice value; a value without a label is shown as written (data).
pub(crate) fn choice_label(key: &str, value: &str) -> Text {
    choice_text(key, value).unwrap_or_else(|| Text::data(value))
}

/// A value as shown to users ("On"/"Off", choice labels, numbers as in the file).
pub(crate) fn value_text(def: &SettingDef, v: &SettingValue) -> Text {
    match (def.kind, v) {
        (_, SettingValue::Bool(true)) => t::settings::on(),
        (_, SettingValue::Bool(false)) => t::settings::off(),
        (Kind::Choice(_), SettingValue::Text(v)) => choice_label(def.key, v),
        (Kind::Color, SettingValue::Text(v)) if v.is_empty() => t::settings::color_empty(),
        // A number or text as in the file.
        _ => Text::data(v.display()),
    }
}

/// The default of a setting as shown. The default shell is shown by its name, not by its ID.
fn default_text(cx: &Cx<'_>, def: &SettingDef) -> Text {
    let value = SettingValue::from(def.default);
    if def.key == "shell.default"
        && let Some(p) = cx.config.shells.iter().find(|p| p.id == value.display())
    {
        return p.title();
    }
    if def.key == "window.app_theme" {
        return tangram_config::app_theme_title(&value.display());
    }
    value_text(def, &value)
}

/// No hint in an empty field.
pub(crate) fn no_hint() -> Text {
    Text::data("")
}

/// A number typed by the user; a decimal comma is accepted (`1,5`).
pub(crate) fn parse_number(text: &str) -> Option<f64> {
    let n: f64 = text.trim().replace(',', ".").parse().ok()?;
    n.is_finite().then_some(n)
}

/// A number setting's value as shown in its field (`14.0`, `1.1`).
fn v_text(f: f64) -> String {
    SettingValue::Float(f).display()
}

/// Step of a slider for a number setting.
fn float_step(def: &SettingDef) -> f64 {
    match def.key {
        "terminal.font_size" => 0.5,
        _ => 0.05,
    }
}

/// A complete row for a schema setting: label, mark, control, reset, description, default,
/// key and error.
pub(crate) fn setting_row(ui: &mut egui::Ui, cx: &mut Cx<'_>, def: &'static SettingDef) {
    let changed = cx.is_changed(def);
    row_frame(ui, |ui| {
        let mut warning: Option<Text> = None;
        let label = setting_label(def);
        let reset = row_header(ui, &label, changed, |ui| {
            warning = control(ui, cx, def);
        });
        if reset {
            cx.reset(def);
        }
        description(ui, &setting_description(def));
        let default = default_text(cx, def);
        // The key is data.
        detail(
            ui,
            &t::settings::default_and_key(default, Text::data(def.key)),
        );
        if let Some(e) = cx.error(def.key) {
            error_line(ui, e);
        } else if let Some(w) = warning {
            warn_line(ui, &w);
        }
    });
}

/// The control of a schema setting. Returns a warning for the row, if any.
fn control(ui: &mut egui::Ui, cx: &mut Cx<'_>, def: &'static SettingDef) -> Option<Text> {
    match def.key {
        "terminal.font_family" => return super::terminal::font_control(ui, cx, def),
        "terminal.theme" => return super::themes::theme_control(ui, cx, def),
        "window.app_theme" => return super::appthemes::app_theme_control(ui, cx, def),
        "window.transparent" => return super::window::transparent_control(ui, cx, def),
        "window.background_opacity" => return super::window::opacity_control(ui, cx, def),
        "window.background_blur" => return super::window::blur_control(ui, cx, def),
        "window.dock_edge_percent" => return super::window::dock_edge_control(ui, cx, def),
        "shell.default" => return super::shells::default_shell_control(ui, cx, def),
        _ => {}
    }
    let value = cx.value(def);
    match (def.kind, value) {
        (Kind::Bool, SettingValue::Bool(mut b)) => {
            let text = if b {
                t::settings::on()
            } else {
                t::settings::off()
            };
            if ui.checkbox_t(&mut b, text).changed() {
                cx.set(def, SettingValue::Bool(b));
            }
        }
        (Kind::Float { min, max }, v) => {
            let mut f = match v {
                SettingValue::Float(f) => f,
                SettingValue::Int(i) => i as f64,
                _ => min,
            };
            // The wheel works over slider and field; a wheel edit shows at once and is written
            // after the wheel rests (see `wheel`).
            let step = float_step(def);
            let stored = f;
            let area_id = Id::unique(("settings-wheel", def.key));
            if let Some(shown) = super::wheel::shown_value(ui, area_id) {
                f = shown;
            }
            // Narrow page (wrapped controls): slider and field start on a line of their own.
            if ui.available_width() < 56.0 + 40.0 + 40.0 {
                ui.end_row();
            }
            let area = ui.scope(|ui| {
                // The slider takes what is left beside the number field (narrow page).
                ui.spacing_mut().slider_width =
                    (ui.available_width() - 56.0 - 32.0).clamp(40.0, 100.0);
                // Right to left: the number field is right of the slider. Typed values are
                // checked (range) and only written when valid.
                if let Some(text) = text_field(ui, cx, def.key, &v_text(f), 56.0, &no_hint()) {
                    match parse_number(&text) {
                        Some(n) => {
                            cx.set(def, SettingValue::Float(n));
                        }
                        None => cx.set_error(
                            def.key,
                            t::settings::not_a_number(def.allowed_text(), Text::data(text.trim())),
                        ),
                    }
                }
                let resp = ui.add(
                    egui::Slider::new(&mut f, min..=max)
                        .step_by(step)
                        .show_value(false),
                );
                // Written when the slider is let go or moved by click/key, not on every frame
                // of a drag.
                if resp.drag_stopped() || (resp.changed() && !resp.dragged()) {
                    let f = (f * 100.0).round() / 100.0;
                    cx.set(def, SettingValue::Float(f));
                }
            });
            let wheel =
                super::wheel::wheel_edit(ui, area_id, area.response.rect, stored, (min, max), step);
            if let Some(w) = wheel.filter(|w| w.commit) {
                cx.set(def, SettingValue::Float(w.value));
            }
        }
        (Kind::Int { .. }, v) => {
            if let Some(text) = text_field(ui, cx, def.key, &v.display(), FIELD_W, &no_hint()) {
                match text.trim().parse::<i64>() {
                    Ok(i) => {
                        cx.set(def, SettingValue::Int(i));
                    }
                    Err(_) => cx.set_error(
                        def.key,
                        t::settings::not_an_integer(def.allowed_text(), Text::data(text.trim())),
                    ),
                }
            }
        }
        (Kind::Choice(choices), v) => {
            let current = v.display();
            let options: Vec<(String, Text)> = choices
                .iter()
                .map(|c| ((*c).to_owned(), choice_label(def.key, c)))
                .collect();
            let mut value = current.clone();
            let width = fit(ui, FIELD_W);
            let resp = crate::inputs::select(
                ui,
                ("settings-choice", def.key),
                Some(width),
                &mut value,
                &options,
                Some(choice_label(def.key, &current)),
            );
            if resp.changed() {
                cx.set(def, SettingValue::Text(value));
            }
        }
        (Kind::Text, v) => {
            if let Some(text) = text_field(ui, cx, def.key, &v.display(), WIDE_W, &no_hint()) {
                cx.set(def, SettingValue::Text(text));
            }
        }
        (Kind::Color, v) => {
            // Right to left: the hex field is right of the picker button.
            let current = v.display();
            // Empty: not set (the accent comes from the app design).
            let hint = if current.is_empty() {
                t::settings::color_hint_from_theme()
            } else {
                t::settings::hex_hint()
            };
            if let Some(text) = text_field(ui, cx, def.key, &current, 80.0, &hint) {
                if text.trim().is_empty() {
                    cx.reset(def);
                    return None;
                }
                match tangram_config::Rgb::from_hex(&text) {
                    Some(c) => {
                        cx.set(def, SettingValue::Text(c.to_hex()));
                    }
                    None => {
                        cx.set_error(def.key, t::settings::not_a_color(Text::data(text.trim())))
                    }
                }
            }
            // The picker changes the colour live; the file is written once when it closes.
            let draft_id = egui::Id::unique(("settings-color-draft", def.key));
            let draft: Option<String> = ui.data(|d| d.get_temp(draft_id));
            let shown = draft.as_deref().unwrap_or(&current);
            let c = tangram_config::Rgb::from_hex(shown).unwrap_or_else(|| {
                let a = crate::style::accent();
                tangram_config::Rgb {
                    r: a.r(),
                    g: a.g(),
                    b: a.b(),
                }
            });
            let mut rgb = [c.r, c.g, c.b];
            // Same id the picker gives its popup (the next automatic id of this `Ui`).
            let popup_id = ui.auto_id_with("popup");
            if egui::color_picker::color_edit_button_srgb(ui, &mut rgb).changed() {
                let hex = tangram_config::Rgb {
                    r: rgb[0],
                    g: rgb[1],
                    b: rgb[2],
                }
                .to_hex();
                if def.key == "window.accent_color" {
                    crate::style::preview_accent(ui.ctx(), cx.config, &hex);
                }
                ui.data_mut(|d| d.insert_temp(draft_id, hex));
            }
            if !egui::Popup::is_id_open(ui.ctx(), popup_id)
                && let Some(hex) = ui.data_mut(|d| d.remove_temp::<String>(draft_id))
            {
                cx.set(def, SettingValue::Text(hex));
            }
        }
        _ => {}
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_accept_a_decimal_comma() {
        assert_eq!(parse_number(" 1,5 "), Some(1.5));
        assert_eq!(parse_number("18"), Some(18.0));
        assert_eq!(parse_number("abc"), None);
        assert_eq!(parse_number("NaN"), None);
        assert_eq!(parse_number(""), None);
    }

    #[test]
    fn values_follow_the_language() {
        use tangram_i18n::{Lang, with_language};
        let shape = tangram_config::find_setting("terminal.cursor_shape").unwrap();
        let beam = SettingValue::Text("beam".into());
        assert_eq!(value_text(shape, &beam).resolve_in(Lang::De), "Strich");
        assert_eq!(value_text(shape, &beam).resolve_in(Lang::En), "Bar");
        let blink = tangram_config::find_setting("terminal.cursor_blink").unwrap();
        let on = SettingValue::Bool(true);
        assert_eq!(value_text(blink, &on).resolve_in(Lang::De), "An");
        assert_eq!(value_text(blink, &on).resolve_in(Lang::En), "On");
        let size = tangram_config::find_setting("terminal.font_size").unwrap();
        assert_eq!(
            value_text(size, &SettingValue::Float(14.0)).resolve_in(Lang::En),
            "14.0"
        );
        // every choice has a label in both languages
        for def in tangram_config::settings_schema() {
            if let Kind::Choice(c) = def.kind {
                for v in c {
                    let text = choice_text(def.key, v)
                        .unwrap_or_else(|| panic!("{}: {v} has no label", def.key));
                    for lang in [Lang::De, Lang::En] {
                        assert_ne!(text.resolve_in(lang), *v, "{}: {v}", def.key);
                    }
                }
            }
        }
        // a typed value that is no number: the message names the value and the allowed range
        let size_msg = with_language(Lang::En, || {
            t::settings::not_a_number(size.allowed_text(), Text::data("x")).resolve()
        });
        assert!(
            size_msg.contains("“x”") && size_msg.contains("Not saved"),
            "{size_msg}"
        );
    }
}
