//! The status bar at the bottom of every window. First area: the connections (green
//! plug and the number of open connections, grey without); a click opens the connections popup
//! (the content of the connections block, drawn by `connui.rs`). Next to it: durable sessions no block shows (`sesswatch.rs`).
//!
//! The bar draws only when its window draws (no timers of its own). All texts come from the catalog area
//! `statusbar` (the first area converted to `tangram-i18n`, an example for the others).

use eframe::egui::{self, Id, Rect, Sense, Stroke, pos2, vec2};
use tangram_i18n::{Text, t};
use tangram_i18n_egui::ResponseText;

use crate::app::TangramApp;
use crate::connview::{Link, OpenRow};
use crate::palette::{AppColor, Tok};
use crate::style::{self, Tone};
use crate::tiles::{Icon, LINK_BUSY, LINK_UP, paint_icon};
use crate::view::ui::SEPARATOR;

pub(crate) const STATUS_H: f32 = 22.0;

const BAR_BG: Tok = Tok(AppColor::StatusbarBg);
const BAR_HOVER: Tok = Tok(AppColor::StatusbarHover);
const GREY: Tok = Tok(AppColor::StatusbarText);

/// Text next to the plug.
pub(crate) fn summary(live: usize) -> Text {
    match live {
        0 => t::statusbar::no_connection(),
        n => t::statusbar::connections(n),
    }
}

/// The chips of the connections area: green for the connected ones, yellow while connecting
/// (never green before the connection stands), grey without connections.
pub(crate) fn connection_chips(rows: &[OpenRow]) -> Vec<(Text, Tone)> {
    let up = rows.iter().filter(|r| r.live && r.link == Link::Up).count();
    let busy = rows.iter().filter(|r| r.link == Link::Busy).count();
    let mut v = Vec::new();
    if up > 0 {
        v.push((summary(up), Tone::Ok));
    }
    if busy > 0 {
        v.push((t::statusbar::connecting(busy), Tone::Warn));
    }
    if v.is_empty() {
        v.push((summary(0), Tone::Neutral));
    }
    v
}

/// Tooltip of the connections area: what is counted.
pub(crate) fn tooltip(rows: &[OpenRow]) -> Text {
    let up = rows.iter().filter(|r| r.live && r.link == Link::Up).count();
    let busy = rows.iter().filter(|r| r.link == Link::Busy).count();
    let down = rows.iter().filter(|r| r.link == Link::Down).count();
    t::statusbar::tooltip(busy, down, up)
}

