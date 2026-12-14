//! Full screen of an RDP block: the connected block alone, borderless on the
//! monitor of its window, without tabs, header, sidebar and status bar.
//!
//! # How
//!
//! The window that shows the block goes into full screen (`ViewportCommand::Fullscreen`, the monitor the window
//! lies on) and draws only the block over its whole area for as long as it lasts (`window.rs`). Block focus, the
//! key capture (`rdpkeys.rs`, the keyboard hook) and the dialogs of the session stay bound to this window, so
//! they work unchanged. The block measures its size from its body as always: the session gets the monitor's
//! size through Display Control, and the block's size again afterwards.
//!
//! # Way back
//!
//! - The shortcut `block:rdp-fullscreen` (default Ctrl+Alt+Pause, routed to Tangram in the session), also on the
//!   way in, together with the entry "Vollbild" of the block menu.
//! - A bar at the top edge: the pointer rests at the edge for [`SHOW_DELAY`] (so the top edge of the session
//!   stays usable), then the bar shows the connection's name and "Vollbild verlassen" / "Trennen"; it goes
//!   when the pointer leaves it. While it shows it is an overlay: the mouse there does not reach the session.
//! - It ends by itself when the session ends or is disconnected, when the block loses the focus of its tab, is
//!   closed or moved away, when the settings tab is shown, and when the system takes the window out of full
//!   screen. Nothing of it is saved.

use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, Id, Pos2, Rect, Sense, Stroke, StrokeKind, pos2, vec2};
use tangram_i18n::{Text, t};
use tangram_i18n_egui::{PainterText, ResponseText};
use tangram_layout::BlockId;

use crate::app::TangramApp;
use crate::rdp::RdpBlock;
use crate::style;
use crate::view::ui;

/// Action ID of the shortcut.
pub(crate) const ACTION: &str = "block:rdp-fullscreen";
/// Height of the strip at the top edge that brings the bar, in points.
pub(crate) const EDGE: f32 = 3.0;
/// How long the pointer rests at the top edge before the bar shows.
pub(crate) const SHOW_DELAY: Duration = Duration::from_millis(350);
const BAR_H: f32 = 34.0;
const BAR_MAX_W: f32 = 560.0;
/// Space kept free left and right of the bar on narrow screens.
const BAR_SIDE: f32 = 16.0;
/// The bar stays while the pointer is this close to it.
const KEEP: f32 = 6.0;
const BUTTON_H: f32 = 24.0;

/// Enter or leave the full screen (run at the start of the window's next frame).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FullCmd {
    Enter(BlockId),
    Leave,
}

/// The full screen of a window's RDP block.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RdpFull {
    pub block: BlockId,
    /// The window was in full screen already (`window:fullscreen`): it stays so afterwards.
    pub was_full: bool,
    /// The window has been seen in full screen since (afterwards leaving it from outside ends this).
    pub seen_full: bool,
    pub bar: Bar,
}

/// The bar at the top edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Bar {
    #[default]
    Hidden,
    /// The pointer reached the top edge at this time.
    Waiting(Instant),
    Shown,
}

impl Bar {
    /// The next state for the pointer at `pos` (`None`: not over the window). `edge`: the strip that brings
    /// the bar; `bar`: where it shows. Returns when to look again (the rest of the delay).
    pub(crate) fn step(
        &mut self,
        pos: Option<Pos2>,
        edge: Rect,
        bar: Rect,
        now: Instant,
    ) -> Option<Duration> {
        let at_edge = pos.is_some_and(|p| edge.contains(p));
        let on_bar = pos.is_some_and(|p| bar.expand(KEEP).contains(p));
        match *self {
            Self::Shown if at_edge || on_bar => None,
            Self::Shown | Self::Hidden | Self::Waiting(_) if !at_edge => {
                *self = Self::Hidden;
                None
            }
            Self::Hidden => {
                *self = Self::Waiting(now);
                Some(SHOW_DELAY)
            }
            Self::Waiting(since) => {
                match SHOW_DELAY.checked_sub(now.saturating_duration_since(since)) {
                    Some(rest) if !rest.is_zero() => Some(rest),
                    _ => {
                        *self = Self::Shown;
                        None
                    }
                }
            }
            Self::Shown => None,
        }
    }
}

