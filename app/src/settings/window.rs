//! Section "Window": the `[window]` settings.

use eframe::egui::{self, Id};
use tangram_config::{Config, SettingDef, SettingValue, find_setting, settings_in_section};
use tangram_i18n::{Text, t};
use tangram_i18n_egui::UiText;

use super::{Cx, SearchItem, SectionId, widgets};

#[derive(Default)]
pub(crate) struct State;

pub(crate) fn ui(ui: &mut egui::Ui, cx: &mut Cx<'_>, _state: &mut State) {
    // The app theme and the accent color live in the section "App theme" (one place each).
    widgets::hint_with_link(
        ui,
        cx,
        &t::settings::window_theme_moved(),
        SectionId::AppThemes,
    );
    for def in settings_in_section("window").filter(|d| shown_here(d)) {
        widgets::setting_row(ui, cx, def);
    }
}

/// The settings of `[window]` this section shows: not those of "App theme" and "Connections".
fn shown_here(def: &SettingDef) -> bool {
    !is_app_theme_setting(def) && !super::connections::is_connections_setting(def)
}

/// The settings that are shown in the section "App theme", not in "Window".
pub(crate) fn is_app_theme_setting(def: &SettingDef) -> bool {
    matches!(def.key, "window.app_theme" | "window.accent_color")
}

pub(crate) fn search_items(_config: &Config) -> Vec<SearchItem> {
    settings_in_section("window")
        .filter(|d| shown_here(d))
        .map(|d| SearchItem::setting(SectionId::Window, d))
        .collect()
}

/// The label of a switch.
fn on_off(on: bool) -> Text {
    if on {
        t::settings::on()
    } else {
        t::settings::off()
    }
}

/// `window.transparent`: a switch; while it differs from what this run uses, the row
/// says that it takes effect after a restart.
pub(crate) fn transparent_control(
    ui: &mut egui::Ui,
    cx: &mut Cx<'_>,
    def: &'static SettingDef,
) -> Option<Text> {
    let supported = crate::glass::supported();
    let mut on = matches!(cx.value(def), SettingValue::Bool(true));
    let label = on_off(on);
    let resp = ui
        .add_enabled_ui(supported, |ui| ui.checkbox_t(&mut on, label))
        .inner;
    if resp.changed() {
        cx.set(def, SettingValue::Bool(on));
    }
    if !supported {
        return Some(t::settings::windows_only());
    }
    // `window.transparent` is read at start only.
    crate::glass::needs_restart(on).then(t::settings::restart_hint)
}

/// Why opacity and blur are disabled in this run, if they are: no Windows, or no transparency
/// at start (for the settings page).
fn glass_unavailable_reason(cx: &Cx<'_>) -> Option<Text> {
    if !crate::glass::supported() {
        return Some(t::settings::windows_only());
    }
    if crate::glass::enabled() {
        return None;
    }
    let switched_on = find_setting("window.transparent")
        .is_some_and(|d| matches!(cx.value(d), SettingValue::Bool(true)));
    Some(if switched_on {
        t::settings::transparency_after_restart()
    } else {
        t::settings::transparency_needed()
    })
}

/// `window.background_opacity`: slider 0–100 % plus the wheel; the windows follow
/// the slider live while it is dragged, the file is written when it is let go.
pub(crate) fn opacity_control(
    ui: &mut egui::Ui,
    cx: &mut Cx<'_>,
    def: &'static SettingDef,
) -> Option<Text> {
    let stored = match cx.value(def) {
        SettingValue::Int(i) => i.clamp(0, 100),
        _ => 100,
    };
    // Only while this run has transparent windows.
    let unavailable = glass_unavailable_reason(cx);
    let supported = unavailable.is_none();
    let area_id = Id::unique(("settings-wheel", def.key));
    let mut v = stored as f64;
    if let Some(shown) = super::wheel::shown_value(ui, area_id) {
        v = shown;
    }
    if let Some(p) = crate::glass::held_preview() {
        v = f64::from(p);
    }
    let area = ui.add_enabled_ui(supported, |ui| {
        // Right to left: the field ("40 %") is right of the slider, as for number settings.
        let shown = format!("{} %", v.round() as i64);
        if let Some(text) = widgets::text_field(ui, cx, def.key, &shown, 56.0, &widgets::no_hint())
        {
            match parse_percent(&text) {
                Some(p) if p <= 100 => {
                    crate::glass::preview(p, false);
                    cx.set(def, SettingValue::Int(i64::from(p)));
                }
                _ => cx.set_error(
                    def.key,
                    t::settings::not_a_percentage(Text::data(text.trim())),
                ),
            }
        }
        // The label is long: the slider takes what is left, so they do not overlap.
        let w = ui.spacing().slider_width;
        ui.spacing_mut().slider_width = (ui.available_width() - 8.0).clamp(40.0, w);
        let resp = ui.add(
            egui::Slider::new(&mut v, 0.0..=100.0)
                .step_by(1.0)
                .show_value(false),
        );
        let p = v.round().clamp(0.0, 100.0) as u32;
        if resp.dragged() {
            crate::glass::preview(p, true);
            // Renew the preview while the slider is held still.
            ui.ctx()
                .request_repaint_after_for(crate::glass::PREVIEW_FOR / 2, egui::ViewportId::ROOT);
        }
        // Written when the slider is let go or moved by click/key, not on every frame of a
        // drag.
        if resp.drag_stopped() || (resp.changed() && !resp.dragged()) {
            crate::glass::preview(p, false);
            cx.set(def, SettingValue::Int(i64::from(p)));
        }
    });
    if supported {
        let wheel = super::wheel::wheel_edit(
            ui,
            area_id,
            area.response.rect,
            stored as f64,
            (0.0, 100.0),
            5.0,
        );
        if let Some(w) = wheel {
            let p = w.value.round().clamp(0.0, 100.0) as u32;
            crate::glass::preview(p, false);
            if w.commit {
                cx.set(def, SettingValue::Int(i64::from(p)));
            }
        }
        None
    } else {
        unavailable
    }
}

