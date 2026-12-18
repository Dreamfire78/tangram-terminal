//! Shared look: corner radius, spacing, the global egui `Visuals` and the chip widget.
//!
//! Every place that rounds a corner or draws a status chip uses the constants and functions of
//! this module; there are no scattered magic numbers. Colours come from the app design
//! (`crate::palette`). Chip texts are `Text`s; the chips measure and paint them
//! through `tangram_i18n_egui`.

use eframe::egui::{
    self, Color32, CornerRadius, FontFamily, FontId, Painter, Rect, Response, Sense, Stroke,
    StrokeKind, Ui, Vec2, pos2, vec2,
};

use tangram_i18n::Text;
use tangram_i18n_egui::PainterText;

use crate::palette::{self, AppColor};

/// Corner radius of panels, blocks, dialogs, menus, rows, fields and buttons (px).
pub(crate) const RADIUS: f32 = 6.0;
/// Corner radius of small items inside a panel (list rows, hover backgrounds, buttons in headers).
pub(crate) const RADIUS_SM: f32 = 4.0;
/// Text size in chips.
pub(crate) const CHIP_FONT: f32 = 11.0;
/// Height of a chip.
pub(crate) const CHIP_H: f32 = 18.0;
/// Corner radius of chips: half the height (pill shape).
pub(crate) const CHIP_RADIUS: f32 = CHIP_H / 2.0;
/// Horizontal padding inside a chip (more than the radius, so text stays off the round ends).
const CHIP_PAD: f32 = 8.0;
/// Gap between two chips.
pub(crate) const CHIP_GAP: f32 = 4.0;

/// The accent colour of the UI (focus frame, active tab, selection, highlights): the accent of
/// the app design or the override `window.accent_color`.
pub(crate) fn accent() -> Color32 {
    palette::color(AppColor::Accent)
}

/// The accent as colour of text (and of links): the accent itself where it reads well,
/// else darker or lighter until it reaches 4.5:1 on every surface (derived with the palette).
pub(crate) fn accent_text() -> Color32 {
    palette::color(AppColor::AccentText)
}

/// The accent as colour of symbols (icons): the accent itself where it stands out from the
/// surfaces (3:1), else darker or lighter (derived with the palette).
pub(crate) fn accent_icon() -> Color32 {
    palette::color(AppColor::AccentIcon)
}

/// Mixes `b` into `a`; `t` = 0.0 gives `a`, 1.0 gives `b`.
pub(crate) fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let m = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    Color32::from_rgb(m(a.r(), b.r()), m(a.g(), b.g()), m(a.b(), b.b()))
}

/// Readable text colour on a background of colour `bg` (black or white, whichever has the
/// higher contrast).
pub(crate) fn text_on(bg: Color32) -> Color32 {
    let l = tangram_config::Rgba {
        r: bg.r(),
        g: bg.g(),
        b: bg.b(),
        a: 255,
    }
    .luminance();
    // Contrast against black (l + 0.05) / 0.05 vs against white 1.05 / (l + 0.05).
    if (l + 0.05) * (l + 0.05) > 0.0525 {
        Color32::from_rgb(0x10, 0x10, 0x10)
    } else {
        Color32::WHITE
    }
}

/// Makes `p` the colours of the UI; re-applies the egui visuals and repaints when anything
/// changed. Returns `true` then.
pub(crate) fn apply_palette(ctx: &egui::Context, p: &tangram_config::AppPalette) -> bool {
    if !palette::install(p) {
        return false;
    }
    apply(ctx);
    ctx.request_repaint();
    true
}

/// Applies the app design and accent of a configuration.
pub(crate) fn apply_config(ctx: &egui::Context, config: &tangram_config::Config) -> bool {
    apply_palette(ctx, &config.app_palette())
}

/// Shows the configuration's app design with another value of `window.accent_color` (live
/// while the colour picker is open).
pub(crate) fn preview_accent(ctx: &egui::Context, config: &tangram_config::Config, hex: &str) {
    let p = config
        .app_theme
        .resolve(tangram_config::accent_override(hex));
    apply_palette(ctx, &p);
}

/// `CornerRadius` with the same radius on all corners.
pub(crate) fn round(r: f32) -> CornerRadius {
    CornerRadius::same(r.round().clamp(0.0, 255.0) as u8)
}