/// Whether the full screen of `block` goes on: the block is the focused one of the shown tab (not the settings
/// tab) and its session is connected.
pub(crate) fn keeps(
    focused: Option<BlockId>,
    block: BlockId,
    connected: bool,
    settings_tab: bool,
) -> bool {
    focused == Some(block) && connected && !settings_tab
}

/// Whether the system took the window out of full screen (it was seen in full screen and is not any more).
pub(crate) fn left_from_outside(seen_full: bool, fullscreen: Option<bool>) -> bool {
    seen_full && fullscreen == Some(false)
}

/// The strip at the top edge that brings the bar.
pub(crate) fn edge_rect(full: Rect) -> Rect {
    Rect::from_min_max(full.min, pos2(full.max.x, full.min.y + EDGE))
}

/// Where the bar shows: centred at the top edge, on whole points.
pub(crate) fn bar_rect(full: Rect) -> Rect {
    let w = (full.width() - 2.0 * BAR_SIDE)
        .clamp(0.0, BAR_MAX_W)
        .round();
    let x = (full.center().x - w / 2.0).round();
    Rect::from_min_size(pos2(x, full.min.y), vec2(w, BAR_H))
}

/// What a click on the bar asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BarAct {
    Leave,
    Disconnect,
}

impl TangramApp {
    /// Full screen of block `id` on, or off if it is on (shortcut, block menu).
    pub(crate) fn rdp_full_toggle(&mut self, id: BlockId) {
        self.win.rdp_full_cmd = Some(if self.win.rdp_full.is_some() {
            FullCmd::Leave
        } else {
            FullCmd::Enter(id)
        });
    }

    /// Whether the full screen of `id` may start or go on in this window.
    fn rdp_full_allowed(&self, id: BlockId) -> bool {
        keeps(
            self.focused(),
            id,
            self.rdp.blocks.get(&id).is_some_and(RdpBlock::connected),
            self.settings_tab_active(),
        )
    }

    /// Start of the window frame: runs a waiting command, ends a full screen that no longer holds. Returns the
    /// block shown in full screen.
    pub(crate) fn rdp_full_frame(&mut self, ctx: &egui::Context) -> Option<BlockId> {
        let fullscreen = ctx.input(|i| i.viewport().fullscreen);
        match self.win.rdp_full_cmd.take() {
            Some(FullCmd::Enter(id))
                if self.win.rdp_full.is_none() && self.rdp_full_allowed(id) =>
            {
                let was_full = fullscreen.unwrap_or(false);
                if !was_full {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(true));
                }
                crate::rdptrace::rdp_trace!("full screen on (block {})", id.0);
                self.win.rdp_full = Some(RdpFull {
                    block: id,
                    was_full,
                    seen_full: was_full,
                    bar: Bar::Hidden,
                });
                ctx.request_repaint_of(egui::ViewportId::ROOT);
            }
            Some(FullCmd::Leave) => self.rdp_full_end(ctx, true),
            _ => {}
        }
        let f = self.win.rdp_full.as_mut()?;
        if fullscreen == Some(true) {
            f.seen_full = true;
        }
        let block = f.block;
        if left_from_outside(f.seen_full, fullscreen) {
            self.rdp_full_end(ctx, false);
            return None;
        }
        if !self.rdp_full_allowed(block) {
            self.rdp_full_end(ctx, true);
            return None;
        }
        Some(block)
    }

    /// Ends the full screen; `restore`: take the window out of full screen (unless it was in it before).
    fn rdp_full_end(&mut self, ctx: &egui::Context, restore: bool) {
        if let Some(f) = self.win.rdp_full.take() {
            crate::rdptrace::rdp_trace!("full screen off (block {})", f.block.0);
            if restore && !f.was_full {
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
            }
            ctx.request_repaint_of(egui::ViewportId::ROOT);
        }
    }

    /// The bar at the top edge of the full screen (`full`: the window's area). Pushes its rectangle to
    /// `overlays` while it shows; returns when to draw again (the delay before it shows).
    pub(crate) fn paint_rdp_full_bar(
        &mut self,
        ui: &egui::Ui,
        full: Rect,
        now: Instant,
        overlays: &mut Vec<Rect>,
    ) -> Option<Duration> {
        let pos = ui.ctx().input(|i| i.pointer.hover_pos());
        let bar = bar_rect(full);
        let f = self.win.rdp_full.as_mut()?;
        let block = f.block;
        let before = f.bar;
        let wait = f.bar.step(pos, edge_rect(full), bar, now);
        if std::mem::discriminant(&before) != std::mem::discriminant(&f.bar) {
            crate::rdptrace::rdp_trace!("full screen bar {:?} (pointer {:?})", f.bar, pos);
        }
        if f.bar != Bar::Shown || bar.width() < 2.0 * BUTTON_H {
            return wait;
        }
        overlays.push(bar);
        let name = self
            .rdp
            .blocks
            .get(&block)
            .map(|b| b.connection.clone())
            .unwrap_or_default();
        let keys = self
            .config
            .keymap
            .bindings_for(ACTION)
            .first()
            .map(tangram_config::Chord::label);
        if let Some(act) = paint_bar(ui, bar, block, &name, keys) {
            if act == BarAct::Disconnect {
                self.rdp_disconnect(block);
            }
            self.win.rdp_full_cmd = Some(FullCmd::Leave);
            ui.ctx().request_repaint_of(egui::ViewportId::ROOT);
        }
        wait
    }
}

