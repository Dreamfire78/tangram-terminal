//! Things drawn over the blocks: chord hint, notices, the empty-tab hint, the search bar, the
//! connection picker of the window and the connection dialogs (`search.rs`, `picker.rs`,
//! `prompt.rs`).

use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align2, FontFamily, FontId, Id, Rect, Sense, Stroke, StrokeKind, ViewportId, pos2, vec2,
};

use crate::app::{NoticeAction, TangramApp};
use crate::palette::{AppColor, Tok};
use crate::picker::PickerOutcome;
use crate::render::Metrics;
use crate::search::BarClick;
use crate::style;
use crate::tiles::{BlockGeom, Icon, paint_icon};
use crate::view::ui::{ACCENT, BTN_HOVER, ButtonLook, DIM, NOTICE, NOTICE_ERROR, STRONG};
use tangram_i18n::t;
use tangram_i18n_egui::{PainterText, ResponseText};

impl TangramApp {
    pub(crate) fn paint_chord_hint(&self, ui: &egui::Ui, area: Rect) {
        let Some(first) = self.win.chord.pending() else {
            return;
        };
        let text = t::overlay::chord_pending(first);
        let font = FontId::new(13.0, FontFamily::Proportional);
        let p = ui.painter();
        let galley = p.layout_no_wrap_t(text, font, Tok(AppColor::ToastText).c());
        let r = Rect::from_min_size(
            pos2(
                area.center().x - galley.size().x / 2.0 - 10.0,
                area.max.y - galley.size().y - 30.0,
            ),
            galley.size() + vec2(20.0, 12.0),
        );
        p.rect_filled(r, style::round(style::RADIUS), Tok(AppColor::ToastBg));
        p.rect_stroke(
            r,
            style::round(style::RADIUS),
            Stroke::new(1.0, ACCENT),
            StrokeKind::Inside,
        );
        p.galley(
            r.min + vec2(10.0, 6.0),
            galley,
            Tok(AppColor::ToastText).c(),
        );
    }

    /// Notices (configuration problems) at the bottom, each with a close button.
    pub(crate) fn paint_notices(&mut self, ui: &egui::Ui, area: Rect) {
        let mut overlays = Vec::new();
        // Brief messages go away by themselves.
        let now = Instant::now();
        self.notices.retain(|n| n.expires.is_none_or(|t| t > now));
        if let Some(next) = self.notices.iter().filter_map(|n| n.expires).min() {
            ui.ctx().request_repaint_after(next - now);
        }
        let font = FontId::new(13.0, FontFamily::Proportional);
        let width = (area.width() - 24.0).clamp(100.0, 900.0);
        let mut y = area.max.y - 8.0;
        let mut close = Vec::new();
        let mut run = None;
        let painter = ui.painter();
        for n in self.notices.iter().rev().take(5) {
            // Resolved now: a language switch also changes the notices already shown.
            let action = n.action.as_ref().map(|a| {
                let label = a.label();
                let w = crate::view::ui::button_width(painter, &label);
                (a, label, w)
            });
            let action_w = action.as_ref().map_or(0.0, |(_, _, w)| w + 10.0);
            // In a narrow window the text needs the room (it says the same).
            let chip = n
                .chip
                .as_ref()
                .map(|c| (c, style::chip_width(painter, &c.0)));
            let chip = chip.filter(|(_, w)| width - 40.0 - action_w - w >= 260.0);
            let chip_w = chip.map_or(0.0, |(_, w)| w + 10.0);
            let text_w = (width - 40.0 - action_w - chip_w).max(60.0);
            let galley = painter.layout_t(&n.text, font.clone(), STRONG.c(), text_w);
            let h = (galley.size().y + 12.0).max(if n.action.is_some() { 32.0 } else { 0.0 });
            let r = Rect::from_min_size(pos2(area.center().x - width / 2.0, y - h), vec2(width, h));
            y -= h + 6.0;
            painter.rect_filled(
                r,
                style::round(style::RADIUS),
                if n.error { NOTICE_ERROR } else { NOTICE },
            );
            painter.rect_stroke(
                r,
                style::round(style::RADIUS),
                Stroke::new(1.0, Tok(AppColor::ToastBorder)),
                StrokeKind::Inside,
            );
            let text_y = if n.action.is_some() {
                (h - galley.size().y) / 2.0
            } else {
                6.0
            };
            painter.galley(r.min + vec2(10.0, text_y), galley, STRONG.c());
            if let Some(((text, tone), _)) = chip {
                let right = r.max.x - 34.0 - action_w;
                style::paint_chip_right(painter, right, r.center().y, text, *tone);
            }
            if let Some((a, label, w)) = &action {
                let b = Rect::from_min_size(
                    pos2(r.max.x - 34.0 - w, r.center().y - 12.0),
                    vec2(*w, 24.0),
                );
                if crate::view::ui::button(
                    ui,
                    painter,
                    b,
                    Id::unique(("notice-action", n.id)),
                    label,
                    ButtonLook::PLAIN,
                ) {
                    run = Some((*a).clone());
                    close.push(n.id);
                }
            }
            // The close button sits on the last line: when the notice below is closed and this one slides down, its button
            // is where the other one was, so a second click closes the next one instead of hitting what lies behind.
            let b = Rect::from_min_size(pos2(r.max.x - 26.0, r.max.y - 24.0), vec2(20.0, 20.0));
            let resp = ui
                .interact(b, Id::unique(("notice", n.id)), Sense::CLICK)
                .on_hover_t(t::overlay::close_notice());
            if resp.hovered() {
                painter.rect_filled(b, style::round(style::RADIUS_SM), BTN_HOVER);
            }
            paint_icon(painter, b.shrink(5.0), Icon::Close, STRONG.c());
            if resp.clicked() {
                close.push(n.id);
            }
            // Clicks on the notice must not reach the terminal below.
            overlays.push(r);
        }
        self.notices.retain(|n| !close.contains(&n.id));
        self.win.overlays = overlays;
        match run {
            Some(NoticeAction::ShowSessions { name, key }) => self.show_sessions_of(name, key),
            None => {}
        }
    }