/// Rounded on the top corners only (block header).
pub(crate) fn round_top(r: f32) -> CornerRadius {
    let r = r.round().clamp(0.0, 255.0) as u8;
    CornerRadius {
        nw: r,
        ne: r,
        sw: 0,
        se: 0,
    }
}

/// Rounded on the bottom corners only (block body).
pub(crate) fn round_bottom(r: f32) -> CornerRadius {
    let r = r.round().clamp(0.0, 255.0) as u8;
    CornerRadius {
        nw: 0,
        ne: 0,
        sw: r,
        se: r,
    }
}

/// Sets the global egui visuals: rounded widgets, windows and menus.
pub(crate) fn apply(ctx: &egui::Context) {
    // For both egui themes: egui picks the style by the *system* theme (dark or light mode of
    // Windows), which may only be known after the first frame. The app design alone decides
    // how popups, menus and combo boxes look, never the system theme.
    let v = visuals();
    ctx.set_visuals_of(egui::Theme::Dark, v.clone());
    ctx.set_visuals_of(egui::Theme::Light, v);
    // Scroll bars of egui lists and dialogs are always visible when the content does not fit
    // (the default ones only appear while hovered or scrolling).
    // In light designs the handle takes the text colour (the default fill is hardly visible on
    // light panels); in dark ones the control fill is fine.
    let light = !palette::is_dark();
    ctx.all_styles_mut(|s| {
        s.spacing.scroll = egui::style::ScrollStyle::solid();
        s.spacing.scroll.foreground_color = light;
    });
}

/// The egui visuals of the current app design: egui's dark or light visuals with the colours
/// of the palette (for "Tangram Dunkel" the values equal egui's dark defaults, except the accent).
pub(crate) fn visuals() -> egui::Visuals {
    use palette::color as c;
    let mut v = if palette::is_dark() {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    let panel = c(AppColor::PanelBg);
    let border = c(AppColor::Border);
    let control = c(AppColor::ControlBg);
    let control_hover = c(AppColor::ControlHover);
    let control_text = c(AppColor::ControlText);
    let strong = c(AppColor::TextStrong);
    v.panel_fill = panel;
    v.window_fill = panel;
    v.window_stroke.color = border;
    v.extreme_bg_color = c(AppColor::InputBg);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = panel;
    w.noninteractive.weak_bg_fill = panel;
    w.noninteractive.bg_stroke.color = border;
    w.noninteractive.fg_stroke.color = c(AppColor::LabelText);
    w.inactive.weak_bg_fill = control;
    w.inactive.bg_fill = mix(control, control_hover, 0.7);
    w.inactive.fg_stroke.color = control_text;
    w.hovered.weak_bg_fill = control_hover;
    w.hovered.bg_fill = mix(control_hover, control_text, 0.04);
    w.hovered.fg_stroke.color = strong;
    w.active.weak_bg_fill = mix(control, panel, 0.43);
    w.active.bg_fill = mix(control, control_hover, 0.36);
    w.active.fg_stroke.color = strong;
    w.open.weak_bg_fill = mix(control, panel, 0.22);
    w.open.bg_fill = panel;
    w.open.fg_stroke.color = control_text;
    if !palette::is_dark() {
        // On light surfaces fields and buttons need an outline to stand out (the dark design
        // keeps egui's frameless controls).
        w.inactive.bg_stroke = Stroke::new(1.0, c(AppColor::InputBorder));
    }
    let r = round(RADIUS);
    v.widgets.noninteractive.corner_radius = r;
    v.widgets.inactive.corner_radius = r;
    v.widgets.hovered.corner_radius = r;
    v.widgets.active.corner_radius = r;
    v.widgets.open.corner_radius = r;
    v.window_corner_radius = r;
    v.menu_corner_radius = r;
    // Accent: selection (selectable rows, text selection, combo boxes), hover/active borders
    // of buttons, links, the text cursor and the filled part of sliders.
    let a = accent();
    let sel = c(AppColor::TextSelection);
    v.selection.bg_fill = sel;
    v.selection.stroke = Stroke::new(1.0, text_on(sel));
    v.hyperlink_color = accent_text();
    v.text_cursor.stroke.color = a;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, a);
    v.widgets.active.bg_stroke = Stroke::new(1.0, a);
    v.widgets.open.bg_stroke = Stroke::new(1.0, a);
    v.slider_trailing_fill = true;
    // Hint text (placeholders, weak labels): egui blends the text colour with 60 % opacity, which on white is
    // about 3:1. Where that is too faint, an opaque colour with the contrast of normal text takes over.
    // Light designs only: the dark design keeps its look.
    if !palette::is_dark() {
        v.weak_text_color = weak_text(
            c(AppColor::LabelText),
            &[
                c(AppColor::InputBg),
                c(AppColor::PopupInputBg),
                c(AppColor::PanelBg),
                c(AppColor::ControlBg),
            ],
        );
    }
    v
}

