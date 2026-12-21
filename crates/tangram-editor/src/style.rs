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
    /// Editor background.
    pub background: Color32,
    /// Default text colour (syntax colours replace it where they apply).
    pub text: Color32,
    /// Colour of the caret.
    pub cursor: Color32,
    /// Background of selected text.
    pub selection: Color32,
    /// Fixed text colour on selected text (instead of the syntax colours; at least 4.5:1 on the
    /// selection over the background).
    pub selection_text: Color32,
    /// Background of the line with the cursor (transparent = off).
    pub current_line: Color32,
    /// Background of the line number column.
    pub gutter_background: Color32,
    /// Colour of the line numbers.
    pub line_number: Color32,
    /// Colour of the line number of the cursor's line.
    pub line_number_current: Color32,
    /// Background of search matches (opaque, so the syntax colour never mixes with it).
    pub search_match: Color32,
    /// Background and frame of the current search match (as in the terminal search: orange).
    pub search_current: Color32,
    /// Frame colour of the current search match.
    pub search_current_border: Color32,
    /// Text colour on a search match, independent of the syntax colour.
    pub search_match_text: Color32,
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
        let selection = visuals.selection.bg_fill.gamma_multiply(0.6);
        Self {
            font,
            dark,
            background,
            text,
            cursor: visuals.text_cursor.stroke.color,
            selection,
            selection_text: readable_on(text, over(background, selection)),
            current_line: if dark {
                Color32::from_white_alpha(8)
            } else {
                Color32::from_black_alpha(10)
            },
            gutter_background: background,
            line_number: visuals.weak_text_color(),
            line_number_current: text,
            search_match: if dark {
                Color32::from_rgb(0xEB, 0xCB, 0x8B)
            } else {
                Color32::from_rgb(0xF5, 0xC0, 0x40)
            },
            search_current: Color32::from_rgb(0xFF, 0x96, 0x1F),
            search_current_border: Color32::from_rgb(0x8A, 0x3C, 0x00),
            search_match_text: Color32::from_rgb(0x1A, 0x1A, 0x1A),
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

/// The colour of `top` (maybe translucent) over the opaque `under`.
fn over(under: Color32, top: Color32) -> Color32 {
    let t = f32::from(top.a()) / 255.0;
    let m = |u: u8, o: u8| (f32::from(u) + (f32::from(o) - f32::from(u)) * t).round() as u8;
    Color32::from_rgb(
        m(under.r(), top.r()),
        m(under.g(), top.g()),
        m(under.b(), top.b()),
    )
}

/// WCAG contrast ratio of two opaque colours.
fn contrast(a: Color32, b: Color32) -> f32 {
    let l = |c: Color32| {
        let ch = |v: u8| {
            let v = f32::from(v) / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * ch(c.r()) + 0.7152 * ch(c.g()) + 0.0722 * ch(c.b())
    };
    let (x, y) = (l(a), l(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

/// `fg` if it reads on `bg` (4.5:1), else the nearer step towards black or white that does:
/// the smallest mix that reaches the contrast (the end with more contrast is taken).
fn readable_on(fg: Color32, bg: Color32) -> Color32 {
    const MIN: f32 = 4.5;
    let fg = Color32::from_rgb(fg.r(), fg.g(), fg.b());
    if contrast(fg, bg) >= MIN {
        return fg;
    }
    let end = if contrast(Color32::BLACK, bg) >= contrast(Color32::WHITE, bg) {
        Color32::BLACK
    } else {
        Color32::WHITE
    };
    let mix = |t: f32| {
        let m = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * t).round() as u8;
        Color32::from_rgb(m(fg.r(), end.r()), m(fg.g(), end.g()), m(fg.b(), end.b()))
    };
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..8 {
        let mid = (lo + hi) / 2.0;
        if contrast(mix(mid), bg) >= MIN {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    mix(hi)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_text_is_readable_in_both_default_looks() {
        for visuals in [Visuals::dark(), Visuals::light()] {
            let s = EditorStyle::from_visuals(&visuals, FontId::monospace(14.0));
            let shown = over(s.background, s.selection);
            assert!(
                contrast(s.selection_text, shown) >= 4.5 - 0.05,
                "dark {}: {:?} on {:?}",
                visuals.dark_mode,
                s.selection_text,
                shown
            );
        }
    }

    #[test]
    fn readable_text_colour_is_kept_or_moved_the_least() {
        let bg = Color32::from_rgb(0x20, 0x20, 0x20);
        let ok = Color32::from_rgb(0xE0, 0xE0, 0xE0);
        assert_eq!(readable_on(ok, bg), ok);
        // Mid grey on mid grey: moves to the end with more contrast, and reaches it.
        let mid = Color32::from_rgb(0x70, 0x70, 0x70);
        let bg = Color32::from_rgb(0x80, 0x80, 0x80);
        let r = readable_on(mid, bg);
        assert!(contrast(r, bg) >= 4.5 - 0.05, "{r:?}");
    }
}