    /// Runs the search of the open bar if needed (before drawing, so a jump to a match is
    /// visible in this frame). Returns when to look again.
    pub(crate) fn update_search(&mut self, geoms: &[BlockGeom], now: Instant) -> Option<Duration> {
        let bar = self.win.search.as_mut()?;
        if !geoms.iter().any(|g| g.id == bar.block) {
            return None;
        }
        let term = self.blocks.term(&bar.block).and_then(|b| b.term.as_ref())?;
        bar.update(term, now)
    }

    /// Match highlights and the search bar of its block.
    pub(crate) fn paint_search(
        &mut self,
        ui: &egui::Ui,
        geoms: &[BlockGeom],
        area: Rect,
        overlays: &mut Vec<Rect>,
    ) {
        let focused = self.focused();
        let Some(bar) = self.win.search.as_mut() else {
            return;
        };
        let Some(g) = geoms.iter().find(|g| g.id == bar.block) else {
            return;
        };
        let active = focused == Some(g.id);
        if let Some(term) = self.blocks.term(&g.id).and_then(|b| b.term.as_ref()) {
            bar.paint_highlights(&ui.painter_at(g.body), g.origin, &g.m, &term.viewport());
        }
        let (click, rect) = bar.paint(ui, g.body, area, active);
        overlays.push(rect);
        match click {
            BarClick::Close => self.win.search = None,
            BarClick::Changed => ui.ctx().request_repaint_of(ViewportId::ROOT),
            BarClick::None => {}
        }
    }

    pub(crate) fn paint_picker(
        &mut self,
        ui: &egui::Ui,
        area: Rect,
        m: &Metrics,
        ppp: f32,
        overlays: &mut Vec<Rect>,
    ) {
        let keys = self.win.focused && self.views_have_keyboard();
        let Some(picker) = self.win.picker.as_mut() else {
            // Only if nobody else has taken the keyboard meanwhile.
            if let Some(id) = self.win.picker_focus_return.take()
                && ui.memory(|m| m.focused()).is_none()
            {
                ui.memory_mut(|m| m.request_focus(id));
                ui.ctx().request_repaint();
            }
            return;
        };
        // The list is anchored at the top of the window area.
        let (body, active) = (area, keys);
        let (outcome, rect) = picker.paint(ui, body, area, active);
        overlays.push(rect);
        match outcome {
            PickerOutcome::Choose(choice) => {
                let target = picker.target.clone();
                self.win.picker = None;
                self.picker_choose(target, &choice, area, m, ppp);
                ui.ctx().request_repaint_of(ViewportId::ROOT);
            }
            PickerOutcome::Close => self.win.picker = None,
            PickerOutcome::Fold { id, folded } => self.fold_linked_file(&id, folded),
            PickerOutcome::None => {}
        }
    }