/// Draws the bar; returns the button clicked.
fn paint_bar(
    ui: &egui::Ui,
    bar: Rect,
    block: BlockId,
    name: &str,
    keys: Option<Text>,
) -> Option<BarAct> {
    let p = ui.painter_at(bar);
    p.rect_filled(bar, style::round_bottom(style::RADIUS), ui::PANEL.c());
    p.rect_stroke(
        bar,
        style::round_bottom(style::RADIUS),
        Stroke::new(1.0, ui::PANEL_BORDER.c()),
        StrokeKind::Inside,
    );
    let leave_tip = match keys {
        Some(k) => t::rdp::full_leave_tip(k),
        None => t::rdp::full_leave_tip_plain(),
    };
    let buttons = [
        (
            BarAct::Disconnect,
            "link-slash",
            t::rdp::full_disconnect(),
            t::rdp::full_disconnect_tip(),
        ),
        (BarAct::Leave, "compress", t::rdp::full_leave(), leave_tip),
    ];
    let mut hit = None;
    let mut right = bar.max.x - 6.0;
    let y = bar.center().y - BUTTON_H / 2.0;
    for (act, icon, label, tip) in buttons {
        let w = ui::button_width(&p, &label) + 18.0;
        if right - w < bar.min.x + 40.0 {
            break;
        }
        let r = Rect::from_min_size(pos2(right - w, y), vec2(w, BUTTON_H));
        right = r.min.x - 6.0;
        let resp = ui
            .interact(
                r,
                Id::unique(("rdp-full-bar", block.0, act as u8)),
                Sense::CLICK,
            )
            .on_hover_t(&tip);
        let fill = if resp.hovered() {
            ui::BTN_HOVER.c()
        } else {
            ui::BTN.c()
        };
        p.rect_filled(r, style::round(style::RADIUS_SM), fill);
        crate::icons::paint(
            &p,
            icon,
            pos2(r.min.x + 14.0, r.center().y),
            12.0,
            ui::TEXT.c(),
        );
        p.text_t(
            pos2(r.min.x + 26.0, r.center().y),
            Align2::LEFT_CENTER,
            &label,
            ui::font(13.0),
            ui::TEXT.c(),
        );
        if resp.clicked() {
            hit = Some(act);
        }
    }
    // The connection's name on the left, cut where the buttons begin.
    let left = bar.min.x + 10.0;
    crate::icons::paint(
        &p,
        "desktop",
        pos2(left + 7.0, bar.center().y),
        12.0,
        ui::DIM.c(),
    );
    let name_rect = Rect::from_min_max(pos2(left + 20.0, bar.min.y), pos2(right, bar.max.y));
    if name_rect.width() > 8.0 {
        p.with_clip_rect(name_rect).text_t(
            pos2(name_rect.min.x, bar.center().y),
            Align2::LEFT_CENTER,
            Text::data(name.to_owned()),
            ui::font(13.0),
            ui::STRONG.c(),
        );
    }
    hit
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full() -> Rect {
        Rect::from_min_size(Pos2::ZERO, vec2(1920.0, 1080.0))
    }

    #[test]
    fn the_bar_shows_only_after_resting_at_the_top_edge() {
        let (edge, bar) = (edge_rect(full()), bar_rect(full()));
        let t0 = Instant::now();
        let mut b = Bar::default();
        // Over the session: nothing.
        assert_eq!(b.step(Some(pos2(900.0, 200.0)), edge, bar, t0), None);
        assert_eq!(b, Bar::Hidden);
        // At the edge: wait first, the top of the session stays usable.
        assert_eq!(
            b.step(Some(pos2(100.0, 1.0)), edge, bar, t0),
            Some(SHOW_DELAY)
        );
        let half = t0 + SHOW_DELAY / 2;
        assert_eq!(
            b.step(Some(pos2(120.0, 0.0)), edge, bar, half),
            Some(SHOW_DELAY / 2)
        );
        assert_eq!(b, Bar::Waiting(t0));
        // Leaving the edge before the delay cancels.
        assert_eq!(b.step(Some(pos2(120.0, 40.0)), edge, bar, half), None);
        assert_eq!(b, Bar::Hidden);
        // Resting long enough shows it.
        b.step(Some(pos2(960.0, 0.0)), edge, bar, t0);
        assert_eq!(
            b.step(Some(pos2(960.0, 0.0)), edge, bar, t0 + SHOW_DELAY),
            None
        );
        assert_eq!(b, Bar::Shown);
    }

    #[test]
    fn the_bar_stays_while_the_pointer_is_on_it_and_goes_when_it_leaves() {
        let (edge, bar) = (edge_rect(full()), bar_rect(full()));
        let now = Instant::now();
        let mut b = Bar::Shown;
        // Down onto its buttons, below the edge strip.
        b.step(Some(pos2(960.0, 30.0)), edge, bar, now);
        assert_eq!(b, Bar::Shown);
        // Just beside it still counts.
        b.step(Some(pos2(bar.max.x + KEEP - 1.0, 20.0)), edge, bar, now);
        assert_eq!(b, Bar::Shown);
        // Away from it: gone at once.
        b.step(Some(pos2(960.0, 300.0)), edge, bar, now);
        assert_eq!(b, Bar::Hidden);
        // The pointer leaves the window: gone too.
        let mut b = Bar::Shown;
        b.step(None, edge, bar, now);
        assert_eq!(b, Bar::Hidden);
        let mut b = Bar::Waiting(now);
        b.step(None, edge, bar, now);
        assert_eq!(b, Bar::Hidden);
    }

    #[test]
    fn the_bar_is_centred_at_the_top_and_fits_narrow_screens() {
        let bar = bar_rect(full());
        assert_eq!(bar.min.y, 0.0);
        assert_eq!(bar.height(), BAR_H);
        assert_eq!(bar.width(), BAR_MAX_W);
        assert_eq!(bar.center().x, 960.0);
        let narrow = Rect::from_min_size(pos2(-1280.0, 0.0), vec2(400.0, 300.0));
        let bar = bar_rect(narrow);
        assert_eq!(bar.width(), 400.0 - 2.0 * BAR_SIDE);
        assert!(narrow.contains_rect(bar));
        assert_eq!(edge_rect(narrow).height(), EDGE);
    }

    #[test]
    fn full_screen_holds_only_for_the_focused_connected_block() {
        let (a, b) = (BlockId(1), BlockId(2));
        assert!(keeps(Some(a), a, true, false));
        // The session ended or was disconnected.
        assert!(!keeps(Some(a), a, false, false));
        // Another block got the focus (navigation, new block, other tab), or the block is gone.
        assert!(!keeps(Some(b), a, true, false));
        assert!(!keeps(None, a, true, false));
        // The settings tab came to the front.
        assert!(!keeps(Some(a), a, true, true));
    }

    #[test]
    fn leaving_full_screen_from_outside_counts_only_after_it_was_seen() {
        // Just asked for: the window does not report full screen yet.
        assert!(!left_from_outside(false, Some(false)));
        assert!(!left_from_outside(true, Some(true)));
        assert!(!left_from_outside(true, None));
        assert!(left_from_outside(true, Some(false)));
    }
}