/// The colour of hint text (placeholders): `text` weakened to 60 % like egui does, but strong enough for
/// [`tangram_config::MIN_TEXT_CONTRAST`] on every one of `surfaces`. `None` where the egui default already is.
fn weak_text(text: Color32, surfaces: &[Color32]) -> Option<Color32> {
    use tangram_config::Rgba;
    let rgba = |c: Color32| Rgba {
        r: c.r(),
        g: c.g(),
        b: c.b(),
        a: 255,
    };
    // A little above the limit: the colour is rounded to 8 bits per channel.
    let need = tangram_config::MIN_TEXT_CONTRAST + 0.1;
    let worst = |c: Color32| {
        surfaces
            .iter()
            .map(|s| rgba(c).contrast(rgba(*s)))
            .fold(f32::MAX, f32::min)
    };
    // The surface the field is on is the first one; the weakened text is a mix of it with the text.
    let ground = *surfaces.first()?;
    let at = |t: f32| mix(ground, text, t);
    if worst(at(0.6)) >= need {
        return None;
    }
    if worst(text) < need {
        return Some(text);
    }
    // The contrast rises steadily with the share of text colour: bisection finds the smallest one.
    let (mut lo, mut hi) = (0.6_f32, 1.0_f32);
    for _ in 0..10 {
        let mid = (lo + hi) / 2.0;
        if worst(at(mid)) >= need {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    Some(at(hi))
}

/// A button for a dangerous action (disconnect, close with running programs): `danger_bg`
/// fill; in light designs with the more readable of black and white text.
/// `style` styles the text further (size, strong …).
pub(crate) fn danger_button(
    text: &Text,
    style: impl FnOnce(egui::RichText) -> egui::RichText,
) -> egui::Button<'static> {
    let fill = palette::color(AppColor::DangerBg);
    let dark = palette::is_dark();
    tangram_i18n_egui::button_styled(text, |r| {
        let r = style(r);
        if dark { r } else { r.color(text_on(fill)) }
    })
    .fill(fill)
}

/// The main button of a form or question: filled with the accent, text in the more readable of black and
/// white. One per form, the one Enter stands for.
pub(crate) fn primary_button(text: &Text) -> egui::Button<'static> {
    let fill = accent();
    tangram_i18n_egui::button_styled(text, |r| r.color(text_on(fill))).fill(fill)
}

/// Outlines the focused text field in the accent colour (`input_focus`). egui draws the
/// frame of a focused `TextEdit` in the selection stroke colour, which is also the colour of
/// selected text and so must stay readable; the frame is painted over at the end of the frame.
pub(crate) fn paint_text_edit_focus(ctx: &egui::Context) {
    let Some(id) = ctx.memory(|m| m.focused()) else {
        return;
    };
    if egui::TextEdit::load_state(ctx, id).is_none() {
        return;
    }
    let Some(resp) = ctx.read_response(id) else {
        return;
    };
    if !resp.visible() || !resp.enabled() {
        return;
    }
    let clip = resp.interact_rect.expand(1.0);
    ctx.layer_painter(resp.layer_id)
        .with_clip_rect(clip)
        .rect_stroke(
            resp.rect,
            round(RADIUS),
            Stroke::new(1.0, palette::color(AppColor::InputFocus)),
            StrokeKind::Inside,
        );
}

/// What a chip says (decides the colours, one pair of colours per tone in the app design).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tone {
    /// Connected, ok (green).
    Ok,
    /// Connecting, warning (yellow).
    Warn,
    /// Disconnected, error (red).
    Err,
    /// Neutral information (grey).
    Neutral,
    /// Other information, own entries (blue).
    Info,
    /// Block kind "local".
    Local,
    /// Block kind "SSH".
    Ssh,
    /// Block kind "WSL".
    Wsl,
    /// Source of a connection (ssh/config, own).
    Source,
    /// A key shortcut.
    Key,
}