impl TangramApp {
    /// The status bar of this window; a click on the connections area opens or closes the popup.
    pub(crate) fn paint_statusbar(&mut self, ui: &egui::Ui, bar: Rect, rows: &[OpenRow]) {
        let p = ui.painter_at(bar);
        p.rect_filled(bar, 0.0, crate::glass::bg(BAR_BG.c()));
        p.line_segment(
            [bar.left_top(), bar.right_top()],
            Stroke::new(1.0, SEPARATOR),
        );
        let chips = connection_chips(rows);
        let color = match chips.first().map(|c| c.1) {
            Some(Tone::Ok) => LINK_UP,
            Some(Tone::Warn) => LINK_BUSY,
            _ => GREY,
        };
        let mut w = 8.0 + 14.0 + 4.0 + 4.0;
        for (text, _) in &chips {
            w += style::chip_width(&p, text) + style::CHIP_GAP;
        }
        let r = Rect::from_min_size(bar.min + vec2(4.0, 2.0), vec2(w, bar.height() - 4.0));
        let resp = ui
            .interact(r, Id::unique(("status-conn", self.win.id.0)), Sense::CLICK)
            .on_hover_t(tooltip(rows));
        if resp.hovered() || self.win.status_popup {
            p.rect_filled(r, style::round(style::RADIUS_SM), BAR_HOVER);
        }
        paint_icon(
            &p,
            Rect::from_center_size(pos2(r.min.x + 15.0, r.center().y), vec2(11.0, 11.0)),
            Icon::Plug,
            color.c(),
        );
        let mut cx = r.min.x + 26.0;
        for (text, tone) in &chips {
            let cr = style::paint_chip(&p, cx, r.center().y, text, *tone);
            cx = cr.max.x + style::CHIP_GAP;
        }
        cx = cx.max(r.max.x + 6.0);
        // Durable sessions that run on without a block.
        let free = crate::sesswatch::free_count(&self.remote.watch.free);
        let mut free_clicked = None;
        if free > 0 {
            let text = Text::data(free.to_string());
            let w = style::chip_width_icon(&p, &text);
            let cr = style::paint_chip_right_icon(
                &p,
                cx + w,
                bar.center().y,
                "infinity",
                &text,
                if crate::sesswatch::root_among(&self.remote.watch.free) {
                    Tone::Warn
                } else {
                    Tone::Neutral
                },
            );
            let hit = Rect::from_min_max(pos2(cr.min.x, bar.min.y), pos2(cr.max.x, bar.max.y));
            let resp = ui
                .interact(
                    hit,
                    Id::unique(("status-free-sessions", self.win.id.0)),
                    Sense::CLICK,
                )
                .on_hover_t(crate::sesswatch::chip_tip(&self.remote.watch.free));
            if resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                p.rect_filled(cr, style::RADIUS, egui::Color32::from_white_alpha(28));
            }
            if resp.clicked() {
                free_clicked = Some(cr);
            }
            cx = cr.max.x + 6.0;
        }
        // Multiexec of the active tab: count, "Paste to all", "End".
        cx = self.paint_multiexec_status(ui, &p, bar, cx);
        // Right side: shell of the focused block and the global zoom.
        let mut right = bar.max.x - 6.0;
        let mut right_chips: Vec<(&str, Text, bool)> = Vec::new();
        if let Some(v) = self.focused_view().filter(|v| !v.profile_name.is_empty()) {
            // The name of the shell profile: data (from the configuration), shown as it is.
            right_chips.push(("terminal", Text::data(v.profile_name.clone()), false));
        }
        let zoom = (self.zoom * 100.0).round() as i32;
        if zoom != 100 {
            right_chips.push(("magnifying-glass", t::statusbar::zoom(zoom), true));
        }
        let mut zoom_reset = false;
        for (icon, text, is_zoom) in right_chips.iter().rev() {
            if right - style::chip_width_icon(&p, text) < cx + 8.0 {
                break;
            }
            let cr =
                style::paint_chip_right_icon(&p, right, bar.center().y, icon, text, Tone::Neutral);
            right = cr.min.x - style::CHIP_GAP;
            if *is_zoom {
                // The global zoom chip: a click sets the zoom back to 100 %.
                let hit = Rect::from_min_max(pos2(cr.min.x, bar.min.y), pos2(cr.max.x, bar.max.y));
                let resp = ui
                    .interact(
                        hit,
                        Id::unique(("status-zoom", self.win.id.0)),
                        Sense::CLICK,
                    )
                    .on_hover_t(t::statusbar::zoom_tip());
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    p.rect_filled(cr, style::RADIUS, egui::Color32::from_white_alpha(28));
                }
                zoom_reset |= resp.clicked();
            }
        }
        if let Some(chip) = free_clicked {
            self.click_free_sessions(chip);
        }
        if zoom_reset {
            self.set_global_zoom(1.0);
        }
        if resp.clicked() {
            if self.win.status_popup {
                self.close_status_popup();
            } else {
                self.open_status_popup();
            }
        }
        self.win.status_button = Some(r);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connview::{Link, Target};
    use tangram_i18n::Lang;

    /// The chips as (German text, tone).
    fn de(chips: Vec<(Text, Tone)>) -> Vec<(String, Tone)> {
        chips
            .into_iter()
            .map(|(t, tone)| (t.resolve_in(Lang::De), tone))
            .collect()
    }
    use tangram_ssh::ConnectionKey;

    fn row(name: &str, live: bool, ssh: bool) -> OpenRow {
        OpenRow {
            target: if ssh {
                Target::Ssh {
                    name: name.into(),
                    key: Some(ConnectionKey::new(name, "u", "h", 22)),
                }
            } else {
                Target::Wsl(name.into())
            },
            title: name.into(),
            detail: String::new(),
            status: tangram_i18n::Text::data(String::new()),
            link: if live { Link::Up } else { Link::Down },
            live,
            blocks: 1,
            ended: 0,
            since: None,
            children: Vec::new(),
            helper: None,
            views: 0,
            background: Default::default(),
        }
    }

    #[test]
    fn connecting_is_yellow_never_green() {
        let mut connecting = row("a", true, true);
        connecting.link = Link::Busy;
        let chips = de(connection_chips(&[connecting.clone()]));
        assert_eq!(chips, vec![("1 verbindet …".to_owned(), Tone::Warn)]);
        let up = row("b", true, true);
        let chips = de(connection_chips(&[up, connecting]));
        assert_eq!(
            chips,
            vec![
                ("1 Verbindung".to_owned(), Tone::Ok),
                ("1 verbindet …".to_owned(), Tone::Warn)
            ]
        );
        assert_eq!(
            de(connection_chips(&[])),
            vec![("Keine Verbindung".to_owned(), Tone::Neutral)]
        );
    }

    #[test]
    fn tooltip_explains_the_counts() {
        let mut busy = row("a", true, true);
        busy.link = Link::Busy;
        let down = row("b", false, true);
        let tip = tooltip(&[row("c", true, true), busy, down]);
        let t = tip.resolve_in(Lang::De);
        assert!(t.contains("1 bestehende"), "{t}");
        assert!(t.contains("1 werden gerade aufgebaut"), "{t}");
        assert!(t.contains("Getrennt: 1"), "{t}");
        let t = tip.resolve_in(Lang::En);
        assert!(t.contains("green: 1 established"), "{t}");
        assert!(t.contains("Yellow: 1 being established"), "{t}");
        assert!(t.contains("Disconnected: 1"), "{t}");
    }

    #[test]
    fn summary_counts() {
        let s = |n, lang| summary(n).resolve_in(lang);
        assert_eq!(s(0, Lang::De), "Keine Verbindung");
        assert_eq!(s(1, Lang::De), "1 Verbindung");
        assert_eq!(s(3, Lang::De), "3 Verbindungen");
        assert_eq!(s(0, Lang::En), "No connection");
        assert_eq!(s(1, Lang::En), "1 connection");
        assert_eq!(s(3, Lang::En), "3 connections");
        assert_eq!(s(3, Lang::Pseudo), "[[3 connections]]");
    }
}
