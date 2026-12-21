//! Colour and symbol of a tab: the colour palette, the context menu entries of a tab
//! and the symbol picker (search field and grid, mouse and keyboard).

use eframe::egui::{self, Color32, Id, Sense, Stroke, StrokeKind, vec2};
use tangram_i18n::{Text, t};
use tangram_i18n_egui::{PainterText, ResponseText, UiText};
use tangram_layout::TabId;

use crate::app::TangramApp;
use crate::tabbar::TabCmd;
use crate::view::ui::DIM;

/// A preset colour: its name and rgb.
pub(crate) type Preset = (fn() -> Text, [u8; 3]);

/// Preset colours of the "Color" menu.
pub(crate) const PRESETS: [Preset; 8] = [
    (t::tabs::red, [0xE5, 0x4B, 0x4B]),
    (t::tabs::orange, [0xF0, 0x8C, 0x2E]),
    (t::tabs::yellow, [0xE6, 0xC8, 0x2E]),
    (t::tabs::green, [0x4C, 0xB7, 0x5A]),
    (t::tabs::turquoise, [0x2E, 0xBF, 0xB3]),
    (t::tabs::blue, [0x4A, 0x90, 0xE2]),
    (t::tabs::violet, [0x9B, 0x6B, 0xE0]),
    (t::tabs::pink, [0xE0, 0x62, 0xA8]),
];

/// Columns of the symbol grid (the arrow keys move by this much for up and down).
const COLS: usize = 10;
/// Symbols shown at most.
const MAX_SHOWN: usize = 200;

pub(crate) fn color32(c: [u8; 3]) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

/// The open symbol picker of a window.
#[derive(Debug)]
pub(crate) struct IconPick {
    pub tab: TabId,
    pub query: String,
    /// Index of the highlighted symbol in the shown list.
    pub sel: usize,
    /// The search field got the keyboard focus.
    pub focused: bool,
}

impl IconPick {
    pub fn new(tab: TabId) -> Self {
        Self {
            tab,
            query: String::new(),
            sel: 0,
            focused: false,
        }
    }
}

/// The symbols to show for `query` (popular ones for an empty query).
fn found(query: &str) -> Vec<crate::icons::Icon> {
    if query.trim().is_empty() {
        crate::settings::sidebar::POPULAR_ICONS
            .iter()
            .filter_map(|n| crate::icons::resolve(n))
            .collect()
    } else {
        crate::icons::search(query, MAX_SHOWN)
    }
}

/// New selection index after an arrow key; stays inside `0..len`.
pub(crate) fn move_sel(sel: usize, len: usize, d_col: i32, d_row: i32) -> usize {
    if len == 0 {
        return 0;
    }
    let step = i64::from(d_col) + i64::from(d_row) * COLS as i64;
    (sel as i64 + step).clamp(0, len as i64 - 1) as usize
}

/// What the context menu of a tab shows besides colour and symbol.
pub(crate) struct TabMenu {
    pub color: Option<[u8; 3]>,
    /// The Multiexec switch (`None`: not offered).
    pub multiexec: Option<bool>,
    /// "Blöcke automatisch anordnen" (a tab with blocks in a normal window).
    pub can_arrange: bool,
    /// "Tab speichern unter …" (a tab with blocks, not the settings tab).
    pub can_save: bool,
    /// "Blöcke auf Tabs verteilen" for these tabs (`None`: not offered).
    pub distribute: Option<Vec<TabId>>,
    /// "Tabs zusammenfassen" for these tabs (`None`: not offered).
    pub merge: Option<Vec<TabId>>,
    /// Canonical shortcut texts of the entries ("" = none), see [`TabKeys`].
    pub keys: TabKeys,
}

/// The keys bound to the actions of the entries of a tab menu (canonical names, shown per language).
#[derive(Default)]
pub(crate) struct TabKeys {
    pub rename: String,
    pub arrange: String,
    pub distribute: String,
    pub merge: String,
    pub close: String,
}

