//! Small drawing helpers shared by the block views (colours of the app design, buttons).

use eframe::egui::{
    self, Align2, Color32, FontFamily, FontId, Id, Rect, Sense, Stroke, StrokeKind, pos2, vec2,
};
use tangram_i18n::{Text, t};
use tangram_i18n_egui::{PainterText, ResponseText};

use crate::palette::{AppColor, Tok};
use crate::style;

pub(crate) const BG: Tok = Tok(AppColor::PanelBg);
pub(crate) const TEXT: Tok = Tok(AppColor::Text);
pub(crate) const DIM: Tok = Tok(AppColor::TextSecondary);
/// Secondary text on the tinted selected row (the plain secondary colour is too faint there).
pub(crate) const DIM_SELECTED: Tok = Tok(AppColor::TextOnSelection);

/// Secondary text colour on a row that is (`selected`) or is not on the selected-row tint.
pub(crate) fn dim_on(selected: bool) -> Color32 {
    if selected { DIM_SELECTED.c() } else { DIM.c() }
}

/// Dimmed text colour on a row that is (`selected`) or is not on the selected-row tint.
pub(crate) fn muted_on(selected: bool) -> Color32 {
    if selected {
        DIM_SELECTED.c()
    } else {
        MUTED.c()
    }
}
pub(crate) const MUTED: Tok = Tok(AppColor::TextMuted);
pub(crate) const STRONG: Tok = Tok(AppColor::TextStrong);
pub(crate) const LINE: Tok = Tok(AppColor::Border);
pub(crate) const HOVER: Tok = Tok(AppColor::MenuHover);
pub(crate) const SELECTED: Tok = Tok(AppColor::SelectionBg);
pub(crate) const FIELD: Tok = Tok(AppColor::PopupInputBg);
pub(crate) const FIELD_BORDER: Tok = Tok(AppColor::InputBorder);
pub(crate) const FIELD_FOCUS: Tok = Tok(AppColor::InputFocus);
pub(crate) const TEXT_SELECTION: Tok = Tok(AppColor::TextSelection);
/// Fixed text colour on selected text (readable on `TEXT_SELECTION`).
pub(crate) const SELECTION_TEXT: Tok = Tok(AppColor::SelectionText);
pub(crate) const ERROR: Tok = Tok(AppColor::ErrorText);
pub(crate) const WARN: Tok = Tok(AppColor::WarnText);
pub(crate) const BTN: Tok = Tok(AppColor::ButtonBg);
pub(crate) const BTN_HOVER: Tok = Tok(AppColor::ButtonHover);
pub(crate) const DANGER: Tok = Tok(AppColor::DangerBg);
pub(crate) const PANEL: Tok = Tok(AppColor::MenuBg);
pub(crate) const PANEL_BORDER: Tok = Tok(AppColor::MenuBorder);
pub(crate) const SCROLLBAR: Tok = Tok(AppColor::Scrollbar);
pub(crate) const ACCENT: Tok = Tok(AppColor::Accent);
/// Text in accent colour (readable on every surface).
pub(crate) const ACCENT_TEXT: Tok = Tok(AppColor::AccentText);
pub(crate) const NOTICE: Tok = Tok(AppColor::NoticeBg);
pub(crate) const NOTICE_ERROR: Tok = Tok(AppColor::NoticeErrorBg);
/// Colour of a bar's or panel's separator line.
pub(crate) const SEPARATOR: Tok = Tok(AppColor::Separator);
/// Background of a search hit (log view, search bar) and of the current one.
pub(crate) const SEARCH_MATCH: Tok = Tok(AppColor::SearchMatch);
pub(crate) const SEARCH_CURRENT: Tok = Tok(AppColor::SearchCurrent);
/// Border of the current search hit.
pub(crate) const SEARCH_CURRENT_BORDER: Tok = Tok(AppColor::SearchCurrentBorder);
/// Text colour of a success message.
pub(crate) const OK_TEXT: Tok = Tok(AppColor::OkText);

/// `1234567` as `1.234.567` (de) / `1,234,567` (en).
pub(crate) fn group(n: u64) -> Text {
    let s = n.to_string();
    let first = s.len() % 3;
    let mut parts: Vec<&str> = Vec::new();
    if first > 0 {
        parts.push(&s[..first]);
    }
    let mut i = first;
    while i < s.len() {
        parts.push(&s[i..i + 3]);
        i += 3;
    }
    let mut it = parts.into_iter();
    let head = Text::data(it.next().unwrap_or("0"));
    it.fold(head, t::files::thousands_join)
}

/// A proportional font; scaled by the block zoom while a view with block zoom paints.
pub(crate) fn font(size: f32) -> FontId {
    FontId::new(size * super::zscale::get(), FontFamily::Proportional)
}

