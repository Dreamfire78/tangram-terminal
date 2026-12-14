//! Drawing the tiled blocks: geometry, dividers, headers with buttons, terminal bodies, block
//! numbers and the header icons.

use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align2, Color32, CursorIcon, FontFamily, FontId, Id, Pos2, Rect, Sense, Stroke,
    StrokeKind, Vec2, pos2, vec2,
};
use tangram_layout::{BlockId, DEFAULT_ZOOM_PERCENT, Direction, Size};

use crate::app::{
    ACCENT, BLINK_INTERVAL, BLINK_TIMEOUT, BUTTON_BG, BUTTON_HOVER, DIM_TEXT, GAP, HEADER_BG,
    HEADER_BG_FOCUSED, HEADER_H, HEADER_TEXT, PAD, TangramApp, from_layout, to_layout,
};
use crate::block::LinkState;
use crate::palette::{AppColor, Tok};
use crate::render::{self, CursorStyle, Metrics};
use crate::style::{self, Tone};
use crate::tabbar::{CaptionButton, paint_caption_icon};
use crate::timing;
use tangram_i18n::{Text, t};
use tangram_i18n_egui::{PainterText, ResponseText};

pub(crate) const LINK_UP: Tok = Tok(AppColor::ConnUp);
pub(crate) const LINK_BUSY: Tok = Tok(AppColor::ConnBusy);
pub(crate) const LINK_DOWN: Tok = Tok(AppColor::ConnDown);
/// Brightness of the blocks behind a magnified block (1.0 = unchanged).
/// Darkening behind a magnified block (its opacity also sets the brightness of the blur).
const MAGNIFY_DIM: Tok = Tok(AppColor::MagnifyDim);

/// Brightness of the blurred blocks behind a magnified one: 1 - opacity of `magnify_dim`.
fn magnify_brightness() -> f32 {
    1.0 - f32::from(MAGNIFY_DIM.c().a()) / 255.0
}

/// Something the user clicked in a block header (applied after drawing).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum HeaderCmd {
    Split(BlockId, Direction),
    Close(BlockId),
    Magnify(BlockId),
    Restart(BlockId),
    /// The header was dragged: start moving the block (pointer position).
    StartDrag(BlockId, Pos2),
    /// The connection button of an SSH block (opens its menu below this button).
    ConnMenu(BlockId, Rect),
    /// Detach the block into its own window.
    Detach(BlockId),
    /// Dock the detached block back into a tab.
    Dock(BlockId),
    /// Minimize the slim window of a detached block (it has no title bar of its own).
    Minimize,
    /// Maximize the slim window of a detached block, or restore it when it is maximized.
    ToggleMaximize,
    /// The block menu button ("☰" after the number; opens the menu below this button).
    BlockMenu(BlockId, Rect),
    /// "Back" of a view block (to the folder, previous folder).
    Back(BlockId),
    /// The switch of a view block ("Bearbeiten"): entry of its menu.
    ViewItem(BlockId, u32),
    /// The chip "Multi": exclude the terminal from Multiexec or take it back in.
    Multiexec(BlockId),
    /// A click on the chip "connected" or "durable": the menu of that chip below it.
    ChipMenu(BlockId, Rect, ChipMenu),
    /// A click on the chip "+N" (chips that did not fit): the list of the hidden chips below it.
    OverflowMenu(BlockId, Rect),
}

/// What a click on a chip does (in the header and in the list of the hidden chips).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChipClick {
    /// The link chip: its menu (disconnect / reconnect).
    Link,
    /// The chip "durable": its menu.
    Durable,
    /// The user chip: the user list.
    User,
    /// The chip "Multi": exclude the terminal or take it back in.
    Multi,
}

/// A chip that did not fit into the header (shown by the tooltip and the list of "+N").
#[derive(Debug, Clone)]
pub(crate) struct HiddenChip {
    pub text: Text,
    pub tone: Tone,
    pub click: Option<ChipClick>,
}

/// Where the header leaves the hidden chips of block `id` for the click on "+N".
pub(crate) fn hidden_key(id: BlockId) -> Id {
    Id::unique(("hdr-hidden", id))
}

/// The rows of the list that "+N" opens: every hidden chip as a row; clickable chips (menus,
/// user, Multi) are entries that do what the chip does in the header, the others headings.
pub(crate) fn overflow_rows(id: BlockId, hidden: &[HiddenChip]) -> Vec<crate::menu::MenuRow> {
    use crate::menu::{MenuCmd, MenuRow};
    hidden
        .iter()
        .map(|h| match h.click {
            Some(click) => MenuRow {
                label: Some(h.text.clone()),
                icon: "",
                shortcut: String::new(),
                cmd: Some(MenuCmd::ChipClick(id, click)),
            },
            None => MenuRow::heading(h.text.clone()),
        })
        .collect()
}

impl TangramApp {
    /// Opens the menu of a chip ("connected", "durable") below `button`.
    pub(crate) fn open_chip_menu(&mut self, id: BlockId, button: Rect, kind: ChipMenu) {
        if let Some(t) = self.tab_mut() {
            let _ = t.focus(id);
        }
        let rows = match kind {
            ChipMenu::Link => self.link_chip_rows(id),
            ChipMenu::Durable => self.durable_chip_rows(id),
        };
        if !rows.is_empty() {
            self.win.menu = Some(crate::menu::Menu::new(&rows));
            self.win.menu_block = Some((id, button));
            self.win.menu_rows = rows;
        }
    }

    /// A chip was chosen in the list of the hidden chips: the same as a click on it in the header.
    pub(crate) fn click_chip(&mut self, id: BlockId, click: ChipClick) {
        let anchor = self
            .win
            .overflow_anchor
            .unwrap_or_else(|| Rect::from_min_size(Pos2::ZERO, Vec2::ZERO));
        match click {
            ChipClick::Link => self.open_chip_menu(id, anchor, ChipMenu::Link),
            ChipClick::Durable => self.open_chip_menu(id, anchor, ChipMenu::Durable),
            ChipClick::User => self.view_menu_item(id, crate::run_as_ui::ITEM_RUN_AS),
            ChipClick::Multi => self.toggle_multiexec_block(id),
        }
    }
}

/// How many of `widths` (chips, left to right) fit into `avail` points: the last `visible` ones
/// stay (the right ones are the status, they win), the others are hidden. `extra_hidden` chips
/// are hidden anyway (the "Multi" chip that found no room); `more_w(n)` is the width of the
/// chip "+n". When something is hidden, that chip needs room, too (left of the visible ones).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ChipFit {
    pub visible: usize,
    pub show_more: bool,
}

