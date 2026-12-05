//! Things drawn over the blocks: chord hint, notices, the empty-tab hint, the search bar, the
//! connection picker of the window and the connection dialogs (`search.rs`, `picker.rs`,
//! `prompt.rs`).

use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align2, FontFamily, FontId, Id, Rect, Sense, Stroke, StrokeKind, ViewportId, pos2, vec2,
};

use crate::app::{
    ACCENT, BUTTON_HOVER, DIM_TEXT, NOTICE_BG, NOTICE_ERROR_BG, STRONG_TEXT, TangramApp,
};
use crate::palette::{AppColor, Tok};
use crate::picker::PickerOutcome;
use crate::render::Metrics;
use crate::search::BarClick;
use crate::style;
use crate::tiles::{BlockGeom, Icon, paint_icon};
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
        let painter = ui.painter();
        for n in self.notices.iter().rev().take(5) {
            // Resolved now: a language switch also changes the notices already shown.
            let galley = painter.layout_t(&n.text, font.clone(), STRONG_TEXT.c(), width - 40.0);
            let h = galley.size().y + 12.0;
            let r = Rect::from_min_size(pos2(area.center().x - width / 2.0, y - h), vec2(width, h));
            y -= h + 6.0;
            painter.rect_filled(
                r,
                style::round(style::RADIUS),
                if n.error { NOTICE_ERROR_BG } else { NOTICE_BG },
            );
            painter.rect_stroke(
                r,
                style::round(style::RADIUS),
                Stroke::new(1.0, Tok(AppColor::ToastBorder)),
                StrokeKind::Inside,
            );
            painter.galley(r.min + vec2(10.0, 6.0), galley, STRONG_TEXT.c());
            let b = Rect::from_min_size(pos2(r.max.x - 26.0, r.min.y + 4.0), vec2(20.0, 20.0));
            let resp = ui
                .interact(b, Id::unique(("notice", n.id)), Sense::CLICK)
                .on_hover_t(t::overlay::close_notice());
            if resp.hovered() {
                painter.rect_filled(b, style::round(style::RADIUS_SM), BUTTON_HOVER);
            }
            paint_icon(painter, b.shrink(5.0), Icon::Close, STRONG_TEXT.c());
            if resp.clicked() {
                close.push(n.id);
            }
            // Clicks on the notice must not reach the terminal below.
            overlays.push(r);
        }
        self.notices.retain(|n| !close.contains(&n.id));
        self.win.overlays = overlays;
    }

    /// Runs the search of the open bar if needed (before drawing, so a jump to a match is
    /// visible in this frame). Returns when to look again.
    pub(crate) fn update_search(&mut self, geoms: &[BlockGeom], now: Instant) -> Option<Duration> {
        let bar = self.win.search.as_mut()?;
        if !geoms.iter().any(|g| g.id == bar.block) {
            return None;
        }
        let term = self.blocks.get(&bar.block).and_then(|b| b.term.as_ref())?;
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
        if let Some(term) = self.blocks.get(&g.id).and_then(|b| b.term.as_ref()) {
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

    pub(crate) fn paint_empty(&self, ui: &egui::Ui, area: Rect) {
        let key = self
            .config
            .keymap
            .bindings_for("block:new")
            .first()
            .map_or_else(|| "Alt+N".to_owned(), ToString::to_string);
        ui.painter().text_t(
            area.center(),
            Align2::CENTER_CENTER,
            t::overlay::empty_tab(key),
            FontId::new(16.0, FontFamily::Proportional),
            DIM_TEXT.c(),
        );
    }
}