impl Tone {
    /// All tones.
    pub(crate) const ALL: [Tone; 10] = [
        Tone::Ok,
        Tone::Warn,
        Tone::Err,
        Tone::Neutral,
        Tone::Info,
        Tone::Local,
        Tone::Ssh,
        Tone::Wsl,
        Tone::Source,
        Tone::Key,
    ];

    /// The palette colours of the tone: fill and border colour, text colour.
    pub(crate) fn colors(self) -> (AppColor, AppColor) {
        match self {
            Tone::Ok => (AppColor::ChipOk, AppColor::ChipOkText),
            Tone::Warn => (AppColor::ChipWarn, AppColor::ChipWarnText),
            Tone::Err => (AppColor::ChipErr, AppColor::ChipErrText),
            Tone::Neutral => (AppColor::ChipNeutral, AppColor::ChipNeutralText),
            Tone::Info => (AppColor::ChipInfo, AppColor::ChipInfoText),
            Tone::Local => (AppColor::ChipLocal, AppColor::ChipLocalText),
            Tone::Ssh => (AppColor::ChipSsh, AppColor::ChipSshText),
            Tone::Wsl => (AppColor::ChipWsl, AppColor::ChipWslText),
            Tone::Source => (AppColor::ChipSource, AppColor::ChipSourceText),
            Tone::Key => (AppColor::ChipKey, AppColor::ChipKeyText),
        }
    }
}

/// Text, border and fill colours of a chip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ChipColors {
    pub text: Color32,
    pub border: Color32,
    pub fill: Color32,
}

/// Colours of a tone in the current app design: the tone colour with the opacity of the
/// design for fill and border, and the text colour of the tone.
pub(crate) fn chip_colors(tone: Tone) -> ChipColors {
    let (base, text) = tone.colors();
    chip_colors_of(
        palette::color(base),
        palette::color(text),
        palette::color(AppColor::ChipFillOpacity).a(),
        palette::color(AppColor::ChipBorderOpacity).a(),
    )
}

/// Colours of a tone in a palette that is not (yet) the installed one (editor preview).
pub(crate) fn chip_colors_in(pal: &tangram_config::AppPalette, tone: Tone) -> ChipColors {
    let (base, text) = tone.colors();
    let (b, t) = (
        palette::to_color32(pal.get(base)),
        palette::to_color32(pal.get(text)),
    );
    chip_colors_of(
        b,
        t,
        pal.get(AppColor::ChipFillOpacity).a,
        pal.get(AppColor::ChipBorderOpacity).a,
    )
}

/// A chip with the given colours in a normal egui layout.
pub(crate) fn chip_colored(ui: &mut Ui, text: &Text, c: ChipColors) -> Response {
    let w = chip_width(ui.painter(), text);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, CHIP_H), Sense::hover());
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        paint_chip_frame(p, rect, c);
        let galley = p.layout_no_wrap_t(text, chip_font(), c.text);
        let x = rect.center().x - galley.size().x / 2.0;
        let y = rect.center().y - visual_center(p, &chip_font());
        p.galley(pos2(x, y), galley, c.text);
    }
    resp
}

/// Chip colours from the base colour, the text colour and the opacity of fill and border.
fn chip_colors_of(base: Color32, text: Color32, fill_a: u8, border_a: u8) -> ChipColors {
    let (r, g, b) = (base.r(), base.g(), base.b());
    ChipColors {
        text: Color32::from_rgb(text.r(), text.g(), text.b()),
        border: Color32::from_rgba_unmultiplied(r, g, b, border_a),
        fill: Color32::from_rgba_unmultiplied(r, g, b, fill_a),
    }
}

/// Block zoom of the view being painted (1 outside the zoomable views).
fn zoom() -> f32 {
    crate::view::zscale::get()
}

fn chip_font() -> FontId {
    FontId::new(CHIP_FONT * zoom(), FontFamily::Proportional)
}

/// Width of a chip with this text.
pub(crate) fn chip_width(p: &Painter, text: &Text) -> f32 {
    p.layout_no_wrap_t(text, chip_font(), Color32::WHITE)
        .size()
        .x
        + 2.0 * CHIP_PAD * zoom()
        + 2.0
}

/// Paints a chip whose left edge is at `left` and whose vertical centre is `cy`; returns its rect.
pub(crate) fn paint_chip(p: &Painter, left: f32, cy: f32, text: &Text, tone: Tone) -> Rect {
    let w = chip_width(p, text);
    let rect = Rect::from_min_size(
        pos2(left, cy - CHIP_H * zoom() / 2.0),
        vec2(w, CHIP_H * zoom()),
    );
    paint_chip_in(p, rect, text, tone);
    rect
}