pub(crate) fn chip_fit(
    widths: &[f32],
    avail: f32,
    gap: f32,
    extra_hidden: usize,
    more_w: impl Fn(usize) -> f32,
) -> ChipFit {
    let n = widths.len();
    for visible in (0..=n).rev() {
        let hidden = n - visible + extra_hidden;
        let shown: f32 = widths[n - visible..].iter().sum();
        let needed = if hidden == 0 {
            shown + gap * visible.saturating_sub(1) as f32
        } else {
            shown + gap * visible as f32 + more_w(hidden)
        };
        if needed <= avail {
            return ChipFit {
                visible,
                show_more: hidden > 0,
            };
        }
    }
    // Not even "+N" fits: nothing is shown.
    ChipFit {
        visible: 0,
        show_more: false,
    }
}

/// The chips of a terminal block that open a menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChipMenu {
    /// The link state ("connected", "disconnected", "connecting"): disconnect / reconnect.
    Link,
    /// "durable": turn the durable session off.
    Durable,
}

/// Geometry of a block this frame.
#[derive(Debug, Clone, Copy)]
pub(crate) struct BlockGeom {
    pub id: BlockId,
    pub rect: Rect,
    pub header: Rect,
    pub body: Rect,
    /// Top-left of the cell grid, snapped to physical pixels.
    pub origin: Pos2,
    /// Cell metrics of this block (global zoom times block zoom).
    pub m: Metrics,
    /// The block is magnified (drawn over the blurred others).
    pub magnified: bool,
    /// The block fills the window without header, frame and rounded corners (RDP full screen, `rdpfull.rs`).
    pub full_screen: bool,
}

/// Rectangle of a magnified block: `size` (0.5..=1.0) of the block area, centred, snapped to
/// whole points.
pub(crate) fn magnified_rect(area: Rect, size: f32) -> Rect {
    let s = size.clamp(0.5, 1.0);
    let w = (area.width() * s).round();
    let h = (area.height() * s).round();
    let min = pos2(
        (area.center().x - w / 2.0).round(),
        (area.center().y - h / 2.0).round(),
    );
    Rect::from_min_size(min, vec2(w, h))
}

/// Whether terminals keep their size this frame: while the window is minimized (or reports an
/// empty inner area, as on the way to minimized) the layout is degenerate, and resizing the
/// terminals to it would make ConPTY rewrap and lose the visible text. An unknown inner
/// area (egui reports none without a window position, e.g. on Wayland) resizes as usual.
fn keep_term_size(minimized: bool, screen: Option<Rect>) -> bool {
    minimized || screen.is_some_and(|r| r.width() < 1.0 || r.height() < 1.0)
}

impl TangramApp {
    /// Geometry of the blocks to draw (and to give input to): all blocks, or only the
    /// magnified one in its centred rectangle.
    pub(crate) fn geometry(&self, ctx: &egui::Context, area: Rect, ppp: f32) -> Vec<BlockGeom> {
        let Some(tab) = self.tab() else {
            return Vec::new();
        };
        let (rects, _) = tab.compute(to_layout(area), GAP);
        let size = self.config.settings.window.magnified_block_size as f32;
        let magnified = tab.magnified;
        rects
            .into_iter()
            .map(|(id, r)| {
                if magnified == Some(id) {
                    self.block_geom(ctx, id, magnified_rect(area, size), ppp, true)
                } else {
                    self.block_geom(ctx, id, from_layout(r), ppp, false)
                }
            })
            .collect()
    }

    /// Geometry of the blocks behind a magnified block (at their place in the layout); empty
    /// if nothing is magnified.
    pub(crate) fn backdrop_geometry(
        &self,
        ctx: &egui::Context,
        area: Rect,
        ppp: f32,
    ) -> Vec<BlockGeom> {
        let Some(tab) = self.tab() else {
            return Vec::new();
        };
        let Some(mag) = tab.magnified.filter(|id| tab.layout.contains(*id)) else {
            return Vec::new();
        };
        let (rects, _) = tab.layout.compute(to_layout(area), GAP);
        rects
            .into_iter()
            .filter(|(id, _)| *id != mag)
            .map(|(id, r)| self.block_geom(ctx, id, from_layout(r), ppp, false))
            .collect()
    }

    fn block_geom(
        &self,
        ctx: &egui::Context,
        id: BlockId,
        rect: Rect,
        ppp: f32,
        magnified: bool,
    ) -> BlockGeom {
        let header = Rect::from_min_max(rect.min, pos2(rect.max.x, rect.min.y + HEADER_H));
        let body = Rect::from_min_max(pos2(rect.min.x, header.max.y), rect.max);
        let inner = body.shrink(PAD);
        let origin = pos2(
            (inner.min.x * ppp).round() / ppp,
            (inner.min.y * ppp).round() / ppp,
        );
        let m = self.metrics_with(ctx, self.block_factor(id), self.block_font(id));
        BlockGeom {
            id,
            rect,
            header,
            body,
            origin,
            m,
            magnified,
            full_screen: false,
        }
    }

    /// Geometry of a block that fills `rect` alone, without a header (RDP full screen).
    pub(crate) fn full_screen_geom(
        &self,
        ctx: &egui::Context,
        id: BlockId,
        rect: Rect,
        ppp: f32,
    ) -> BlockGeom {
        let g = self.block_geom(ctx, id, rect, ppp, false);
        BlockGeom {
            header: Rect::from_min_max(rect.min, pos2(rect.max.x, rect.min.y)),
            body: rect,
            full_screen: true,
            ..g
        }
    }

    pub(crate) fn dividers(&mut self, ui: &egui::Ui, area: Rect, m: &Metrics) {
        let Some(tab) = self.tab() else {
            return;
        };
        let tab_id = tab.id;
        let (_, dividers) = tab.compute(to_layout(area), GAP);
        let min = Size::new(
            (8.0 * m.cell_w + 2.0 * PAD).max(60.0),
            HEADER_H + 2.0 * m.cell_h + 2.0 * PAD,
        );
        for d in dividers {
            let r = from_layout(d.rect).expand(2.0);
            let resp = ui.interact(
                r,
                Id::unique(("divider", tab_id, d.path.clone())),
                Sense::DRAG,
            );
            let icon = match d.axis {
                tangram_layout::Axis::Horizontal => CursorIcon::ResizeHorizontal,
                tangram_layout::Axis::Vertical => CursorIcon::ResizeVertical,
            };
            if resp.hovered() || resp.dragged() {
                ui.ctx().set_cursor_icon(icon);
            }
            if resp.dragged()
                && let Some(p) = ui.ctx().pointer_interact_pos()
                && let Some(t) = self.tab_mut()
            {
                let _ = t.drag_divider(
                    &d,
                    tangram_layout::Point::new(p.x, p.y),
                    to_layout(area),
                    GAP,
                    min,
                );
            }
        }
    }