/// What the frame of an input field shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FieldState {
    Idle,
    Focused,
    /// The content is wrong (thicker border in the error colour).
    Error,
}

impl FieldState {
    /// [`FieldState::Focused`] or [`FieldState::Idle`].
    pub(crate) fn focused(focused: bool) -> Self {
        if focused { Self::Focused } else { Self::Idle }
    }
}

/// The background and border of an input field.
pub(crate) fn field_frame(p: &egui::Painter, rect: Rect, state: FieldState) {
    let shape = style::round(style::RADIUS_SM);
    p.rect_filled(rect, shape, FIELD.c());
    let (width, color) = match state {
        FieldState::Idle => (1.0, FIELD_BORDER.c()),
        FieldState::Focused => (1.0, FIELD_FOCUS.c()),
        FieldState::Error => (1.5, ERROR.c()),
    };
    p.rect_stroke(rect, shape, Stroke::new(width, color), StrokeKind::Inside);
}

/// A panel with a shadow (popups and questions over a view), filled with `fill` and framed with `border`.
pub(crate) fn shadowed_panel(p: &egui::Painter, rect: Rect, fill: Color32, border: Color32) {
    let shape = style::round(style::RADIUS);
    p.add(
        egui::epaint::Shadow {
            offset: [0, 4],
            blur: 18,
            spread: 2,
            color: Tok(AppColor::Shadow).c(),
        }
        .as_shape(rect, shape),
    );
    p.rect_filled(rect, shape, fill);
    p.rect_stroke(rect, shape, Stroke::new(1.0, border), StrokeKind::Inside);
}

/// Covers the view in `body` for a question over it: clicks beside the question do nothing (`id` names
/// the cover) and the view is dimmed.
pub(crate) fn modal_cover(ui: &egui::Ui, p: &egui::Painter, body: Rect, id: Id) {
    let _cover = ui.interact(body, id, Sense::CLICK);
    p.rect_filled(
        body,
        style::round_bottom(style::RADIUS),
        Tok(AppColor::DimOverlay).c(),
    );
}

/// The panel of a question in the middle of `body`: `w` wide, `h` high (at most the body's height less a
/// margin). Answers where it lies.
pub(crate) fn modal_panel(p: &egui::Painter, body: Rect, w: f32, h: f32) -> Rect {
    let rect = Rect::from_center_size(
        body.center(),
        vec2(w, h.min(body.height() - super::zscale::sc(8.0))),
    );
    shadowed_panel(p, rect, PANEL.c(), PANEL_BORDER.c());
    rect
}

/// The buttons of a question in a [`modal_panel`], right-aligned at its bottom (label, dangerous); `focus`
/// has the keyboard ring. `id(i)` names button `i`. Answers the one clicked.
pub(crate) fn modal_buttons(
    ui: &egui::Ui,
    p: &egui::Painter,
    rect: Rect,
    buttons: &[(Text, bool)],
    focus: Option<usize>,
    id: impl Fn(usize) -> Id,
) -> Option<usize> {
    let sc = super::zscale::sc;
    let by = rect.max.y - sc(16.0 + 28.0);
    let mut bx = rect.max.x - sc(16.0);
    let mut clicked = None;
    for (i, (label, danger)) in buttons.iter().enumerate().rev() {
        let bw = button_width(p, label).max(sc(90.0));
        let r = Rect::from_min_size(pos2(bx - bw, by), vec2(bw, sc(28.0)));
        bx -= bw + sc(8.0);
        let look = ButtonLook::PLAIN.danger(*danger).focus(focus == Some(i));
        if button(ui, p, r, id(i), label, look) {
            clicked = Some(i);
        }
    }
    clicked
}

/// Where the two buttons of a [`two_button_question`] lie in `inner` under a text `text_h` high: side by
/// side when both fit (`widths`), else one below the other; the buttons stay visible in a low block (the
/// text above them is cut off then). Answers the top of the buttons and their places.
pub(crate) fn two_button_layout(inner: Rect, text_h: f32, widths: [f32; 2]) -> (f32, [Rect; 2]) {
    let sc = super::zscale::sc;
    let row = widths[0] + sc(8.0) + widths[1] <= inner.width();
    let buttons_h = if row { sc(26.0) } else { sc(26.0 * 2.0 + 6.0) };
    let y0 = (inner.min.y + text_h + sc(14.0))
        .min(inner.max.y - buttons_h)
        .max(inner.min.y);
    let first = Rect::from_min_size(pos2(inner.min.x, y0), vec2(widths[0], sc(26.0)));
    let second = if row {
        Rect::from_min_size(pos2(first.max.x + sc(8.0), y0), vec2(widths[1], sc(26.0)))
    } else {
        Rect::from_min_size(pos2(inner.min.x, y0 + sc(32.0)), vec2(widths[1], sc(26.0)))
    };
    (y0, [first, second])
}

