//! The connections popup of the status bar and the connections page of the settings
//! (the `impl TangramApp` part of the connections block).

use super::*;

/// Size of the status bar popup (about a medium block).
const POPUP_W: f32 = 640.0;
const POPUP_H: f32 = 420.0;
/// Size of the popup while nothing is open: the tabs, one line and the button.
const POPUP_EMPTY_W: f32 = 400.0;
const POPUP_EMPTY_H: f32 = 140.0;

impl TangramApp {
    /// Opens the connections popup of the status bar with a fresh view.
    pub(crate) fn open_status_popup(&mut self) {
        // The popup is about what is open: it starts on "Offen" (a block starts on "Verwalten").
        self.blocks.set_conn(
            ConnHost::Popup,
            crate::connview::ConnView {
                section: Section::Open,
                ..Default::default()
            },
        );
        self.win.status_popup = true;
    }

    pub(crate) fn close_status_popup(&mut self) {
        self.blocks.take_secrets(ConnHost::Popup);
        self.win.status_popup = false;
        self.blocks.take_conn(ConnHost::Popup);
    }

    /// The connections popup above the status bar: the view of the block, drawn over the
    /// blocks (rounded, with a shadow); it closes with a click next to it (Esc: `input.rs`).
    pub(crate) fn paint_status_popup(
        &mut self,
        ui: &egui::Ui,
        bar: Rect,
        area: Rect,
        now: Instant,
    ) -> Option<Duration> {
        if !self.win.status_popup {
            return None;
        }
        let button = self.win.status_button?;
        // Nothing open and the list "Offen" shown: a small popup with the one next step, not the whole field.
        let empty = self
            .blocks
            .conn(ConnHost::Popup)
            .is_some_and(|v| v.section == Section::Open && v.form.is_none())
            && self.open_rows().is_empty();
        let (want_w, want_h, min_h) = if empty {
            (POPUP_EMPTY_W, POPUP_EMPTY_H, POPUP_EMPTY_H)
        } else {
            (POPUP_W, POPUP_H, 160.0)
        };
        let w = want_w.min(area.width() - 8.0).max(200.0);
        let h = want_h.min(bar.min.y - area.min.y - 8.0).max(min_h);
        let x = button.min.x.min(bar.max.x - w - 4.0).max(bar.min.x + 4.0);
        let rect = Rect::from_min_size(pos2(x, bar.min.y - h - sc(4.0)), vec2(w, h));
        crate::view::ui::shadowed_panel(ui.painter(), rect, BG.c(), LINE.c());
        // The views below get no pointer input through the popup.
        crate::menu::shield_pointer(ui, rect);
        let painted = self.with_conn(ConnHost::Popup, |view, cx| {
            paint(ui, rect, ConnHost::Popup, view, cx, true, now, false)
        })?;
        self.paint_conn_secrets(ui, ConnHost::Popup, painted.secrets);
        self.win.overlays.push(rect);
        // Lists and menus of the popup's fields may reach out of it: presses there stay inside.
        let lists = inputs::popup_rects(ui.ctx());
        let pressed_outside = ui.input(|i| {
            i.pointer.any_pressed()
                && i.pointer.interact_pos().is_some_and(|pos| {
                    !rect.contains(pos)
                        && !button.contains(pos)
                        && !lists.iter().any(|l| l.contains(pos))
                })
        });
        if pressed_outside {
            self.close_status_popup();
            return None;
        }
        if !painted.cmds.is_empty() {
            self.pending_conn
                .extend(painted.cmds.into_iter().map(|c| (Some(ConnHost::Popup), c)));
            ui.ctx().request_repaint_of(ViewportId::ROOT);
        }
        painted.wait.filter(|_| !self.win.minimized)
    }

    /// The connections view inside the settings section (`rect` reserved by the section).
    pub(crate) fn paint_settings_connections(&mut self, ui: &mut egui::Ui, rect: Rect, clip: Rect) {
        self.blocks
            .conn_or_insert_with(ConnHost::Settings, || crate::connview::ConnView {
                // The secrets have their own section next to this view.
                no_secrets_tab: true,
                // The section is for managing; the open ones are in the status bar popup.
                section: crate::connview::Section::Manage,
                ..Default::default()
            });
        let visible = rect.intersect(clip);
        if visible.width() < 40.0 || visible.height() < 40.0 {
            return;
        }
        // The view is laid out in its whole rectangle (also where the page is scrolled and only
        // a part shows); drawing and pointer are limited to the visible part.
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect));
        child.set_clip_rect(visible);
        let ui = &child;
        ui.painter_at(visible)
            .rect_filled(visible, style::round(style::RADIUS_SM), BG);
        let active = self.win.focused;
        let now = Instant::now();
        let Some(painted) = self.with_conn(ConnHost::Settings, |view, cx| {
            paint(ui, rect, ConnHost::Settings, view, cx, active, now, false)
        }) else {
            return;
        };
        if !painted.cmds.is_empty() {
            self.pending_conn.extend(
                painted
                    .cmds
                    .into_iter()
                    .map(|c| (Some(ConnHost::Settings), c)),
            );
        }
        if let Some(w) = painted.wait.filter(|_| !self.win.minimized) {
            ui.ctx().request_repaint_after(w);
        }
        ui.ctx().request_repaint_of(ViewportId::ROOT);
    }

    /// The connections section of the settings tab has the keyboard: it is shown and no
    /// egui widget (search field, ...) has the focus, other than a field of the view itself.
    pub(crate) fn settings_connections_keys(&self, ctx: &egui::Context) -> bool {
        self.win.focused
            && self.settings_tab_active()
            && self.tab_id().is_some_and(|t| {
                self.settings_ui.views.get(&t).is_some_and(|v| {
                    v.section == crate::settings::SectionId::Connections
                        && v.query.trim().is_empty()
                })
            })
            && (ctx.memory(|m| m.focused()).is_none() || owns_focus(ctx, ConnHost::Settings))
            && self.blocks.has_conn(ConnHost::Settings)
    }
}
