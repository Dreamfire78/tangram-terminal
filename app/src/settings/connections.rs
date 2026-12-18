//! Section "Verbindungen": the management of the connections (list, create, edit, delete, source
//! chips). It is the same view as the connections block and the status bar popup (`connui.rs`):
//! this section only reserves the space and asks the app to draw the view there
//! ([`Effect::Connections`]); the forms and the commands are shared, `connections.toml` is
//! written by the same code, and `~/.ssh/config` stays read-only.

use eframe::egui;
use tangram_config::{Config, SettingDef, settings_in_section};
use tangram_i18n::{Text, t};

use super::{Cx, Effect, SearchItem, SectionId, widgets};

/// Smallest height of the view, so that the list and the buttons fit (the form scrolls itself).
const MIN_H: f32 = 240.0;

#[derive(Default)]
pub(crate) struct State {
    /// The part "Verbindungsdateien".
    pub files: super::linked_files::State,
}

/// The settings of `[window]` shown in this section (PuTTY and SuperPuTTY), not in "Window".
pub(crate) fn is_connections_setting(def: &SettingDef) -> bool {
    matches!(
        def.key,
        "window.putty_sessions" | "window.superputty_folder"
    )
}

pub(crate) fn ui(ui: &mut egui::Ui, cx: &mut Cx<'_>, state: &mut State) {
    widgets::description(ui, &t::settings::connections_intro());
    ui.add_space(6.0);
    for def in settings_in_section("window").filter(|d| is_connections_setting(d)) {
        widgets::setting_row(ui, cx, def);
    }
    super::linked_files::ui(ui, cx, &mut state.files);
    ui.add_space(6.0);
    // In a narrow view the buttons wrap into more rows and need more height.
    let w = ui.available_width();
    let min_h = if w < 300.0 {
        MIN_H + 140.0
    } else if w < 420.0 {
        MIN_H + 60.0
    } else {
        MIN_H
    };
    let size = egui::vec2(
        w,
        view_height(ui.available_height(), ui.spacing().item_spacing.y, min_h),
    );
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    cx.effects.push(Effect::Connections {
        rect,
        clip: ui.clip_rect(),
    });
}

/// Height of the view: the free height of the page (`free`, below the description) minus what
/// follows the view (the page's 12 px at the end and the item spacing around them), so that a
/// short list never makes the page scroll; never less than `min_h` (then the page scrolls).
fn view_height(free: f32, gap: f32, min_h: f32) -> f32 {
    (free - 12.0 - 3.0 * gap).max(min_h)
}

pub(crate) fn search_items(config: &Config) -> Vec<SearchItem> {
    let mut v = vec![SearchItem::link(
        SectionId::Connections,
        t::settings::section_connections(),
        t::settings::connections_search_description(),
        "connections",
    )];
    v.extend(
        settings_in_section("window")
            .filter(|d| is_connections_setting(d))
            .map(|d| SearchItem::setting(SectionId::Connections, d)),
    );
    let mut names: Vec<&str> = config
        .connections
        .own
        .ssh
        .iter()
        .map(|e| e.name.as_str())
        .collect();
    names.sort_unstable();
    v.extend(names.into_iter().map(|n| {
        SearchItem::link(
            SectionId::Connections,
            Text::data(n),
            t::settings::connections_own_ssh(),
            "connections.ssh",
        )
    }));
    let mut rdp: Vec<&str> = config
        .connections
        .own
        .rdp
        .iter()
        .map(|e| e.name.as_str())
        .collect();
    rdp.sort_unstable();
    v.extend(rdp.into_iter().map(|n| {
        SearchItem::link(
            SectionId::Connections,
            Text::data(n),
            t::settings::connections_own_rdp(),
            "connections.rdp",
        )
    }));
    v
}

#[cfg(test)]
mod tests {
    use super::view_height;

    #[test]
    fn view_fills_the_page_without_overflow() {
        // free height 500, trailing 12 + 3 gaps of 3: the page content is exactly as high as the page.
        assert_eq!(view_height(500.0, 3.0, 240.0), 479.0);
        // A small page keeps the minimum (and scrolls).
        assert_eq!(view_height(200.0, 3.0, 240.0), 240.0);
    }
}