/// A question with two buttons that fills the body of a block (the question before a network folder):
/// the text, the buttons (`focus` has the keyboard ring while the block is `active`) and, when there is
/// room, the keys of the question. `id(i)` names button `i`. Answers the button clicked.
#[allow(clippy::too_many_arguments)]
pub(crate) fn two_button_question(
    ui: &egui::Ui,
    p: &egui::Painter,
    body: Rect,
    text: &Text,
    labels: &[Text; 2],
    focus: usize,
    active: bool,
    id: impl Fn(usize) -> Id,
) -> Option<usize> {
    let sc = super::zscale::sc;
    let inner = body.shrink2(vec2(sc(16.0), sc(12.0)));
    let galley = p.layout_t(text, font(13.0), TEXT.c(), inner.width().max(40.0));
    let widths = labels.each_ref().map(|l| button_width(p, l));
    let (y0, rects) = two_button_layout(inner, galley.size().y, widths);
    let text_clip = Rect::from_min_max(inner.min, pos2(inner.max.x, y0 - sc(6.0)));
    p.with_clip_rect(text_clip.intersect(body))
        .galley(inner.min, galley, TEXT.c());
    let mut clicked = None;
    for (i, label) in labels.iter().enumerate() {
        let look = ButtonLook::PLAIN.focus(active && focus == i);
        if button(ui, p, rects[i], id(i), label, look) {
            clicked = Some(i);
        }
    }
    // The keys of the question below the buttons, when the block is high enough.
    if active
        && let Some(h) = crate::dialog_keys::layout(
            p,
            &crate::dialog_keys::two_hints(&labels[0], &labels[1], focus),
            MUTED.c(),
            inner.width(),
        )
    {
        let hy = rects[1].max.y + sc(6.0);
        if hy + h.size().y <= body.max.y - sc(4.0) {
            p.galley(pos2(inner.min.x, hy), h, MUTED.c());
        }
    }
    clicked
}

/// How a [`button`] looks and whether it takes clicks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ButtonLook {
    /// Dangerous action: filled with the danger colour.
    pub(crate) danger: bool,
    /// Drawn with the keyboard ring (the default button of a question).
    pub(crate) focus: bool,
    /// Takes clicks; a disabled button has muted text.
    pub(crate) enabled: bool,
    /// The default button of a form: filled with the accent colour.
    pub(crate) primary: bool,
    /// The pointer reaches it; `false` while something lies over it (it still looks enabled).
    pub(crate) live: bool,
}

impl ButtonLook {
    /// An enabled, ordinary button.
    pub(crate) const PLAIN: Self = Self {
        danger: false,
        focus: false,
        enabled: true,
        primary: false,
        live: true,
    };

    pub(crate) const fn danger(self, danger: bool) -> Self {
        Self { danger, ..self }
    }

    pub(crate) const fn focus(self, focus: bool) -> Self {
        Self { focus, ..self }
    }

    pub(crate) const fn enabled(self, enabled: bool) -> Self {
        Self { enabled, ..self }
    }

    pub(crate) const fn primary(self, primary: bool) -> Self {
        Self { primary, ..self }
    }

    pub(crate) const fn live(self, live: bool) -> Self {
        Self { live, ..self }
    }

    /// Whether a click counts.
    fn clickable(self) -> bool {
        self.enabled && self.live
    }

    /// The fill, `hovered` = the pointer is over a clickable button.
    fn fill(self, hovered: bool) -> Color32 {
        if self.danger && self.enabled {
            DANGER.c()
        } else if self.primary && self.enabled {
            let accent = style::accent();
            if hovered {
                style::mix(accent, Color32::WHITE, 0.18)
            } else {
                accent
            }
        } else if hovered {
            BTN_HOVER.c()
        } else {
            BTN.c()
        }
    }

    /// The colour of the label on `fill`.
    fn text(self, fill: Color32) -> Color32 {
        if !self.enabled {
            MUTED.c()
        } else if self.danger || self.primary {
            style::text_on(fill)
        } else {
            TEXT.c()
        }
    }
}

