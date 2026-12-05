//! Colours and font of the editor. The app passes them in (from its design / palette); syntax
//! colours come from a highlighting theme matching dark or light.

use eframe::egui::{Color32, FontId, Visuals};

/// Look of the editor, given to [`crate::Editor::show`] every frame.
#[derive(Clone, Debug, PartialEq)]
pub struct EditorStyle {
    /// Text font (monospace). Its size is multiplied by the editor zoom.
    pub font: FontId,
    /// Dark highlighting theme (`true`) or light one.
    pub dark: bool,
    pub background: Color32,
    pub text: Color32,
    pub cursor: Color32,
    pub selection: Color32,
    /// Background of the line with the cursor (transparent = off).
    pub current_line: Color32,
    pub gutter_background: Color32,
    pub line_number: Color32,
    pub line_number_current: Color32,
    /// Background of search matches.
    pub search_match: Color32,
    /// Accent for focus frames and the active match in the find bar.
    pub accent: Color32,
    /// Background of the find bar and status bar.
    pub bar_background: Color32,
    /// Secondary text (status bar, hints).
    pub weak_text: Color32,
    /// Error text (invalid regex).
    pub error: Color32,
    /// Corner radius of bars, buttons and match marks.
    pub corner_radius: u8,
}

impl EditorStyle {
    /// Colours derived from egui visuals (the app's design sets those), with `font`.
    pub fn from_visuals(visuals: &Visuals, font: FontId) -> Self {
        let dark = visuals.dark_mode;
        let background = visuals.extreme_bg_color;
        let text = visuals.text_color();
        let accent = visuals.selection.stroke.color;
        Self {
            font,
            dark,
            background,
            text,
            cursor: visuals.text_cursor.stroke.color,
            selection: visuals.selection.bg_fill.gamma_multiply(0.6),
            current_line: if dark {
                Color32::from_white_alpha(8)
            } else {
                Color32::from_black_alpha(10)
            },
            gutter_background: background,
            line_number: visuals.weak_text_color(),
            line_number_current: text,
            search_match: if dark {
                Color32::from_rgba_unmultiplied(0xEB, 0xCB, 0x8B, 0x50)
            } else {
                Color32::from_rgba_unmultiplied(0xF5, 0xC0, 0x40, 0x70)
            },
            accent,
            bar_background: visuals.panel_fill,
            weak_text: visuals.weak_text_color(),
            error: visuals.error_fg_color,
            corner_radius: 4,
        }
    }
}

impl Default for EditorStyle {
    fn default() -> Self {
        Self::from_visuals(&Visuals::dark(), FontId::monospace(14.0))
    }
}
