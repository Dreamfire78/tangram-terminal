//! Small drawing helpers shared by the block views (colours of the app design, buttons).

use eframe::egui::{
    self, Align2, Color32, FontFamily, FontId, Id, Rect, Sense, Stroke, StrokeKind,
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

/// A button with a label; returns whether it was clicked. `focus`: drawn with the keyboard
/// ring (the default button of a question).
#[allow(clippy::too_many_arguments)]
pub(crate) fn button(
    ui: &egui::Ui,
    p: &egui::Painter,
    rect: Rect,
    id: Id,
    label: &Text,
    danger: bool,
    focus: bool,
    enabled: bool,
) -> bool {
    let resp = ui.interact(
        rect,
        id,
        if enabled {
            Sense::CLICK
        } else {
            Sense::hover()
        },
    );
    let fill = if danger && enabled {
        DANGER.c()
    } else if resp.hovered() && enabled {
        BTN_HOVER.c()
    } else {
        BTN.c()
    };
    p.rect_filled(rect, style::round(style::RADIUS_SM), fill);
    if focus {
        p.rect_stroke(
            rect,
            style::round(style::RADIUS_SM),
            Stroke::new(1.5, ACCENT),
            StrokeKind::Outside,
        );
    }
    let color = if !enabled {
        MUTED.c()
    } else if danger {
        style::text_on(DANGER.c())
    } else {
        TEXT.c()
    };
    p.text_t(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        font(13.0),
        color,
    );
    resp.clicked() && enabled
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