impl TabKeys {
    pub(crate) fn from_keymap(km: &tangram_config::Keymap) -> Self {
        let k = |id: &str| {
            km.bindings_for(id)
                .first()
                .map(ToString::to_string)
                .unwrap_or_default()
        };
        Self {
            rename: k("tab:rename"),
            arrange: k("tab:arrange"),
            distribute: k("tab:distribute"),
            merge: k("tab:merge"),
            close: k("tab:close"),
        }
    }
}

/// The text of a menu entry: icon and label in the colour of the button's state. PLACEHOLDER makes the
/// button take normal, hovered or disabled itself; a fixed colour (once the dimmed `text_color` of a
/// plain label) made active entries look disabled.
fn item_job(icon: &str, label: &Text) -> egui::text::LayoutJob {
    crate::icons::with_text(icon, label, 13.0, Color32::PLACEHOLDER)
}

/// An entry of the tab menu: icon, label and the grey shortcut on its right (like the app menu).
pub(crate) fn item(ui: &mut egui::Ui, icon: &str, label: Text, keys: &str) -> egui::Response {
    let job = item_job(icon, &label);
    ui.add(tangram_i18n_egui::button_job_shortcut(
        job,
        crate::menu::shortcut_text(keys),
    ))
}

/// Width of the "Color" submenu: the longest entry (colour name with its swatch, "Own colour ..." with the
/// submenu arrow) plus the room of the menu's scroll bar and padding.
fn color_menu_width(ui: &egui::Ui) -> f32 {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let text_w = |text: Text| {
        ui.painter()
            .layout_no_wrap_t(text, font.clone(), Color32::WHITE)
            .size()
            .x
    };
    let spacing = ui.spacing();
    let pad =
        spacing.button_padding.x * 2.0 + spacing.item_spacing.x + spacing.scroll.bar_width + 4.0;
    let names = PRESETS
        .iter()
        .map(|(name, _)| text_w(name()) + 12.0 + spacing.item_spacing.x);
    // The submenu arrow of "Own colour ..." needs about 20 points.
    let own = text_w(t::tabs::own_color()) + 20.0;
    names
        .chain([own, text_w(t::tabs::no_color())])
        .fold(0.0, f32::max)
        + pad
}

/// The context menu of a tab: "Farbe", "Symbol" and, for a tab with blocks, arranging, distributing
/// and merging, and the Multiexec switch.
pub(crate) fn context_menu(ui: &mut egui::Ui, tab: TabId, menu: &TabMenu, cmds: &mut Vec<TabCmd>) {
    let (color, multiexec, can_arrange) = (menu.color, menu.multiexec, menu.can_arrange);
    if item(ui, "pen", t::tabs::menu_rename(), &menu.keys.rename).clicked() {
        cmds.push(TabCmd::StartRename(tab));
        ui.close();
    }
    ui.menu_button_t(t::tabs::color(), |ui| {
        // Low windows: the submenu scrolls instead of being cut off.
        let max_h = (ui.ctx().content_rect().height() - 40.0).max(120.0);
        // No line breaks, and wide enough for the longest entry in the current language (a scroll
        // area would otherwise shrink the submenu to the first entries and wrap the others).
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
        ui.set_min_width(color_menu_width(ui));
        egui::ScrollArea::vertical()
            .max_height(max_h)
            .show(ui, |ui| {
                for (name, rgb) in PRESETS {
                    let clicked = ui
                        .horizontal(|ui| {
                            let (r, _) = ui.allocate_exact_size(vec2(12.0, 12.0), Sense::hover());
                            ui.painter().rect_filled(r, 3.0, color32(rgb));
                            ui.selectable_label_t(color == Some(rgb), name()).clicked()
                        })
                        .inner;
                    if clicked {
                        cmds.push(TabCmd::SetColor(tab, Some(rgb)));
                        ui.close();
                    }
                }
                ui.menu_button_t(t::tabs::own_color(), |ui| {
                    let mut c = color32(color.unwrap_or(PRESETS[1].1));
                    if egui::color_picker::color_picker_color32(
                        ui,
                        &mut c,
                        egui::color_picker::Alpha::Opaque,
                    ) {
                        cmds.push(TabCmd::SetColor(tab, Some([c.r(), c.g(), c.b()])));
                    }
                });
                if ui.button_t(t::tabs::no_color()).clicked() {
                    cmds.push(TabCmd::SetColor(tab, None));
                    ui.close();
                }
            });
    });
    if item(ui, "icons", t::tabs::icon(), "").clicked() {
        cmds.push(TabCmd::PickIcon(tab));
        ui.close();
    }
    if menu.can_save && item(ui, "floppy-disk", t::saved::save_tab(), "").clicked() {
        cmds.push(TabCmd::SaveAs(tab));
        ui.close();
    }
    // Arranging the blocks and Multiexec of this tab (only tabs with blocks).
    if can_arrange {
        ui.separator();
        if item(ui, "table-cells", t::menu::arrange(), &menu.keys.arrange).clicked() {
            cmds.push(TabCmd::Arrange(tab));
            ui.close();
        }
        if let Some(tabs) = &menu.distribute
            && item(
                ui,
                "share-nodes",
                t::tabs::distribute_blocks(),
                &menu.keys.distribute,
            )
            .clicked()
        {
            cmds.push(TabCmd::Distribute(tabs.clone()));
            ui.close();
        }
        if let Some(tabs) = &menu.merge
            && item(ui, "object-group", t::tabs::merge_tabs(), &menu.keys.merge).clicked()
        {
            cmds.push(TabCmd::Merge(tabs.clone()));
            ui.close();
        }
    }
    if let Some(on) = multiexec {
        if !can_arrange {
            ui.separator();
        }
        let mut checked = on;
        if ui.checkbox_t(&mut checked, t::menu::multiexec()).clicked() {
            cmds.push(TabCmd::Multiexec(tab));
            ui.close();
        }
    }
    // Closing asks what the close button asks (running programs, transfers).
    ui.separator();
    if item(ui, "xmark", t::tabs::menu_close(), &menu.keys.close).clicked() {
        cmds.push(TabCmd::Close(tab));
        ui.close();
    }
}