    /// `text` with the first keyboard shortcut of `action` in parentheses (tooltips).
    pub(crate) fn with_shortcut(&self, text: Text, action: &str) -> Text {
        match self.config.keymap.bindings_for(action).first() {
            // The keys as configured (canonical names; shown per language).
            Some(c) => t::block::with_shortcut(c, text),
            None => text,
        }
    }

    /// Header with number, title and buttons.
    pub(crate) fn header(
        &self,
        ui: &egui::Ui,
        g: &BlockGeom,
        focused: bool,
        cmds: &mut Vec<HeaderCmd>,
    ) {
        let rect = g.header;
        let id = g.id;
        // Dragging the header moves the block (the buttons on top keep their clicks). Decided at
        // the end, when the buttons are laid out ([`header_drag_starts`]).
        let mut drag_from = None;
        if self.drag.is_none() && self.win.confirm.is_none() && !self.paste_ask_open() {
            let drag = ui.interact(rect, Id::unique(("hdr-drag", id)), Sense::DRAG);
            // Only after the pointer moved a few points with the button held: a plain click
            // must not start a drag (no edge strips, no preview). The drag starts at the press.
            if drag.dragged() {
                let press = ui.ctx().input(|i| i.pointer.press_origin());
                drag_from = drag_start_point(press, drag.interact_pointer_pos());
            }
        }
        // Clickable parts of the header (buttons, menu, chips).
        let mut button_rects: Vec<Rect> = Vec::new();
        let painter = ui.painter_at(rect);
        let header_bg = if focused {
            HEADER_BG_FOCUSED
        } else {
            HEADER_BG
        };
        painter.rect_filled(
            rect,
            style::round_top(style::RADIUS),
            crate::glass::bg(header_bg.c()),
        );
        // Thin line in the darkened accent between header and content, over the full width.
        let y = rect.max.y - 0.5;
        painter.line_segment(
            [pos2(rect.min.x, y), pos2(rect.max.x, y)],
            Stroke::new(1.0, Tok(AppColor::BlockHeaderLine)),
        );
        // A block without terminal shows a view (`view/`: connections, directory, ...).
        let view = self.blocks.get(&id);
        let content = self.view_header(id);
        if view.is_none() && content.is_none() {
            if let Some(p) = drag_from {
                cmds.push(HeaderCmd::StartDrag(id, p));
            }
            return;
        }
        let font = FontId::new(12.5, FontFamily::Proportional);

        let running = view.is_none_or(|v| v.is_running());
        let waiting = view
            .and_then(|v| v.connection())
            .and_then(|k| self.remote.states.get(&k))
            .is_some_and(|s| *s == tangram_ssh::ConnState::WaitingForInput);
        let link = view.and_then(|v| v.link_state(waiting));
        let title_text: String = match (view, &content) {
            (Some(v), _) => v.header_title().to_owned(),
            (None, Some(c)) => c.title.clone(),
            (None, None) => String::new(),
        };
        let can_back = content.as_ref().is_some_and(|c| c.can_back);
        let magnified = self.tab().is_some_and(|t| t.magnified == Some(id));
        let window_maximized = ui.ctx().input(|i| i.viewport().maximized.unwrap_or(false));
        // Alt+W closes only the shown tab of a file block with several: not this button's key.
        let close_tip = if self.has_several_file_tabs(id) {
            t::block::close()
        } else {
            self.with_shortcut(t::block::close(), "block:close")
        };
        let close = (Icon::Close, close_tip, HeaderCmd::Close(id));
        // A detached block has its window to itself: no magnify, no splitting.
        let detached = self.in_detached_window();
        let mut buttons: Vec<(Icon, Text, HeaderCmd)> = if detached {
            // Right to left: close, maximize / restore, minimize (like Windows), dock. The
            // window buttons look like the system's: they act on the window, not
            // inside the program like magnify.
            vec![
                close,
                (
                    if window_maximized {
                        Icon::WindowRestore
                    } else {
                        Icon::WindowMaximize
                    },
                    if window_maximized {
                        t::block::restore_window()
                    } else {
                        t::block::maximize_window()
                    },
                    HeaderCmd::ToggleMaximize,
                ),
                (
                    Icon::Minimize,
                    t::block::minimize_window(),
                    HeaderCmd::Minimize,
                ),
                (Icon::Dock, t::block::dock(), HeaderCmd::Dock(id)),
            ]
        } else {
            vec![
                close,
                (
                    if magnified {
                        Icon::Restore
                    } else {
                        Icon::Magnify
                    },
                    self.with_shortcut(
                        if magnified {
                            t::block::unmagnify()
                        } else {
                            t::block::magnify()
                        },
                        "block:magnify",
                    ),
                    HeaderCmd::Magnify(id),
                ),
                (Icon::Detach, t::block::undock(), HeaderCmd::Detach(id)),
                (
                    Icon::SplitDown,
                    self.with_shortcut(t::block::split_down(), "block:split-down"),
                    HeaderCmd::Split(id, Direction::Down),
                ),
                (
                    Icon::SplitRight,
                    self.with_shortcut(t::block::split_right(), "block:split-right"),
                    HeaderCmd::Split(id, Direction::Right),
                ),
            ]
        };
        if let Some(t) = self.view_toggle(id) {
            buttons.push((
                if t.on { Icon::Preview } else { Icon::Edit },
                t.tip,
                HeaderCmd::ViewItem(id, t.item),
            ));
        }
        if link.is_some() {
            // Placeholder rect; the real one is filled in when the button is laid out.
            buttons.push((
                Icon::Plug,
                t::block::connection_menu(),
                HeaderCmd::ConnMenu(id, Rect::NOTHING),
            ));
        }
        if !running {
            buttons.push((
                Icon::Restart,
                if link.is_some() {
                    t::block::reconnect()
                } else {
                    t::block::restart()
                },
                HeaderCmd::Restart(id),
            ));
        }

        // A right click anywhere on the header opens the block menu at the pointer. Added
        // before the buttons, so those (later widgets) stay on top.
        let header_resp = ui.interact(rect, Id::unique(("hdr-ctx", id)), Sense::CLICK);
        if header_resp.secondary_clicked()
            && self.has_block_menu(id)
            && let Some(at) = header_resp.interact_pointer_pos()
        {
            cmds.push(HeaderCmd::BlockMenu(
                id,
                Rect::from_min_size(at, Vec2::ZERO),
            ));
        }

        let size = HEADER_H - 6.0;
        let mut x = rect.max.x - 4.0;
        for (icon, tip, cmd) in buttons {
            let r = Rect::from_min_size(pos2(x - size, rect.min.y + 3.0), vec2(size, size));
            if r.min.x < rect.min.x + 40.0 {
                break; // block too narrow for more buttons
            }
            x -= size + 3.0;
            // Not focusable: Tab/Enter must reach the terminal, never a button.
            button_rects.push(r);
            let resp = ui
                .interact(r, Id::unique(("hdr-btn", id, icon)), Sense::CLICK)
                .on_hover_t(tip);
            if resp.hovered() {
                painter.rect_filled(r, style::round(style::RADIUS_SM), BUTTON_HOVER);
            } else if icon == Icon::Restart {
                painter.rect_filled(r, style::round(style::RADIUS_SM), BUTTON_BG);
            }
            paint_icon(&painter, r.shrink(4.0), icon, HEADER_TEXT.c());
            if resp.clicked() {
                cmds.push(match cmd {
                    HeaderCmd::ConnMenu(b, _) => HeaderCmd::ConnMenu(b, r),
                    c => c,
                });
            }
        }

        let number = self
            .tab()
            .and_then(|t| t.number_of(id))
            .map_or(String::new(), |n| n.to_string());
        // Chips: kind and status, right-aligned next to the buttons; the title is
        // clipped before them. Chips that do not fit are replaced by a chip "+N" (the status
        // chips on the right stay longest).
        // An admin block before its UAC prompt.
        let admin_status = view
            .and_then(|v| v.admin.as_ref())
            .and_then(|a| a.status_chip());
        let status = match link {
            _ if view.is_some_and(|v| v.net_ask.is_some()) => Some((t::block::asks(), Tone::Warn)),
            _ if admin_status.is_some() => admin_status,
            // A loaded block that connects after a click or Enter.
            _ if view.is_some_and(|v| v.connect_on_click) => {
                Some((t::saved::not_connected(), Tone::Neutral))
            }
            _ if view.is_some_and(|v| v.waiting_for_enter) => {
                Some((t::block::waits_for_enter(), Tone::Neutral))
            }
            _ if view.is_some_and(|v| v.error.is_some()) => {
                Some((t::block::start_failed_chip(), Tone::Err))
            }
            Some(LinkState::Disconnected) => Some((t::block::disconnected(), Tone::Err)),
            Some(LinkState::Waiting) => Some((t::block::waits_for_input(), Tone::Warn)),
            Some(LinkState::Connecting) => Some((t::block::connecting(), Tone::Warn)),
            Some(LinkState::Connected) => Some((t::block::connected(), Tone::Ok)),
            None if !running => Some((t::block::ended(), Tone::Neutral)),
            None => None,
        };
        let mut chips: Vec<(Text, Tone)> = Vec::new();
        if let Some(v) = view {
            chips.push((v.kind().label(), v.kind().tone()));
            // The shell runs as administrator: red, like no other chip.
            if v.admin.is_some() {
                chips.push(crate::admin::chip());
            }
        }
        // A view block (directory, files, system, processes) shows where it works, like a terminal.
        let location_index =
            content
                .as_ref()
                .and_then(|c| c.location.as_ref())
                .map(|(kind, name)| {
                    chips.push((kind.label(), kind.tone()));
                    (chips.len() - 1, name.clone())
                });
        // The shell runs as a durable session on the target.
        let durable_index = self.durable_chip(id).then(|| {
            chips.push((t::block::durable(), Tone::Ok));
            chips.len() - 1
        });
        if let Some(chip) = content.as_ref().and_then(|c| c.chip.clone()) {
            chips.push((chip.label, chip.tone));
        }
        // The user a remote block works as; a click opens the user list.
        let user_chip = self.run_as_chip(id);
        let user_index = user_chip.as_ref().map(|_| chips.len());
        if let Some((text, tone)) = &user_chip {
            chips.push((text.clone(), *tone));
        }
        // The link chip opens its menu for terminals that have one (SSH, WSL); the waiting state has none.
        let link_index = (matches!(
            link,
            Some(LinkState::Connected | LinkState::Disconnected | LinkState::Connecting)
        ) && status.is_some()
            && !self.link_chip_rows(id).is_empty())
        .then_some(chips.len());
        chips.extend(status);

        let min_title_x = rect.min.x + 90.0;
        let mut chip_right = x - 2.0;
        // Right end of the title when no other chip is placed.
        let mut title_right = x;
        // Multiexec: the chip "Multi" next to the buttons, placed first so that it stays when
        // the block is narrow; a click excludes the terminal or takes it back in.
        let mut multi_hidden: Option<HiddenChip> = None;
        if let Some(state) = self.multiexec_chip(id) {
            let mut text = state.text();
            let mut w = style::chip_width(&painter, &text);
            // Narrow block: a waiting chip falls back to the short "Multi" (muted; the tooltip says why).
            if chip_right - w < rect.min.x + 40.0 {
                text = t::multiexec::chip();
                w = style::chip_width(&painter, &text);
            }
            if chip_right - w >= rect.min.x + 40.0 {
                let left = chip_right - w;
                let chip = Rect::from_min_size(
                    pos2(left, rect.center().y - style::CHIP_H / 2.0),
                    vec2(w, style::CHIP_H),
                );
                crate::multiexec::paint_chip(&painter, chip, &text, state);
                let r = Rect::from_min_size(pos2(left, rect.min.y), vec2(w, rect.height()));
                button_rects.push(r);
                let resp = ui
                    .interact(r, Id::unique(("hdr-multi", id)), Sense::CLICK)
                    .on_hover_t(state.tip());
                if resp.hovered() && self.drag.is_none() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                if resp.clicked() {
                    cmds.push(HeaderCmd::Multiexec(id));
                }
                chip_right = left - style::CHIP_GAP;
                title_right = chip_right;
            } else {
                multi_hidden = Some(HiddenChip {
                    text,
                    tone: Tone::Neutral,
                    click: Some(ChipClick::Multi),
                });
            }
        }
        let switchable = content.is_some() || self.block_helper_key(id).is_some();
        let click_of = |i: usize| -> Option<ChipClick> {
            if durable_index == Some(i) {
                Some(ChipClick::Durable)
            } else if link_index == Some(i) {
                Some(ChipClick::Link)
            } else if switchable && user_index == Some(i) {
                Some(ChipClick::User)
            } else {
                None
            }
        };
        let widths: Vec<f32> = chips
            .iter()
            .map(|(text, _)| style::chip_width(&painter, text))
            .collect();
        let fit = chip_fit(
            &widths,
            chip_right - min_title_x,
            style::CHIP_GAP,
            usize::from(multi_hidden.is_some()),
            |n| style::chip_width(&painter, &t::block::more_chips(n)),
        );
        let first_visible = chips.len() - fit.visible;
        // "+N" stands at the right end of the chips (next to the buttons); the chips that fit
        // lie left of it.
        let mut more_left = None;
        if fit.show_more {
            let mut hidden: Vec<HiddenChip> = chips[..first_visible]
                .iter()
                .enumerate()
                .map(|(i, (text, tone))| HiddenChip {
                    text: text.clone(),
                    tone: *tone,
                    click: click_of(i),
                })
                .collect();
            hidden.extend(multi_hidden.take());
            let text = t::block::more_chips(hidden.len());
            let w = style::chip_width(&painter, &text);
            let left = chip_right - w;
            chip_right = left - style::CHIP_GAP;
            more_left = Some(left);
            style::paint_chip(&painter, left, rect.center().y, &text, Tone::Neutral);
            let r = Rect::from_min_size(pos2(left, rect.min.y), vec2(w, rect.height()));
            button_rects.push(r);
            let resp = ui.interact(r, Id::unique(("hdr-more", id)), Sense::CLICK);
            if resp.hovered() && self.drag.is_none() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                let chip = Rect::from_min_size(
                    pos2(left, rect.center().y - style::CHIP_H / 2.0),
                    vec2(w, style::CHIP_H),
                );
                painter.rect_filled(chip, style::RADIUS, Color32::from_white_alpha(28));
            }
            let resp = resp.on_hover_ui(|ui| {
                ui.horizontal(|ui| {
                    for h in &hidden {
                        style::chip_colored(ui, &h.text, style::chip_colors(h.tone));
                    }
                });
            });
            if resp.clicked() {
                ui.ctx().data_mut(|d| {
                    d.insert_temp(hidden_key(id), hidden);
                });
                cmds.push(HeaderCmd::OverflowMenu(id, r));
            }
        }
        let mut placed: Vec<(usize, f32)> = Vec::new();
        for i in (first_visible..chips.len()).rev() {
            chip_right -= widths[i];
            placed.push((i, chip_right));
            chip_right -= style::CHIP_GAP;
        }
        let leftmost = placed.last().map(|c| c.1).or(more_left);
        for &(i, left) in &placed {
            let (text, tone) = &chips[i];
            style::paint_chip(&painter, left, rect.center().y, text, *tone);
            // The location chip of a view block names the connection (hover only: the header
            // keeps dragging from it).
            if let Some((_, Some(name))) = &location_index
                && location_index.as_ref().is_some_and(|l| l.0 == i)
            {
                let w = style::chip_width(&painter, text);
                let r = Rect::from_min_size(pos2(left, rect.min.y), vec2(w, rect.height()));
                ui.interact(r, Id::unique(("hdr-loc", id)), Sense::hover())
                    .on_hover_t(Text::data(name.clone()));
            }
            // Clickable for remote views and SSH terminals (a new terminal block as the chosen user).
            let menu = match click_of(i) {
                Some(ChipClick::Durable) => Some(ChipMenu::Durable),
                Some(ChipClick::Link) => Some(ChipMenu::Link),
                _ => None,
            };
            if let Some(kind) = menu {
                let w = style::chip_width(&painter, text);
                let r = Rect::from_min_size(pos2(left, rect.min.y), vec2(w, rect.height()));
                button_rects.push(r);
                let resp = ui.interact(r, Id::unique(("hdr-chip", id, i)), Sense::CLICK);
                if resp.hovered() && self.drag.is_none() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    let chip = Rect::from_min_size(
                        pos2(left, rect.center().y - style::CHIP_H / 2.0),
                        vec2(w, style::CHIP_H),
                    );
                    painter.rect_filled(chip, style::RADIUS, Color32::from_white_alpha(28));
                }
                if resp.clicked() {
                    cmds.push(HeaderCmd::ChipMenu(id, r, kind));
                }
            }
            if click_of(i) == Some(ChipClick::User) {
                let w = style::chip_width(&painter, text);
                let r = Rect::from_min_size(pos2(left, rect.min.y), vec2(w, rect.height()));
                button_rects.push(r);
                let resp = ui
                    .interact(r, Id::unique(("hdr-user", id)), Sense::CLICK)
                    .on_hover_t(t::block::switch_user());
                if resp.hovered() && self.drag.is_none() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                if resp.clicked() {
                    cmds.push(HeaderCmd::ViewItem(id, crate::run_as_ui::ITEM_RUN_AS));
                }
            }
        }
        let chips_left = leftmost.map_or(title_right, |l| l - style::CHIP_GAP);
        let title_rect = Rect::from_min_max(rect.min, pos2(chips_left, rect.max.y));
        // The title only senses clicks for the tooltip and the double click of a detached block
        // (maximize / restore); pressing and moving drags the block (the header below senses
        // drags). A single click does nothing; a right click is handled above.
        let title_resp = ui
            .interact(title_rect, Id::unique(("hdr-title", id)), Sense::CLICK)
            .on_hover_t(Text::data(if view.is_some() {
                title_text.clone()
            } else {
                content
                    .as_ref()
                    .map_or_else(String::new, |c| c.tooltip.clone())
            }));
        // The title widget lies above the header one: it takes the right click there.
        if title_resp.secondary_clicked()
            && self.has_block_menu(id)
            && let Some(at) = title_resp.interact_pointer_pos()
        {
            cmds.push(HeaderCmd::BlockMenu(
                id,
                Rect::from_min_size(at, Vec2::ZERO),
            ));
        }
        if detached && title_resp.double_clicked() {
            cmds.push(HeaderCmd::ToggleMaximize);
        }
        let percent = self.block_percent(id);
        let title = if percent == DEFAULT_ZOOM_PERCENT {
            Text::data(title_text.clone())
        } else {
            t::block::title_zoom(percent, title_text.as_str())
        };
        let p = painter.with_clip_rect(title_rect);
        let num_galley = p.layout_no_wrap_t(Text::data(number), font.clone(), DIM_TEXT.c());
        let nx = rect.min.x + 8.0;
        let nw = num_galley.size().x;
        p.galley(
            pos2(nx, rect.center().y - num_galley.size().y / 2.0),
            num_galley,
            DIM_TEXT.c(),
        );
        let mut tx = nx + nw + 10.0;
        if self.has_block_menu(id) {
            // Menu button right after the number: opens the block menu below it.
            let r = Rect::from_min_size(pos2(tx - 4.0, rect.min.y + 3.0), vec2(size, size));
            button_rects.push(r);
            let resp = ui
                .interact(r, Id::unique(("hdr-menu", id)), Sense::CLICK)
                .on_hover_t(t::block::menu());
            if resp.hovered() {
                painter.rect_filled(r, style::round(style::RADIUS_SM), BUTTON_HOVER);
            }
            paint_icon(&painter, r.shrink(4.0), Icon::Menu, HEADER_TEXT.c());
            if resp.clicked() {
                cmds.push(HeaderCmd::BlockMenu(id, r));
            }
            tx += size + 2.0;
        }
        if can_back {
            // "Back" of a view block, in front of the title.
            let r = Rect::from_min_size(pos2(tx - 4.0, rect.min.y + 3.0), vec2(size, size));
            button_rects.push(r);
            let resp = ui
                .interact(r, Id::unique(("hdr-back", id)), Sense::CLICK)
                .on_hover_t(t::block::back());
            if resp.hovered() {
                painter.rect_filled(r, style::round(style::RADIUS_SM), BUTTON_HOVER);
            }
            paint_icon(&painter, r.shrink(4.0), Icon::Back, HEADER_TEXT.c());
            if resp.clicked() {
                cmds.push(HeaderCmd::Back(id));
            }
            tx += size + 2.0;
        }
        p.text_t(
            pos2(tx, rect.center().y),
            Align2::LEFT_CENTER,
            title,
            font,
            HEADER_TEXT.c(),
        );
        if let Some(p) = drag_from
            && header_drag_starts(detached, p, &button_rects)
        {
            cmds.push(HeaderCmd::StartDrag(id, p));
        }
    }

    /// Draws one block body; returns a time after which to repaint (resize, blink).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn body(
        &mut self,
        ui: &egui::Ui,
        g: &BlockGeom,
        m: &Metrics,
        ppp: f32,
        focused: bool,
        now: Instant,
        number: usize,
    ) -> Option<Duration> {
        let ctx = ui.ctx();
        let inner = g.body.shrink(PAD);
        let size = Self::term_size(m, ppp, inner.width(), inner.height());
        // The search bar or the shell picker has the keyboard: hollow cursor like unfocused.
        let overlay_keys = self
            .win
            .search
            .as_ref()
            .is_some_and(|s| s.focused && s.block == g.id)
            || self.win.picker.is_some();
        let focused = focused && !overlay_keys;
        // The scroll indicator moves below an open search bar.
        let indicator_y = if self.win.search.as_ref().is_some_and(|s| s.block == g.id) {
            40.0
        } else {
            4.0
        };
        let window_focused = self.win.focused;
        let blink_start = self.blink_start;
        let keep_size = keep_term_size(self.win.minimized, self.win.screen);
        let view = self.blocks.get_mut(&g.id)?;
        // A minimized window keeps the terminal size: shrinking it would make ConPTY rewrap
        // and drop the screen content.
        let mut wait = if keep_size {
            None
        } else {
            view.request_size(size)
        };
        if g.body
            .contains(ctx.pointer_hover_pos().unwrap_or(Pos2::ZERO))
        {
            // Decided at the end of the frame (`finish_cursor`): a menu over the block takes the pointer.
            self.win.text_cursor_wanted = true;
        }

        let painter = ui.painter_at(g.body);
        // An admin block before its UAC prompt (restored, or the prompt was declined): a click into it starts the
        // prompt (applied after painting, like Enter).
        let admin_waits = view.admin_needs_rights();
        // Likewise a loaded block that connects only after a click (`saved.rs`).
        let click_waits = admin_waits || view.connect_on_click;
        if click_waits
            && ui
                .interact(g.body, Id::unique(("admin-start", g.id)), Sense::click())
                .clicked()
        {
            view.admin_start = true;
        }
        let Some(term) = &view.term else {
            painter.rect_filled(
                g.body,
                style::round_bottom(style::RADIUS),
                crate::glass::bg(crate::palette::rgb(
                    self.config
                        .theme_for(view.style.theme.as_deref())
                        .background,
                )),
            );
            if let Some(ask) = &mut view.net_ask {
                ask.paint(ui, &painter, g.body, g.id, focused);
            }
            // An admin block before its UAC prompt is no error.
            if let Some(e) = &view.error {
                let color = if click_waits {
                    HEADER_TEXT.c()
                } else {
                    Tok(AppColor::ErrorText).c()
                };
                let galley = painter.layout_t(
                    e,
                    FontId::new(13.0, FontFamily::Proportional),
                    color,
                    inner.width().max(50.0),
                );
                painter.galley(inner.min, galley, color);
            }
            return wait;
        };
        let snap = term.snapshot();
        // A magnified terminal lets the blurred blocks behind it shine through a little. The
        // background of the scheme takes the window background opacity; cells with
        // their own background, text, selection and cursor stay opaque.
        let bg = if g.magnified {
            let a = self.config.settings.window.magnified_block_opacity as f32;
            render::c32(snap.background).gamma_multiply(a.clamp(0.0, 1.0))
        } else {
            render::c32(snap.background)
        };
        let bg = crate::glass::bg(bg);
        painter.rect_filled(g.body, style::round_bottom(style::RADIUS), bg);

        // Blinking: only while focused and for a while after the last input.
        let elapsed = now.saturating_duration_since(blink_start);
        let blink = focused && window_focused && snap.cursor.blinking && elapsed < BLINK_TIMEOUT;
        let on = !blink || (elapsed.as_millis() / BLINK_INTERVAL.as_millis()).is_multiple_of(2);
        if blink {
            let next =
                BLINK_INTERVAL.as_millis() - elapsed.as_millis() % BLINK_INTERVAL.as_millis();
            let next = Duration::from_millis(u64::try_from(next).unwrap_or(500));
            wait = Some(wait.map_or(next, |w| w.min(next)));
        }
        render::paint(
            &painter,
            g.origin,
            &snap,
            m,
            ppp,
            CursorStyle {
                focused: focused && window_focused,
                on,
            },
        );
        if snap.display_offset > 0 && !snap.history_pinned {
            // A number with an arrow: data.
            painter.text_t(
                pos2(g.body.max.x - 6.0, g.body.min.y + indicator_y),
                Align2::RIGHT_TOP,
                Text::data(format!("↑ {}", snap.display_offset)),
                FontId::new(12.0, FontFamily::Proportional),
                DIM_TEXT.c(),
            );
        }
        if focused && window_focused {
            // Output moved the cursor: restart blinking from "on" (only the block with the
            // keyboard focus; the other windows have a focused block too).
            let cur = Some((g.id, snap.cursor.line, snap.cursor.col));
            if cur != self.last_cursor {
                self.last_cursor = cur;
                self.blink_start = now;
            }
        }
        let view = self.blocks.get_mut(&g.id)?;
        view.cursor_line = snap.cursor.visible.then_some(snap.cursor.line);
        if !view.timing_logged && snap.cells.iter().any(|c| !c.is_blank()) {
            view.timing_logged = true;
            timing::log_first_output(number);
        }
        wait
    }

    /// Draws a block behind a magnified one: header and terminal content, no input and no
    /// side effects (the result is blurred anyway).
    fn paint_backdrop_block(&self, ui: &egui::Ui, g: &BlockGeom, ppp: f32) {
        let painter = ui.painter_at(g.rect);
        painter.rect_filled(g.header, style::round_top(style::RADIUS), HEADER_BG);
        let y = g.header.max.y - 0.5;
        painter.line_segment(
            [pos2(g.header.min.x, y), pos2(g.header.max.x, y)],
            Stroke::new(1.0, Tok(AppColor::BlockHeaderLine)),
        );
        let view = self.blocks.get(&g.id);
        let title = self.block_title(g.id);
        painter
            .with_clip_rect(g.header.shrink2(vec2(8.0, 0.0)))
            .text_t(
                pos2(g.header.min.x + 8.0, g.header.center().y),
                Align2::LEFT_CENTER,
                Text::data(title),
                FontId::new(12.5, FontFamily::Proportional),
                HEADER_TEXT.c(),
            );
        let body = ui.painter_at(g.body);
        match view.and_then(|v| v.term.as_ref()) {
            Some(term) => {
                let snap = term.snapshot();
                body.rect_filled(
                    g.body,
                    style::round_bottom(style::RADIUS),
                    render::c32(snap.background),
                );
                render::paint(
                    &body,
                    g.origin,
                    &snap,
                    &g.m,
                    ppp,
                    CursorStyle {
                        focused: false,
                        on: true,
                    },
                );
            }
            None => {
                body.rect_filled(
                    g.body,
                    style::round_bottom(style::RADIUS),
                    crate::palette::rgb(self.config.theme.background),
                );
            }
        }
    }

    /// The background of a magnified block: the other blocks of the tab, blurred
    /// and darkened by the GPU ([`crate::backdrop`]), and the shadow of the magnified block.
    /// Without a wgpu renderer the others are only darkened.
    pub(crate) fn paint_magnify_backdrop(
        &self,
        ui: &egui::Ui,
        area: Rect,
        behind: &[BlockGeom],
        magnified: &BlockGeom,
        ppp: f32,
    ) {
        let ctx = ui.ctx();
        let layer = ui.layer_id();
        let painter = ui.painter_at(area);
        let settings = &self.config.settings.window;
        // Where the blurred image goes: before the shapes of the other blocks.
        let slot = painter.add(egui::Shape::Noop);
        let next =
            |ctx: &egui::Context| ctx.graphics(|g| g.get(layer).map_or(0, |l| l.next_idx().0));
        let start = next(ctx);
        for g in behind {
            self.paint_backdrop_block(ui, g, ppp);
        }
        let end = next(ctx);
        let blur = crate::backdrop::plan(settings.magnified_block_blur as f32, ppp);
        let mut blurred = false;
        if self.backdrop.font_texture_size().is_some() {
            // Take the shapes out of the frame: they are drawn into the offscreen image only.
            let shapes: Vec<egui::epaint::ClippedShape> = ctx.graphics_mut(|g| {
                let list = g.entry(layer);
                let shapes = list
                    .all_entries()
                    .skip(start)
                    .take(end - start)
                    .cloned()
                    .collect();
                for i in start..end {
                    list.reset_shape(egui::layers::ShapeIdx(i));
                }
                shapes
            });
            let prims = ctx.tessellate(shapes, ppp);
            // Translucent window: the image under the magnified block is thinned so
            // that the opacities do not add up.
            let glass = crate::backdrop::Glass::new(
                crate::glass::opacity(),
                settings.magnified_block_opacity as f32,
                Rect::from_min_max(
                    (magnified.rect.min.to_vec2() * ppp).to_pos2(),
                    (magnified.rect.max.to_vec2() * ppp).to_pos2(),
                ),
                magnified.header.max.y * ppp,
                style::RADIUS * ppp,
            );
            if let Some(cb) = self.backdrop.callback(
                self.win.id.0,
                area,
                prims,
                blur,
                magnify_brightness(),
                glass,
            ) {
                painter.set(slot, egui::Shape::Callback(cb));
                blurred = true;
            }
        }
        if !blurred {
            painter.rect_filled(area, 0.0, MAGNIFY_DIM);
        }
        let shadow = egui::epaint::Shadow {
            offset: [0, 6],
            blur: 28,
            spread: 2,
            color: Tok(AppColor::Shadow).c(),
        };
        let shadow = shadow.as_shape(magnified.rect, style::round(style::RADIUS));
        if crate::glass::translucent() {
            // Translucent window: no shadow under the block, where it would add to
            // the opacity of the block's translucent background.
            for clip in crate::glass::subtract(ui.clip_rect(), &[magnified.rect]) {
                ui.painter().with_clip_rect(clip).add(shadow.clone());
            }
        } else {
            ui.painter().add(shadow);
        }
    }

    pub(crate) fn paint_numbers(&self, ui: &egui::Ui, geoms: &[BlockGeom]) {
        let Some(tab) = self.tab() else {
            return;
        };
        for g in geoms {
            let Some(n) = tab.number_of(g.id) else {
                continue;
            };
            let size = (g.body.height().min(g.body.width()) * 0.4).clamp(16.0, 96.0);
            let r = Rect::from_center_size(g.body.center(), vec2(size * 1.4, size * 1.4));
            let p = ui.painter();
            p.rect_filled(r, style::round(style::RADIUS), Tok(AppColor::ToastBg));
            p.rect_stroke(
                r,
                style::round(style::RADIUS),
                Stroke::new(2.0, ACCENT),
                StrokeKind::Inside,
            );
            p.text_t(
                r.center(),
                Align2::CENTER_CENTER,
                Text::data(n.to_string()),
                FontId::new(size, FontFamily::Proportional),
                Tok(AppColor::ToastText).c(),
            );
        }
    }
}

