//! Section "System": the `[system]` settings (disk panels of the System block).

use eframe::egui;
use tangram_config::{Config, settings_in_section};

use super::{Cx, SearchItem, SectionId, widgets};

#[derive(Default)]
pub(crate) struct State;

pub(crate) fn ui(ui: &mut egui::Ui, cx: &mut Cx<'_>, _state: &mut State) {
    for def in settings_in_section("system") {
        widgets::setting_row(ui, cx, def);
    }
}

pub(crate) fn search_items(_config: &Config) -> Vec<SearchItem> {
    settings_in_section("system")
        .map(|d| SearchItem::setting(SectionId::System, d))
        .collect()
}