    /// Questions of connections over their blocks (`prompt.rs`), for the blocks shown here.
    pub(crate) fn paint_dialogs(
        &mut self,
        ui: &egui::Ui,
        geoms: &[BlockGeom],
        area: Rect,
        m: &Metrics,
        ppp: f32,
        overlays: &mut Vec<Rect>,
    ) {
        let focused = self.focused();
        // The dialog's text fields only keep egui's focus while it has the keyboard.
        let window_focused = self.win.focused && self.views_have_keyboard();
        let mut actions = Vec::new();
        let mut shown = Vec::new();
        for (i, d) in self.dialogs.iter_mut().enumerate() {
            // One dialog per block at a time (the oldest); the others wait.
            if shown.contains(&d.block) {
                continue;
            }
            let Some(g) = geoms.iter().find(|g| g.id == d.block) else {
                continue;
            };
            shown.push(d.block);
            let active = window_focused && focused == Some(d.block);
            let (action, pressed, rect) = d.form.paint(ui, g.body, area, active, d.id);
            overlays.push(rect);
            if pressed && focused != Some(d.block) {
                actions.push((i, None, d.block));
            }
            if let Some(a) = action {
                actions.push((i, Some(a), d.block));
            }
        }
        // Later indices first, so removing a dialog does not shift the others.
        for (i, action, block) in actions.into_iter().rev() {
            match action {
                Some(a) => self.dialog_action(i, a, area, m, ppp),
                None => {
                    if let Some(t) = self.tab_mut() {
                        let _ = t.focus(block);
                    }
                }
            }
            ui.ctx().request_repaint_of(ViewportId::ROOT);
        }
    }

    /// The content of an empty tab: clickable start actions with their current shortcuts. Returns the
    /// action that was clicked.
    pub(crate) fn paint_empty(&self, ui: &egui::Ui, area: Rect) -> Option<crate::actions::Action> {
        let entries = empty_tab_entries();
        let (row_h, width) = (34.0_f32, 360.0_f32.min(area.width() - 24.0).max(160.0));
        let top = area.center().y - row_h * entries.len() as f32 / 2.0;
        let left = area.center().x - width / 2.0;
        let font = FontId::new(15.0, FontFamily::Proportional);
        let small = FontId::new(13.0, FontFamily::Proportional);
        let mut clicked = None;
        for (i, (icon, label, id)) in entries.into_iter().enumerate() {
            let r = Rect::from_min_size(pos2(left, top + row_h * i as f32), vec2(width, row_h));
            let resp = ui.interact(r, Id::unique(("empty-tab-start", id)), Sense::click());
            let p = ui.painter();
            if resp.hovered() {
                p.rect_filled(r, style::round(style::RADIUS_SM), BTN_HOVER);
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            crate::icons::paint(p, icon, r.left_center() + vec2(18.0, 0.0), 15.0, DIM.c());
            p.text_t(
                r.left_center() + vec2(42.0, 0.0),
                Align2::LEFT_CENTER,
                &label,
                font.clone(),
                if resp.hovered() { STRONG.c() } else { DIM.c() },
            );
            if let Some(key) = self.config.keymap.bindings_for(id).first() {
                p.text_t(
                    r.right_center() - vec2(12.0, 0.0),
                    Align2::RIGHT_CENTER,
                    key.label(),
                    small.clone(),
                    DIM.c(),
                );
            }
            if resp.clicked() {
                clicked = crate::actions::Action::from_id(id);
            }
        }
        clicked
    }
}

/// The start actions of an empty tab (icon, label, ID of the action in the key map), in this order.
fn empty_tab_entries() -> Vec<(&'static str, tangram_i18n::Text, &'static str)> {
    vec![
        ("terminal", t::overlay::empty_new_terminal(), "block:new"),
        ("computer", t::menu::shell_or_connection(), "block:shell"),
        ("plug", t::menu::connections(), "block:connections"),
        ("folder-open", t::menu::directory(), "block:directory"),
        ("gear", t::menu::settings(), "app:settings"),
    ]
}

#[cfg(test)]
mod empty_tab_tests {
    use super::*;
    use tangram_i18n::Lang;

    #[test]
    fn start_actions_exist_and_have_default_shortcuts() {
        let km = tangram_config::Keymap::defaults();
        let rows = empty_tab_entries();
        assert_eq!(rows.len(), 5);
        for (_, _, id) in &rows {
            assert!(crate::actions::Action::from_id(id).is_some(), "{id}");
        }
        let key = |id| km.bindings_for(id).first().map(ToString::to_string);
        assert_eq!(key("block:new").as_deref(), Some("Alt+N"));
        assert_eq!(key("block:shell").as_deref(), Some("Alt+G"));
        assert_eq!(key("block:connections").as_deref(), Some("Alt+Shift+G"));
        assert_eq!(key("app:settings").as_deref(), Some("Ctrl+,"));
        assert_eq!(rows[1].1.resolve_in(Lang::De), "Shell oder Verbindung …");
        assert_eq!(rows[0].1.resolve_in(Lang::En), "New terminal");
    }
}