/// Small header icons: Font Awesome glyphs, except the two split icons, which are drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Icon {
    Close,
    Magnify,
    Restore,
    SplitRight,
    SplitDown,
    Restart,
    /// Connection (plug).
    Plug,
    /// Detach into an own window.
    Detach,
    /// Dock back into a tab.
    Dock,
    /// Minimize the window (drawn like the window button of the tab bar).
    Minimize,
    /// Maximize / restore the window of a detached block (drawn like the window buttons of the
    /// tab bar: one square / two offset squares).
    WindowMaximize,
    WindowRestore,
    /// Block menu (three horizontal bars).
    Menu,
    /// Back (view blocks).
    Back,
    /// Switch of a view block: to the editor ("Bearbeiten") / back to the preview.
    Edit,
    Preview,
}

/// The point a header drag starts at: the press point, once the pointer is farther than the
/// drag threshold from it; `None` before.
pub(crate) fn drag_start_point(press: Option<Pos2>, now: Option<Pos2>) -> Option<Pos2> {
    let (press, now) = (press?, now?);
    crate::dnd::moved_beyond(press, now, crate::dnd::DRAG_SLOP).then_some(press)
}

/// Whether a drag of the header pressed at `press` starts. In the window of a detached block
/// a press on a button (or the menu, a chip) never moves the window, like the buttons of a
/// Windows title bar; a docked block can be dragged by any part of its header.
pub(crate) fn header_drag_starts(detached: bool, press: Pos2, buttons: &[Rect]) -> bool {
    !detached || !buttons.iter().any(|r| r.contains(press))
}

