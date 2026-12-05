//! The search / filter field over the Markdown preview and the table (Ctrl+F).

use eframe::egui::{self, Align2, Rect, pos2, vec2};
use tangram_i18n::{Text, t};
use tangram_i18n_egui::PainterText;

use super::super::lineedit::{EditOutcome, LineEdit};
use super::super::ui::{self, font};
use super::super::{Host, KeyPress};
use crate::style;

/// Height of the bar.
pub(crate) const BAR_H: f32 = 32.0;

/// What a key did in the field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FindKey {
    /// Not a key of the field.
    Ignored,
    /// Used, nothing to do for the view.
    Used,
    /// The query changed.
    Changed,
    /// Enter / F3: next hit; Shift: previous.
    Next,
    Prev,
    /// Esc: close the bar.
    Close,
}

#[derive(Debug)]
pub(crate) struct FindBar {
    pub edit: LineEdit,
    scroll: f32,
    /// The field has the keyboard (else the view below it).
    pub focused: bool,
    /// Placeholder ("Find", "Filter").
    pub hint: Text,
    /// The right-click menu changed the text (the owner searches again, see [`take_menu_changed`]).
    menu_changed: bool,
}

impl FindBar {
    pub fn new(hint: Text) -> Self {
        Self {
            edit: LineEdit::default(),
            scroll: 0.0,
            focused: true,
            hint,
            menu_changed: false,
        }
    }

    /// Whether the right-click menu changed the text since the last call.
    pub fn take_menu_changed(&mut self) -> bool {
        std::mem::take(&mut self.menu_changed)
    }

    pub fn query(&self) -> &str {
        self.edit.text()
    }

    /// A key while the bar is shown (clipboard keys included).
    pub fn key(&mut self, host: &mut Host, k: &KeyPress) -> FindKey {
        use egui::Key;
        if k.key == Key::F3 {
            return if k.mods.shift {
                FindKey::Prev
            } else {
                FindKey::Next
            };
        }
        if !self.focused {
            return if k.key == Key::Escape && k.mods.is_none() {
                FindKey::Close
            } else {
                FindKey::Ignored
            };
        }
        let ctrl = k.mods.ctrl && !k.mods.alt;
        match k.key {
            Key::V if ctrl => {
                let text = host
                    .app
                    .clipboard
                    .as_mut()
                    .and_then(|cb| cb.get_text().ok());
                if let Some(t) = text {
                    let line = t.lines().next().unwrap_or_default().to_owned();
                    if self.edit.insert(&line) {
                        return FindKey::Changed;
                    }
                }
                return FindKey::Used;
            }
            Key::C if ctrl => {
                let s = self.edit.selected_text().to_owned();
                if !s.is_empty()
                    && let Some(cb) = host.app.clipboard.as_mut()
                {
                    let _ = cb.set_text(s);
                }
                return FindKey::Used;
            }
            Key::X if ctrl => {
                if let Some(s) = self.edit.cut() {
                    if let Some(cb) = host.app.clipboard.as_mut() {
                        let _ = cb.set_text(s);
                    }
                    return FindKey::Changed;
                }
                return FindKey::Used;
            }
            _ => {}
        }
        match self.edit.key(k.key, k.mods) {
            EditOutcome::Ignored => FindKey::Ignored,
            EditOutcome::Moved => FindKey::Used,
            EditOutcome::Changed => FindKey::Changed,
            EditOutcome::Submit if k.mods.shift => FindKey::Prev,
            EditOutcome::Submit => FindKey::Next,
            // Esc leaves the field, the bar stays; a further Esc closes it.
            EditOutcome::Cancel => {
                self.focused = false;
                FindKey::Used
            }
        }
    }

    /// Typed text; returns whether the query changed.
    pub fn text(&mut self, s: &str) -> bool {
        self.focused && self.edit.insert(s)
    }

    /// Draws the bar into `rect`; `status` is shown right ("3 of 10", "12 rows").
    /// Returns `true` when the close button was clicked.
    pub fn paint(
        &mut self,
        ui: &egui::Ui,
        rect: Rect,
        id: egui::Id,
        status: Option<&Text>,
        active: bool,
    ) -> bool {
        let p = ui.painter_at(rect);
        p.rect_filled(rect, 0.0, ui::PANEL.c());
        p.line_segment(
            [
                pos2(rect.min.x, rect.max.y - 0.5),
                pos2(rect.max.x, rect.max.y - 0.5),
            ],
            egui::Stroke::new(1.0, ui::LINE),
        );
        let close =
            Rect::from_min_size(pos2(rect.max.x - 28.0, rect.min.y + 5.0), vec2(22.0, 22.0));
        let status_w = match status {
            None => 0.0,
            Some(s) => p.layout_no_wrap_t(s, font(12.0), ui::DIM.c()).size().x + 12.0,
        };
        let field = Rect::from_min_max(
            pos2(rect.min.x + 8.0, rect.min.y + 5.0),
            pos2(
                (close.min.x - 6.0 - status_w).max(rect.min.x + 60.0),
                rect.max.y - 5.0,
            ),
        );
        let resp = ui.interact(field, id.with("field"), egui::Sense::CLICK);
        if super::super::lineedit::context_menu(&resp, &mut self.edit) {
            self.menu_changed = true;
        }
        if resp.clicked() {
            self.focused = true;
            if let Some(pos) = resp.interact_pointer_pos() {
                self.edit.click(
                    &p,
                    &font(13.0),
                    pos.x - field.min.x - 6.0 + self.scroll,
                    false,
                );
            }
        }
        let focused = self.focused && active;
        p.rect_filled(field, style::round(style::RADIUS_SM), ui::FIELD.c());
        p.rect_stroke(
            field,
            style::round(style::RADIUS_SM),
            egui::Stroke::new(
                1.0,
                if focused {
                    ui::FIELD_FOCUS.c()
                } else {
                    ui::FIELD_BORDER.c()
                },
            ),
            egui::StrokeKind::Inside,
        );
        let inner = field.shrink2(vec2(6.0, 0.0));
        if self.edit.text().is_empty() {
            p.text_t(
                pos2(inner.min.x + 2.0, inner.center().y),
                Align2::LEFT_CENTER,
                &self.hint,
                font(13.0),
                ui::MUTED.c(),
            );
        }
        self.edit.paint(
            &p,
            inner,
            &font(13.0),
            ui::TEXT.c(),
            ui::TEXT_SELECTION.c(),
            focused.then(|| ui::TEXT.c()),
            &mut self.scroll,
        );
        if let Some(status) = status {
            p.text_t(
                pos2(field.max.x + 8.0, rect.center().y),
                Align2::LEFT_CENTER,
                status,
                font(12.0),
                ui::DIM.c(),
            );
        }
        ui::icon_button(
            ui,
            &p,
            close,
            id.with("close"),
            "xmark",
            &t::files::close_tip(),
            false,
        )
    }
}