/// Paints a chip whose right edge is at `right`; returns its rect.
pub(crate) fn paint_chip_right(p: &Painter, right: f32, cy: f32, text: &Text, tone: Tone) -> Rect {
    let w = chip_width(p, text);
    paint_chip(p, right - w, cy, text, tone)
}

/// Width of a chip with an icon (Font Awesome name) in front of the text.
pub(crate) fn chip_width_icon(p: &Painter, text: &Text) -> f32 {
    chip_width(p, text) + (CHIP_FONT + 4.0) * zoom()
}

/// Paints a chip with an icon in front of the text whose right edge is at `right`.
pub(crate) fn paint_chip_right_icon(
    p: &Painter,
    right: f32,
    cy: f32,
    icon: &str,
    text: &Text,
    tone: Tone,
) -> Rect {
    let w = chip_width_icon(p, text);
    let rect = Rect::from_min_size(
        pos2(right - w, cy - CHIP_H * zoom() / 2.0),
        vec2(w, CHIP_H * zoom()),
    );
    let c = chip_colors(tone);
    paint_chip_frame(p, rect, c);
    let x = rect.min.x + (CHIP_PAD + 1.0) * zoom();
    crate::icons::paint(
        p,
        icon,
        pos2(x + CHIP_FONT * zoom() / 2.0, rect.center().y),
        (CHIP_FONT - 1.0) * zoom(),
        c.text,
    );
    let galley = p.layout_no_wrap_t(text, chip_font(), c.text);
    let y = rect.center().y - visual_center(p, &chip_font());
    p.galley(pos2(x + (CHIP_FONT + 4.0) * zoom(), y), galley, c.text);
    rect
}

fn paint_chip_frame(p: &Painter, rect: Rect, c: ChipColors) {
    p.rect_filled(rect, round(CHIP_RADIUS * zoom()), c.fill);
    p.rect_stroke(
        rect,
        round(CHIP_RADIUS * zoom()),
        Stroke::new(1.0, c.border),
        StrokeKind::Inside,
    );
}

/// Paints a chip into `rect`.
pub(crate) fn paint_chip_in(p: &Painter, rect: Rect, text: &Text, tone: Tone) {
    paint_chip_colored_in(p, rect, text, chip_colors(tone));
}

/// Paints a chip with the given colours into `rect`.
pub(crate) fn paint_chip_colored_in(p: &Painter, rect: Rect, text: &Text, c: ChipColors) {
    paint_chip_frame(p, rect, c);
    let galley = p.layout_no_wrap_t(text, chip_font(), c.text);
    let x = rect.center().x - galley.size().x / 2.0;
    let y = rect.center().y - visual_center(p, &chip_font());
    p.galley(pos2(x, y), galley, c.text);
}

/// Distance from the top of a text line to the middle between its baseline and the top of the
/// capital letters: placing that on a box's centre line puts the text optically in the middle
/// (`Align2::CENTER_CENTER` centres the whole line box, ascent and descent, which looks too
/// low or too high depending on the font).
pub(crate) fn visual_center(p: &Painter, font: &FontId) -> f32 {
    // A capital letter as reference glyph (data: the same in every language).
    let g = p.layout_no_wrap_t(Text::data("H"), font.clone(), Color32::WHITE);
    let fallback = g.size().y / 2.0;
    let Some(row) = g.rows.first() else {
        return fallback;
    };
    let Some(glyph) = row.glyphs.first() else {
        return fallback;
    };
    if glyph.uv_rect.size.y <= 0.0 {
        return fallback;
    }
    let top = row.pos.y + glyph.pos.y + glyph.uv_rect.offset.y;
    top + glyph.uv_rect.size.y / 2.0
}