pub(crate) fn paint_icon(p: &egui::Painter, r: Rect, icon: Icon, color: Color32) {
    let s = Stroke::new(1.3, color);
    // Font Awesome glyphs where there is a fitting one; the two split icons are drawn.
    let fa = match icon {
        Icon::Close => Some("xmark"),
        Icon::Magnify => Some("maximize"),
        Icon::Restore => Some("minimize"),
        Icon::Restart => Some("arrow-rotate-right"),
        Icon::Plug => Some("plug"),
        Icon::Detach => Some("up-right-from-square"),
        Icon::Dock => Some("arrow-right-to-bracket"),
        Icon::Menu => Some("bars"),
        Icon::Back => Some("arrow-left"),
        Icon::Edit => Some("pen"),
        Icon::Preview => Some("eye"),
        Icon::SplitRight
        | Icon::SplitDown
        | Icon::Minimize
        | Icon::WindowMaximize
        | Icon::WindowRestore => None,
    };
    if let Some(name) = fa {
        let size = r.width().min(r.height()) + 2.0;
        crate::icons::paint(p, name, r.center(), size, color);
        return;
    }
    match icon {
        Icon::SplitRight => {
            p.rect_stroke(r, 1.0, s, StrokeKind::Inside);
            p.line_segment([r.center_top(), r.center_bottom()], s);
        }
        Icon::SplitDown => {
            p.rect_stroke(r, 1.0, s, StrokeKind::Inside);
            p.line_segment([r.left_center(), r.right_center()], s);
        }
        Icon::Minimize => paint_caption_icon(p, r, CaptionButton::Minimize, false, color),
        Icon::WindowMaximize => paint_caption_icon(p, r, CaptionButton::Maximize, false, color),
        Icon::WindowRestore => paint_caption_icon(p, r, CaptionButton::Maximize, true, color),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fit(widths: &[f32], avail: f32, extra: usize) -> ChipFit {
        chip_fit(widths, avail, 4.0, extra, |_| 20.0)
    }

    #[test]
    fn the_overflow_list_of_plain_chips_cannot_be_chosen() {
        use crate::menu::{Menu, MenuOutcome};
        let id = BlockId(1);
        let chip = |click| HiddenChip {
            text: Text::data("x".to_owned()),
            tone: Tone::Neutral,
            click,
        };
        let rows = overflow_rows(id, &[chip(None), chip(None)]);
        assert!(rows.iter().all(|r| !r.selectable()));
        let mut menu = Menu::new(&rows);
        for key in [egui::Key::ArrowDown, egui::Key::ArrowUp, egui::Key::Enter] {
            assert!(matches!(menu.key(key, &rows), MenuOutcome::None));
        }
        assert!(matches!(
            menu.key(egui::Key::Escape, &rows),
            MenuOutcome::Close
        ));
        let rows = overflow_rows(id, &[chip(None), chip(Some(ChipClick::Link))]);
        assert!(rows[1].selectable() && !rows[0].selectable());
    }

    #[test]
    fn all_chips_fit_without_more() {
        // 30 + 4 + 40 + 4 + 50 = 128
        let f = fit(&[30.0, 40.0, 50.0], 128.0, 0);
        assert_eq!(
            f,
            ChipFit {
                visible: 3,
                show_more: false
            }
        );
        assert_eq!(
            fit(&[], 0.0, 0),
            ChipFit {
                visible: 0,
                show_more: false
            }
        );
    }

    #[test]
    fn the_left_chips_give_way_to_more() {
        // One point less: the first chip goes; "+1" (20) and the two others need 90 + 2 * 4 + 20 = 118.
        let f = fit(&[30.0, 40.0, 50.0], 127.0, 0);
        assert_eq!(
            f,
            ChipFit {
                visible: 2,
                show_more: true
            }
        );
        assert_eq!(fit(&[30.0, 40.0, 50.0], 117.0, 0).visible, 1);
        assert_eq!(fit(&[30.0, 40.0, 50.0], 74.0, 0).visible, 1);
        assert_eq!(fit(&[30.0, 40.0, 50.0], 73.0, 0).visible, 0);
        assert_eq!(
            fit(&[30.0, 40.0, 50.0], 24.0, 0),
            ChipFit {
                visible: 0,
                show_more: true
            }
        );
    }

    #[test]
    fn nothing_is_shown_without_room_for_more() {
        assert_eq!(
            fit(&[30.0], 10.0, 0),
            ChipFit {
                visible: 0,
                show_more: false
            }
        );
    }

    #[test]
    fn a_hidden_extra_chip_always_needs_more() {
        let f = fit(&[30.0], 100.0, 1);
        assert_eq!(
            f,
            ChipFit {
                visible: 1,
                show_more: true
            }
        );
    }

    #[test]
    fn more_width_follows_the_hidden_count() {
        let more = |n: usize| if n >= 2 { 30.0 } else { 10.0 };
        let f = chip_fit(&[20.0; 3], 55.0, 0.0, 0, more);
        assert_eq!(
            f,
            ChipFit {
                visible: 2,
                show_more: true
            }
        );
        let f = chip_fit(&[20.0; 3], 45.0, 0.0, 0, more);
        assert_eq!(
            f,
            ChipFit {
                visible: 0,
                show_more: true
            }
        );
    }

    #[test]
    fn buttons_of_a_detached_header_do_not_move_the_window() {
        let buttons = [Rect::from_min_size(pos2(500.0, 7.0), vec2(18.0, 18.0))];
        let on_button = pos2(509.0, 16.0);
        let on_title = pos2(200.0, 16.0);
        assert!(!header_drag_starts(true, on_button, &buttons));
        let press = pos2(10.0, 10.0);
        assert_eq!(drag_start_point(Some(press), Some(pos2(12.0, 11.0))), None);
        assert_eq!(drag_start_point(Some(press), Some(pos2(10.0, 10.0))), None);
        assert_eq!(
            drag_start_point(Some(press), Some(pos2(16.0, 10.0))),
            Some(press)
        );
        assert_eq!(drag_start_point(None, Some(press)), None);
        assert!(header_drag_starts(true, on_title, &buttons));
        // Docked blocks keep moving by any part of the header.
        assert!(header_drag_starts(false, on_button, &buttons));
    }

    #[test]
    fn terminals_keep_their_size_while_minimized() {
        let normal = Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0)));
        assert!(!keep_term_size(false, normal));
        assert!(keep_term_size(true, normal));
        assert!(!keep_term_size(false, None));
        let zero = Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(0.0, 0.0)));
        assert!(keep_term_size(false, zero));
        // A very narrow but real window still resizes (no minimum width).
        let narrow = Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(40.0, 30.0)));
        assert!(!keep_term_size(false, narrow));
    }
}