/// `window.dock_edge_percent`: slider 10-40 % plus number field and mouse wheel; takes
/// effect at once (the drag code reads the setting each frame).
pub(crate) fn dock_edge_control(
    ui: &mut egui::Ui,
    cx: &mut Cx<'_>,
    def: &'static SettingDef,
) -> Option<Text> {
    let (min, max) = (
        f64::from(tangram_layout::DOCK_EDGE_MIN_PERCENT),
        f64::from(tangram_layout::DOCK_EDGE_MAX_PERCENT),
    );
    let stored = match cx.value(def) {
        SettingValue::Int(i) => i.clamp(min as i64, max as i64) as f64,
        _ => f64::from(tangram_layout::DOCK_EDGE_DEFAULT_PERCENT),
    };
    let area_id = Id::unique(("settings-wheel", def.key));
    let mut v = super::wheel::shown_value(ui, area_id).unwrap_or(stored);
    let area = ui.scope(|ui| {
        let shown = format!("{} %", v.round() as i64);
        if let Some(text) = widgets::text_field(ui, cx, def.key, &shown, 56.0, &widgets::no_hint())
        {
            match parse_percent(&text) {
                Some(p) if (min..=max).contains(&f64::from(p)) => {
                    cx.set(def, SettingValue::Int(i64::from(p)));
                }
                _ => cx.set_error(
                    def.key,
                    t::settings::not_an_integer(def.allowed_text(), Text::data(text.trim())),
                ),
            }
        }
        let w = ui.spacing().slider_width;
        ui.spacing_mut().slider_width = (ui.available_width() - 8.0).clamp(40.0, w);
        let resp = ui.add(
            egui::Slider::new(&mut v, min..=max)
                .step_by(1.0)
                .show_value(false),
        );
        if resp.drag_stopped() || (resp.changed() && !resp.dragged()) {
            cx.set(def, SettingValue::Int(v.round() as i64));
        }
    });
    let wheel = super::wheel::wheel_edit(ui, area_id, area.response.rect, stored, (min, max), 1.0);
    if let Some(w) = wheel.filter(|w| w.commit) {
        cx.set(def, SettingValue::Int(w.value.round() as i64));
    }
    None
}

/// A typed percentage: `40`, `40 %`, `40%`.
fn parse_percent(text: &str) -> Option<u32> {
    text.trim().trim_end_matches('%').trim().parse().ok()
}

/// `window.background_blur`: disabled with a hint where Windows has no Acrylic.
pub(crate) fn blur_control(
    ui: &mut egui::Ui,
    cx: &mut Cx<'_>,
    def: &'static SettingDef,
) -> Option<Text> {
    let reason = glass_unavailable_reason(cx).or_else(crate::glass::blur_unavailable_reason);
    let mut on = matches!(cx.value(def), SettingValue::Bool(true));
    let label = on_off(on);
    let resp = ui
        .add_enabled_ui(reason.is_none(), |ui| ui.checkbox_t(&mut on, label))
        .inner;
    if resp.changed() {
        cx.set(def, SettingValue::Bool(on));
    }
    if reason.is_some() {
        return reason;
    }
    let opaque = cx
        .config
        .settings
        .value("window.background_opacity")
        .is_none_or(|v| matches!(v, SettingValue::Int(i) if i >= 100));
    (on && opaque).then(t::settings::blur_needs_opacity)
}

#[cfg(test)]
mod tests {
    use super::parse_percent;

    #[test]
    fn percentages_are_read_with_or_without_sign() {
        assert_eq!(parse_percent("40"), Some(40));
        assert_eq!(parse_percent(" 40 % "), Some(40));
        assert_eq!(parse_percent("100%"), Some(100));
        assert_eq!(parse_percent("-1"), None);
        assert_eq!(parse_percent("vierzig"), None);
        assert_eq!(parse_percent("40,5"), None);
    }
}