impl TangramApp {
    /// The symbol picker (modal): search field and grid. Arrows move, Enter chooses, Esc closes.
    pub(crate) fn icon_pick_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut pick) = self.win.icon_pick.take() else {
            return;
        };
        let wid = self.win.id;
        let current = self
            .session
            .window(wid)
            .and_then(|w| w.tab(pick.tab))
            .and_then(|t| t.icon.clone());
        // Arrows and Enter are taken before the text field sees them.
        let (left, right, up, down, enter, esc) = ctx.input_mut(|i| {
            let mut k = |key| i.consume_key(egui::Modifiers::NONE, key);
            (
                k(egui::Key::ArrowLeft),
                k(egui::Key::ArrowRight),
                k(egui::Key::ArrowUp),
                k(egui::Key::ArrowDown),
                k(egui::Key::Enter),
                k(egui::Key::Escape),
            )
        });
        let before = pick.query.clone();
        let mut list = found(&pick.query);
        let d_col = i32::from(right) - i32::from(left);
        let d_row = i32::from(down) - i32::from(up);
        pick.sel = move_sel(pick.sel, list.len(), d_col, d_row);
        let mut choice: Option<Option<String>> = None; // Some(None) = no symbol
        let mut close = esc;
        let modal = egui::Modal::new(Id::unique(("tab-icon", wid.0))).show(ctx, |ui| {
            ui.set_width(COLS as f32 * 38.0);
            ui.add(tangram_i18n_egui::label_styled(
                t::tabs::icon_title(),
                |r| r.strong().size(14.0),
            ));
            ui.add_space(4.0);
            let field = ui.add(crate::inputs::Field::auto(tangram_i18n_egui::hint_text(
                egui::TextEdit::singleline(&mut pick.query).desired_width(f32::INFINITY),
                t::tabs::icon_search(),
            )));
            if !pick.focused {
                field.request_focus();
                pick.focused = true;
                // The focus takes effect next frame; every later frame follows from input events.
                // (No unconditional repaint here: it made the idle dialog redraw 60 times a second.)
                ui.ctx().request_repaint();
            }
            ui.add_space(4.0);
            egui::ScrollArea::vertical()
                .id_salt("tab-icon-grid")
                .max_height(300.0)
                .show(ui, |ui| {
                    egui::Grid::new("tab-icon-cells")
                        .spacing([4.0, 4.0])
                        .show(ui, |ui| {
                            for (i, icon) in list.iter().enumerate() {
                                let is_current = current.as_deref() == Some(&icon.key());
                                let resp = ui
                                    .add(
                                        tangram_i18n_egui::button_styled(icon.glyph(), |r| {
                                            r.font(egui::FontId::new(18.0, icon.family()))
                                        })
                                        .min_size(vec2(34.0, 34.0))
                                        .selected(is_current),
                                    )
                                    // The icon's name (Font Awesome, English).
                                    .on_hover_t(Text::data(icon.key()));
                                if i == pick.sel {
                                    ui.painter().rect_stroke(
                                        resp.rect,
                                        4.0,
                                        Stroke::new(2.0, crate::style::accent()),
                                        StrokeKind::Outside,
                                    );
                                    if d_col != 0 || d_row != 0 {
                                        resp.scroll_to_me(None);
                                    }
                                }
                                if resp.clicked() {
                                    choice = Some(Some(icon.key()));
                                }
                                if (i + 1) % COLS == 0 {
                                    ui.end_row();
                                }
                            }
                        });
                });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.button_t(t::tabs::no_icon()).clicked() {
                    choice = Some(None);
                }
                if ui.button_t(t::window::cancel()).clicked() {
                    close = true;
                }
                ui.add(tangram_i18n_egui::label_styled(t::tabs::icon_keys(), |r| {
                    r.size(12.0).color(DIM)
                }));
            });
        });
        if pick.query != before {
            pick.sel = 0;
            list = found(&pick.query);
        }
        if enter && choice.is_none() {
            choice = list.get(pick.sel).map(|i| Some(i.key()));
        }
        if modal.backdrop_response.clicked() {
            close = true;
        }
        if let Some(icon) = choice {
            if let Some(w) = self.session.window_mut(wid) {
                let color = w.tab(pick.tab).and_then(|t| t.color);
                let _ = w.set_tab_style(pick.tab, color, icon);
            }
            close = true;
        }
        if !close {
            self.win.icon_pick = Some(pick);
        }
        // A closed dialog must disappear without waiting for the next input event.
        if close {
            ctx.request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tangram_i18n::Lang;

    #[test]
    fn active_entries_take_the_colour_of_their_state() {
        let job = item_job("pen", &t::tabs::menu_rename());
        assert!(!job.sections.is_empty());
        assert!(
            job.sections
                .iter()
                .all(|s| s.format.color == Color32::PLACEHOLDER),
            "{:?}",
            job.sections
        );
    }

    #[test]
    fn colour_submenu_fits_the_longest_entry() {
        let ctx = egui::Context::default();
        for lang in [Lang::De, Lang::En] {
            tangram_i18n::with_language(lang, || {
                let mut out = ctx.run_ui(Default::default(), |ui| {
                    {
                        let w = color_menu_width(ui);
                        let own = ui
                            .painter()
                            .layout_no_wrap_t(
                                t::tabs::own_color(),
                                egui::TextStyle::Button.resolve(ui.style()),
                                Color32::WHITE,
                            )
                            .size()
                            .x;
                        // The text, the submenu arrow and the padding of the button.
                        assert!(w > own + 20.0 + 8.0, "{lang:?}: {w} vs {own}");
                    }
                });
                out.textures_delta.clear();
            });
        }
    }

    #[test]
    fn selection_stays_inside_the_list() {
        assert_eq!(move_sel(0, 0, 1, 0), 0);
        assert_eq!(move_sel(0, 25, -1, 0), 0);
        assert_eq!(move_sel(0, 25, 1, 0), 1);
        assert_eq!(move_sel(3, 25, 0, 1), 3 + COLS);
        assert_eq!(move_sel(20, 25, 0, 1), 24);
        assert_eq!(move_sel(4, 25, 0, -1), 0);
    }

    #[test]
    fn presets_are_distinct_and_icons_resolve() {
        for (i, (_, a)) in PRESETS.iter().enumerate() {
            assert!(PRESETS.iter().skip(i + 1).all(|(_, b)| a != b));
        }
        assert!(!found("").is_empty());
        assert!(!found("star").is_empty());
    }
}