/// A chip in a normal egui layout.
pub(crate) fn chip(ui: &mut Ui, text: &Text, tone: Tone) -> Response {
    let w = chip_width(ui.painter(), text);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, CHIP_H * zoom()), Sense::hover());
    if ui.is_rect_visible(rect) {
        paint_chip_in(ui.painter(), rect, text, tone);
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Popups and menus use the style of the egui theme that follows the system's mode; the
    /// visuals of the app design must be in both.
    #[test]
    fn visuals_apply_to_both_egui_themes() {
        let ctx = egui::Context::default();
        apply(&ctx);
        let want = visuals();
        for theme in [egui::Theme::Dark, egui::Theme::Light] {
            let got = ctx.style_of(theme).visuals.clone();
            assert_eq!(got.window_fill, want.window_fill, "{theme:?}");
            assert_eq!(got.dark_mode, want.dark_mode, "{theme:?}");
        }
    }

    #[test]
    fn round_helpers() {
        assert_eq!(round(6.0), CornerRadius::same(6));
        assert_eq!(round_top(6.0).nw, 6);
        assert_eq!(round_top(6.0).sw, 0);
        assert_eq!(round_bottom(6.0).se, 6);
        assert_eq!(round_bottom(6.0).ne, 0);
    }

    #[test]
    fn chip_colours_differ_per_tone_and_design() {
        let tones = [Tone::Ok, Tone::Warn, Tone::Err, Tone::Neutral];
        for t in tangram_config::builtin_app_themes() {
            let p = t.resolve(None);
            let text = |tone: Tone| palette::to_color32(p.get(tone.colors().1));
            for (i, a) in tones.iter().enumerate() {
                for b in &tones[i + 1..] {
                    assert_ne!(text(*a), text(*b), "{}", t.name);
                }
            }
            // every tone has its own text and base colour entry
            for tone in Tone::ALL {
                assert_ne!(tone.colors().0, tone.colors().1);
            }
        }
        let c = chip_colors_of(Color32::from_rgb(0x4C, 0xC3, 0x5A), Color32::WHITE, 30, 110);
        assert!(c.fill.a() < c.border.a());
        assert_eq!(c.text, Color32::WHITE);
    }

    #[test]
    fn hint_text_is_readable_on_light_surfaces() {
        use tangram_config::{MIN_TEXT_CONTRAST, Rgba};
        let rgba = |c: Color32| Rgba {
            r: c.r(),
            g: c.g(),
            b: c.b(),
            a: 255,
        };
        // The light design: text #4A4A52 on white inputs and light panels.
        let white = Color32::WHITE;
        let panel = Color32::from_rgb(0xF3, 0xF3, 0xF5);
        let text = Color32::from_rgb(0x4A, 0x4A, 0x52);
        let weak = weak_text(text, &[white, panel]).expect("the default is too faint");
        for s in [white, panel] {
            assert!(
                rgba(weak).contrast(rgba(s)) >= MIN_TEXT_CONTRAST,
                "{weak:?} on {s:?}"
            );
        }
        // Still weaker than the text itself.
        assert!(rgba(weak).contrast(rgba(white)) < rgba(text).contrast(rgba(white)));
        // Text that is readable at 60 % already stays as egui has it.
        assert_eq!(weak_text(Color32::BLACK, &[white]), None);
    }

    #[test]
    fn tangram_dark_visuals_equal_the_egui_defaults() {
        // "Tangram Dunkel" keeps the look of the egui dark visuals (except the accent parts); the
        // panel colour is #1b1b1e instead of #1b1b1b, so colours mixed with it may differ by 1.
        let near = |a: Color32, b: Color32| {
            a.to_array()
                .iter()
                .zip(b.to_array())
                .all(|(x, y)| x.abs_diff(y) <= 1)
        };
        let v = visuals();
        let d = egui::Visuals::dark();
        assert!(v.dark_mode);
        assert_eq!(v.extreme_bg_color, d.extreme_bg_color);
        assert_eq!(
            v.widgets.inactive.weak_bg_fill,
            d.widgets.inactive.weak_bg_fill
        );
        assert_eq!(v.widgets.inactive.bg_fill, d.widgets.inactive.bg_fill);
        assert_eq!(v.widgets.inactive.fg_stroke, d.widgets.inactive.fg_stroke);
        assert_eq!(
            v.widgets.hovered.weak_bg_fill,
            d.widgets.hovered.weak_bg_fill
        );
        assert_eq!(v.widgets.hovered.bg_fill, d.widgets.hovered.bg_fill);
        assert!(near(
            v.widgets.active.weak_bg_fill,
            d.widgets.active.weak_bg_fill
        ));
        assert_eq!(v.widgets.active.bg_fill, d.widgets.active.bg_fill);
        assert!(near(
            v.widgets.open.weak_bg_fill,
            d.widgets.open.weak_bg_fill
        ));
        assert_eq!(
            v.widgets.noninteractive.fg_stroke,
            d.widgets.noninteractive.fg_stroke
        );
    }
}