/// A button with a label; returns whether it was clicked. A label wider than the button is shortened
/// with "…" and shown whole as a tooltip.
pub(crate) fn button(
    ui: &egui::Ui,
    p: &egui::Painter,
    rect: Rect,
    id: Id,
    label: &Text,
    look: ButtonLook,
) -> bool {
    let resp = ui.interact(
        rect,
        id,
        if look.clickable() {
            Sense::CLICK
        } else {
            Sense::hover()
        },
    );
    let fill = look.fill(resp.hovered() && look.clickable());
    p.rect_filled(rect, style::round(style::RADIUS_SM), fill);
    if look.focus {
        p.rect_stroke(
            rect,
            style::round(style::RADIUS_SM),
            Stroke::new(1.5, if look.primary { TEXT.c() } else { ACCENT.c() }),
            StrokeKind::Outside,
        );
    }
    let color = look.text(fill);
    let room = rect.width() - 8.0;
    let measure = |t: &str| {
        p.layout_no_wrap_data(t, font(13.0), Color32::WHITE)
            .size()
            .x
    };
    let full = label.resolve();
    let resp = if measure(&full) <= room {
        p.text_t(
            rect.center(),
            Align2::CENTER_CENTER,
            label,
            font(13.0),
            color,
        );
        resp
    } else {
        let shown = super::status::ellipsize(&full, room, &measure);
        p.text_t(
            rect.center(),
            Align2::CENTER_CENTER,
            Text::data(shown),
            font(13.0),
            color,
        );
        resp.on_hover_t(Text::data(full))
    };
    resp.clicked() && look.clickable()
}

/// Width a button needs for `label`.
pub(crate) fn button_width(p: &egui::Painter, label: &Text) -> f32 {
    p.layout_no_wrap_t(label, font(13.0), Color32::WHITE)
        .size()
        .x
        + 24.0
}

/// A small icon button (header row of a view); returns whether it was clicked.
pub(crate) fn icon_button(
    ui: &egui::Ui,
    p: &egui::Painter,
    rect: Rect,
    id: Id,
    icon: &str,
    tip: &Text,
    on: bool,
) -> bool {
    let resp = ui.interact(rect, id, Sense::CLICK).on_hover_t(tip);
    if on {
        p.rect_filled(rect, style::round(style::RADIUS_SM), SELECTED.c());
    } else if resp.hovered() {
        p.rect_filled(rect, style::round(style::RADIUS_SM), HOVER.c());
    }
    crate::icons::paint(
        p,
        icon,
        rect.center(),
        13.0 * super::zscale::get(),
        if on || resp.hovered() {
            STRONG.c()
        } else {
            DIM.c()
        },
    );
    resp.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inner(h: f32) -> Rect {
        Rect::from_min_size(pos2(16.0, 12.0), vec2(300.0, h))
    }

    #[test]
    fn two_buttons_side_by_side_under_the_text() {
        let (y0, [a, b]) = two_button_layout(inner(200.0), 40.0, [100.0, 120.0]);
        assert_eq!(y0, 12.0 + 40.0 + 14.0);
        assert_eq!(a, Rect::from_min_size(pos2(16.0, y0), vec2(100.0, 26.0)));
        assert_eq!(b, Rect::from_min_size(pos2(124.0, y0), vec2(120.0, 26.0)));
    }

    #[test]
    fn two_buttons_one_below_the_other_when_narrow() {
        let (y0, [a, b]) = two_button_layout(inner(200.0), 40.0, [180.0, 150.0]);
        assert_eq!(a.min, pos2(16.0, y0));
        assert_eq!(b.min, pos2(16.0, y0 + 32.0));
    }

    #[test]
    fn the_buttons_stay_visible_in_a_low_block() {
        // Text 100 high in a body 60 high: the buttons move up to its bottom.
        let (y0, [a, _]) = two_button_layout(inner(60.0), 100.0, [100.0, 100.0]);
        assert_eq!(a.max.y, 12.0 + 60.0);
        assert_eq!(y0, a.min.y);
        // Lower than the buttons themselves: they start at the top.
        let (y0, _) = two_button_layout(inner(10.0), 100.0, [100.0, 100.0]);
        assert_eq!(y0, 12.0);
    }

    #[test]
    fn button_look_clicks_and_colours() {
        let plain = ButtonLook::PLAIN;
        assert!(plain.clickable());
        assert!(!plain.enabled(false).clickable());
        assert!(!plain.live(false).clickable());
        // A button under something else still looks enabled.
        assert_eq!(plain.live(false).text(BTN.c()), TEXT.c());
        assert_eq!(plain.enabled(false).text(BTN.c()), MUTED.c());
        // Danger and primary buttons: the label is readable on their fill.
        let danger = plain.danger(true);
        assert_eq!(danger.fill(false), DANGER.c());
        assert_eq!(danger.text(danger.fill(false)), style::text_on(DANGER.c()));
        let primary = plain.primary(true);
        assert_eq!(primary.fill(false), style::accent());
        assert_eq!(
            primary.text(primary.fill(false)),
            style::text_on(style::accent())
        );
        // Disabled: no danger or accent fill.
        assert_eq!(danger.enabled(false).fill(false), BTN.c());
        assert_eq!(plain.fill(true), BTN_HOVER.c());
    }

    #[test]
    fn field_state_from_focus() {
        assert_eq!(FieldState::focused(true), FieldState::Focused);
        assert_eq!(FieldState::focused(false), FieldState::Idle);
    }
}
