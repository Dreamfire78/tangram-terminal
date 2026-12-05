//! Section "Terminal": the `[terminal]` settings; the font family can be chosen from the
//! installed monospace fonts or typed freely.

use eframe::egui;
use tangram_config::{Config, SettingDef, SettingValue, settings_in_section};
use tangram_i18n::{Text, t};
use tangram_i18n_egui::{ResponseText, UiText, rich};

use super::widgets::{self, WIDE_W};
use super::{Cx, SearchItem, SectionId};
use crate::app::DIM_TEXT;

#[derive(Default)]
pub(crate) struct State;

pub(crate) fn ui(ui: &mut egui::Ui, cx: &mut Cx<'_>, _state: &mut State) {
    for def in settings_in_section("terminal") {
        widgets::setting_row(ui, cx, def);
    }
}

pub(crate) fn search_items(_config: &Config) -> Vec<SearchItem> {
    settings_in_section("terminal")
        .map(|d| SearchItem::setting(SectionId::Terminal, d))
        .collect()
}

/// Edit field for the family plus a list of the installed monospace families.
pub(crate) fn font_control(
    ui: &mut egui::Ui,
    cx: &mut Cx<'_>,
    def: &'static SettingDef,
) -> Option<Text> {
    let current = cx.value(def).display();
    // Right to left: the list button is right of the field.
    let mut chosen: Option<String> = None;
    let fonts = cx.fonts.families();
    // Family names are data; the note "bundled" and the empty-list messages are texts.
    let mut labels: Vec<Text> = fonts
        .iter()
        .map(|f| {
            if crate::fonts::is_bundled(f) {
                t::settings::font_bundled(Text::data(f.as_str()))
            } else {
                Text::data(f.as_str())
            }
        })
        .collect();
    if labels.is_empty() {
        labels.push(if cx.fonts.loading() {
            t::settings::fonts_searching()
        } else {
            t::settings::fonts_none()
        });
    }
    let current_ix = fonts.iter().position(|f| f.eq_ignore_ascii_case(&current));
    let (resp, picked) = crate::inputs::Dropdown::new(("settings-fonts", def.key), &labels)
        .width(24.0)
        .height(320.0)
        .current(current_ix)
        .text(Text::data(""))
        .show_with(ui, |ui, i, checked| {
            if fonts.is_empty() {
                ui.label_rich(rich(&labels[i]).color(DIM_TEXT))
            } else {
                ui.selectable_label_t(checked, &labels[i])
            }
        });
    resp.on_hover_t(t::settings::fonts_installed());
    if let Some(f) = picked.and_then(|i| fonts.get(i)) {
        chosen = Some(f.clone());
    }
    let hint = t::settings::font_family_hint();
    if let Some(text) = widgets::text_field(ui, cx, def.key, &current, WIDE_W, &hint) {
        chosen = Some(text.trim().to_owned());
    }
    if let Some(f) = chosen {
        if f.is_empty() {
            cx.set_error(def.key, t::settings::font_family_missing());
        } else {
            cx.set(def, SettingValue::Text(f));
        }
    }
    (cx.fonts.knows(&current) == Some(false))
        .then(|| t::settings::font_unknown(Text::data(current.as_str())))
}
